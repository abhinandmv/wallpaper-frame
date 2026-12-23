//! The manager window: a top-level window hosting WebView2 with our embedded page.
//!
//! Everything runs on the thread that called [`Manager::open`] (WebView2 is single-threaded);
//! `Manager` is deliberately `!Send`. Closing the window closes WebView2 and drops its
//! environment, so the browser processes exit and the app goes back to ~0 browser memory.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, RPC_E_CHANGED_MODE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SHCreateMemStream,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};
use wf_web::serve::Reply;
use wf_web::{WebError, WebResult};

use crate::ipc::{
    Event, Incoming, MonitorInfo, PickKind, Push, Reply as IpcReply, Request, Response, State,
    parse_incoming,
};
use crate::palette::{Rgb, Theme};
use crate::serve::{self, ORIGIN, Route};
use crate::thumbs::{ThumbSource, not_found, source_for, thumbnail_reply};

/// What the app does for the manager page.
pub trait ManagerBackend {
    /// Everything the page shows.
    fn get_state(&mut self) -> State;
    /// Carries out a request. `Ready`, `GetState`, `PickPath`, `WidgetLayout` and `Fonts`
    /// never reach here.
    fn apply(&mut self, request: Request) -> Response;
}

/// Where the manager keeps its files, and how it starts.
#[derive(Debug, Clone)]
pub struct ManagerOptions {
    /// WebView2 profile; kept apart from wallpaper profiles.
    pub data_dir: PathBuf,
    pub thumbs_dir: PathBuf,
    /// `false` opens hidden (tests); show later with [`Manager::focus`].
    pub visible: bool,
    /// Longest wait for each WebView2 start-up step.
    pub timeout: Duration,
}

impl Default for ManagerOptions {
    fn default() -> Self {
        ManagerOptions {
            data_dir: crate::guard::data_root().join("manager-webview"),
            thumbs_dir: crate::guard::thumbs_dir(),
            visible: true,
            timeout: Duration::from_secs(20),
        }
    }
}

/// The open manager window. Dropping it closes the window.
pub struct Manager {
    inner: Rc<Inner>,
}

const WM_THUMBS_DONE: u32 = WM_APP + 41;
const CLASS_NAME: PCWSTR = w!("WallpaperFrameManager");

struct Web {
    env: ICoreWebView2Environment,
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
}

type Pending = (ICoreWebView2WebResourceRequestedEventArgs, ICoreWebView2Deferral);

struct Inner {
    hwnd: Cell<HWND>,
    open: Cell<bool>,
    ready: Cell<bool>,
    web: RefCell<Option<Web>>,
    backend: RefCell<Box<dyn ManagerBackend>>,
    thumbs: RefCell<HashMap<String, ThumbSource>>,
    jobs: RefCell<Option<mpsc::Sender<(u64, ThumbSource)>>>,
    done: Arc<Mutex<Vec<(u64, Reply)>>>,
    pending: RefCell<HashMap<u64, Pending>>,
    next_token: Cell<u64>,
}

impl Manager {
    /// Opens the window with default options. `parent_owner` keeps it above that window.
    pub fn open(parent_owner: Option<HWND>, backend: Box<dyn ManagerBackend>) -> WebResult<Manager> {
        Manager::open_with(parent_owner, backend, ManagerOptions::default())
    }

    /// Opens the window. Pumps this thread's messages until WebView2 is up.
    pub fn open_with(
        parent_owner: Option<HWND>,
        backend: Box<dyn ManagerBackend>,
        options: ManagerOptions,
    ) -> WebResult<Manager> {
        if wf_web::runtime_version().is_none() {
            return Err(WebError::RuntimeMissing);
        }
        // SAFETY: COM apartment setup for this thread; never uninitialized, so COM objects
        // made here stay valid for the thread's life.
        if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) } == RPC_E_CHANGED_MODE {
            return Err(WebError::NotSingleThreaded);
        }
        let theme = Theme::current();
        let inner = Rc::new(Inner {
            hwnd: Cell::new(HWND::default()),
            open: Cell::new(true),
            ready: Cell::new(false),
            web: RefCell::new(None),
            backend: RefCell::new(backend),
            thumbs: RefCell::default(),
            jobs: RefCell::new(None),
            done: Arc::default(),
            pending: RefCell::default(),
            next_token: Cell::new(1),
        });
        let hwnd = create_window(parent_owner, &inner, &theme)?;
        inner.hwnd.set(hwnd);
        inner.start_worker(options.thumbs_dir.clone());
        let manager = Manager { inner };
        if options.visible {
            // SAFETY: our own window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
        }
        start_web(&manager.inner, &options, &theme)?;
        Ok(manager)
    }

    /// Shows, restores and brings the window to the front.
    pub fn focus(&self) {
        if !self.is_open() {
            return;
        }
        let hwnd = self.inner.hwnd.get();
        // SAFETY: our own live window.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }

    /// Sends an event to the page (dropped if the window is closed).
    pub fn push(&self, event: Event) {
        self.inner.push(event);
    }

    /// Closes the window and WebView2.
    pub fn close(&self) {
        if self.is_open() {
            // SAFETY: our own live window; WM_DESTROY tears WebView2 down.
            unsafe {
                let _ = DestroyWindow(self.inner.hwnd.get());
            }
        }
    }

    /// False once the user (or [`Manager::close`]) closed the window.
    pub fn is_open(&self) -> bool {
        self.inner.open.get()
    }

    /// The top-level window.
    pub fn hwnd(&self) -> HWND {
        self.inner.hwnd.get()
    }

    /// True once the page has sent `Ready`.
    pub fn is_ready(&self) -> bool {
        self.inner.ready.get()
    }

    /// Pumps messages until the page is ready.
    pub fn wait_ready(&self, timeout: Duration) -> WebResult<()> {
        let inner = self.inner.clone();
        pump_until(timeout, "loading the manager page", move || inner.ready.get().then_some(()))
    }

    /// The WebView2 browser process id (for diagnostics and tests).
    pub fn browser_pid(&self) -> Option<u32> {
        let web = self.inner.web.borrow();
        let mut pid = 0u32;
        // SAFETY: valid webview on its own thread; `pid` is a local out pointer.
        unsafe { web.as_ref()?.webview.BrowserProcessId(&mut pid).ok()? };
        Some(pid)
    }

    /// Runs `script` in the page and returns its JSON result (diagnostics and tests).
    pub fn run_script(&self, script: &str, timeout: Duration) -> WebResult<String> {
        let webview = match self.inner.web.borrow().as_ref() {
            Some(web) => web.webview.clone(),
            None => return Err(WebError::Quit),
        };
        let slot: Rc<RefCell<Option<WebResult<String>>>> = Rc::default();
        let sink = slot.clone();
        // SAFETY: valid webview on its own thread; the handler only fills its own slot.
        unsafe {
            webview.ExecuteScript(
                &HSTRING::from(script),
                &ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
                    *sink.borrow_mut() = Some(result.map(|()| json).map_err(WebError::from));
                    Ok(())
                })),
            )?;
        }
        pump_until(timeout, "running a script", || slot.borrow_mut().take())?
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.close();
    }
}

impl Inner {
    fn start_worker(&self, cache_dir: PathBuf) {
        let (tx, rx) = mpsc::channel::<(u64, ThumbSource)>();
        let done = self.done.clone();
        // HWND is not Send; the worker only posts a wake-up to it.
        let target = self.hwnd.get().0 as isize;
        std::thread::Builder::new()
            .name("wf-manager-thumbs".into())
            .spawn(move || {
                for (token, src) in rx {
                    let reply = thumbnail_reply(&src, &cache_dir);
                    done.lock().unwrap_or_else(|e| e.into_inner()).push((token, reply));
                    // SAFETY: posting to a window handle; if it's gone the post just fails.
                    unsafe {
                        let _ = PostMessageW(Some(HWND(target as _)), WM_THUMBS_DONE, WPARAM(0), LPARAM(0));
                    }
                }
            })
            .ok();
        *self.jobs.borrow_mut() = Some(tx);
    }

    fn post_json(&self, json: &str) {
        if let Some(web) = self.web.borrow().as_ref() {
            // SAFETY: valid webview on its own thread.
            let _ = unsafe { web.webview.PostWebMessageAsJson(&HSTRING::from(json)) };
        }
    }

    fn push(&self, event: Event) {
        if !self.open.get() {
            return;
        }
        if let Event::StateChanged { state } = &event {
            self.refresh_thumbs(state);
        }
        if let Ok(json) = serde_json::to_string(&Push { event }) {
            self.post_json(&json);
        }
    }

    fn refresh_thumbs(&self, state: &State) {
        *self.thumbs.borrow_mut() = state
            .items
            .iter()
            .chain(&state.workshop)
            .filter_map(|i| Some((i.id.clone(), source_for(i)?)))
            .collect();
    }

    /// `files` are the paths of files the page sent along (dropped on it).
    fn on_message(&self, json: &str, files: Vec<String>) {
        let reply = match parse_incoming(json) {
            Ok(Incoming { seq, mut req }) => {
                // Paths only ever come from real dropped files, never from the page's text.
                if let Request::AddWallpapers { paths } = &mut req {
                    *paths = files;
                }
                IpcReply { seq, res: self.answer(req) }
            }
            Err((Some(seq), message)) => IpcReply { seq, res: Response::Error { message } },
            Err((None, _)) => return,
        };
        if let Ok(json) = serde_json::to_string(&reply) {
            self.post_json(&json);
        }
    }

    fn answer(&self, req: Request) -> Response {
        match req {
            Request::Ready => {
                self.ready.set(true);
                Response::Welcome {
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    theme: Box::new(Theme::current()),
                }
            }
            Request::PickPath { pick } => Response::Path { path: pick_path(self.hwnd.get(), pick) },
            Request::WidgetLayout { widgets, change } => crate::widgets::layout(widgets, change, &monitors()),
            Request::Fonts => Response::Fonts { families: crate::fonts::installed() },
            Request::Clock => {
                let time = wf_system::clock::time_text;
                Response::Clock { time: time(None), time_12: time(Some(false)), time_24: time(Some(true)), date: wf_system::clock::date_text() }
            }
            req => {
                // A modal dialog inside the backend can pump messages and re-enter here.
                let Ok(mut backend) = self.backend.try_borrow_mut() else {
                    return Response::error("busy with another request, try again");
                };
                let res = match req {
                    Request::GetState => Response::State { state: Box::new(backend.get_state()) },
                    other => backend.apply(other),
                };
                drop(backend);
                if let Response::State { state } = &res {
                    self.refresh_thumbs(state);
                }
                res
            }
        }
    }

    fn on_resource(&self, args: &ICoreWebView2WebResourceRequestedEventArgs) -> windows_core::Result<()> {
        // SAFETY: event args are valid for this callback on the UI thread.
        let uri = unsafe {
            let mut uri = PWSTR::null();
            args.Request()?.Uri(&mut uri)?;
            CoTaskMemPWSTR::from(uri).to_string()
        };
        let reply = match serve::route(&uri) {
            Route::Foreign => return Ok(()),
            Route::Thumb(id) => {
                let src = self.thumbs.borrow().get(&id).cloned();
                match (src, self.jobs.borrow().as_ref()) {
                    (Some(src), Some(jobs)) => {
                        let token = self.next_token.get();
                        self.next_token.set(token + 1);
                        // SAFETY: valid args; the deferral keeps them alive until completed.
                        let deferral = unsafe { args.GetDeferral()? };
                        self.pending.borrow_mut().insert(token, (args.clone(), deferral));
                        if jobs.send((token, src)).is_ok() {
                            return Ok(());
                        }
                        self.pending.borrow_mut().remove(&token);
                        not_found()
                    }
                    _ => not_found(),
                }
            }
            other => serve::asset_reply(&other),
        };
        self.respond(args, &reply)
    }

    fn respond(&self, args: &ICoreWebView2WebResourceRequestedEventArgs, reply: &Reply) -> windows_core::Result<()> {
        let web = self.web.borrow();
        let Some(web) = web.as_ref() else { return Ok(()) };
        // SAFETY: valid environment and args on the UI thread; the stream copies the body.
        unsafe {
            let stream = SHCreateMemStream(Some(&reply.body));
            let response = web.env.CreateWebResourceResponse(
                stream.as_ref(),
                i32::from(reply.status),
                &HSTRING::from(reply.reason),
                &HSTRING::from(reply.header_text()),
            )?;
            args.SetResponse(&response)
        }
    }

    fn finish_thumbs(&self) {
        let finished = std::mem::take(&mut *self.done.lock().unwrap_or_else(|e| e.into_inner()));
        for (token, reply) in finished {
            let Some((args, deferral)) = self.pending.borrow_mut().remove(&token) else { continue };
            let _ = self.respond(&args, &reply);
            // SAFETY: completing the deferral we took for these args.
            let _ = unsafe { deferral.Complete() };
        }
    }

    fn resize(&self) {
        let hwnd = self.hwnd.get();
        if let Some(web) = self.web.borrow().as_ref() {
            let mut rc = RECT::default();
            // SAFETY: our own window and controller on their thread.
            unsafe {
                if GetClientRect(hwnd, &mut rc).is_ok() {
                    let _ = web.controller.SetBounds(rc);
                }
            }
        }
    }

    fn theme_changed(&self) {
        let theme = Theme::current();
        apply_frame_colours(self.hwnd.get(), &theme);
        self.push(Event::Theme { theme: Box::new(theme) });
    }

    fn teardown(&self) {
        self.open.set(false);
        self.ready.set(false);
        *self.jobs.borrow_mut() = None;
        self.pending.borrow_mut().clear();
        if let Some(web) = self.web.borrow_mut().take() {
            // SAFETY: closing our own controller on its thread; the env is dropped after.
            unsafe {
                let _ = web.controller.Close();
            }
        }
    }
}

fn palette_for(theme: &Theme) -> &crate::palette::Palette {
    if theme.prefers_dark { &theme.dark } else { &theme.light }
}

fn bg_of(theme: &Theme) -> Rgb {
    Rgb::from_hex(&palette_for(theme).bg).unwrap_or(Rgb(0, 0, 0))
}

fn colorref(c: Rgb) -> u32 {
    u32::from(c.0) | (u32::from(c.1) << 8) | (u32::from(c.2) << 16)
}

fn apply_frame_colours(hwnd: HWND, theme: &Theme) {
    let dark = BOOL::from(theme.prefers_dark);
    let caption = colorref(bg_of(theme));
    // SAFETY: attribute values point at live locals of the documented sizes. Older
    // Windows versions reject these attributes; that only leaves the default frame.
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&raw const caption).cast(), 4);
    }
}

fn inner_of(hwnd: HWND) -> Option<&'static Inner> {
    // SAFETY: GWLP_USERDATA holds an `Rc<Inner>` raw pointer from create_window, released
    // only in WM_NCDESTROY, so it is valid for every message before that.
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Inner).as_ref() }
}

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            // SAFETY: lparam is the CREATESTRUCTW for this window; its lpCreateParams is the
            // Rc pointer we passed to CreateWindowExW.
            unsafe {
                let cs = &*(lparam.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
        }
        WM_SIZE => {
            if let Some(inner) = inner_of(hwnd) {
                inner.resize();
            }
        }
        WM_SETFOCUS => {
            if let Some(web) = inner_of(hwnd).and_then(|i| i.web.try_borrow().ok())
                && let Some(web) = web.as_ref()
            {
                    // SAFETY: valid controller on its thread.
                    let _ = unsafe { web.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
                }
        }
        WM_GETMINMAXINFO => {
            // SAFETY: lparam points at the MINMAXINFO for this message.
            unsafe {
                let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT { x: 760 * dpi / 96, y: 520 * dpi / 96 };
            }
            return LRESULT(0);
        }
        WM_THUMBS_DONE => {
            if let Some(inner) = inner_of(hwnd) {
                inner.finish_thumbs();
            }
            return LRESULT(0);
        }
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
            // SAFETY: for WM_SETTINGCHANGE lparam is null or a NUL-terminated area name.
            let area = (msg == WM_SETTINGCHANGE && lparam.0 != 0)
                .then(|| unsafe { PCWSTR(lparam.0 as *const u16).to_string().unwrap_or_default() });
            if area.is_none_or(|a| a == "ImmersiveColorSet")
                && let Some(inner) = inner_of(hwnd)
            {
                inner.theme_changed();
            }
        }
        WM_DESTROY => {
            if let Some(inner) = inner_of(hwnd) {
                inner.teardown();
            }
        }
        WM_NCDESTROY => {
            // SAFETY: take back the reference handed to the window in create_window.
            unsafe {
                let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const Inner;
                if !ptr.is_null() {
                    drop(Rc::from_raw(ptr));
                }
            }
        }
        _ => {}
    }
    // SAFETY: forwarding unchanged arguments.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_window(owner: Option<HWND>, inner: &Rc<Inner>, theme: &Theme) -> WebResult<HWND> {
    // SAFETY: registering a class with 'static name/proc (re-registering fails harmlessly),
    // then creating a top-level window; the Rc pointer is owned by the window until
    // WM_NCDESTROY.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS_NAME,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            // Shared by every manager window; never freed (one brush per process run).
            hbrBackground: CreateSolidBrush(windows::Win32::Foundation::COLORREF(colorref(bg_of(theme)))),
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _)).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let raw = Rc::into_raw(inner.clone());
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS_NAME,
            w!("wallpaper frame"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1180,
            780,
            owner,
            None,
            Some(instance.into()),
            Some(raw.cast()),
        );
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(e) => {
                drop(Rc::from_raw(raw));
                return Err(e.into());
            }
        };
        // Scale the starting size for the monitor's DPI and centre it there.
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let (w, h) = (1180 * dpi / 96, 780 * dpi / 96);
        let mut area = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&raw mut area).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let (aw, ah) = (area.right - area.left, area.bottom - area.top);
        let (w, h) = (w.min(aw.max(400)), h.min(ah.max(300)));
        let _ = SetWindowPos(hwnd, None, area.left + (aw - w) / 2, area.top + (ah - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        apply_frame_colours(hwnd, theme);
        Ok(hwnd)
    }
}

/// Pumps this thread's messages until `ready` yields a value or `timeout` passes.
fn pump_until<T>(timeout: Duration, step: &'static str, mut ready: impl FnMut() -> Option<T>) -> WebResult<T> {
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
            MsgWaitForMultipleObjects(None, false, left.as_millis().min(50) as u32, QS_ALLINPUT);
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

type Slot<T> = Rc<RefCell<Option<WebResult<T>>>>;

fn start_web(inner: &Rc<Inner>, options: &ManagerOptions, theme: &Theme) -> WebResult<()> {
    std::fs::create_dir_all(&options.data_dir)?;
    let hwnd = inner.hwnd.get();

    let env_slot: Slot<ICoreWebView2Environment> = Rc::default();
    let sink = env_slot.clone();
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
        *sink.borrow_mut() = Some(match (result, env) {
            (Ok(()), Some(env)) => Ok(env),
            (Err(e), _) => Err(e.into()),
            (Ok(()), None) => Err(WebError::RuntimeMissing),
        });
        Ok(())
    }));
    let env_opts: ICoreWebView2EnvironmentOptions = webview2_com::CoreWebView2EnvironmentOptions::default().into();
    // SAFETY: valid strings and COM objects for the call; the loader AddRefs what it keeps.
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(options.data_dir.as_os_str()),
            &env_opts,
            &handler,
        )?;
    }
    let env = pump_until(options.timeout, "starting the browser", || env_slot.borrow_mut().take())??;

    let ctl_slot: Slot<ICoreWebView2Controller> = Rc::default();
    let sink = ctl_slot.clone();
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, ctl| {
        *sink.borrow_mut() = Some(match (result, ctl) {
            (Ok(()), Some(ctl)) => Ok(ctl),
            (Err(e), _) => Err(e.into()),
            (Ok(()), None) => Err(WebError::Timeout("creating the view")),
        });
        Ok(())
    }));
    // SAFETY: our live window and a valid handler.
    unsafe { env.CreateCoreWebView2Controller(hwnd, &handler)? };
    let controller = pump_until(options.timeout, "creating the view", || ctl_slot.borrow_mut().take())??;

    match configure(inner, &env, &controller, theme) {
        Ok(webview) => {
            *inner.web.borrow_mut() = Some(Web { env, controller, webview: webview.clone() });
            inner.resize();
            // SAFETY: valid webview on its thread.
            unsafe { webview.Navigate(&HSTRING::from(format!("{ORIGIN}/index.html")))? };
            Ok(())
        }
        Err(e) => {
            // SAFETY: closing the controller we just made.
            unsafe {
                let _ = controller.Close();
            }
            Err(e)
        }
    }
}

fn configure(
    inner: &Rc<Inner>,
    env: &ICoreWebView2Environment,
    controller: &ICoreWebView2Controller,
    theme: &Theme,
) -> WebResult<ICoreWebView2> {
    // Event closures hold a Weak so the window, not WebView2, owns `Inner`.
    let weak = Rc::downgrade(inner);
    let _ = env;
    // SAFETY: WebView2 calls on valid interfaces on their own thread; closures only run on
    // this thread.
    unsafe {
        controller.SetIsVisible(true)?;
        if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
            let bg = bg_of(theme);
            c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: bg.0, G: bg.1, B: bg.2 })?;
        }
        let webview = controller.CoreWebView2()?;
        let settings = webview.Settings()?;
        settings.SetAreDevToolsEnabled(cfg!(debug_assertions))?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(true)?;
        settings.SetIsBuiltInErrorPageEnabled(false)?;
        if let Ok(s) = settings.cast::<ICoreWebView2Settings3>() {
            // Keep copy/paste but drop reload, find, print and the like.
            s.SetAreBrowserAcceleratorKeysEnabled(false)?;
        }
        if let Ok(s) = settings.cast::<ICoreWebView2Settings4>() {
            s.SetIsPasswordAutosaveEnabled(false)?;
            s.SetIsGeneralAutofillEnabled(false)?;
        }
        if let Ok(s) = settings.cast::<ICoreWebView2Settings6>() {
            s.SetIsSwipeNavigationEnabled(false)?;
        }

        let mut token = 0i64;
        webview.AddWebResourceRequestedFilter(
            &HSTRING::from(format!("{ORIGIN}/*")),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        )?;
        let w = weak.clone();
        webview.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                match (w.upgrade(), args) {
                    (Some(inner), Some(args)) => inner.on_resource(&args),
                    _ => Ok(()),
                }
            })),
            &mut token,
        )?;
        let w = weak.clone();
        webview.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                let (Some(inner), Some(args)) = (w.upgrade(), args) else { return Ok(()) };
                // Only our own page may talk to the app.
                let mut source = PWSTR::null();
                args.Source(&mut source)?;
                let source = CoTaskMemPWSTR::from(source).to_string();
                if !matches!(serve::route(&source), Route::Asset { .. }) {
                    return Ok(());
                }
                let mut json = PWSTR::null();
                args.WebMessageAsJson(&mut json)?;
                let json = CoTaskMemPWSTR::from(json).to_string();
                inner.on_message(&json, dropped_files(&args));
                Ok(())
            })),
            &mut token,
        )?;
        webview.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                let uri = CoTaskMemPWSTR::from(uri).to_string();
                if matches!(serve::route(&uri), Route::Foreign) {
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
        Ok(webview)
    }
}

/// Paths of the `File` objects the page passed to `postMessageWithAdditionalObjects`.
fn dropped_files(args: &ICoreWebView2WebMessageReceivedEventArgs) -> Vec<String> {
    // SAFETY: COM calls on the live event args during their callback; each path string is
    // copied and freed by CoTaskMemPWSTR.
    unsafe {
        let Ok(objects) = args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>().and_then(|a| a.AdditionalObjects()) else {
            return Vec::new();
        };
        let mut count = 0;
        if objects.Count(&mut count).is_err() {
            return Vec::new();
        }
        (0..count)
            .filter_map(|i| {
                let file = objects.GetValueAtIndex(i).ok()?.cast::<ICoreWebView2File>().ok()?;
                let mut path = PWSTR::null();
                file.Path(&mut path).ok()?;
                Some(CoTaskMemPWSTR::from(path).to_string()).filter(|p| !p.is_empty())
            })
            .collect()
    }
}

/// Native file/folder picker owned by `owner`. `None` when cancelled or failed.
fn pick_path(owner: HWND, pick: PickKind) -> Option<String> {
    // SAFETY: standard IFileOpenDialog use on this STA thread; filter strings are static and
    // the returned path is freed with CoTaskMemFree after copying.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        match pick {
            PickKind::Folder => dialog.SetOptions(dialog.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?,
            PickKind::Exe => dialog
                .SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("Programs"), pszSpec: w!("*.exe") }])
                .ok()?,
            PickKind::File => dialog.SetOptions(dialog.GetOptions().ok()? | FOS_FORCEFILESYSTEM).ok()?,
        }
        dialog.Show(Some(owner)).ok()?;
        let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as _));
        path
    }
}

/// Every monitor, in virtual-desktop pixels.
pub fn monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn each(mon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the Vec passed below, alive for the whole enumeration.
        let list = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: cbSize says this is the extended struct.
        if unsafe { GetMonitorInfoW(mon, &mut info.monitorInfo) }.as_bool() {
            let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            let id = String::from_utf16_lossy(&info.szDevice[..len]);
            let number: String = id.chars().filter(char::is_ascii_digit).collect();
            let r = info.monitorInfo.rcMonitor;
            let (mut dpi, mut dpi_y) = (96, 96);
            // SAFETY: `mon` is the monitor being enumerated; on failure both stay 96.
            let _ = unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) };
            list.push(MonitorInfo {
                name: format!("Display {number}"),
                id,
                x: r.left,
                y: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                dpi,
                reserved_bottom: r.bottom - info.monitorInfo.rcWork.bottom,
            });
        }
        true.into()
    }
    let mut list: Vec<MonitorInfo> = Vec::new();
    // SAFETY: the callback only touches `list` through the LPARAM while this call runs.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM((&raw mut list) as isize));
    }
    list
}
