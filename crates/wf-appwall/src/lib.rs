//! Application wallpapers: run a user-chosen `.exe` and show its main window
//! as the wallpaper.
//!
//! The program is started suspended, put into a job object that kills every
//! process in it when the job handle closes (so a crash of ours never leaves
//! orphans), then resumed. We wait for a visible top-level window owned by any
//! process in the job, strip its frame, and make it a child of the caller's
//! wallpaper window.
//!
//! Pausing suspends every thread of every job process. Trade-offs:
//! - Suspension stops all CPU/GPU work, unlike minimising, which many
//!   programs ignore (games keep rendering) and which would also uncover
//!   whatever lies behind the wallpaper.
//! - A suspended window still shows its last frame, which is what we want.
//! - Sending a message to a suspended window blocks the sender forever. After
//!   a cross-process `SetParent` the two threads share input state, so while
//!   paused we never touch the window: `resize` is stored and applied on
//!   resume, and `close` resumes before asking politely.
//! - Threads created while paused are not suspended (there is no atomic
//!   "freeze process" in the documented API). Only threads we suspended are
//!   resumed, so a program's own suspended threads stay suspended.

#[cfg(windows)]
mod app;
#[cfg(windows)]
pub use app::{AppSpec, AppWallpaper};

use std::fmt;
use std::time::Duration;

/// Everything that can go wrong starting or embedding an app wallpaper.
#[derive(Debug)]
pub enum Error {
    /// The spec was rejected before anything was started.
    BadSpec(&'static str),
    /// Every process in the job exited before a window appeared.
    Exited,
    /// No suitable window appeared within the timeout.
    NoWindow(Duration),
    #[cfg(windows)]
    Os(windows::core::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadSpec(why) => write!(f, "invalid app wallpaper: {why}"),
            Error::Exited => f.write_str("the program exited before showing a window"),
            Error::NoWindow(t) => write!(f, "the program showed no window within {t:?}"),
            #[cfg(windows)]
            Error::Os(e) => write!(f, "windows error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(windows)]
impl From<windows::core::Error> for Error {
    fn from(e: windows::core::Error) -> Self {
        Error::Os(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// CreateProcess refuses longer command lines (32767 chars including the NUL).
const MAX_COMMAND_LINE: usize = 32766;

/// Builds a Windows command line for `exe` and `args` that the standard
/// C runtime / `CommandLineToArgvW` parser splits back into exactly `args`.
///
/// The program path is always quoted (it cannot contain `"` on Windows).
/// An argument is quoted only if it is empty or has whitespace or `"`; inside
/// quotes, backslashes are doubled only when they precede a `"` or the
/// closing quote.
pub fn build_command_line(exe: &str, args: &[String]) -> Result<String> {
    if exe.is_empty() || exe.contains(['"', '\0']) {
        return Err(Error::BadSpec("program path is empty or contains '\"' or NUL"));
    }
    let mut out = format!("\"{exe}\"");
    for arg in args {
        if arg.contains('\0') {
            return Err(Error::BadSpec("argument contains NUL"));
        }
        out.push(' ');
        push_quoted(&mut out, arg);
    }
    if out.encode_utf16().count() > MAX_COMMAND_LINE {
        return Err(Error::BadSpec("command line too long"));
    }
    Ok(out)
}

fn push_quoted(out: &mut String, arg: &str) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        let n = if c == '"' { slashes * 2 + 1 } else { slashes };
        out.extend(std::iter::repeat_n('\\', n));
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        build_command_line(r"C:\Program Files\x\app.exe", &args).unwrap()
    }

    #[test]
    fn quoting_matches_expected_text() {
        let exe = r#""C:\Program Files\x\app.exe""#;
        let cases: &[(&str, &str)] = &[
            ("plain", "plain"),
            ("", r#""""#),
            ("two words", r#""two words""#),
            ("tab\there", "\"tab\there\""),
            (r#"say "hi""#, r#""say \"hi\"""#),
            (r"C:\dir\", r"C:\dir\"),
            (r"C:\my dir\", r#""C:\my dir\\""#),
            (r#"a\"b"#, r#""a\\\"b""#),
            (r"a\\b c", r#""a\\b c""#),
            (r#"\\""#, r#""\\\\\"""#),
        ];
        for (arg, want) in cases {
            assert_eq!(line(&[arg]), format!("{exe} {want}"), "arg {arg:?}");
        }
    }

    #[test]
    fn rejects_unsafe_input() {
        assert!(build_command_line("", &[]).is_err());
        assert!(build_command_line(r#"C:\a"b.exe"#, &[]).is_err());
        assert!(build_command_line(r"C:\a.exe", &["x\0y".into()]).is_err());
        assert!(build_command_line(r"C:\a.exe", &["x".repeat(40_000)]).is_err());
    }

    /// The real parser is the judge: every argument must come back unchanged.
    #[cfg(windows)]
    #[test]
    fn quoting_round_trips_through_commandlinetoargvw() {
        use windows::Win32::Foundation::{HLOCAL, LocalFree};
        use windows::Win32::UI::Shell::CommandLineToArgvW;
        use windows::core::HSTRING;

        let args: Vec<String> = [
            "",
            "plain",
            "two words",
            "tab\tand\nnewline",
            r#"say "hi""#,
            r#""""#,
            r"trailing\",
            r"trailing space\ ",
            r"C:\Program Files\dir\\",
            r#"mid\"quote"#,
            r"\\server\share\",
            r#"\\\"x\\\"#,
            "ünïcødé ✓",
            "--flag=a b",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let exe = r"C:\Program Files\x\app.exe";
        let cmd = build_command_line(exe, &args).unwrap();

        let mut n = 0;
        // SAFETY: valid NUL-terminated string; the result array is freed below.
        let argv = unsafe { CommandLineToArgvW(&HSTRING::from(cmd.as_str()), &mut n) };
        assert!(!argv.is_null());
        // SAFETY: CommandLineToArgvW returned `n` valid PWSTRs.
        let parsed: Vec<String> = (0..n as usize)
            .map(|i| unsafe { (*argv.add(i)).to_string().unwrap() })
            .collect();
        // SAFETY: the array was allocated by CommandLineToArgvW with LocalAlloc.
        unsafe { LocalFree(Some(HLOCAL(argv.cast()))) };

        assert_eq!(parsed[0], exe);
        assert_eq!(&parsed[1..], &args[..]);
    }
}
