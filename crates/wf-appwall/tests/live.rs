//! Launches the probe helper for real. Every probe runs inside the job, so a
//! failing assertion still kills it when the AppWallpaper is dropped.
#![cfg(windows)]

use std::time::{Duration, Instant};

use wf_appwall::{AppSpec, AppWallpaper, Error};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, RECT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsChild, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WINDOW_EX_STYLE,
    WM_NULL, WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW,
};
use windows::core::{Owned, w};

const PROBE: &str = env!("CARGO_BIN_EXE_wf-appwall-probe");

struct Parent(HWND);

impl Parent {
    /// A hidden top-level window standing in for the wallpaper window.
    fn new() -> Self {
        // SAFETY: built-in STATIC class, not shown, destroyed in Drop.
        let h = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("wf-appwall test parent"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                800,
                600,
                None,
                None,
                None,
                None,
            )
        };
        Parent(h.expect("parent window"))
    }
}

impl Drop for Parent {
    fn drop(&mut self) {
        // SAFETY: our own window on this thread.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn rect(left: i32, top: i32, w: i32, h: i32) -> RECT {
    RECT { left, top, right: left + w, bottom: top + h }
}

fn size_of_window(h: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    // SAFETY: plain query.
    unsafe { GetWindowRect(h, &mut r) }.unwrap();
    (r.right - r.left, r.bottom - r.top)
}

/// True if the window's thread answers a message within 300 ms.
fn responds(h: HWND) -> bool {
    // SAFETY: WM_NULL is harmless; the timeout keeps us from blocking.
    unsafe { SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 300, None) }.0
        != 0
}

fn open_all(pids: &[u32]) -> Vec<Owned<HANDLE>> {
    pids.iter()
        // SAFETY: SYNCHRONIZE-only handles, closed by Owned.
        .map(|&p| unsafe { Owned::new(OpenProcess(PROCESS_SYNCHRONIZE, false, p).unwrap()) })
        .collect()
}

fn all_exited(handles: &[Owned<HANDLE>]) -> bool {
    // SAFETY: valid process handles.
    handles.iter().all(|h| unsafe { WaitForSingleObject(**h, 5000) } == WAIT_OBJECT_0)
}

fn spec(args: &[&str]) -> AppSpec {
    let mut s = AppSpec::new(PROBE);
    s.args = args.iter().map(|a| a.to_string()).collect();
    s.window_timeout = Duration::from_secs(10);
    s
}

#[test]
fn embeds_resizes_pauses_and_kills_whole_job_on_drop() {
    let parent = Parent::new();
    let app = AppWallpaper::launch(&spec(&["--via-child"]), parent.0, rect(10, 20, 300, 200));
    let mut app = app.expect("launch");
    let win = app.window();

    // The window belongs to the grandchild, which the job still contains.
    let pids = app.pid_list();
    assert_eq!(pids.len(), 2, "probe and its child: {pids:?}");
    let mut owner = 0;
    // SAFETY: plain query.
    unsafe { GetWindowThreadProcessId(win, Some(&mut owner)) };
    assert!(pids.contains(&owner));

    // SAFETY: plain queries.
    let (style, ex) = unsafe {
        (GetWindowLongPtrW(win, GWL_STYLE) as u32, GetWindowLongPtrW(win, GWL_EXSTYLE) as u32)
    };
    assert!(unsafe { IsChild(parent.0, win) }.as_bool());
    assert_ne!(style & WS_CHILD.0, 0);
    assert_eq!(style & WS_CAPTION.0, 0);
    assert_ne!(ex & WS_EX_TOOLWINDOW.0, 0);
    assert_eq!(ex & WS_EX_APPWINDOW.0, 0);
    assert_eq!(size_of_window(win), (300, 200));

    app.resize(rect(0, 0, 640, 360)).unwrap();
    assert_eq!(size_of_window(win), (640, 360));

    assert!(responds(win));
    app.set_paused(true).unwrap();
    assert!(app.is_paused());
    assert!(!responds(win), "suspended window must not answer");
    app.resize(rect(0, 0, 400, 300)).unwrap(); // deferred while paused
    app.set_paused(false).unwrap();
    assert!(responds(win));
    assert_eq!(size_of_window(win), (400, 300));

    let handles = open_all(&pids);
    drop(app);
    assert!(all_exited(&handles), "every job process must be gone");
}

#[test]
fn close_lets_a_well_behaved_program_exit_by_itself() {
    let parent = Parent::new();
    let app = AppWallpaper::launch(&spec(&[]), parent.0, rect(0, 0, 200, 100)).expect("launch");
    let handles = open_all(&app.pid_list());
    let started = Instant::now();
    assert!(app.close(), "probe should exit on WM_CLOSE");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(all_exited(&handles));
}

#[test]
fn close_while_paused_still_shuts_down() {
    let parent = Parent::new();
    let mut app = AppWallpaper::launch(&spec(&[]), parent.0, rect(0, 0, 200, 100)).unwrap();
    let handles = open_all(&app.pid_list());
    app.set_paused(true).unwrap();
    assert!(app.close());
    assert!(all_exited(&handles));
}

#[test]
fn program_without_window_times_out_and_is_killed() {
    let parent = Parent::new();
    let mut s = spec(&["--no-window"]);
    s.window_timeout = Duration::from_millis(500);
    let err = AppWallpaper::launch(&s, parent.0, rect(0, 0, 10, 10)).err().unwrap();
    assert!(matches!(err, Error::NoWindow(_)), "{err}");
}

#[test]
fn rejects_relative_missing_or_bad_paths() {
    let parent = Parent::new();
    let r = rect(0, 0, 10, 10);
    for s in [
        AppSpec::new("wf-appwall-probe.exe"),
        AppSpec::new(r"C:\definitely\not\here.exe"),
        AppSpec { work_dir: Some(r"C:\definitely\not\here".into()), ..spec(&[]) },
    ] {
        let err = AppWallpaper::launch(&s, parent.0, r).err().unwrap();
        assert!(matches!(err, Error::BadSpec(_)), "{err}");
    }
}
