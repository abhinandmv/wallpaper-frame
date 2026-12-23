//! What "Arrange on real desktop" looks like: two windows over one monitor. The back one shows
//! a live picture of the desktop, made by the window manager, so whatever is playing goes on
//! playing in it. The see-through front one holds the widgets, the outline, the guides and the
//! bar, and takes the mouse and keyboard. The window procedure only queues [`Input`]s.

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ELLIPSE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1DeviceContext, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE, DWM_TNP_VISIBLE,
    DWMWA_TRANSITIONS_FORCEDISABLED, DwmFlush, DwmRegisterThumbnail, DwmSetWindowAttribute, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowRect, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
    IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENWSE, LoadCursorW, RegisterClassW, SC_KEYMENU, SW_SHOW, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetCursor, SetForegroundWindow, SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WM_CAPTURECHANGED, WM_CLOSE, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_SETCURSOR, WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, Result, w};
use wf_manager::ipc::MonitorInfo;
use wf_widgets::{AnchorX, Rect};

use super::{Board, Button, Focus, Input, Key, Pointer, TIP, handles};
use crate::desktop::{self, Target};
use crate::gpu::{Gpu, Overlay, OverlayRoot};
use crate::tray;
use crate::widgets::{Window, draw::Pen};

/// How much of the desktop shows (of 255); the rest is black, so the widgets stand out.
const DESKTOP_OPACITY: u8 = 205;

// The manager's dark look.
const PANEL: u32 = 0x17_2429;
const LINE: u32 = 0x33_464d;
const RAISED: u32 = 0x24_363c;
const INK: u32 = 0xee_f5f7;
const ACCENT: u32 = 0x6f_dcf0;
const ON_ACCENT: u32 = 0x0a_1c21;
const GUIDE: u32 = 0xff_4f7b;

thread_local! {
    static INPUTS: RefCell<Vec<Input>> = const { RefCell::new(Vec::new()) };
}

pub fn take_inputs() -> Vec<Input> {
    INPUTS.with(|i| std::mem::take(&mut *i.borrow_mut()))
}

/// The windows for one monitor. Dropping it closes them.
pub struct Stage {
    /// The outline, guides and bar, in front of the widgets.
    chrome: Overlay,
    _front_root: OverlayRoot,
    /// Where the widgets hang.
    pub widgets: OverlayRoot,
    // Field order matters: surfaces and the picture go before the windows.
    _picture: Picture,
    front: Window,
    back: Window,
    /// Foreground window when the order of the windows was last looked at.
    last_active: HWND,
}

/// The live picture of the desktop in the back window.
struct Picture(isize);

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: a thumbnail we registered, given up once.
        unsafe {
            let _ = DwmUnregisterThumbnail(self.0);
        }
    }
}

impl Picture {
    /// Shows the part of the desktop on `m`. Everything there (the wallpaper windows, the icons
    /// and Windows' own wallpaper) is inside the top-level window `target` belongs to.
    fn new(back: HWND, target: Target, m: &MonitorInfo) -> Result<Self> {
        // SAFETY: read-only queries of an Explorer window, and a thumbnail of it in our own window.
        unsafe {
            let desktop = GetAncestor(target.parent, GA_ROOT);
            let mut all = RECT::default();
            GetWindowRect(desktop, &mut all)?;
            let picture = Self(DwmRegisterThumbnail(back, desktop)?);
            let (left, top) = (m.x - all.left, m.y - all.top);
            let how = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_VISIBLE,
                rcDestination: RECT { left: 0, top: 0, right: m.width, bottom: m.height },
                rcSource: RECT { left, top, right: left + m.width, bottom: top + m.height },
                opacity: DESKTOP_OPACITY,
                fVisible: BOOL(1),
                fSourceClientAreaOnly: BOOL(0),
            };
            DwmUpdateThumbnailProperties(picture.0, &how)?;
            Ok(picture)
        }
    }
}

impl Stage {
    /// Opens over `m` and takes the keyboard. The widgets stay on the desktop, and so in the
    /// picture of it, until they are hung on [`Self::widgets`].
    pub fn open(gpu: &Gpu, target: Target, m: &MonitorInfo) -> Result<Self> {
        register();
        take_inputs(); // left over from an earlier one
        let back = window(m, WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, None)?;
        let front = window(m, WS_EX_TOPMOST | WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP, Some(back.0))?;
        tray::set_window_icon(front.0);
        let picture = Picture::new(back.0, target, m)?;
        let widgets = gpu.overlay_root(front.0, false)?;
        let front_root = gpu.overlay_root(front.0, true)?;
        let chrome = gpu.overlay(&front_root, (0, 0), (m.width.max(1) as u32, m.height.max(1) as u32))?;
        // SAFETY: shows our own windows.
        unsafe {
            let _ = ShowWindow(back.0, SW_SHOWNA);
            let _ = ShowWindow(front.0, SW_SHOW);
        }
        let stage = Self { chrome, _front_root: front_root, widgets, _picture: picture, front, back, last_active: HWND::default() };
        stage.focus();
        Ok(stage)
    }

    pub fn focus(&self) {
        // SAFETY: our own window; Windows may refuse, then the first click brings the focus.
        unsafe {
            let _ = SetForegroundWindow(self.front.0);
            let _ = SetFocus(Some(self.front.0));
        }
    }

    /// On top only while it is in use: when the user goes to another window, it drops behind
    /// that one, so it never covers what they went to. Call it every loop turn.
    pub fn keep_order(&mut self) {
        // SAFETY: a foreground query, and moves of our own window; the front one follows its owner.
        unsafe {
            let active = GetForegroundWindow();
            if active.is_invalid() || active == self.last_active {
                return;
            }
            self.last_active = active;
            let below = if active == self.front.0 { HWND_TOPMOST } else { active };
            let _ = SetWindowPos(self.back.0, Some(below), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Paints everything but the widgets.
    pub fn draw(&self, gpu: &Gpu, pen: &Pen, board: &Board) -> Result<()> {
        let mut result = Ok(());
        gpu.draw_overlay(&self.chrome, |d2d| result = Paint { d2d, pen, scale: board.scale() }.all(board))?;
        result
    }

    /// Waits until what was just committed is on screen, then closes. Until then the desktop
    /// behind would show without its widgets.
    pub fn close(self) {
        // SAFETY: waits for the window manager's next frame.
        unsafe {
            let _ = DwmFlush();
        }
    }
}

pub fn set_pointer(p: Pointer) {
    let name = match p {
        Pointer::Arrow => IDC_ARROW,
        Pointer::Hand => IDC_HAND,
        Pointer::Move => IDC_SIZEALL,
        Pointer::Nwse => IDC_SIZENWSE,
        Pointer::Nesw => IDC_SIZENESW,
    };
    // SAFETY: a shared system cursor.
    unsafe {
        SetCursor(LoadCursorW(None, name).ok());
    }
}

fn register() {
    // SAFETY: registers our window class; doing it again fails harmlessly.
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(stage_proc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: desktop::ARRANGE_CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
    }
}

fn window(m: &MonitorInfo, ex: WINDOW_EX_STYLE, owner: Option<HWND>) -> Result<Window> {
    // SAFETY: creates our own hidden window of the class registered above.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let title: PCWSTR = w!("Arrange widgets");
        let hwnd =
            CreateWindowExW(ex, desktop::ARRANGE_CLASS, title, WS_POPUP, m.x, m.y, m.width, m.height, owner, None, Some(instance.into()), None)?;
        let still = BOOL(1); // no fade when it opens and closes
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, (&raw const still).cast(), size_of::<BOOL>() as u32);
        Ok(Window(hwnd))
    }
}

fn key_of(vk: WPARAM) -> Option<Key> {
    Some(match VIRTUAL_KEY(vk.0 as u16) {
        VK_LEFT => Key::Arrow(-1, 0),
        VK_RIGHT => Key::Arrow(1, 0),
        VK_UP => Key::Arrow(0, -1),
        VK_DOWN => Key::Arrow(0, 1),
        VK_TAB => Key::Tab,
        VK_DELETE => Key::Delete,
        VK_RETURN => Key::Enter,
        VK_SPACE => Key::Space,
        VK_ESCAPE => Key::Escape,
        _ => return None,
    })
}

unsafe extern "system" fn stage_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let push = |i: Input| INPUTS.with(|q| q.borrow_mut().push(i));
    let point = || (i32::from(lparam.0 as i16), i32::from((lparam.0 >> 16) as i16));
    // SAFETY: key state queries.
    let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(vk.0)) } < 0;
    let alt = wparam.0 == usize::from(VK_MENU.0);
    match msg {
        WM_LBUTTONDOWN => {
            // SAFETY: our own window; the drag goes on when the mouse leaves the monitor.
            unsafe { SetCapture(hwnd) };
            let (x, y) = point();
            push(Input::Press(x, y));
        }
        WM_MOUSEMOVE => {
            let (x, y) = point();
            push(Input::Snap(!down(VK_MENU)));
            push(Input::Move(x, y));
        }
        WM_LBUTTONUP => {
            let (x, y) = point();
            push(Input::Release(x, y));
            // SAFETY: gives back what WM_LBUTTONDOWN took.
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        WM_CAPTURECHANGED => push(Input::MouseLost),
        // Windows would move the focus to a menu when Alt is released, and wait in there.
        WM_SYSCOMMAND if wparam.0 as u32 & 0xfff0 == SC_KEYMENU => {}
        WM_SYSKEYDOWN | WM_KEYDOWN if alt => push(Input::Snap(false)),
        WM_SYSKEYUP | WM_KEYUP if alt => push(Input::Snap(true)),
        WM_KEYDOWN => {
            if let Some(key) = key_of(wparam) {
                push(Input::Key { key, shift: down(VK_SHIFT) });
            }
        }
        WM_CLOSE => push(Input::Close),
        WM_SETCURSOR => return LRESULT(1), // set on every move: see `set_pointer`
        // SAFETY: default handling for everything else.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

struct Paint<'a> {
    d2d: &'a ID2D1DeviceContext,
    pen: &'a Pen,
    scale: f32,
}

impl Paint<'_> {
    fn all(&self, board: &Board) -> Result<()> {
        // SAFETY: a property of our own context; ClearType needs an opaque background.
        unsafe { self.d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE) };
        let m = board.monitor();
        for &x in &board.guides().x {
            self.fill(at(x as f32 - self.scale, 0.0, 2.0 * self.scale, m.height as f32), 0.0, GUIDE, 1.0)?;
        }
        for &y in &board.guides().y {
            self.fill(at(0.0, y as f32 - self.scale, m.width as f32, 2.0 * self.scale), 0.0, GUIDE, 1.0)?;
        }
        if let Some(r) = board.selected() {
            self.frame(r, super::HANDLE_OUT, 0.0, 0x00_0000, 5.0, 0.45)?;
            self.frame(r, super::HANDLE_OUT, 0.0, 0xff_ffff, 2.0, 1.0)?;
            for (x, y) in handles(r, self.scale) {
                self.dot(x, y, 7.5, 0x14_181d)?;
                self.dot(x, y, 5.5, 0xff_ffff)?;
            }
        }
        self.bar(board)
    }

    fn bar(&self, board: &Board) -> Result<()> {
        let bar = board.bar();
        self.fill(whole(bar.rect), 12.0, PANEL, 1.0)?;
        self.frame(bar.rect, 0.0, 12.0, LINE, 1.0, 1.0)?;
        let text = 15.0 * self.scale;
        self.pen.label(self.d2d, TIP, bar.tip, text, AnchorX::Left, INK)?;
        for (button, r) in bar.buttons {
            let (back, ink) = if button == Button::Done { (ACCENT, ON_ACCENT) } else { (RAISED, INK) };
            self.fill(whole(r), 8.0, back, 1.0)?;
            let side = (8.0 * self.scale) as i32;
            let inner = Rect::new(r.x + side, r.y, r.width - 2 * side, r.height);
            self.pen.label(self.d2d, &board.label(button), inner, text, AnchorX::Center, ink)?;
            if *board.focus() == Focus::Button(button) {
                self.frame(r, 3.0, 10.0, 0xff_ffff, 2.0, 1.0)?;
            }
        }
        Ok(())
    }

    fn fill(&self, rect: D2D_RECT_F, radius: f32, rgb: u32, opacity: f32) -> Result<()> {
        let radius = radius * self.scale;
        // SAFETY: Direct2D drawing between BeginDraw and EndDraw (see `Gpu::draw_overlay`).
        unsafe {
            let brush = self.pen.brush(self.d2d, rgb)?;
            brush.SetOpacity(opacity);
            self.d2d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius }, &brush);
        }
        Ok(())
    }

    /// A line around `r`, `out` units outside it.
    fn frame(&self, r: Rect, out: f32, radius: f32, rgb: u32, width: f32, opacity: f32) -> Result<()> {
        let (out, radius) = (out * self.scale, radius * self.scale);
        let r = whole(r);
        let rect = D2D_RECT_F { left: r.left - out, top: r.top - out, right: r.right + out, bottom: r.bottom + out };
        // SAFETY: as in `fill`.
        unsafe {
            let brush = self.pen.brush(self.d2d, rgb)?;
            brush.SetOpacity(opacity);
            let shape = D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius };
            self.d2d.DrawRoundedRectangle(&shape, &brush, width * self.scale, None::<&ID2D1StrokeStyle>);
        }
        Ok(())
    }

    fn dot(&self, x: f32, y: f32, radius: f32, rgb: u32) -> Result<()> {
        let radius = radius * self.scale;
        let mut dot = D2D1_ELLIPSE { radiusX: radius, radiusY: radius, ..Default::default() };
        (dot.point.X, dot.point.Y) = (x, y);
        // SAFETY: as in `fill`.
        unsafe { self.d2d.FillEllipse(&dot, &self.pen.brush(self.d2d, rgb)?) };
        Ok(())
    }
}

fn at(left: f32, top: f32, width: f32, height: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right: left + width, bottom: top + height }
}

fn whole(r: Rect) -> D2D_RECT_F {
    at(r.x as f32, r.y as f32, r.width as f32, r.height as f32)
}
