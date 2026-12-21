//! A web wallpaper: Edge WebView2 inside a child window of the window the app gives us.
//!
//! All calls must happen on the thread that created the wallpaper (WebView2 is
//! single-threaded); `WebWallpaper` is deliberately `!Send`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CoTaskMemPWSTR,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, WebResourceRequestedEventHandler,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, RPC_E_CHANGED_MODE, WPARAM};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{BOOL, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, w};

use crate::serve::{self, ORIGIN};
use crate::shim::{self, MediaEvent};

// The static loader avoids shipping WebView2Loader.dll next to the exe.
#[link(name = "WebView2LoaderStatic", kind = "static")]
unsafe extern "system" {
    fn CreateCoreWebView2EnvironmentWithOptions(
        browser_folder: PCWSTR,
        user_data_folder: PCWSTR,
        options: *mut c_void,
        handler: *mut c_void,
    ) -> HRESULT;
    fn GetAvailableCoreWebView2BrowserVersionString(
        browser_folder: PCWSTR,
        version: *mut PWSTR,
    ) -> HRESULT;
}

/// Why a web wallpaper could not be created or driven.
#[derive(Debug)]
pub enum WebError {
    /// The Edge WebView2 Runtime is not installed.
    RuntimeMissing,
    /// The wallpaper folder or entry file does not exist or leaves the folder.
    BadEntry(PathBuf),
    /// The calling thread is in the multithreaded COM apartment; WebView2 needs STA.
    NotSingleThreaded,
    /// A WebView2 step did not finish in time.
    Timeout(&'static str),
    /// The thread's message loop received WM_QUIT while waiting.
    Quit,
    Windows(windows_core::Error),
    Io(std::io::Error),
}

impl fmt::Display for WebError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WebError::RuntimeMissing => write!(
                f,
                "the Microsoft Edge WebView2 Runtime is not installed (install it from Microsoft to use web wallpapers)"
            ),
            WebError::BadEntry(p) => write!(f, "web wallpaper entry not found: {}", p.display()),
            WebError::NotSingleThreaded => {
                write!(f, "web wallpapers need a single-threaded COM thread")
            }
            WebError::Timeout(step) => write!(f, "WebView2 timed out while {step}"),
            WebError::Quit => write!(f, "the message loop is shutting down"),
            WebError::Windows(e) => write!(f, "WebView2 error: {e}"),
            WebError::Io(e) => write!(f, "web wallpaper I/O error: {e}"),
        }
    }
}

impl std::error::Error for WebError {}

impl From<windows_core::Error> for WebError {
    fn from(e: windows_core::Error) -> Self {
        WebError::Windows(e)
    }
}

impl From<std::io::Error> for WebError {
    fn from(e: std::io::Error) -> Self {
        WebError::Io(e)
    }
}

pub type WebResult<T> = Result<T, WebError>;

/// Creation settings for a web wallpaper.
#[derive(Debug, Clone)]
pub struct WebOptions {
    /// Frame cap; `0` leaves the page uncapped.
    pub fps: u32,
    /// Starting user properties in `{ key: { value } }` shape (see `properties_from_project`).
    pub properties: Map<String, Value>,
    /// WebView2 profile folder; defaults to `%LOCALAPPDATA%\wallpaper-frame\webview`.
    pub data_dir: Option<PathBuf>,
    pub muted: bool,
    /// Longest wait for each WebView2 start-up step.
    pub timeout: Duration,
}

impl Default for WebOptions {
    fn default() -> Self {
        WebOptions {
            fps: 0,
            properties: Map::new(),
            data_dir: None,
            muted: false,
            timeout: Duration::from_secs(20),
        }
    }
}

/// Default WebView2 profile folder.
pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("wallpaper-frame")
        .join("webview")
}

/// Installed WebView2 Runtime version, or `None` when it is missing.
pub fn runtime_version() -> Option<String> {
    let mut version = PWSTR::null();
    // SAFETY: null browser folder means "find the installed runtime"; `version` is an out
    // pointer the loader fills with a CoTaskMem string that CoTaskMemPWSTR frees.
    let hr = unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    if hr.is_err() || version.is_null() {
        return None;
    }
    let text = CoTaskMemPWSTR::from(version).to_string();
    (!text.is_empty()).then_some(text)
}

/// A running web wallpaper. Dropping it closes WebView2 and destroys its window.
pub struct WebWallpaper {
    window: HWND,
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
    loaded: Rc<Cell<Option<bool>>>,
}

impl WebWallpaper {
    /// Opens `entry` (relative to `folder`) in a new child window of `parent` at `bounds`
    /// (parent client coordinates). Pumps this thread's messages until WebView2 is ready.
    pub fn create(
        parent: HWND,
        bounds: RECT,
        folder: &Path,
        entry: &str,
        options: &WebOptions,
    ) -> WebResult<Self> {
        let folder = folder
            .canonicalize()
            .map_err(|_| WebError::BadEntry(folder.to_path_buf()))?;
        match serve::resolve_request_path(&folder, entry) {
            Some(file) if file.is_file() => {}
            other => {
                return Err(WebError::BadEntry(
                    other.unwrap_or_else(|| folder.join(entry)),
                ));
            }
        }
        if runtime_version().is_none() {
            return Err(WebError::RuntimeMissing);
        }
        // SAFETY: COM apartment setup for this thread. We never uninitialize, so COM objects
        // created here stay valid for the thread's life (repeat calls just return S_FALSE).
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            return Err(WebError::NotSingleThreaded);
        }
        let window = create_host_window(parent, bounds)?;
        match start(window, &folder, entry, options) {
            Ok((controller, webview, loaded)) => Ok(WebWallpaper {
                window,
                controller,
                webview,
                loaded,
            }),
            Err(e) => {
                // SAFETY: `window` was created above by us and nothing else owns it.
                unsafe {
                    let _ = DestroyWindow(window);
                }
                Err(e)
            }
        }
    }

    /// The child window hosting the page.
    pub fn hwnd(&self) -> HWND {
        self.window
    }

    /// Pumps messages until the first navigation finishes. `Ok(true)` when the page loaded.
    pub fn wait_loaded(&self, timeout: Duration) -> WebResult<bool> {
        let loaded = self.loaded.clone();
        pump_until(timeout, "loading the page", move || loaded.get())
    }

    /// Moves/resizes the wallpaper (parent client coordinates).
    pub fn resize(&self, bounds: RECT) -> WebResult<()> {
        let (w, h) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
        // SAFETY: our own window and controller, used on their thread.
        unsafe {
            SetWindowPos(
                self.window,
                None,
                bounds.left,
                bounds.top,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
            self.controller.SetBounds(RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            })?;
        }
        Ok(())
    }

    /// Freezes or thaws the page; paused pages draw nothing new and lower their memory use.
    pub fn set_paused(&self, paused: bool) -> WebResult<()> {
        self.run(&shim::pause_call(paused))?;
        if let Ok(view) = self.webview.cast::<ICoreWebView2_19>() {
            let level = if paused {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            };
            // SAFETY: valid interface on its own thread.
            let _ = unsafe { view.SetMemoryUsageTargetLevel(level) };
        }
        Ok(())
    }

    /// Changes the frame cap (`0` = uncapped).
    pub fn set_fps(&self, fps: u32) -> WebResult<()> {
        self.run(&shim::fps_call(fps))
    }

    /// Sets the page's time scale (see [`shim::speed_call`]).
    pub fn set_speed(&self, speed: f32) -> WebResult<()> {
        self.run(&shim::speed_call(speed))
    }

    /// Mutes or unmutes all sound from the page.
    pub fn set_muted(&self, muted: bool) -> WebResult<()> {
        set_muted(&self.webview, muted)
    }

    /// Sends changed user properties (`{ key: { value } }`).
    pub fn send_properties(&self, changes: &Map<String, Value>) -> WebResult<()> {
        self.run(&shim::user_properties_call(changes))
    }

    /// Sends one audio frame (128 values: 64 left bands, 64 right).
    pub fn send_audio(&self, samples: &[f32]) -> WebResult<()> {
        self.run(&shim::audio_call(samples))
    }

    /// Sends a "now playing" event.
    pub fn send_media(&self, event: &MediaEvent) -> WebResult<()> {
        self.run(&shim::media_call(event))
    }

    /// Closes WebView2 and destroys the window (same as dropping).
    pub fn close(self) {}

    fn run(&self, script: &str) -> WebResult<()> {
        // SAFETY: valid webview on its own thread; a null completion handler is allowed.
        unsafe {
            self.webview.ExecuteScript(
                &HSTRING::from(script),
                None::<&ICoreWebView2ExecuteScriptCompletedHandler>,
            )?;
        }
        Ok(())
    }
}

impl Drop for WebWallpaper {
    fn drop(&mut self) {
        // SAFETY: closing our own controller and destroying our own window on their thread.
        unsafe {
            let _ = self.controller.Close();
            let _ = DestroyWindow(self.window);
        }
    }
}

fn set_muted(webview: &ICoreWebView2, muted: bool) -> WebResult<()> {
    if let Ok(view) = webview.cast::<ICoreWebView2_8>() {
        // SAFETY: valid interface on its own thread.
        unsafe { view.SetIsMuted(muted)? };
    }
    Ok(())
}

const CLASS_NAME: PCWSTR = w!("WallpaperFrameWebHost");

extern "system" fn host_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: forwarding unchanged arguments to the default procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_host_window(parent: HWND, bounds: RECT) -> WebResult<HWND> {
    // SAFETY: registering a class whose name/proc are 'static, then creating a child window
    // of the caller's window. Re-registering just fails with "class exists", which is fine.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(host_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS_NAME,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS_NAME,
            w!("wallpaper frame web"),
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            Some(parent),
            None,
            Some(instance.into()),
            None,
        )?;
        Ok(window)
    }
}

/// Pumps this thread's messages until `ready` yields a value or `timeout` passes.
fn pump_until<T>(
    timeout: Duration,
    step: &'static str,
    mut ready: impl FnMut() -> Option<T>,
) -> WebResult<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = ready() {
            return Ok(value);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(WebError::Timeout(step));
        }
        // SAFETY: standard message pump on the current thread with a local MSG.
        unsafe {
            MsgWaitForMultipleObjects(None, false, left.as_millis().min(100) as u32, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    // Put it back so the app's own loop still sees it.
                    PostQuitMessage(msg.wParam.0 as i32);
                    return Err(WebError::Quit);
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

type Started = (
    ICoreWebView2Controller,
    ICoreWebView2,
    Rc<Cell<Option<bool>>>,
);
type Slot<T> = Rc<RefCell<Option<WebResult<T>>>>;

fn start(window: HWND, folder: &Path, entry: &str, options: &WebOptions) -> WebResult<Started> {
    let data_dir = options.data_dir.clone().unwrap_or_else(default_data_dir);
    std::fs::create_dir_all(&data_dir)?;

    // --- environment
    let env_opts = webview2_com::CoreWebView2EnvironmentOptions::default();
    // SAFETY: setter on a freshly created options object.
    unsafe {
        env_opts.set_additional_browser_arguments(
            "--autoplay-policy=no-user-gesture-required".to_string(),
        );
    }
    let env_opts: ICoreWebView2EnvironmentOptions = env_opts.into();
    let env_slot: Slot<ICoreWebView2Environment> = Rc::default();
    let sink = env_slot.clone();
    let handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
            *sink.borrow_mut() = Some(match (result, env) {
                (Ok(()), Some(env)) => Ok(env),
                (Err(e), _) => Err(e.into()),
                (Ok(()), None) => Err(WebError::RuntimeMissing),
            });
            Ok(())
        }));
    let data_dir = HSTRING::from(data_dir.as_os_str());
    // SAFETY: both interface pointers are live for the call; the loader AddRefs what it keeps.
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(data_dir.as_ptr()),
            env_opts.as_raw(),
            handler.as_raw(),
        )
        .ok()?;
    }
    let env = pump_until(options.timeout, "starting the browser", || {
        env_slot.borrow_mut().take()
    })??;

    // --- controller
    let ctl_slot: Slot<ICoreWebView2Controller> = Rc::default();
    let sink = ctl_slot.clone();
    let handler =
        CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, ctl| {
            *sink.borrow_mut() = Some(match (result, ctl) {
                (Ok(()), Some(ctl)) => Ok(ctl),
                (Err(e), _) => Err(e.into()),
                (Ok(()), None) => Err(WebError::Timeout("creating the view")),
            });
            Ok(())
        }));
    // SAFETY: `window` is our live child window; handler is a valid COM object.
    unsafe { env.CreateCoreWebView2Controller(window, &handler)? };
    let controller = pump_until(options.timeout, "creating the view", || {
        ctl_slot.borrow_mut().take()
    })??;

    match configure(&env, &controller, window, folder, options)
        .and_then(|webview| navigate(webview, entry))
    {
        Ok((webview, loaded)) => Ok((controller, webview, loaded)),
        Err(e) => {
            // SAFETY: closing the controller we just created.
            unsafe {
                let _ = controller.Close();
            }
            Err(e)
        }
    }
}

fn navigate(
    webview: ICoreWebView2,
    entry: &str,
) -> WebResult<(ICoreWebView2, Rc<Cell<Option<bool>>>)> {
    let loaded: Rc<Cell<Option<bool>>> = Rc::default();
    let sink = loaded.clone();
    let mut token = 0i64;
    // SAFETY: valid webview on its thread; the handler only touches its own Rc.
    unsafe {
        webview.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                let mut ok = BOOL(0);
                if let Some(args) = args {
                    args.IsSuccess(&mut ok)?;
                }
                sink.set(Some(ok.as_bool()));
                Ok(())
            })),
            &mut token,
        )?;
        webview.Navigate(&HSTRING::from(serve::entry_url(entry)))?;
    }
    Ok((webview, loaded))
}

fn configure(
    env: &ICoreWebView2Environment,
    controller: &ICoreWebView2Controller,
    window: HWND,
    folder: &Path,
    options: &WebOptions,
) -> WebResult<ICoreWebView2> {
    // SAFETY: every call below is on valid WebView2 interfaces on their own thread; the
    // event closures own clones of what they use and only run on this thread.
    unsafe {
        let mut client = RECT::default();
        GetClientRect(window, &mut client)?;
        controller.SetBounds(client)?;
        controller.SetIsVisible(true)?;
        if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
            c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 255,
                R: 0,
                G: 0,
                B: 0,
            })?;
        }
        let webview = controller.CoreWebView2()?;

        let settings = webview.Settings()?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetIsBuiltInErrorPageEnabled(false)?;
        if let Ok(s) = settings.cast::<ICoreWebView2Settings3>() {
            s.SetAreBrowserAcceleratorKeysEnabled(false)?;
        }
        if let Ok(s) = settings.cast::<ICoreWebView2Settings4>() {
            s.SetIsPasswordAutosaveEnabled(false)?;
            s.SetIsGeneralAutofillEnabled(false)?;
        }
        if let Ok(s) = settings.cast::<ICoreWebView2Settings5>() {
            s.SetIsPinchZoomEnabled(false)?;
        }
        if let Ok(s) = settings.cast::<ICoreWebView2Settings6>() {
            s.SetIsSwipeNavigationEnabled(false)?;
        }
        set_muted(&webview, options.muted)?;

        let mut token = 0i64;
        // Serve the wallpaper folder on our private origin.
        webview.AddWebResourceRequestedFilter(
            &HSTRING::from(format!("{ORIGIN}/*")),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        )?;
        let env_for_replies = env.clone();
        let root = folder.to_path_buf();
        webview.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let request = args.Request()?;
                let mut uri = PWSTR::null();
                request.Uri(&mut uri)?;
                let uri = CoTaskMemPWSTR::from(uri).to_string();
                let Some(path) = serve::path_on_origin(&uri) else {
                    return Ok(());
                };
                let headers = request.Headers()?;
                let mut has_range = BOOL(0);
                let range = if headers.Contains(w!("Range"), &mut has_range).is_ok()
                    && has_range.as_bool()
                {
                    let mut value = PWSTR::null();
                    headers.GetHeader(w!("Range"), &mut value)?;
                    Some(CoTaskMemPWSTR::from(value).to_string())
                } else {
                    None
                };
                let reply = serve::respond(&root, path, range.as_deref());
                let stream = SHCreateMemStream(Some(&reply.body));
                let response = env_for_replies.CreateWebResourceResponse(
                    stream.as_ref(),
                    i32::from(reply.status),
                    &HSTRING::from(reply.reason),
                    &HSTRING::from(reply.header_text()),
                )?;
                args.SetResponse(&response)?;
                Ok(())
            })),
            &mut token,
        )?;

        // Never leave the wallpaper's origin and never open windows.
        webview.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                let uri = CoTaskMemPWSTR::from(uri).to_string();
                if serve::path_on_origin(&uri).is_none() && uri != "about:blank" {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        webview.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;

        // Preload bridge; wait for it so it is in place before the first navigation.
        let done: Rc<Cell<Option<bool>>> = Rc::default();
        let sink = done.clone();
        webview.AddScriptToExecuteOnDocumentCreated(
            &HSTRING::from(shim::preload_script(options.fps, &options.properties)),
            &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                move |result, _id| {
                    sink.set(Some(result.is_ok()));
                    Ok(())
                },
            )),
        )?;
        if !pump_until(options.timeout, "installing the page bridge", || done.get())? {
            return Err(WebError::Timeout("installing the page bridge"));
        }
        Ok(webview)
    }
}
