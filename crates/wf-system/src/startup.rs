//! Start with Windows, per user and without admin rights.
//!
//! Preferred: a least-privilege Task Scheduler logon task (starts sooner after
//! sign-in). Fallback: a value under the user's `Run` registry key.

use std::io;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegGetValueW, RegSetValueExW,
};
use windows::core::{HSTRING, PCWSTR};

/// `HKCU`-relative path of the per-user Run key.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Value name we own under the Run key.
pub const RUN_VALUE: &str = "WallpaperFrame";
/// Task Scheduler name of our logon task.
pub const TASK_NAME: &str = "WallpaperFrame Logon";
/// Argument that makes the app start hidden in the tray.
pub const TRAY_ARG: &str = "--tray";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How start-with-Windows is currently set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupMethod {
    /// Scheduled logon task.
    LogonTask,
    /// `HKCU\...\Run` value.
    RunKey,
}

/// Command line stored in the Run key: quoted exe path plus `--tray`.
pub fn run_command(exe: &Path) -> String {
    format!("\"{}\" {TRAY_ARG}", exe.display())
}

/// Escapes text for an XML element or attribute.
pub fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Task Scheduler XML for a least-privilege logon task for `user_id` running `exe --tray`.
pub fn logon_task_xml(exe: &Path, user_id: &str) -> String {
    let exe = xml_escape(&exe.display().to_string());
    let user = xml_escape(user_id);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Starts Wallpaper Frame in the tray when you sign in.</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="User">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="User">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{TRAY_ARG}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// Current user as `DOMAIN\name` (or just `name`).
fn current_user_id() -> io::Result<String> {
    let name = std::env::var("USERNAME").map_err(io::Error::other)?;
    Ok(match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() => format!(r"{domain}\{name}"),
        _ => name,
    })
}

/// Turns start-with-Windows on: logon task if possible, else the Run key.
pub fn enable(exe: &Path) -> io::Result<StartupMethod> {
    if install_logon_task(exe).is_ok() {
        // Don't start twice.
        remove_run_value(RUN_KEY)?;
        return Ok(StartupMethod::LogonTask);
    }
    write_run_value(RUN_KEY, &run_command(exe))?;
    Ok(StartupMethod::RunKey)
}

/// Turns start-with-Windows off (both mechanisms).
pub fn disable() -> io::Result<()> {
    if logon_task_exists() {
        remove_logon_task()?;
    }
    remove_run_value(RUN_KEY)
}

/// Read-only: which mechanism is active, if any.
pub fn status() -> io::Result<Option<StartupMethod>> {
    if logon_task_exists() {
        return Ok(Some(StartupMethod::LogonTask));
    }
    Ok(read_run_value(RUN_KEY)?.map(|_| StartupMethod::RunKey))
}

fn schtasks(args: &[&str]) -> io::Result<bool> {
    Ok(Command::new("schtasks.exe")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()?
        .success())
}

/// Creates (or replaces) our logon task via `schtasks /XML`.
pub fn install_logon_task(exe: &Path) -> io::Result<()> {
    let xml = logon_task_xml(exe, &current_user_id()?);
    // schtasks wants the file in the declared UTF-16 encoding.
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    let file =
        std::env::temp_dir().join(format!("wallpaper-frame-task-{}.xml", std::process::id()));
    std::fs::write(&file, bytes)?;
    let ok = schtasks(&[
        "/Create",
        "/TN",
        TASK_NAME,
        "/XML",
        &file.to_string_lossy(),
        "/F",
    ]);
    let _ = std::fs::remove_file(&file);
    if ok? {
        Ok(())
    } else {
        Err(io::Error::other("schtasks /Create failed"))
    }
}

/// Deletes our logon task.
pub fn remove_logon_task() -> io::Result<()> {
    if schtasks(&["/Delete", "/TN", TASK_NAME, "/F"])? {
        Ok(())
    } else {
        Err(io::Error::other("schtasks /Delete failed"))
    }
}

/// Read-only: whether our logon task exists.
pub fn logon_task_exists() -> bool {
    schtasks(&["/Query", "/TN", TASK_NAME]).unwrap_or(false)
}

fn win32(err: WIN32_ERROR) -> io::Result<()> {
    if err.is_ok() {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(err.0 as i32))
    }
}

/// Reads our value under `HKCU\<key_path>`; `None` if absent.
pub fn read_run_value(key_path: &str) -> io::Result<Option<String>> {
    let key = HSTRING::from(key_path);
    let name = HSTRING::from(RUN_VALUE);
    let mut size = 0u32;
    // SAFETY: valid strings; size-only query with no data buffer.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    win32(err)?;
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    // SAFETY: `buf` holds `size` bytes, matching the length we pass.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    win32(err)?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(Some(String::from_utf16_lossy(&buf[..len])))
}

/// Writes our value under `HKCU\<key_path>`, creating the key if needed.
pub fn write_run_value(key_path: &str, command: &str) -> io::Result<()> {
    let mut key = HKEY::default();
    // SAFETY: valid string params and out-pointer.
    win32(unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key_path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    })?;
    let data: Vec<u8> = command
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    // SAFETY: `key` is open with KEY_SET_VALUE; data is a NUL-terminated UTF-16 string.
    let result =
        win32(unsafe { RegSetValueExW(key, &HSTRING::from(RUN_VALUE), None, REG_SZ, Some(&data)) });
    // SAFETY: `key` was opened above and is closed once.
    let _ = unsafe { RegCloseKey(key) };
    result
}

/// Removes our value under `HKCU\<key_path>`; absent is fine.
pub fn remove_run_value(key_path: &str) -> io::Result<()> {
    // SAFETY: valid string params.
    let err = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key_path),
            &HSTRING::from(RUN_VALUE),
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    win32(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::RegDeleteTreeW;

    #[test]
    fn run_command_quotes_path_and_starts_in_tray() {
        let cmd = run_command(Path::new(
            r"C:\Program Files\Wallpaper Frame\wallpaper-frame.exe",
        ));
        assert_eq!(
            cmd,
            r#""C:\Program Files\Wallpaper Frame\wallpaper-frame.exe" --tray"#
        );
    }

    #[test]
    fn task_xml_escapes_and_runs_least_privileged() {
        let xml = logon_task_xml(Path::new(r"D:\Tom & Jerry's <apps>\wf.exe"), r#"PC\a"b&c"#);
        assert!(xml.contains(r"<Command>D:\Tom &amp; Jerry&apos;s &lt;apps&gt;\wf.exe</Command>"));
        assert_eq!(
            xml.matches(r"<UserId>PC\a&quot;b&amp;c</UserId>").count(),
            2
        );
        assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(xml.contains("<LogonTrigger>"));
        assert!(xml.contains("<Arguments>--tray</Arguments>"));
        assert!(!xml.contains("Jerry's"), "raw apostrophe leaked");
        assert!(!xml.contains("HighestAvailable"));
    }

    #[test]
    fn xml_escape_leaves_plain_text_alone() {
        assert_eq!(xml_escape(r"C:\apps\wf.exe"), r"C:\apps\wf.exe");
        assert_eq!(xml_escape("<&>\"'"), "&lt;&amp;&gt;&quot;&apos;");
    }

    #[test]
    fn status_query_is_read_only_and_succeeds() {
        let before = read_run_value(RUN_KEY).expect("read Run key");
        status().expect("status");
        assert_eq!(read_run_value(RUN_KEY).expect("read Run key"), before);
    }

    struct ThrowawayKey(String);
    impl Drop for ThrowawayKey {
        fn drop(&mut self) {
            // SAFETY: valid string; deletes only our test key.
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(self.0.as_str())) };
        }
    }

    #[test]
    fn run_value_roundtrip_on_throwaway_key() {
        let key = ThrowawayKey(format!(
            r"Software\WallpaperFrameTest-{}",
            crate::test_suffix()
        ));
        assert_eq!(read_run_value(&key.0).unwrap(), None);
        remove_run_value(&key.0).expect("removing an absent value is fine");

        let cmd = run_command(Path::new(r"C:\x\wf.exe"));
        write_run_value(&key.0, &cmd).unwrap();
        assert_eq!(
            read_run_value(&key.0).unwrap().as_deref(),
            Some(cmd.as_str())
        );

        remove_run_value(&key.0).unwrap();
        assert_eq!(read_run_value(&key.0).unwrap(), None);
    }
}
