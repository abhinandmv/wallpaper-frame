//! Tray icon, its menu, and the hidden window that receives tray clicks, hotkeys and
//! system broadcasts. Window procedures only queue a [`Cmd`]; the app loop does the work.

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos,
    GetSystemMetrics, HICON, HMENU, IDI_APPLICATION, IMAGE_ICON, LR_SHARED, LoadIconW, LoadImageW, SM_CXSMICON, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    PBT_POWERSETTINGCHANGE, PostMessageW, RegisterClassW, RegisterWindowMessageW,
    SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE, WM_APP,
    WM_CLOSE, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_QUERYENDSESSION, WM_LBUTTONDBLCLK, WM_NULL, WM_POWERBROADCAST, WM_RBUTTONUP,
    WM_WTSSESSION_CHANGE, WNDCLASSW, WS_OVERLAPPED, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::{HSTRING, PCWSTR, w};
use wf_settings::{FitMode, GpuPolicy, MonitorLayout, Quality};
use wf_system::hotkeys::{Shortcut, action_for};

use crate::library::Entry;
use crate::plan::SPEEDS;
use crate::system;

const WM_TRAY: u32 = WM_APP + 1;
pub const SURFACE_CLASS: PCWSTR = w!("WallpaperFrameSurface");

/// Something a window procedure noticed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    Menu,
    Choose,
    /// Open or focus the manager window.
    Manager,
    Reattach,
    Hotkey(Shortcut),
    Locked(bool),
    DisplayOff(bool),
    Exit,
}

thread_local! {
    static CMDS: RefCell<Vec<Cmd>> = const { RefCell::new(Vec::new()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

pub fn take_commands() -> Vec<Cmd> {
    CMDS.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

fn push(cmd: Cmd) {
    CMDS.with(|c| c.borrow_mut().push(cmd));
}

/// Registers our window classes and creates the hidden tray window.
pub fn create_window() -> windows::core::Result<HWND> {
    // SAFETY: registers our two window classes and creates a hidden top-level window.
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let surface = WNDCLASSW {
            lpfnWndProc: Some(surface_proc),
            hInstance: instance,
            lpszClassName: SURFACE_CLASS,
            ..Default::default()
        };
        RegisterClassW(&surface);
        let tray = WNDCLASSW {
            lpfnWndProc: Some(tray_proc),
            hInstance: instance,
            lpszClassName: w!("WallpaperFrameTray"),
            ..Default::default()
        };
        RegisterClassW(&tray);
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("WallpaperFrameTray"),
            w!("wallpaper frame"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        system::watch_session(hwnd);
        Ok(hwnd)
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        // SAFETY: plain system metric query.
        hIcon: app_icon(unsafe { GetSystemMetrics(SM_CXSMICON) }),
        ..Default::default()
    };
    copy_text(&mut nid.szTip, "wallpaper frame");
    nid
}

/// The app's icon (resource 1, embedded by build.rs) at `size` pixels; the stock
/// application icon if the exe has none.
pub fn app_icon(size: i32) -> HICON {
    // SAFETY: LR_SHARED icons from our own module; the system owns and frees them.
    unsafe {
        let own = GetModuleHandleW(None)
            .ok()
            .and_then(|m| LoadImageW(Some(m.into()), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_SHARED).ok());
        match own {
            Some(h) => HICON(h.0),
            None => LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
        }
    }
}

/// Gives `hwnd` the app icon at its monitor's DPI (title bar and Alt+Tab).
pub fn set_window_icon(hwnd: HWND) {
    use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows::Win32::UI::WindowsAndMessaging::{ICON_BIG, ICON_SMALL, SM_CXICON, SendMessageW, WM_SETICON};
    // SAFETY: DPI queries and WM_SETICON with shared icons that outlive the window.
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        for (which, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let icon = app_icon(GetSystemMetricsForDpi(metric, dpi));
            SendMessageW(hwnd, WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(icon.0 as isize)));
        }
    }
}

fn copy_text(dst: &mut [u16], text: &str) {
    let src: Vec<u16> = text.encode_utf16().take(dst.len() - 1).collect();
    dst[..src.len()].copy_from_slice(&src);
    dst[src.len()] = 0;
}

pub fn add_icon(hwnd: HWND) {
    // SAFETY: `icon_data` fills a valid NOTIFYICONDATAW for our window.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &icon_data(hwnd));
    }
}

pub fn remove_icon(hwnd: HWND) {
    // SAFETY: removes the icon we added.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
    }
}

/// Shows a notification balloon from our tray icon.
pub fn balloon(hwnd: HWND, title: &str, text: &str) {
    let mut nid = icon_data(hwnd);
    nid.uFlags |= NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    copy_text(&mut nid.szInfoTitle, title);
    copy_text(&mut nid.szInfo, text);
    // SAFETY: modifies the icon we added.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

unsafe extern "system" fn surface_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: wallpaper windows need no custom handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn tray_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match lparam.0 as u32 {
                WM_RBUTTONUP => push(Cmd::Menu),
                WM_LBUTTONDBLCLK => push(Cmd::Manager),
                _ => {}
            }
            return LRESULT(0);
        }
        WM_WTSSESSION_CHANGE => match wparam.0 as u32 {
            WTS_SESSION_LOCK => push(Cmd::Locked(true)),
            WTS_SESSION_UNLOCK => push(Cmd::Locked(false)),
            _ => {}
        },
        WM_POWERBROADCAST if wparam.0 as u32 == PBT_POWERSETTINGCHANGE => {
            // SAFETY: for PBT_POWERSETTINGCHANGE, lparam is a POWERBROADCAST_SETTING pointer.
            if let Some(off) = unsafe { system::display_off(lparam) } {
                push(Cmd::DisplayOff(off));
            }
            return LRESULT(1);
        }
        WM_DISPLAYCHANGE => push(Cmd::Reattach),
        // Sent by scripts (`taskkill` posts it, which the app loop catches): exit cleanly so
        // the desktop repaints.
        WM_CLOSE => {
            push(Cmd::Exit);
            return LRESULT(0);
        }
        WM_QUERYENDSESSION => return LRESULT(1),
        // Sign-out, shutdown or an installer's restart manager: leave while we still can.
        WM_ENDSESSION if wparam.0 != 0 => {
            push(Cmd::Exit);
            return LRESULT(0);
        }
        _ if msg == TASKBAR_CREATED.get() => push(Cmd::Reattach),
        _ => {
            if let Some(action) = action_for(msg, wparam) {
                push(Cmd::Hotkey(action));
                return LRESULT(0);
            }
        }
    }
    // SAFETY: default handling for everything else.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

// ---- menu ----

/// What the menu shows.
pub struct MenuState<'a> {
    pub paused: bool,
    pub muted: bool,
    pub fit: FitMode,
    pub layout: MonitorLayout,
    pub speed: f32,
    pub fps_cap: u32,
    pub pause_fullscreen: bool,
    pub start_with_windows: bool,
    /// `None` = Auto.
    pub quality: Option<Quality>,
    pub gpu: GpuPolicy,
    /// Version of an update ready to install.
    pub update: Option<String>,
    /// `None` while the scan is still running.
    pub library: Option<&'a [Entry]>,
    /// The wallpaper process was given up on after repeated crashes.
    pub worker_failed: bool,
}

/// What the user picked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    Manager,
    Choose,
    /// Copy files into the wallpaper folder.
    Add,
    Library(usize),
    Next,
    Pause,
    Mute,
    Fit(FitMode),
    Layout(MonitorLayout),
    Speed(f32),
    /// Web wallpaper frame cap; 0 = uncapped.
    Fps(u32),
    PauseFullscreen,
    StartWithWindows,
    /// `None` = Auto.
    Quality(Option<Quality>),
    Gpu(GpuPolicy),
    InstallUpdate,
    /// Start the wallpaper process again after it was given up on.
    RestartWallpapers,
    Exit,
}

const FITS: [(FitMode, &str); 4] = [
    (FitMode::Cover, "Fill (crop)"),
    (FitMode::Contain, "Fit (bars)"),
    (FitMode::Stretch, "Stretch"),
    (FitMode::Center, "Center"),
];
const LAYOUTS: [(MonitorLayout, &str); 3] = [
    (MonitorLayout::PerMonitor, "Per monitor"),
    (MonitorLayout::Clone, "Same on every monitor"),
    (MonitorLayout::Span, "Span across monitors"),
];
const FPS_CAPS: [(u32, &str); 4] = [(15, "15 fps"), (30, "30 fps"), (60, "60 fps"), (0, "Uncapped")];
const ID_FIT: usize = 100;
const ID_LAYOUT: usize = 110;
const ID_SPEED: usize = 120;
const ID_FPS: usize = 130;
const QUALITIES: [(Option<Quality>, &str); 5] = [
    (None, "Auto"),
    (Some(Quality::Low), "Low"),
    (Some(Quality::Medium), "Medium"),
    (Some(Quality::High), "High"),
    (Some(Quality::Ultra), "Ultra"),
];
const GPUS: [(GpuPolicy, &str); 3] =
    [(GpuPolicy::Auto, "Auto"), (GpuPolicy::PowerSaving, "Power saving"), (GpuPolicy::HighPerformance, "High performance")];
const ID_QUALITY: usize = 140;
const ID_GPU: usize = 150;
const ID_LIBRARY: usize = 1000;

/// Menu id for `pick`; the inverse of [`pick_for`].
fn id_for(pick: Pick) -> usize {
    match pick {
        Pick::Choose => 1,
        Pick::Next => 2,
        Pick::Pause => 3,
        Pick::Mute => 4,
        Pick::PauseFullscreen => 5,
        Pick::StartWithWindows => 6,
        Pick::Exit => 7,
        Pick::Manager => 8,
        Pick::Add => 9,
        Pick::InstallUpdate => 10,
        Pick::RestartWallpapers => 11,
        Pick::Quality(q) => ID_QUALITY + QUALITIES.iter().position(|(v, _)| *v == q).unwrap_or(0),
        Pick::Gpu(g) => ID_GPU + GPUS.iter().position(|(v, _)| *v == g).unwrap_or(0),
        Pick::Library(i) => ID_LIBRARY + i,
        Pick::Fit(f) => ID_FIT + FITS.iter().position(|(m, _)| *m == f).unwrap_or(0),
        Pick::Layout(l) => ID_LAYOUT + LAYOUTS.iter().position(|(m, _)| *m == l).unwrap_or(0),
        Pick::Speed(s) => ID_SPEED + crate::plan::speed_index(s).unwrap_or(4),
        Pick::Fps(f) => ID_FPS + FPS_CAPS.iter().position(|(v, _)| *v == f).unwrap_or(2),
    }
}

pub fn pick_for(id: usize) -> Option<Pick> {
    Some(match id {
        1 => Pick::Choose,
        2 => Pick::Next,
        3 => Pick::Pause,
        4 => Pick::Mute,
        5 => Pick::PauseFullscreen,
        6 => Pick::StartWithWindows,
        7 => Pick::Exit,
        8 => Pick::Manager,
        9 => Pick::Add,
        10 => Pick::InstallUpdate,
        11 => Pick::RestartWallpapers,
        _ if id >= ID_LIBRARY => Pick::Library(id - ID_LIBRARY),
        _ if (ID_QUALITY..ID_QUALITY + QUALITIES.len()).contains(&id) => Pick::Quality(QUALITIES[id - ID_QUALITY].0),
        _ if (ID_GPU..ID_GPU + GPUS.len()).contains(&id) => Pick::Gpu(GPUS[id - ID_GPU].0),
        _ if (ID_FPS..ID_FPS + FPS_CAPS.len()).contains(&id) => Pick::Fps(FPS_CAPS[id - ID_FPS].0),
        _ if (ID_SPEED..ID_SPEED + SPEEDS.len()).contains(&id) => Pick::Speed(SPEEDS[id - ID_SPEED]),
        _ if (ID_LAYOUT..ID_LAYOUT + LAYOUTS.len()).contains(&id) => Pick::Layout(LAYOUTS[id - ID_LAYOUT].0),
        _ if (ID_FIT..ID_FIT + FITS.len()).contains(&id) => Pick::Fit(FITS[id - ID_FIT].0),
        _ => return None,
    })
}

pub fn speed_label(speed: f32) -> String {
    format!("{speed}x")
}

/// Shows the tray menu at the cursor and returns the pick.
pub fn show_menu(hwnd: HWND, s: &MenuState) -> Option<Pick> {
    // SAFETY: builds, shows and destroys popup menus owned by our tray window.
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let add = |m: HMENU, on: bool, pick: Pick, text: &str| {
            let flags = if on { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(m, flags, id_for(pick), &HSTRING::from(text));
        };
        let sub = |text: &str| -> Option<HMENU> {
            let m = CreatePopupMenu().ok()?;
            let _ = AppendMenuW(menu, MF_POPUP, m.0 as usize, &HSTRING::from(text));
            Some(m)
        };

        add(menu, false, Pick::Manager, "Open wallpaper frame…");
        if s.worker_failed {
            add(menu, false, Pick::RestartWallpapers, "Restart wallpapers");
        }
        if let Some(v) = &s.update {
            add(menu, false, Pick::InstallUpdate, &format!("Install update ({v})…"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(menu, false, Pick::Choose, "Choose file…");
        add(menu, false, Pick::Add, "Add wallpapers…");
        if let Some(lib) = sub("Library") {
            match s.library {
                None => {
                    let _ = AppendMenuW(lib, MF_STRING | MF_GRAYED, 0, w!("Scanning…"));
                }
                Some([]) => {
                    let _ = AppendMenuW(lib, MF_STRING | MF_GRAYED, 0, w!("No wallpapers found"));
                }
                Some(items) => {
                    for (i, e) in items.iter().enumerate() {
                        add(lib, false, Pick::Library(i), &e.title.replace('&', "&&"));
                    }
                }
            }
        }
        add(menu, false, Pick::Next, "Next\tCtrl+Alt+N");
        add(menu, false, Pick::Pause, if s.paused { "Resume\tCtrl+Alt+P" } else { "Pause\tCtrl+Alt+P" });
        add(menu, s.muted, Pick::Mute, "Mute\tCtrl+Alt+M");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        if let Some(fit) = sub("Fit") {
            for (mode, label) in FITS {
                add(fit, mode == s.fit, Pick::Fit(mode), label);
            }
        }
        if let Some(layout) = sub("Layout") {
            for (mode, label) in LAYOUTS {
                add(layout, mode == s.layout, Pick::Layout(mode), label);
            }
        }
        if let Some(speed) = sub("Speed") {
            for v in SPEEDS {
                add(speed, crate::plan::speed_index(s.speed) == crate::plan::speed_index(v), Pick::Speed(v), &speed_label(v));
            }
        }
        if let Some(fps) = sub("Web frame rate") {
            for (v, label) in FPS_CAPS {
                add(fps, v == s.fps_cap, Pick::Fps(v), label);
            }
        }
        if let Some(q) = sub("Quality") {
            for (v, label) in QUALITIES {
                add(q, v == s.quality, Pick::Quality(v), label);
            }
        }
        if let Some(g) = sub("GPU") {
            for (v, label) in GPUS {
                add(g, v == s.gpu, Pick::Gpu(v), label);
            }
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(menu, s.pause_fullscreen, Pick::PauseFullscreen, "Pause when an app is fullscreen");
        add(menu, s.start_with_windows, Pick::StartWithWindows, "Start with Windows");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(menu, false, Pick::Exit, "Exit");

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd); // otherwise the menu won't close when clicking away
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, None, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu); // destroys the submenus too
        pick_for(picked.0 as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pick_round_trips_through_its_menu_id() {
        let mut picks = vec![
            Pick::Manager,
            Pick::Choose,
            Pick::Add,
            Pick::Next,
            Pick::Pause,
            Pick::Mute,
            Pick::PauseFullscreen,
            Pick::StartWithWindows,
            Pick::Exit,
            Pick::InstallUpdate,
            Pick::RestartWallpapers,
            Pick::Library(0),
            Pick::Library(29),
        ];
        picks.extend(FITS.map(|(f, _)| Pick::Fit(f)));
        picks.extend(LAYOUTS.map(|(l, _)| Pick::Layout(l)));
        picks.extend(SPEEDS.map(Pick::Speed));
        picks.extend(FPS_CAPS.map(|(f, _)| Pick::Fps(f)));
        picks.extend(QUALITIES.map(|(q, _)| Pick::Quality(q)));
        picks.extend(GPUS.map(|(g, _)| Pick::Gpu(g)));
        let mut ids = std::collections::HashSet::new();
        for p in picks {
            assert!(ids.insert(id_for(p)), "duplicate id for {p:?}");
            assert_eq!(pick_for(id_for(p)), Some(p));
        }
        assert_eq!(pick_for(0), None, "cancelled menu");
    }

    #[test]
    fn speed_labels() {
        assert_eq!(SPEEDS.map(speed_label), ["0.1x", "0.25x", "0.5x", "0.75x", "1x", "1.25x", "1.5x", "2x"]);
    }
}
