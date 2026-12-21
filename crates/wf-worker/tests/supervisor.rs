//! End-to-end tests against the `wf-worker-probe` binary. Run one at a time (shared lock) so
//! the "no probe left running" checks only see their own children.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wf_worker::{Command, Report, Status, Supervisor, WorkerSpec};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

static SERIAL: Mutex<()> = Mutex::new(());
const PROBE: &str = env!("CARGO_BIN_EXE_wf-worker-probe");

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wf-worker-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spec(mode: &str, dir: &std::path::Path) -> WorkerSpec {
    let mut s = WorkerSpec::new(PROBE);
    s.args = vec!["--mode".into(), mode.into()];
    s.heartbeat_interval = Duration::from_millis(200);
    s.heartbeat_timeout = Duration::from_millis(1500);
    s.connect_timeout = Duration::from_secs(10);
    s.backoff_base = Duration::from_millis(200);
    s.backoff_max = Duration::from_secs(1);
    s.crash_dir = Some(dir.to_path_buf());
    s
}

fn wait_status(sup: &Supervisor, timeout: Duration, want: impl Fn(&Status) -> bool) -> Status {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    while let Ok(s) = sup
        .status_changes()
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        if want(&s) {
            return s;
        }
        seen.push(s);
    }
    panic!("status not reached in {timeout:?}; saw {seen:?}");
}

fn wait_report(sup: &Supervisor, timeout: Duration, want: impl Fn(&Report) -> bool) -> Report {
    let deadline = Instant::now() + timeout;
    while let Ok(r) = sup
        .reports()
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        if want(&r) {
            return r;
        }
    }
    panic!("report not received in {timeout:?}");
}

/// Probe processes whose parent is this test process.
fn probe_children() -> Vec<u32> {
    let me = std::process::id();
    let mut out = Vec::new();
    // SAFETY: snapshot handle is closed below; entry struct is sized correctly.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap();
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let len = e
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(e.szExeFile.len());
            let exe = String::from_utf16_lossy(&e.szExeFile[..len]);
            if e.th32ParentProcessID == me && exe.eq_ignore_ascii_case("wf-worker-probe.exe") {
                out.push(e.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

fn assert_no_probes() {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !probe_children().is_empty() {
        assert!(
            Instant::now() < deadline,
            "probe processes left running: {:?}",
            probe_children()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn exits_within(pid: u32, timeout: Duration) -> bool {
    // SAFETY: handle closed below; a failed open means the process is already gone.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return true;
        };
        let gone = WaitForSingleObject(h, timeout.as_millis() as u32) == WAIT_OBJECT_0;
        let _ = CloseHandle(h);
        gone
    }
}

#[test]
fn start_ready_round_trip_shutdown() {
    let _g = serial();
    let dir = temp_dir("roundtrip");
    let mut sup = Supervisor::start(spec("normal", &dir)).unwrap();
    wait_status(&sup, Duration::from_secs(10), |s| *s == Status::Running);
    let pid = sup.worker_pid().unwrap();

    sup.send(Command::Ping { id: 7 }).unwrap();
    wait_report(&sup, Duration::from_secs(5), |r| {
        *r == Report::Pong { id: 7 }
    });
    sup.send(Command::SetWallpaper {
        monitor: "m1".into(),
        wallpaper: Some(serde_json::json!({"path": "x.mp4"})),
    })
    .unwrap();
    wait_report(
        &sup,
        Duration::from_secs(5),
        |r| matches!(r, Report::WallpaperState { monitor, .. } if monitor == "m1"),
    );
    sup.pause().unwrap();
    wait_report(
        &sup,
        Duration::from_secs(5),
        |r| matches!(r, Report::Notice { message } if message == "Pause"),
    );
    match wait_report(&sup, Duration::from_secs(5), |r| {
        matches!(r, Report::Heartbeat { .. })
    }) {
        Report::Heartbeat {
            ram_bytes,
            cpu_percent,
        } => assert!(ram_bytes > 0 && (0.0..=100.0).contains(&cpu_percent)),
        _ => unreachable!(),
    }

    assert_eq!(sup.shutdown(Duration::from_secs(5)), Status::Stopped);
    assert!(exits_within(pid, Duration::from_secs(5)));
    assert!(sup.send(Command::Ping { id: 1 }).is_err());
    assert_no_probes();
}

#[test]
fn crash_restarts_with_backoff_and_replays_state() {
    let _g = serial();
    let dir = temp_dir("crash-once");
    let marker = dir.join("marker");
    let mut sup =
        Supervisor::start(spec(&format!("crash-once:{}", marker.display()), &dir)).unwrap();
    // Queued while nothing is connected; must reach the restarted worker.
    sup.send(Command::SetWallpaper {
        monitor: "m2".into(),
        wallpaper: None,
    })
    .unwrap();

    let s = wait_status(&sup, Duration::from_secs(10), |s| {
        matches!(s, Status::Restarting { .. })
    });
    let Status::Restarting { attempt, reason } = s else {
        unreachable!()
    };
    assert_eq!(attempt, 1);
    assert!(reason.contains("exited with code"), "{reason}");
    let backoff_started = Instant::now();
    wait_status(&sup, Duration::from_secs(10), |s| *s == Status::Running);
    assert!(
        backoff_started.elapsed() >= Duration::from_millis(200),
        "restart ignored the backoff"
    );

    wait_report(
        &sup,
        Duration::from_secs(5),
        |r| matches!(r, Report::WallpaperState { monitor, .. } if monitor == "m2"),
    );
    sup.send(Command::Ping { id: 2 }).unwrap();
    wait_report(&sup, Duration::from_secs(5), |r| {
        *r == Report::Pong { id: 2 }
    });
    let log = std::fs::read_to_string(dir.join("restarts.log")).unwrap();
    assert!(log.contains("worker crashed"), "{log}");

    sup.shutdown(Duration::from_secs(5));
    assert_no_probes();
}

#[test]
fn crash_loop_breaker_gives_up() {
    let _g = serial();
    let dir = temp_dir("crash-loop");
    let mut s = spec("crash", &dir);
    s.crash_limit = 3;
    let started = Instant::now();
    let mut sup = Supervisor::start(s).unwrap();
    let Status::Failed { reason } = wait_status(&sup, Duration::from_secs(20), |s| {
        matches!(s, Status::Failed { .. })
    }) else {
        unreachable!()
    };
    assert!(reason.contains("crashed 3 times"), "{reason}");
    // Backoffs of 200 ms and 400 ms must have been waited out.
    assert!(started.elapsed() >= Duration::from_millis(600));
    assert!(sup.worker_pid().is_none());
    assert_no_probes();
    // What the tray's "Restart wallpapers" does: try again from scratch.
    sup.restart();
    wait_status(&sup, Duration::from_secs(5), |s| *s == Status::Starting);
    assert_eq!(sup.shutdown(Duration::from_secs(1)), Status::Stopped);
}

#[test]
fn hang_is_detected_dumped_and_restarted() {
    let _g = serial();
    let dir = temp_dir("hang");
    let mut sup = Supervisor::start(spec("hang", &dir)).unwrap();
    wait_status(&sup, Duration::from_secs(10), |s| *s == Status::Running);
    let pid = sup.worker_pid().unwrap();
    let Status::Restarting { reason, .. } = wait_status(&sup, Duration::from_secs(10), |s| {
        matches!(s, Status::Restarting { .. })
    }) else {
        unreachable!()
    };
    assert!(reason.contains("no heartbeat"), "{reason}");
    assert!(exits_within(pid, Duration::from_secs(5)));
    let dumps = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "dmp"))
        .count();
    assert_eq!(dumps, 1, "{reason}");
    sup.shutdown(Duration::from_secs(1));
    assert_no_probes();
}

#[test]
fn bad_frames_and_unrequested_exits_restart_the_worker() {
    let _g = serial();
    for mode in ["malformed", "oversized", "exit"] {
        let dir = temp_dir(mode);
        let mut sup = Supervisor::start(spec(mode, &dir)).unwrap();
        let Status::Restarting { attempt, reason } =
            wait_status(&sup, Duration::from_secs(10), |s| {
                matches!(s, Status::Restarting { .. })
            })
        else {
            unreachable!()
        };
        assert_eq!(attempt, 1, "{mode}");
        if mode != "exit" {
            assert!(reason.contains("invalid frame"), "{mode}: {reason}");
        }
        // The supervisor is still fully responsive.
        assert_eq!(
            sup.shutdown(Duration::from_secs(2)),
            Status::Stopped,
            "{mode}"
        );
        assert_no_probes();
    }
}

#[test]
fn protocol_mismatch_is_refused_without_restarts() {
    let _g = serial();
    let dir = temp_dir("version");
    let mut sup = Supervisor::start(spec("bad-version", &dir)).unwrap();
    let s = wait_status(&sup, Duration::from_secs(10), |s| {
        !matches!(s, Status::Starting)
    });
    let Status::Failed { reason } = s else {
        panic!("expected Failed, got {s:?}")
    };
    assert!(reason.contains("protocol mismatch"), "{reason}");
    assert_no_probes();
    sup.shutdown(Duration::from_secs(1));
}

#[test]
fn foreign_pipe_client_is_rejected() {
    use std::io::{Read, Write};
    let _g = serial();
    let dir = temp_dir("intruder");
    let mut sup = Supervisor::start(spec("slow-connect", &dir)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let name = loop {
        if let (Some(n), Some(_)) = (sup.pipe_name(), sup.worker_pid()) {
            break n;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    };
    // This test process is not the worker, so it must be thrown off.
    let mut intruder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap();
    let _ = intruder.write_all(&[2, 0, 0, 0, b'{', b'}']);
    let mut buf = [0u8; 16];
    assert!(
        !matches!(intruder.read(&mut buf), Ok(n) if n > 0),
        "intruder got data"
    );
    drop(intruder);

    wait_status(&sup, Duration::from_secs(10), |s| *s == Status::Running);
    sup.send(Command::Ping { id: 5 }).unwrap();
    wait_report(&sup, Duration::from_secs(5), |r| {
        *r == Report::Pong { id: 5 }
    });
    let log = std::fs::read_to_string(dir.join("restarts.log")).unwrap();
    assert!(log.contains("refused a pipe client"), "{log}");
    sup.shutdown(Duration::from_secs(5));
    assert_no_probes();
}

#[test]
fn dropping_the_supervisor_kills_the_worker_via_the_job() {
    let _g = serial();
    let dir = temp_dir("job");
    let sup = Supervisor::start(spec("normal", &dir)).unwrap();
    wait_status(&sup, Duration::from_secs(10), |s| *s == Status::Running);
    let pid = sup.worker_pid().unwrap();
    drop(sup);
    assert!(
        exits_within(pid, Duration::from_secs(5)),
        "worker survived its job closing"
    );
    assert_no_probes();
}

#[test]
fn missing_exe_fails_cleanly() {
    let _g = serial();
    let dir = temp_dir("missing");
    let mut s = spec("normal", &dir);
    s.exe = dir.join("does-not-exist.exe");
    let mut sup = Supervisor::start(s).unwrap();
    let Status::Failed { reason } = wait_status(&sup, Duration::from_secs(5), |s| {
        matches!(s, Status::Failed { .. })
    }) else {
        unreachable!()
    };
    assert!(reason.contains("cannot start worker"), "{reason}");
    assert_eq!(sup.shutdown(Duration::from_secs(1)), Status::Stopped);
}
