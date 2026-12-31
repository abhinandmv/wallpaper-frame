//! Reads the live system state into a [`Snapshot`].

use crate::{ActiveWindow, Display, Rect, Snapshot};
use windows::Win32::Foundation::{CloseHandle, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    QUERY_USER_NOTIFICATION_STATE, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowRect,
    GetWindowThreadProcessId, IsZoomed,
};
use windows::core::{BOOL, PWSTR};

const SHELL_CLASSES: [&str; 4] = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

/// Samples monitors, foreground window, shell notification state and power status.
/// `session_away` only reflects lock/screensaver (QUNS_NOT_PRESENT); the caller ORs in display-off.
pub fn probe() -> Snapshot {
    // SAFETY: SHQueryUserNotificationState has no preconditions.
    let quns = unsafe { SHQueryUserNotificationState() }.ok();
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: `power` is a valid, writable SYSTEM_POWER_STATUS.
    let have_power = unsafe { GetSystemPowerStatus(&mut power) }.is_ok();
    Snapshot {
        displays: displays(),
        active: active_window(),
        shell_says_fullscreen: says_fullscreen(quns),
        on_battery: have_power && power.ACLineStatus == 0,
        battery_saver: have_power && power.SystemStatusFlag == 1,
        session_away: quns == Some(QUNS_NOT_PRESENT),
    }
}

/// Whether the shell's notification state means a fullscreen app owns the screen. `QUNS_BUSY`
/// doesn't: Windows reports it with nothing fullscreen too (every window minimised), and a
/// borderless fullscreen window is known by its size instead.
fn says_fullscreen(state: Option<QUERY_USER_NOTIFICATION_STATE>) -> bool {
    matches!(state, Some(QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE))
}

fn to_rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

fn displays() -> Vec<Display> {
    unsafe extern "system" fn each(mon: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: `info` has cbSize set; `mon` comes from the enumeration.
        if unsafe { GetMonitorInfoW(mon, &mut info) }.as_bool() {
            // SAFETY: `out` is the &mut Vec<Display> passed below, alive for the whole enumeration.
            let list = unsafe { &mut *(out.0 as *mut Vec<Display>) };
            list.push(Display { id: mon.0 as isize, bounds: to_rect(info.rcMonitor) });
        }
        true.into()
    }
    let mut list: Vec<Display> = Vec::new();
    // SAFETY: the callback only touches `list` through the LPARAM, and only during this call.
    let _ = unsafe {
        EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut list as *mut _ as isize))
    };
    list
}

fn active_window() -> Option<ActiveWindow> {
    // SAFETY: plain query calls with no preconditions.
    let (hwnd, shell, desktop) =
        unsafe { (GetForegroundWindow(), GetShellWindow(), GetDesktopWindow()) };
    if hwnd.is_invalid() {
        return None;
    }
    let mut buf = [0u16; 64];
    // SAFETY: `buf` is a valid writable buffer; GetClassNameW truncates to its length.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) }.max(0) as usize;
    let class = String::from_utf16_lossy(&buf[..n]);
    let is_shell = hwnd == shell || hwnd == desktop || SHELL_CLASSES.contains(&class.as_str());

    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let mut r = RECT::default();
    // SAFETY: `r` is a valid out pointer; failure leaves it zeroed.
    let _ = unsafe { GetWindowRect(hwnd, &mut r) };
    // SAFETY: plain query calls on a window handle; stale handles just return falsy values.
    let (maximized, mon) =
        unsafe { (IsZoomed(hwnd).as_bool(), MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) };
    Some(ActiveWindow {
        exe: exe_path(pid).unwrap_or_default(),
        bounds: to_rect(r),
        display: mon.0 as isize,
        maximized,
        // SAFETY: no preconditions.
        is_ours: pid == unsafe { GetCurrentProcessId() },
        is_shell,
    })
}

fn exe_path(pid: u32) -> Option<String> {
    // SAFETY: OpenProcess returns an owned handle or an error.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf`/`len` describe a valid writable buffer; `h` is open.
    let ok = unsafe {
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
    }
    .is_ok();
    // SAFETY: `h` was opened above and is closed exactly once.
    let _ = unsafe { CloseHandle(h) };
    ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::QUNS_BUSY;

    #[test]
    fn busy_alone_is_not_a_fullscreen_app() {
        // Windows also reports "busy" with every window minimised, and keeps saying so for a
        // while after: the wallpaper froze on an empty desktop.
        assert!(!says_fullscreen(Some(QUNS_BUSY)));
        assert!(says_fullscreen(Some(QUNS_RUNNING_D3D_FULL_SCREEN)));
        assert!(says_fullscreen(Some(QUNS_PRESENTATION_MODE)));
        assert!(!says_fullscreen(Some(QUNS_NOT_PRESENT)));
        assert!(!says_fullscreen(None));
    }
}
