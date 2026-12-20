//! Small Windows helpers: monitors, dialogs, memory and priority, lock / display-off notices.

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass, SetProcessWorkingSetSize,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_WINDOW_HANDLE, GetCursorPos, IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONWARNING, MB_YESNO,
    MessageBoxW,
};
use windows::core::{BOOL, HSTRING, w};

/// One display: stable-ish id (`\\.\DISPLAY1`), virtual-screen rect and HMONITOR value.
#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: String,
    pub rect: RECT,
    pub handle: isize,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(mon: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: MONITORINFOEXW starts with MONITORINFO and cbSize says which one we passed;
        // `out` is the Vec owned by `monitors` for this synchronous enumeration.
        unsafe {
            if GetMonitorInfoW(mon, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
                let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
                (*(out.0 as *mut Vec<Monitor>)).push(Monitor {
                    id: String::from_utf16_lossy(&info.szDevice[..len]),
                    rect: info.monitorInfo.rcMonitor,
                    handle: mon.0 as isize,
                });
            }
        }
        BOOL(1)
    }
    let mut list = Vec::new();
    // SAFETY: synchronous enumeration writing into `list`.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut list as isize));
    }
    list
}

/// HMONITOR value of the monitor under the mouse.
pub fn monitor_under_cursor() -> isize {
    let mut pt = POINT::default();
    // SAFETY: read-only cursor and monitor queries.
    unsafe {
        let _ = GetCursorPos(&mut pt);
        MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST).0 as isize
    }
}

pub fn message(text: &str, warning: bool) {
    let icon = if warning { MB_ICONWARNING } else { MB_ICONINFORMATION };
    // SAFETY: modal message box with owned strings.
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("wallpaper frame"), icon);
    }
}

/// Yes/No question; true for Yes.
pub fn confirm(text: &str) -> bool {
    // SAFETY: modal message box with owned strings.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("wallpaper frame"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

pub fn choose_file() -> Option<String> {
    // SAFETY: standard Windows file-open dialog; the returned string is freed with CoTaskMemFree.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("Wallpapers"),
                pszSpec: w!(
                    "*.mp4;*.m4v;*.mov;*.wmv;*.mkv;*.avi;*.webm;*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp;*.tif;*.tiff;*.html;*.htm;project.json;*.exe"
                ),
            },
            COMDLG_FILTERSPEC { pszName: w!("Videos"), pszSpec: w!("*.mp4;*.m4v;*.mov;*.wmv;*.mkv;*.avi;*.webm") },
            COMDLG_FILTERSPEC {
                pszName: w!("Images and GIFs"),
                pszSpec: w!("*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp;*.tif;*.tiff"),
            },
            COMDLG_FILTERSPEC { pszName: w!("Web pages"), pszSpec: w!("*.html;*.htm;project.json") },
            COMDLG_FILTERSPEC { pszName: w!("Programs"), pszSpec: w!("*.exe") },
            COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") },
        ];
        dialog.SetFileTypes(&filters).ok()?;
        dialog.SetTitle(w!("Choose a wallpaper")).ok()?;
        dialog.Show(None).ok()?; // errors when the user cancels
        let raw = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as _));
        path
    }
}

/// Hands unused memory back to Windows (it pages back in on demand).
pub fn trim_memory() {
    // SAFETY: (-1, -1) asks Windows to trim our own process's working set.
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// A wallpaper should never compete with what the user is doing.
pub fn lower_priority() {
    // SAFETY: changes our own process's priority class.
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
}

/// Asks for WM_WTSSESSION_CHANGE (lock/unlock) and display on/off WM_POWERBROADCAST messages.
pub fn watch_session(hwnd: HWND) {
    // SAFETY: registrations for our own window; they end when the window is destroyed / process exits.
    unsafe {
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        let _ = RegisterPowerSettingNotification(HANDLE(hwnd.0), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
    }
}

/// From a PBT_POWERSETTINGCHANGE lparam: `Some(true)` when the display turned off.
///
/// # Safety
/// `lparam` must be the POWERBROADCAST_SETTING pointer of a WM_POWERBROADCAST message.
pub unsafe fn display_off(lparam: LPARAM) -> Option<bool> {
    // SAFETY: guaranteed by the caller.
    let setting = unsafe { &*(lparam.0 as *const POWERBROADCAST_SETTING) };
    // 0 = off, 1 = on, 2 = dimmed.
    (setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && setting.DataLength >= 1).then(|| setting.Data[0] == 0)
}
