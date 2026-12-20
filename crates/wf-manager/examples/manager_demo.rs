//! Opens the manager window over a demo backend.
//!
//! `cargo run -p wf-manager --example manager_demo [LIBRARY_FOLDER]`
//! Without a folder, a small sample library is written to a temp folder.

use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, TranslateMessage};
use wf_manager::demo::{DemoBackend, sample_library};
use wf_manager::{Manager, ManagerOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: process-wide setting made before any window exists.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let scratch = std::env::temp_dir().join("wf-manager-demo");
    let (lib, managed) = sample_library(&scratch)?;
    let folders = match std::env::args_os().nth(1) {
        Some(folder) => vec![folder.into(), lib, managed.clone()],
        None => vec![lib, managed.clone()],
    };
    let options = ManagerOptions {
        data_dir: scratch.join("webview"),
        thumbs_dir: scratch.join("thumbs"),
        ..ManagerOptions::default()
    };
    let manager = Manager::open_with(None, Box::new(DemoBackend::new(folders, managed)), options)?;
    let mut msg = MSG::default();
    // SAFETY: standard message loop on the window's thread.
    unsafe {
        while manager.is_open() && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}
