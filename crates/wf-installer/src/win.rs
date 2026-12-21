//! Windows plumbing for the installer: known folders, shortcuts, the "Installed apps" entry,
//! closing a running copy of the app, and message boxes.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile};
use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SHCreateItemFromParsingName, SIGDN_FILESYSPATH, IShellItem};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegSetValueExW};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, MB_ICONERROR, MESSAGEBOX_STYLE, MessageBoxW, PostMessageW, WM_CLOSE,
};
use windows::core::{BOOL, GUID, HSTRING, Interface, PCWSTR, w};

pub const TITLE: PCWSTR = w!("wallpaper frame setup");

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The standard "Select folder" window, opened at `start`. `None` if the user cancels.
pub fn choose_folder(owner: Option<HWND>, start: &Path) -> Option<PathBuf> {
    // SAFETY: COM dialog on this thread; strings outlive the calls that read them.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        dlg.SetTitle(w!("Choose where to install wallpaper frame")).ok()?;
        let near = start.ancestors().find(|p| p.is_dir());
        if let Some(dir) = near
            && let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(dir.as_os_str()), None)
        {
            let _ = dlg.SetFolder(&item);
        }
        dlg.Show(owner).ok()?;
        let path = dlg.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        s.map(PathBuf::from)
    }
}

pub fn fail(text: &str) {
    show(text, MB_ICONERROR);
}

fn show(text: &str, icon: MESSAGEBOX_STYLE) {
    // SAFETY: plain modal message box.
    unsafe { MessageBoxW(None, &HSTRING::from(text), TITLE, icon) };
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the returned buffer is freed with CoTaskMemFree after copying.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// Start menu "Programs" folder of the current user.
pub fn start_menu() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs)
}

pub fn desktop() -> Option<PathBuf> {
    known_folder(&FOLDERID_Desktop)
}

/// Writes a `.lnk` at `link` that starts `target`, with its icon.
pub fn shortcut(link: &Path, target: &Path, description: &str) -> windows::core::Result<()> {
    // SAFETY: COM on this thread; every pointer passed is a live wide string.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let t = HSTRING::from(target.as_os_str());
        sl.SetPath(&t)?;
        if let Some(dir) = target.parent() {
            sl.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        }
        sl.SetDescription(&HSTRING::from(description))?;
        sl.SetIconLocation(&t, 0)?;
        sl.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
    }
}

/// The per-user "Installed apps" entry.
pub struct Entry<'a> {
    pub key: &'a str,
    pub version: &'a str,
    pub dir: &'a Path,
    pub uninstaller: &'a Path,
    pub size_bytes: u64,
}

const UNINSTALL_ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

pub fn register(e: &Entry) -> windows::core::Result<()> {
    let path = wide(&format!(r"{UNINSTALL_ROOT}\{}", e.key));
    let mut key = HKEY::default();
    // SAFETY: HKCU subkey we own; the handle is closed below.
    unsafe {
        RegCreateKeyExW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut key, None).ok()?;
    }
    let app = e.dir.join(crate::setup::APP_EXE);
    let quoted = format!("\"{}\"", e.uninstaller.display());
    let strings = [
        ("DisplayName", "wallpaper frame".to_string()),
        ("DisplayVersion", e.version.to_string()),
        ("Publisher", "Abhinand Meethele Valappil".to_string()),
        ("DisplayIcon", app.display().to_string()),
        ("InstallLocation", e.dir.display().to_string()),
        ("UninstallString", format!("{quoted} --uninstall")),
        ("QuietUninstallString", format!("{quoted} --uninstall --quiet")),
        ("URLInfoAbout", "https://github.com/abhinandmv/wallpaper-frame".to_string()),
    ];
    let dwords = [("EstimatedSize", (e.size_bytes / 1024) as u32), ("NoModify", 1), ("NoRepair", 1)];
    let mut result = Ok(());
    for (name, value) in &strings {
        let n = wide(name);
        let v = wide(value);
        // SAFETY: REG_SZ data is the wide string including its terminator.
        let bytes = unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), v.len() * 2) };
        result = result.and(unsafe { RegSetValueExW(key, PCWSTR(n.as_ptr()), None, REG_SZ, Some(bytes)) }.ok());
    }
    for (name, value) in dwords {
        let n = wide(name);
        // SAFETY: REG_DWORD data is 4 bytes.
        result = result.and(unsafe { RegSetValueExW(key, PCWSTR(n.as_ptr()), None, REG_DWORD, Some(&value.to_le_bytes())) }.ok());
    }
    // SAFETY: opened above.
    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

/// Where an earlier install put the app, from its "Installed apps" entry.
pub fn installed_at(key: &str) -> Option<PathBuf> {
    let path = wide(&format!(r"{UNINSTALL_ROOT}\{key}"));
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: reads one string value into a buffer of the size we pass.
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), w!("InstallLocation"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)).ok().ok()?;
    }
    let chars = (len as usize / 2).saturating_sub(1);
    let dir = PathBuf::from(String::from_utf16_lossy(&buf[..chars]));
    dir.join(crate::setup::APP_EXE).is_file().then_some(dir)
}

pub fn unregister(key: &str) {
    let path = wide(&format!(r"{UNINSTALL_ROOT}\{key}"));
    // SAFETY: deletes only our own subkey.
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()));
    }
}

/// Process ids of `exe_name` processes whose file sits inside `dir`.
fn running_in(dir: &Path, exe_name: &str) -> Vec<u32> {
    let mut found = Vec::new();
    // SAFETY: toolhelp snapshot walked with a correctly sized entry, closed at the end.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..len]);
            if name.eq_ignore_ascii_case(exe_name)
                && let Some(path) = image_path(e.th32ProcessID)
                && crate::setup::is_inside(&path, dir)
            {
                found.push(e.th32ProcessID);
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    found
}

fn image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: query-only handle, closed before returning.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

unsafe extern "system" fn post_close(hwnd: HWND, pids: LPARAM) -> BOOL {
    // SAFETY: `pids` is the Vec passed by `close_app` for the duration of EnumWindows.
    let pids = unsafe { &*(pids.0 as *const Vec<u32>) };
    let mut pid = 0;
    // SAFETY: plain window queries / posts.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pids.contains(&pid) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    BOOL(1)
}

/// Asks a copy of the app running from `dir` to quit, the way closing its windows does
/// (the first close may only shut the manager window). Ends it after a grace period.
/// Returns false if it is still running.
pub fn close_app(dir: &Path) -> bool {
    let exe = crate::setup::APP_EXE;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let pids = running_in(dir, exe);
        if pids.is_empty() {
            return true;
        }
        if Instant::now() > deadline {
            break;
        }
        // SAFETY: EnumWindows calls `post_close` synchronously while `pids` lives.
        unsafe {
            let _ = EnumWindows(Some(post_close), LPARAM(&pids as *const Vec<u32> as isize));
        }
        std::thread::sleep(Duration::from_millis(700));
    }
    for pid in running_in(dir, exe) {
        // SAFETY: terminate-only handle to a process of ours, closed right after.
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    running_in(dir, exe).is_empty()
}

/// Sends `path` (file or folder) to the Recycle Bin, so a deletion can be undone.
pub fn recycle(path: &Path) -> bool {
    use windows::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW};
    // the path list is double-NUL terminated
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    // SAFETY: `from` outlives the call; no UI is shown.
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}
