//! Start with Windows for the signed-in user, no elevation needed.
//!
//! The app is launched at sign-in by a Task Scheduler task registered through
//! the Task Scheduler COM API. When the scheduler can't be used (service off,
//! policy, …) we fall back to a value under the user's `Run` registry key.
//! Only one of the two is left in place so the app isn't launched twice.

use std::io;
use std::path::Path;

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, RPC_E_CHANGED_MODE, VARIANT_FALSE,
    WIN32_ERROR,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegGetValueW, RegSetValueExW,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ILogonTrigger, ITaskFolder, ITaskService, TASK_ACTION_EXEC, TASK_CREATE_OR_UPDATE,
    TASK_INSTANCES_PARALLEL, TASK_LOGON_INTERACTIVE_TOKEN, TASK_RUNLEVEL_LUA, TASK_TRIGGER_LOGON,
    TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, HSTRING, Interface, PCWSTR};

/// Argument that makes the app start hidden in the tray.
pub const TRAY_ARG: &str = "--tray";

/// How start-with-Windows is currently set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupMethod {
    /// Task Scheduler task with a sign-in trigger.
    LogonTask,
    /// Value under the user's `Run` registry key.
    RunKey,
}

/// Where the autostart entries live. Tests point this at throwaway names.
#[derive(Debug, Clone, Copy)]
pub struct Places<'a> {
    /// `HKCU`-relative registry key that holds the fallback value.
    pub run_key: &'a str,
    /// Value name under `run_key`.
    pub run_value: &'a str,
    /// Task Scheduler folder (must exist), e.g. `\`.
    pub task_folder: &'a str,
    /// Task name inside `task_folder`.
    pub task_name: &'a str,
}

/// The real locations used by the app.
pub const APP_PLACES: Places<'static> = Places {
    run_key: r"Software\Microsoft\Windows\CurrentVersion\Run",
    run_value: "WallpaperFrame",
    task_folder: r"\",
    // Same name earlier builds used, so existing tasks are still found and removed.
    task_name: "WallpaperFrame Logon",
};

/// Command line for the `Run` value: the exe path in quotes, then `--tray`.
pub fn run_command(exe: &Path) -> String {
    format!("\"{}\" {TRAY_ARG}", exe.display())
}

/// Turns start-with-Windows on. Returns the mechanism that was set up.
pub fn enable(exe: &Path) -> io::Result<StartupMethod> {
    enable_in(&APP_PLACES, exe)
}

/// Turns start-with-Windows off, whichever mechanism was used.
pub fn disable() -> io::Result<()> {
    disable_in(&APP_PLACES)
}

/// Read-only: which mechanism is active, if any.
pub fn status() -> io::Result<Option<StartupMethod>> {
    status_in(&APP_PLACES)
}

/// [`enable`] against explicit locations.
pub fn enable_in(places: &Places, exe: &Path) -> io::Result<StartupMethod> {
    match Scheduler::open().and_then(|s| s.register(places, exe)) {
        Ok(()) => {
            delete_value(places.run_key, places.run_value)?;
            Ok(StartupMethod::LogonTask)
        }
        Err(_) => {
            set_value(places.run_key, places.run_value, &run_command(exe))?;
            Ok(StartupMethod::RunKey)
        }
    }
}

/// [`disable`] against explicit locations.
pub fn disable_in(places: &Places) -> io::Result<()> {
    delete_value(places.run_key, places.run_value)?;
    match Scheduler::open() {
        Ok(s) => s.unregister(places),
        // No scheduler means no task of ours can be there.
        Err(_) => Ok(()),
    }
}

/// [`status`] against explicit locations.
pub fn status_in(places: &Places) -> io::Result<Option<StartupMethod>> {
    let has_task = Scheduler::open()
        .and_then(|s| s.has_task(places))
        .unwrap_or(false);
    if has_task {
        return Ok(Some(StartupMethod::LogonTask));
    }
    Ok(get_value(places.run_key, places.run_value)?.map(|_| StartupMethod::RunKey))
}

// ---- Task Scheduler (COM) ----

/// Whether a scheduler error just means "no such task / folder".
fn is_missing(e: &windows::core::Error) -> bool {
    [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND]
        .contains(&WIN32_ERROR::from_error(e).unwrap_or_default())
}

/// A connected `ITaskService`, keeping COM initialised on this thread while alive.
struct Scheduler {
    service: ITaskService,
    _com: ComScope,
}

struct ComScope(bool);

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx in `Scheduler::open`.
            unsafe { CoUninitialize() };
        }
    }
}

impl Scheduler {
    fn open() -> io::Result<Self> {
        // SAFETY: plain COM initialisation for this thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // Already initialised in another apartment (e.g. a UI thread) is fine to use as-is.
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(windows::core::Error::from(hr).into());
        }
        let com = ComScope(hr.is_ok());
        // SAFETY: COM is initialised; the class id and interface come from the SDK metadata.
        let service: ITaskService =
            unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }?;
        let local = VARIANT::default();
        // SAFETY: empty VARIANTs mean "this machine, current user".
        unsafe { service.Connect(&local, &local, &local, &local) }?;
        Ok(Self { service, _com: com })
    }

    fn folder(&self, places: &Places) -> windows::core::Result<ITaskFolder> {
        // SAFETY: connected service; BSTR is valid for the call.
        unsafe { self.service.GetFolder(&BSTR::from(places.task_folder)) }
    }

    /// `DOMAIN\user` of the account the service is connected as (the caller).
    fn account(&self) -> io::Result<String> {
        // SAFETY: connected service; both getters return owned BSTRs.
        let (domain, user) = unsafe {
            (
                self.service.ConnectedDomain()?,
                self.service.ConnectedUser()?,
            )
        };
        Ok(if domain.is_empty() {
            user.to_string()
        } else {
            format!(r"{domain}\{user}")
        })
    }

    fn register(&self, places: &Places, exe: &Path) -> io::Result<()> {
        let account = BSTR::from(self.account()?);
        let off = VARIANT_FALSE;
        // SAFETY: every call below is on live interfaces obtained from the connected
        // service, with BSTR arguments that outlive the call.
        unsafe {
            let task = self.service.NewTask(0)?;
            task.RegistrationInfo()?
                .SetDescription(&BSTR::from("Opens Wallpaper Frame in the tray at sign-in."))?;

            let principal = task.Principal()?;
            principal.SetUserId(&account)?;
            principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
            principal.SetRunLevel(TASK_RUNLEVEL_LUA)?;

            let settings = task.Settings()?;
            // Long-running tray app: no time limit, keep going on battery.
            settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
            settings.SetDisallowStartIfOnBatteries(off)?;
            settings.SetStopIfGoingOnBatteries(off)?;
            // The app's own single-instance guard handles duplicates.
            settings.SetMultipleInstances(TASK_INSTANCES_PARALLEL)?;
            // 4..=6 map to normal process priority; the default 7 is below normal.
            settings.SetPriority(4)?;

            let trigger: ILogonTrigger = task.Triggers()?.Create(TASK_TRIGGER_LOGON)?.cast()?;
            trigger.SetUserId(&account)?;

            let action: IExecAction = task.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
            action.SetPath(&BSTR::from(exe.as_os_str().to_string_lossy().as_ref()))?;
            action.SetArguments(&BSTR::from(TRAY_ARG))?;
            if let Some(dir) = exe.parent() {
                action
                    .SetWorkingDirectory(&BSTR::from(dir.as_os_str().to_string_lossy().as_ref()))?;
            }

            let none = VARIANT::default();
            self.folder(places)?.RegisterTaskDefinition(
                &BSTR::from(places.task_name),
                &task,
                TASK_CREATE_OR_UPDATE.0,
                &none,
                &none,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &none,
            )?;
        }
        Ok(())
    }

    fn has_task(&self, places: &Places) -> io::Result<bool> {
        // SAFETY: live folder interface; BSTR valid for the call.
        match self
            .folder(places)
            .and_then(|f| unsafe { f.GetTask(&BSTR::from(places.task_name)) })
        {
            Ok(_) => Ok(true),
            Err(e) if is_missing(&e) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    fn unregister(&self, places: &Places) -> io::Result<()> {
        // SAFETY: live folder interface; BSTR valid for the call.
        match self
            .folder(places)
            .and_then(|f| unsafe { f.DeleteTask(&BSTR::from(places.task_name), 0) })
        {
            Err(e) if !is_missing(&e) => Err(e.into()),
            _ => Ok(()),
        }
    }
}

// ---- HKCU registry values ----

fn check(status: WIN32_ERROR) -> io::Result<()> {
    status.ok().map_err(io::Error::from)
}

/// Reads string value `name` under `HKCU\<key>`; `None` if key or value is absent.
fn get_value(key: &str, name: &str) -> io::Result<Option<String>> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let read = |buf: Option<&mut [u16]>, bytes: &mut u32| {
        let data = buf.map(|b| b.as_mut_ptr().cast());
        // SAFETY: `data`, when given, points at a buffer of at least `*bytes` bytes.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                RRF_RT_REG_SZ,
                None,
                data,
                Some(bytes),
            )
        }
    };
    let mut bytes = 0u32;
    loop {
        let status = read(None, &mut bytes);
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status)?;
        let mut buf = vec![0u16; bytes as usize / 2 + 1];
        let mut got = (buf.len() * 2) as u32;
        let status = read(Some(&mut buf), &mut got);
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        // The value can grow between the two reads; size it again.
        if status == ERROR_MORE_DATA {
            continue;
        }
        check(status)?;
        buf.truncate(got as usize / 2);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        return Ok(Some(String::from_utf16_lossy(&buf)));
    }
}

/// Stores `text` as string value `name` under `HKCU\<key>`, creating the key if needed.
fn set_value(key: &str, name: &str, text: &str) -> io::Result<()> {
    let mut handle = HKEY::default();
    // SAFETY: valid strings and out-pointer.
    check(unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut handle,
            None,
        )
    })?;
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    // SAFETY: `handle` is open for writing; data is NUL-terminated UTF-16.
    let written =
        check(unsafe { RegSetValueExW(handle, &HSTRING::from(name), None, REG_SZ, Some(&bytes)) });
    // SAFETY: closes the handle opened above exactly once.
    let _ = unsafe { RegCloseKey(handle) };
    written
}

/// Deletes value `name` under `HKCU\<key>`; a missing key or value counts as done.
fn delete_value(key: &str, name: &str) -> io::Result<()> {
    // SAFETY: valid strings.
    match unsafe {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name))
    } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        other => check(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::RegDeleteTreeW;
    use windows::Win32::System::TaskScheduler::TASK_RUNLEVEL_TYPE;

    /// Throwaway locations; dropping removes the scratch key and task.
    struct Sandbox {
        key: String,
        task: String,
    }

    impl Sandbox {
        fn new() -> Self {
            let tag = crate::test_suffix();
            Self {
                key: format!(r"Software\WallpaperFrame-autostart-check-{tag}"),
                task: format!("wf-autostart-check-{tag}"),
            }
        }

        fn places(&self) -> Places<'_> {
            Places {
                run_key: &self.key,
                run_value: "probe",
                task_folder: r"\",
                task_name: &self.task,
            }
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            if let Ok(s) = Scheduler::open() {
                let _ = s.unregister(&self.places());
            }
            // SAFETY: deletes only this sandbox's own key.
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(self.key.as_str())) };
        }
    }

    /// Never-existing exe so a leaked task could not launch anything.
    fn fake_exe() -> &'static Path {
        Path::new(r"C:\does-not-exist\wf sample\wallpaper-frame.exe")
    }

    #[test]
    fn tray_command_wraps_spaced_path_in_quotes() {
        assert_eq!(
            run_command(fake_exe()),
            r#""C:\does-not-exist\wf sample\wallpaper-frame.exe" --tray"#
        );
    }

    #[test]
    fn registry_value_write_read_delete() {
        let sb = Sandbox::new();
        let p = sb.places();
        assert_eq!(get_value(p.run_key, p.run_value).unwrap(), None);
        delete_value(p.run_key, p.run_value).expect("deleting a missing value is a no-op");

        let text = "\"C:\\ünïcode path\\wf.exe\" --tray";
        set_value(p.run_key, p.run_value, text).unwrap();
        assert_eq!(
            get_value(p.run_key, p.run_value).unwrap().as_deref(),
            Some(text)
        );

        delete_value(p.run_key, p.run_value).unwrap();
        assert_eq!(get_value(p.run_key, p.run_value).unwrap(), None);
    }

    #[test]
    fn scheduled_task_round_trip_and_settings() {
        let sb = Sandbox::new();
        let p = sb.places();
        let s = Scheduler::open().expect("task scheduler reachable");
        assert!(!s.has_task(&p).unwrap());
        s.register(&p, fake_exe()).expect("register");
        assert!(s.has_task(&p).unwrap());

        // Read the stored definition back.
        unsafe {
            let def = s
                .folder(&p)
                .unwrap()
                .GetTask(&BSTR::from(p.task_name))
                .unwrap()
                .Definition()
                .unwrap();
            let mut level = TASK_RUNLEVEL_TYPE::default();
            def.Principal().unwrap().RunLevel(&mut level).unwrap();
            assert_eq!(level, TASK_RUNLEVEL_LUA);
            let mut limit = BSTR::new();
            def.Settings()
                .unwrap()
                .ExecutionTimeLimit(&mut limit)
                .unwrap();
            assert_eq!(limit, "PT0S");
            let action: IExecAction = def.Actions().unwrap().get_Item(1).unwrap().cast().unwrap();
            let mut path = BSTR::new();
            let mut args = BSTR::new();
            action.Path(&mut path).unwrap();
            action.Arguments(&mut args).unwrap();
            assert_eq!(path, fake_exe().to_string_lossy().as_ref());
            assert_eq!(args, TRAY_ARG);
        }

        s.unregister(&p).unwrap();
        assert!(!s.has_task(&p).unwrap());
        s.unregister(&p)
            .expect("removing a missing task is a no-op");
    }

    #[test]
    fn enabling_prefers_the_task_and_clears_the_registry_value() {
        let sb = Sandbox::new();
        let p = sb.places();
        set_value(p.run_key, p.run_value, "stale").unwrap();

        assert_eq!(enable_in(&p, fake_exe()).unwrap(), StartupMethod::LogonTask);
        assert_eq!(get_value(p.run_key, p.run_value).unwrap(), None);
        assert_eq!(status_in(&p).unwrap(), Some(StartupMethod::LogonTask));

        disable_in(&p).unwrap();
        assert_eq!(status_in(&p).unwrap(), None);
    }

    #[test]
    fn missing_task_folder_falls_back_to_registry() {
        let sb = Sandbox::new();
        let folder = format!(r"\wf-no-such-folder-{}", crate::test_suffix());
        let p = Places {
            task_folder: &folder,
            ..sb.places()
        };

        assert_eq!(enable_in(&p, fake_exe()).unwrap(), StartupMethod::RunKey);
        assert_eq!(
            get_value(p.run_key, p.run_value).unwrap(),
            Some(run_command(fake_exe()))
        );
        assert_eq!(status_in(&p).unwrap(), Some(StartupMethod::RunKey));

        disable_in(&p).unwrap();
        assert_eq!(status_in(&p).unwrap(), None);
    }

    #[test]
    fn app_status_check_changes_nothing() {
        let p = APP_PLACES;
        let before = get_value(p.run_key, p.run_value).unwrap();
        status().unwrap();
        assert_eq!(get_value(p.run_key, p.run_value).unwrap(), before);
    }
}
