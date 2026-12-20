//! Test helper for wf-appwall: a plain Win32 window that exits when closed.
//! `--via-child` starts a copy of itself that owns the window and waits for
//! it; `--no-window` idles for a minute, so a stray probe never lingers.

#[cfg(windows)]
fn main() {
    use std::time::Duration;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG,
        PostQuitMessage, RegisterClassW, WM_DESTROY, WNDCLASSW, WS_EX_APPWINDOW,
        WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::w;

    let idle = || std::thread::sleep(Duration::from_secs(60));
    match std::env::args().nth(1).as_deref() {
        Some("--no-window") => return idle(),
        Some("--via-child") => {
            let me = std::env::current_exe().expect("own path");
            let _ = std::process::Command::new(me).status();
            return;
        }
        _ => {}
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_DESTROY {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        // SAFETY: default handling for our own window.
        unsafe { DefWindowProcW(h, msg, w, l) }
    }

    // SAFETY: standard window class registration and creation on this thread;
    // the class name and title are static strings.
    unsafe {
        let instance = GetModuleHandleW(None).expect("module handle").into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("wf-appwall-probe"),
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WS_EX_APPWINDOW,
            w!("wf-appwall-probe"),
            w!("wf-appwall probe"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            320,
            200,
            None,
            None,
            Some(instance),
            None,
        )
        .expect("create window");
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(not(windows))]
fn main() {}
