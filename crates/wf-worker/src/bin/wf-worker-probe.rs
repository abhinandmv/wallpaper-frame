//! Test worker for wf-worker's integration tests: `--mode <mode>` picks how it misbehaves.
//! normal | crash | crash-once:<marker file> | hang | exit | malformed | oversized | bad-version | slow-connect

use std::time::Duration;
use wf_worker::{Command, Hello, Report, WallpaperState, WorkerLink};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args
        .iter()
        .position(|a| a == "--mode")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_default();
    let mut mode = mode.as_str();
    if let Some(marker) = mode.strip_prefix("crash-once:") {
        mode = if std::path::Path::new(marker).exists() {
            "normal"
        } else {
            "crash"
        };
        let _ = std::fs::write(marker, b"crashed once");
    }
    if mode == "slow-connect" {
        std::thread::sleep(Duration::from_millis(1500));
    }
    let hello = if mode == "bad-version" {
        Hello {
            protocol: 999,
            ..Hello::current()
        }
    } else {
        Hello::current()
    };
    let link = match WorkerLink::connect_from_args_with(hello) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("probe: connect failed: {e}");
            std::process::exit(3);
        }
    };
    match mode {
        "crash" => std::process::abort(),
        "exit" => std::process::exit(0),
        "hang" => loop {
            std::thread::sleep(Duration::from_secs(60));
        },
        "malformed" => {
            let _ = link.send_raw(&[5, 0, 0, 0, b'{', b'{', b'{', b'{', b'{']);
        }
        "oversized" => {
            let _ = link.send_raw(&u32::MAX.to_le_bytes());
        }
        _ => {}
    }
    loop {
        link.tick();
        let cmd = match link.commands().recv_timeout(Duration::from_millis(100)) {
            Ok(c) => c,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::process::exit(0),
        };
        let reply = match cmd {
            Command::Ping { id } => Report::Pong { id },
            Command::Shutdown => std::process::exit(0),
            Command::SetWallpaper { monitor, .. } => Report::WallpaperState {
                monitor,
                state: WallpaperState::Playing,
                detail: None,
            },
            other => Report::Notice {
                message: format!("{other:?}"),
            },
        };
        let _ = link.send(&reply);
    }
}
