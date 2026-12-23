//! Small Windows helpers: monitors, dialogs, memory and priority, lock / display-off notices,
//! Recycle Bin and Explorer.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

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
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FOS_ALLOWMULTISELECT,
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SHFILEOPSTRUCTW, SHFileOperationW,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_WINDOW_HANDLE, GetCursorPos, IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONWARNING, MB_YESNO,
    MONITORINFOF_PRIMARY, MessageBoxW,
};
use windows::core::{BOOL, HSTRING, PCWSTR, w};

/// One display: stable-ish id (`\\.\DISPLAY1`), virtual-screen rects and HMONITOR value.
#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: String,
    pub rect: RECT,
    pub handle: isize,
    /// `rect` without the taskbar.
    pub work: RECT,
    pub primary: bool,
    pub dpi: u32,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(mon: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: MONITORINFOEXW starts with MONITORINFO and cbSize says which one we passed;
        // `out` is the Vec owned by `monitors` for this synchronous enumeration.
        unsafe {
            if GetMonitorInfoW(mon, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
                let (mut dpi, mut dpi_y) = (96, 96);
                let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
                let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
                (*(out.0 as *mut Vec<Monitor>)).push(Monitor {
                    id: String::from_utf16_lossy(&info.szDevice[..len]),
                    rect: info.monitorInfo.rcMonitor,
                    handle: mon.0 as isize,
                    work: info.monitorInfo.rcWork,
                    primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                    dpi,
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

/// Videos, pictures, GIFs, web pages or archives to copy into the wallpaper folder (the
/// types `library::ADDABLE` accepts). Empty when cancelled. `owner` stays behind the dialog.
pub fn choose_wallpapers(owner: Option<HWND>, multi: bool) -> Vec<String> {
    let filters = [
        (
            w!("Wallpapers"),
            w!("*.mp4;*.m4v;*.mov;*.wmv;*.mkv;*.avi;*.webm;*.png;*.jpg;*.jpeg;*.jfif;*.bmp;*.gif;*.webp;*.tif;*.tiff;*.html;*.htm;*.zip;*.7z"),
        ),
        (w!("Videos"), w!("*.mp4;*.m4v;*.mov;*.wmv;*.mkv;*.avi;*.webm")),
        (w!("Images and GIFs"), w!("*.png;*.jpg;*.jpeg;*.jfif;*.bmp;*.gif;*.webp;*.tif;*.tiff")),
        (w!("Web pages"), w!("*.html;*.htm")),
        (w!("Archives"), w!("*.zip;*.7z")),
    ];
    let specs: Vec<COMDLG_FILTERSPEC> = filters.iter().map(|&(name, spec)| COMDLG_FILTERSPEC { pszName: name, pszSpec: spec }).collect();
    let title = if multi { w!("Add wallpapers") } else { w!("Choose a wallpaper") };
    // SAFETY: standard Windows file-open dialog; each returned string is freed with CoTaskMemFree.
    unsafe {
        let pick = || -> windows::core::Result<Vec<String>> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetFileTypes(&specs)?;
            dialog.SetTitle(title)?;
            let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST;
            if multi {
                options |= FOS_ALLOWMULTISELECT;
            }
            dialog.SetOptions(options)?;
            dialog.Show(owner)?; // errors when the user cancels
            let results = dialog.GetResults()?;
            let mut out = Vec::new();
            for i in 0..results.GetCount()? {
                let raw = results.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
                out.extend(raw.to_string().ok());
                CoTaskMemFree(Some(raw.0 as _));
            }
            Ok(out)
        };
        pick().unwrap_or_default()
    }
}

/// Opens a folder in Explorer, or a URL (`https:`, `steam:`) in its app.
pub fn open(target: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    // SAFETY: owned null-terminated strings that outlive the call.
    let code = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    // ShellExecute reports success as a value above 32.
    if code.0 as isize > 32 { Ok(()) } else { Err(format!("Windows couldn't open {target}.")) }
}

/// Moves a file or folder to the Recycle Bin (never a permanent delete without asking:
/// where there is no Recycle Bin, Windows warns first).
pub fn recycle(path: &Path) -> Result<(), String> {
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING).0 as u16,
        ..Default::default()
    };
    // SAFETY: `from` is double-NUL terminated and outlives the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 {
        return Err(format!("Windows couldn't move it to the Recycle Bin (error {code:#x})."));
    }
    if op.fAnyOperationsAborted.as_bool() {
        return Err("Deleting was cancelled.".into());
    }
    Ok(())
}

/// Opens Explorer with `path` selected.
pub fn reveal(path: &Path) {
    use std::os::windows::process::CommandExt;
    // Library paths can't contain quotes, so quoting is enough here.
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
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
