//! Puts our windows behind the desktop icons.
//! Windows 11 24H2 parents to `Progman` behind `SHELLDLL_DefView`; older builds use the
//! `WorkerW` that Explorer spawns behind the icons after message 0x052C.

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    MapWindowPoints, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
    RedrawWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, EnumWindows, GetForegroundWindow, IsChild, SW_HIDE, SW_SHOWNA, ShowWindow, FindWindowExW, FindWindowW, GW_HWNDPREV, GWL_EXSTYLE, GWL_STYLE, GetWindow,
    GetWindowLongPtrW, SET_WINDOW_POS_FLAGS, SMTO_NORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SendMessageTimeoutW, SetParent, SetWindowLongPtrW, SetWindowPos,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
    WS_THICKFRAME,
};
use windows::core::{BOOL, w};

/// Where wallpaper windows go: their parent, and the icon layer to sit behind (24H2 only).
#[derive(Clone, Copy)]
pub struct Target {
    pub parent: HWND,
    pub behind: Option<HWND>,
}

pub fn find_target() -> Option<Target> {
    // SAFETY: plain Win32 window lookups and a timed message to Explorer's Progman window.
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).ok()?;
        // Asks Explorer to create the wallpaper layer (WorkerW) if it doesn't exist yet.
        let _ = SendMessageTimeoutW(progman, 0x052C, WPARAM(0xD), LPARAM(1), SMTO_NORMAL, 1000, None);

        let raised = GetWindowLongPtrW(progman, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 != 0;
        let defview = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None).ok();
        let child_worker = FindWindowExW(Some(progman), None, w!("WorkerW"), None).ok();

        // Windows 11 24H2+: Progman hosts the icons directly.
        if let Some(icons) = defview
            && (raised || child_worker.is_some())
        {
            return Some(Target { parent: progman, behind: Some(icons) });
        }

        // Windows 10 / 11 <= 23H2: the WorkerW right after the window that owns the icons.
        let mut owner = HWND::default();
        let _ = EnumWindows(Some(find_icons_owner), LPARAM(&raw mut owner as isize));
        if !owner.is_invalid()
            && let Ok(worker) = FindWindowExW(None, Some(owner), w!("WorkerW"), None)
        {
            return Some(Target { parent: worker, behind: None });
        }

        child_worker.map(|worker| Target { parent: worker, behind: None })
    }
}

unsafe extern "system" fn find_icons_owner(hwnd: HWND, out: LPARAM) -> BOOL {
    // SAFETY: `out` points at the HWND owned by `find_target` for this synchronous enumeration.
    unsafe {
        if FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None).is_ok() {
            *(out.0 as *mut HWND) = hwnd;
            return BOOL(0);
        }
    }
    BOOL(1)
}

/// Creates a borderless wallpaper window covering `screen`. DirectComposition draws into
/// it, or with `hosts_children` it holds another window (a web page or a program).
pub fn create_window(screen: RECT, hosts_children: bool) -> Option<HWND> {
    // Child windows need a redirection surface to draw into; DirectComposition doesn't.
    let surface = if hosts_children { WS_EX_TOOLWINDOW } else { WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW };
    // SAFETY: creates our own window of the class registered by `tray::create_window`.
    unsafe {
        CreateWindowExW(
            surface | WS_EX_NOACTIVATE,
            crate::tray::SURFACE_CLASS,
            w!("wallpaper frame"),
            if hosts_children { WS_POPUP | WS_CLIPCHILDREN } else { WS_POPUP },
            screen.left,
            screen.top,
            screen.right - screen.left,
            screen.bottom - screen.top,
            None,
            None,
            GetModuleHandleW(None).ok().map(Into::into),
            None,
        )
        .ok()
    }
}

/// Reparents `child` into the desktop and covers `screen` (virtual-screen pixels).
pub fn attach(child: HWND, target: Target, screen: RECT) {
    // SAFETY: `child` is our own window; `target.parent` is a live Explorer window.
    unsafe {
        let style = GetWindowLongPtrW(child, GWL_STYLE) as u32;
        let style = (style & !(WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0)) | WS_CHILD.0;
        SetWindowLongPtrW(child, GWL_STYLE, style as isize);
        let _ = SetParent(child, Some(target.parent));

        let mut pts = [POINT { x: screen.left, y: screen.top }, POINT { x: screen.right, y: screen.bottom }];
        MapWindowPoints(None, Some(target.parent), &mut pts);
        let mut flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        if target.behind.is_none() {
            flags |= SWP_NOZORDER;
        }
        let _ = SetWindowPos(child, target.behind, pts[0].x, pts[0].y, pts[1].x - pts[0].x, pts[1].y - pts[0].y, flags);
    }
}

/// Clicking the desktop can float our window above the icons on 24H2; put it back.
pub fn keep_behind_icons(child: HWND, target: Target) {
    let Some(icons) = target.behind else { return };
    // SAFETY: Z-order query and move of our own child window.
    unsafe {
        if GetWindow(child, GW_HWNDPREV).is_err() {
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SET_WINDOW_POS_FLAGS(0);
            let _ = SetWindowPos(child, Some(icons), 0, 0, 0, 0, flags);
        }
    }
}

/// Shows or hides one of our windows; true when it was visible and is now hidden.
pub fn set_visible(child: HWND, visible: bool) -> bool {
    // SAFETY: visibility change of our own window; returns whether it was visible before.
    let was_visible = unsafe { ShowWindow(child, if visible { SW_SHOWNA } else { SW_HIDE }) }.as_bool();
    was_visible && !visible
}

/// Repaints the desktop so the normal wallpaper shows again after we remove our windows.
pub fn refresh(parent: HWND) {
    // SAFETY: repaint request only.
    unsafe {
        let _ = RedrawWindow(
            Some(parent),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN | RDW_UPDATENOW,
        );
    }
}

/// True when the foreground window sits inside one of `hosts`: an embedded program keeps the
/// focus it had as a top-level window, and must not count as a fullscreen app.
pub fn foreground_inside(mut hosts: impl Iterator<Item = HWND>) -> bool {
    // SAFETY: read-only window queries.
    unsafe {
        let fg = GetForegroundWindow();
        !fg.is_invalid() && hosts.any(|h| IsChild(h, fg).as_bool())
    }
}
