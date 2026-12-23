//! The worker process (`wallpaper-frame.exe --worker`), started and supervised by the UI
//! process through wf-worker. It owns everything that draws: the Direct3D device, one surface
//! per monitor behind the icons, videos, pictures, GIFs, web pages, programs, scenes and Live2D
//! models, plus the audio capture and now-playing they listen to. The UI tells it what to show
//! ([`Command`]s, replayed after a restart) and hears back what happened ([`Report`]s).
//!
//! It never shows a dialog: a modal box would stall the loop, stop the heartbeats and get the
//! worker restarted. Problems travel to the UI as reports instead.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT,
    TranslateMessage, WM_NULL, WM_QUIT,
};
use wf_fit::{Fit, Rect};
use wf_pause::{Verdict, Why};
use wf_quality::{Governor, QualityKnobs};
use wf_settings::{MonitorLayout, Settings};
use wf_worker::{Command, Report, WallpaperState, WorkerLink};

use crate::arrange::stage::Stage;
use crate::desktop;
use crate::gfx::{self, Gfx};
use crate::gpu::{Gpu, Surface};
use crate::live::{self, Live};
use crate::plan;
use crate::quality;
use crate::source::{Playback, Source};
use crate::system::{self, Monitor};
use crate::tray::{self, Cmd};
use crate::widgets::{self, Widgets};

mod arranging;

const HOUSEKEEPING_EVERY: Duration = Duration::from_secs(1);
/// Media Foundation keeps allocating for a moment after a file opens; trim after that.
const TRIM_AFTER_LOAD: Duration = Duration::from_secs(4);
/// shortcut: commands arrive on a channel that can't wake the message wait, so the loop
/// looks at least this often; give WorkerLink a wake-up hook if that latency ever matters.
const COMMAND_POLL: Duration = Duration::from_millis(100);

/// What the worker does with a batch of commands from the UI.
#[derive(Debug, Default, PartialEq)]
struct Changes {
    settings: Option<Settings>,
    wallpapers: Vec<(String, Option<String>)>,
    /// `(monitor, wallpaper the values are for, changed values)`.
    properties: Vec<(String, String, Map<String, Value>)>,
    /// `(monitor, verdict, whether widgets on it stop too)`.
    playback: Vec<(String, Verdict, bool)>,
    paused_all: Option<bool>,
    pings: Vec<u64>,
    /// Open the arrange view on this monitor.
    arrange: Option<String>,
    shutdown: bool,
}

impl Changes {
    /// Folds one command in. Payloads that don't parse are reported, not fatal.
    fn add(&mut self, cmd: Command) -> Result<(), String> {
        match cmd {
            Command::ApplySettings { settings } => {
                self.settings = Some(serde_json::from_value(settings).map_err(|e| format!("bad settings from the UI: {e}"))?);
            }
            Command::SetWallpaper { monitor, wallpaper } => {
                let path = match wallpaper {
                    None => None,
                    Some(Value::String(p)) => Some(p),
                    Some(other) => return Err(format!("bad wallpaper from the UI: {other}")),
                };
                self.wallpapers.push((monitor, path));
            }
            Command::SetProperties { monitor, properties } => {
                let entry = properties.get("entry").and_then(Value::as_str).map(str::to_string);
                let changes = properties.get("changes").and_then(Value::as_object).cloned();
                let (Some(entry), Some(changes)) = (entry, changes) else { return Err(format!("bad properties from the UI: {properties}")) };
                self.properties.push((monitor, entry, changes));
            }
            Command::SetPlayback { monitor, paused, muted, widgets_paused } => {
                self.playback.push((monitor, verdict(paused, muted), widgets_paused));
            }
            Command::Pause => self.paused_all = Some(true),
            Command::Resume => self.paused_all = Some(false),
            Command::ArrangeWidgets { monitor } => self.arrange = Some(monitor),
            Command::Ping { id } => self.pings.push(id),
            Command::Shutdown => self.shutdown = true,
        }
        Ok(())
    }
}

/// The UI's pause decision for a monitor as a wf-pause verdict (the reason doesn't matter here).
fn verdict(paused: bool, muted: bool) -> Verdict {
    match (paused, muted) {
        (true, _) => Verdict::Pause(Why::Manual),
        (false, true) => Verdict::PlayMuted,
        (false, false) => Verdict::Play,
    }
}

/// How the source for `path` should play, given what each monitor shows and its verdict:
/// paused when none of its monitors play, muted by the Mute toggle, its own sound setting,
/// or a per-app "mute" rule.
fn playback_for(path: &str, shown: &[Option<String>], verdicts: &[Verdict], settings: &Settings) -> Playback {
    let live: Vec<Verdict> = shown
        .iter()
        .enumerate()
        .filter(|(_, s)| s.as_deref() == Some(path))
        .map(|(i, _)| verdicts.get(i).copied().unwrap_or(Verdict::Play))
        .filter(|v| !matches!(v, Verdict::Pause(_)))
        .collect();
    let sound = settings.sound_for(path);
    Playback {
        paused: live.is_empty(),
        muted: settings.sound.muted || sound.muted || live.contains(&Verdict::PlayMuted),
        volume: sound.volume,
        speed: settings.speed_for(path),
    }
}

/// Whether audio capture and the now-playing watcher run: for playing web pages (both), for
/// playing scenes that react to sound or have scripts, and for running widgets.
fn listeners(web: bool, scenes: (bool, bool), widgets: wf_widgets::Needs) -> (bool, bool) {
    (web || scenes.0 || widgets.audio, web || scenes.1 || widgets.now_playing)
}

/// Everything about the current song, for a page or scene that missed the changes so far.
fn song_so_far(media: Option<&wf_media::MediaWatcher>) -> Option<(Vec<wf_web::MediaEvent>, Option<wf_media::NowPlaying>)> {
    let latest = media?.latest();
    let all = wf_media::Changes { session: true, ..Default::default() };
    Some((live::media_events(latest.as_ref(), all), latest))
}

/// What a monitor reports: nothing, still loading, or playing / paused.
fn monitor_state(shown: Option<&str>, loading: bool, verdict: Verdict) -> WallpaperState {
    match shown {
        None => WallpaperState::Stopped,
        Some(_) if loading => WallpaperState::Loading,
        Some(_) if matches!(verdict, Verdict::Pause(_)) => WallpaperState::Paused,
        Some(_) => WallpaperState::Playing,
    }
}

/// Moves a value to or from a loader thread: the D3D11 device going there, a loaded scene /
/// model coming back.
///
/// SAFETY (of the `Send` impl): the device was created with multithread protection on (see
/// `Gpu::new`), so it and its immediate context may be used from any thread. A loaded `Gfx`
/// moves to the loop thread whole, with every `Rc` it holds, and is only used there after;
/// its script runtime re-reads the stack top on each entry (rquickjs `JS_UpdateStackTop`).
struct Sendable<T>(T);
unsafe impl<T> Send for Sendable<T> {}

type Loading = Receiver<Sendable<Result<Gfx, String>>>;

pub struct Worker {
    /// Web page or program shown on each monitor.
    lives: Vec<Option<Live>>,
    // Field order matters: sources (media engines), scenes / models and surfaces drop before the GPU.
    sources: HashMap<String, Source>,
    /// Scene or Live2D model per wallpaper, drawn into every monitor that shows it.
    gfx: HashMap<String, Gfx>,
    /// Scenes and models loading on a background thread.
    loading: HashMap<String, Loading>,
    surfaces: Vec<Option<Surface>>,
    /// Desktop widgets, in front of the wallpaper windows.
    widgets: Widgets,
    /// "Arrange on real desktop", while it is open, and one that is closing.
    arranging: Option<arranging::Arranging>,
    old_stage: Option<Stage>,
    gpu: Gpu,
    /// Our hidden window: display changes and Explorer restarts arrive here.
    host: HWND,
    link: WorkerLink,
    settings: Settings,
    target: Option<desktop::Target>,
    monitors: Vec<Monitor>,
    rects: Vec<Rect>,
    fits: Vec<Fit>,
    /// What the UI wants on each monitor id, and its pause decision for each.
    wants: HashMap<String, String>,
    decided: HashMap<String, (Verdict, bool)>,
    paused_all: bool,
    /// Wallpaper shown on each monitor.
    shown: Vec<Option<String>>,
    /// Monitor needs a redraw even without a new frame.
    dirty: Vec<bool>,
    verdicts: Vec<Verdict>,
    /// Files that failed to open; not retried until the UI sends them again.
    failed: HashSet<String>,
    /// Last state reported for each monitor id.
    reported: HashMap<String, WallpaperState>,
    video_live: bool,
    all_paused: bool,
    /// System audio for web pages, scenes and the visualizer widget; only while one runs.
    capture: Option<wf_audio::LoopbackCapture>,
    next_audio: Instant,
    /// A web page or scene listens to the audio, not only a widget.
    pages_listen: bool,
    /// Now-playing for web pages, scene scripts and widgets; only while one runs.
    media: Option<wf_media::MediaWatcher>,
    next_housekeeping: Instant,
    trim_at: Option<Instant>,
    quality_ctx: wf_quality::Context,
    quality_now: wf_settings::Quality,
    knobs: QualityKnobs,
    governor: Governor,
    /// Latest system audio spectrum, for scenes that react to sound.
    spectrum: Option<[f32; 128]>,
}

/// Runs the worker until the UI says stop or goes away. Called from `main` for `--worker`.
pub fn run() {
    let Ok(link) = WorkerLink::connect_from_args() else { return };
    system::lower_priority();
    let host = match tray::create_window() {
        Ok(h) => h,
        Err(e) => return report(&link, Report::Error { message: format!("Couldn't create the wallpaper window: {}", e.message()) }),
    };
    // The UI replays its settings right after the handshake; the GPU choice is in them.
    let mut first = Changes::default();
    while first.settings.is_none() {
        link.tick();
        match link.commands().recv_timeout(COMMAND_POLL) {
            Ok(cmd) => {
                if let Err(e) = first.add(cmd) {
                    report(&link, Report::Error { message: e });
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if first.shutdown {
            return;
        }
    }
    let settings = first.settings.take().unwrap_or_default();
    let gpu = match Gpu::new(quality::gpu_policy(settings.gpu_policy)) {
        Ok(g) => g,
        Err(e) => return report(&link, Report::Error { message: format!("Couldn't start the graphics device: {}", e.message()) }),
    };
    let mut w = Worker::new(gpu, host, link, settings);
    w.reattach();
    let mut shutdown = w.apply(first);

    let mut msg = MSG::default();
    while !shutdown {
        // SAFETY: standard Win32 message pump on the thread that owns our windows.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                // WM_CLOSE (taskkill without /F) is the UI's business: it stops us properly.
                if msg.message == WM_QUIT {
                    shutdown = true;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for cmd in tray::take_commands() {
            match cmd {
                Cmd::Reattach => w.reattach(),
                Cmd::Locked(true) => w.stop_arranging(false),
                _ => {}
            }
        }
        w.link.tick();
        let mut changes = Changes::default();
        loop {
            match w.link.commands().try_recv() {
                Ok(cmd) => {
                    if let Err(e) = changes.add(cmd) {
                        w.send(Report::Error { message: e });
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    changes.shutdown = true; // the UI is gone
                    break;
                }
            }
        }
        shutdown |= w.apply(changes);

        let now = Instant::now();
        w.tick(now);
        w.render(now);
        w.report_states();

        // SAFETY: waits for the next screen refresh while something animates, otherwise sleeps
        // until input, a loader's wake-up post, or the next timer.
        unsafe {
            if w.video_live && DwmFlush().is_ok() {
                continue;
            }
            let wait = if w.video_live { Duration::from_millis(8) } else { w.idle_wait(Instant::now()).min(COMMAND_POLL) };
            let ms = wait.as_millis().min(u128::from(u32::MAX - 1)) as u32;
            let _ = MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT);
        }
    }
    w.shut_down();
}

fn report(link: &WorkerLink, r: Report) {
    let _ = link.send(&r);
}

impl Worker {
    fn new(gpu: Gpu, host: HWND, link: WorkerLink, settings: Settings) -> Self {
        let ceiling = wf_settings::Quality::default();
        let knobs = QualityKnobs::for_preset(ceiling, &wf_quality::Context::default());
        let mut w = Self {
            lives: Vec::new(),
            sources: HashMap::new(),
            gfx: HashMap::new(),
            loading: HashMap::new(),
            surfaces: Vec::new(),
            widgets: Widgets::default(),
            arranging: None,
            old_stage: None,
            gpu,
            host,
            link,
            settings,
            target: None,
            monitors: Vec::new(),
            rects: Vec::new(),
            fits: Vec::new(),
            wants: HashMap::new(),
            decided: HashMap::new(),
            paused_all: false,
            shown: Vec::new(),
            dirty: Vec::new(),
            verdicts: Vec::new(),
            failed: HashSet::new(),
            reported: HashMap::new(),
            video_live: false,
            all_paused: false,
            capture: None,
            next_audio: Instant::now(),
            pages_listen: false,
            media: None,
            next_housekeeping: Instant::now(),
            trim_at: None,
            quality_ctx: wf_quality::Context::default(),
            quality_now: ceiling,
            knobs,
            governor: Governor::new(ceiling, knobs.fps),
            spectrum: None,
        };
        w.retune();
        w
    }

    fn send(&self, r: Report) {
        report(&self.link, r);
    }

    /// Carries out a batch of commands; true when the worker should exit.
    fn apply(&mut self, c: Changes) -> bool {
        for id in c.pings {
            self.send(Report::Pong { id });
        }
        if c.shutdown {
            return true;
        }
        let mut refresh = !c.wallpapers.is_empty();
        if let Some(new) = c.settings {
            let old = std::mem::replace(&mut self.settings, new);
            let s = &self.settings;
            if old.gpu_policy != s.gpu_policy {
                self.switch_gpu();
            } else if (old.quality_mode, old.quality, old.fps_cap) != (s.quality_mode, s.quality, s.fps_cap) {
                self.retune();
            }
            refresh = true;
        }
        for (monitor, path) in c.wallpapers {
            match path {
                Some(p) => {
                    self.failed.remove(&p); // sent again: the user wants another try
                    self.wants.insert(monitor, p);
                }
                None => {
                    self.wants.remove(&monitor);
                }
            }
        }
        let playback = !c.playback.is_empty() || c.paused_all.is_some();
        self.decided.extend(c.playback.into_iter().map(|(m, v, hidden)| (m, (v, hidden))));
        if let Some(p) = c.paused_all {
            self.paused_all = p;
        }
        if refresh {
            self.refresh();
        } else if playback {
            self.update_verdicts();
            self.apply_playback(Instant::now());
        }
        for (monitor, entry, changes) in c.properties {
            let Some(i) = self.monitors.iter().position(|m| m.id == monitor) else { continue };
            if !self.shown.get(i).cloned().flatten().is_some_and(|p| p.eq_ignore_ascii_case(&entry)) {
                continue; // that monitor shows something else by now
            }
            if let Some(l) = self.lives.get(i).and_then(Option::as_ref) {
                l.send_properties(&changes);
            }
            let path = self.shown[i].clone().unwrap_or_default();
            if let Some(g) = self.gfx.get_mut(&path) {
                g.set_values(&self.settings.property_values);
            }
        }
        if let Some(monitor) = c.arrange {
            self.arrange(&monitor);
        }
        false
    }

    /// Works out the preset (Auto's pick or the fixed one) from the GPU, monitors and power,
    /// restarts the frame-time governor under it and tells the UI.
    fn retune(&mut self) {
        let ctx = wf_quality::Context {
            gpu: self.gpu.adapter.clone(),
            monitors: wf_quality::monitors(),
            power: wf_quality::power(),
            fps_cap: self.settings.fps_cap,
        };
        let ceiling = quality::mode(&self.settings).resolve(&ctx);
        self.quality_ctx = ctx;
        self.set_quality(ceiling);
        self.governor = Governor::new(ceiling, self.knobs.fps);
    }

    /// Applies a preset's knobs to everything running. Image decode sizes follow on the next refresh.
    fn set_quality(&mut self, q: wf_settings::Quality) {
        self.quality_now = q;
        self.knobs = QualityKnobs::for_preset(q, &self.quality_ctx);
        for l in self.lives.iter().flatten() {
            l.set_fps(self.knobs.web_fps);
        }
        for src in self.sources.values_mut() {
            src.set_limits(self.knobs.video_max_height, self.knobs.fps);
        }
        self.send(Report::Quality { preset: quality::label(q).into(), adapter: self.gpu.adapter_name() });
    }

    /// Recreates the graphics device on the adapter the settings ask for, and everything on it.
    fn switch_gpu(&mut self) {
        self.stop_arranging(false);
        self.old_stage = None;
        self.gfx.clear();
        self.loading.clear();
        self.sources.clear();
        self.surfaces.clear();
        self.widgets.clear();
        match Gpu::new(quality::gpu_policy(self.settings.gpu_policy)) {
            Ok(g) => self.gpu = g,
            Err(e) => self.send(Report::Error { message: format!("Couldn't switch the graphics card: {}", e.message()) }),
        }
        self.retune();
        self.reattach();
    }

    /// Recreates one wallpaper window per monitor behind the desktop icons.
    fn reattach(&mut self) {
        self.stop_arranging(false);
        self.old_stage = None;
        self.lives.clear();
        self.surfaces.clear();
        self.widgets.clear();
        self.target = desktop::find_target();
        let Some(target) = self.target else {
            self.send(Report::Error { message: "Couldn't find the Windows desktop to draw on.".into() });
            return;
        };
        self.monitors = system::monitors();
        let mut problems = Vec::new();
        self.surfaces = self
            .monitors
            .iter()
            .map(|m| {
                let hwnd = desktop::create_window(target, m.rect, false)?;
                let (w, h) = ((m.rect.right - m.rect.left) as u32, (m.rect.bottom - m.rect.top) as u32);
                match self.gpu.surface(hwnd, w, h) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        // SAFETY: our own window, which has no swap chain to outlive it.
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                        }
                        problems.push(format!("Couldn't draw on a monitor: {}", e.message()));
                        None
                    }
                }
            })
            .collect();
        for message in problems {
            self.send(Report::Error { message });
        }
        self.refresh();
    }

    fn update_verdicts(&mut self) {
        self.verdicts = self
            .monitors
            .iter()
            .map(|m| if self.paused_all { Verdict::Pause(Why::Manual) } else { self.decided.get(&m.id).map_or(Verdict::Play, |d| d.0) })
            .collect();
    }

    /// A wallpaper that can't be shown: tell the UI (which stops sending it) and drop it here.
    fn fail(&mut self, path: &str, message: String) {
        self.failed.insert(path.to_string());
        for (m, shown) in self.monitors.iter().zip(&self.shown) {
            if shown.as_deref() == Some(path) {
                let detail = Some(path.to_string());
                report(&self.link, Report::WallpaperState { monitor: m.id.clone(), state: WallpaperState::Failed, detail });
            }
        }
        self.send(Report::Error { message });
    }

    /// Works out what every monitor shows, opening and closing sources to match.
    fn refresh(&mut self) {
        let now = Instant::now();
        let s = &self.settings;
        self.rects = self
            .monitors
            .iter()
            .map(|m| Rect::new(m.rect.left, m.rect.top, m.rect.right - m.rect.left, m.rect.bottom - m.rect.top))
            .collect();
        self.fits = self
            .monitors
            .iter()
            .map(|m| plan::fit(if s.layout == MonitorLayout::Span { s.fit } else { s.fit_for(&m.id) }))
            .collect();
        let mut shown: Vec<Option<String>> =
            self.monitors.iter().map(|m| self.wants.get(&m.id).filter(|p| !self.failed.contains(*p)).cloned()).collect();
        self.shown = shown.clone(); // `fail` looks here for the monitors to report
        self.update_verdicts();

        self.sync_lives(&shown);
        self.sync_gfx(&shown);
        let mut keep = HashMap::new();
        for (path, group) in plan::group(&shown) {
            if live::live_kind(&path).is_some() || gfx::kind(&path).is_some() {
                continue;
            }
            let cap = plan::decode_cap(self.settings.layout, &self.fits, &self.rects, &group)
                .map(|c| quality::texture_cap(c, self.knobs.max_texture_size));
            let reused = self.sources.remove(&path).filter(|src| src.decoded_with().is_none_or(|c| c == cap));
            let source = match reused {
                Some(src) => Some(src),
                None => match Source::open(&self.gpu, &path, cap) {
                    Ok(src) => {
                        self.trim_at = Some(now + TRIM_AFTER_LOAD);
                        Some(src)
                    }
                    Err(e) => {
                        self.fail(&path, format!("Couldn't open {path}:\n{e}"));
                        None
                    }
                },
            };
            if let Some(mut src) = source {
                src.set_limits(self.knobs.video_max_height, self.knobs.fps);
                keep.insert(path, src);
            }
        }
        self.sources = keep; // drops sources nobody shows any more
        for (slot, live) in shown.iter_mut().zip(&self.lives) {
            let drawn = |p: &String| self.sources.contains_key(p) || self.gfx.contains_key(p) || self.loading.contains_key(p);
            if slot.as_ref().is_some_and(|p| !drawn(p)) && live.is_none() {
                *slot = None;
            }
        }
        // Monitors with nothing to show keep the normal Windows wallpaper; monitors showing a
        // page or program hide the picture surface behind it.
        let mut hid = false;
        for ((surface, path), live) in self.surfaces.iter().zip(&shown).zip(&self.lives) {
            if let Some(surface) = surface {
                hid |= desktop::set_visible(surface.hwnd, path.is_some() && live.is_none());
            }
        }
        if hid && let Some(t) = self.target {
            desktop::refresh(t.parent);
        }
        self.shown = shown;
        self.dirty = vec![true; self.monitors.len()];
        self.sync_widgets();
        self.apply_playback(now);
    }

    /// Opens / closes the web page or program each monitor shows. Kept when the same
    /// wallpaper stays on a monitor of the same size.
    fn sync_lives(&mut self, shown: &[Option<String>]) {
        let n = self.monitors.len();
        self.lives.truncate(n);
        self.lives.resize_with(n, || None);
        for i in 0..n {
            let rect = self.monitors[i].rect;
            let want = shown.get(i).cloned().flatten().filter(|p| live::live_kind(p).is_some());
            if let (Some(l), Some(p)) = (&self.lives[i], &want)
                && &l.path == p
                && l.rect == rect
            {
                continue;
            }
            self.lives[i] = None;
            let (Some(path), Some(target)) = (want, self.target) else { continue };
            let Some(what) = live::live_kind(&path) else { continue };
            if self.failed.contains(&path) {
                continue;
            }
            // Programs were approved in the UI before it sent them.
            let muted = self.settings.sound.muted || self.settings.sound_for(&path).muted;
            match Live::open(what, &path, target, rect, (self.settings.fps_cap, muted), &self.settings.property_values) {
                Ok(l) => {
                    // Pages that start while now-playing already runs get the current state.
                    if let Some((events, _)) = song_so_far(self.media.as_ref()) {
                        l.send_media(&events);
                    }
                    self.lives[i] = Some(l);
                    self.trim_at = Some(Instant::now() + TRIM_AFTER_LOAD);
                }
                Err(e) => {
                    let is_scene = gfx::kind(&path) == Some(gfx::What::Scene);
                    let message = load_error(&path, &e.to_string(), is_scene && wf_render::find_stock_assets().is_none());
                    self.fail(&path, message);
                }
            }
        }
    }

    /// Drops scenes / models nobody shows and starts loading new ones on a background thread,
    /// so a big scene never stalls this loop (or its heartbeats).
    fn sync_gfx(&mut self, shown: &[Option<String>]) {
        let wanted: HashSet<String> = shown.iter().flatten().filter(|p| gfx::kind(p).is_some()).cloned().collect();
        self.gfx.retain(|p, _| wanted.contains(p));
        self.loading.retain(|p, _| wanted.contains(p)); // a load nobody waits for ends on its own thread
        for path in wanted {
            if self.gfx.contains_key(&path) || self.loading.contains_key(&path) || self.failed.contains(&path) {
                continue;
            }
            // The biggest monitor showing it; each monitor's draw follows its own size anyway.
            let size = shown
                .iter()
                .zip(&self.monitors)
                .filter(|(s, _)| s.as_ref() == Some(&path))
                .map(|(_, m)| ((m.rect.right - m.rect.left).max(1) as u32, (m.rect.bottom - m.rect.top).max(1) as u32))
                .max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))
                .unwrap_or((1, 1));
            let job = Sendable((
                self.gpu.device.clone(),
                path.clone(),
                quality::scene_quality(self.quality_now),
                self.settings.property_values.clone(),
                self.host.0 as isize,
            ));
            let (tx, rx) = mpsc::channel();
            let spawned = std::thread::Builder::new().name("scene load".into()).spawn(move || {
                let Sendable((device, path, q, values, wake)) = job;
                let cache = wf_manager::guard::data_root().join("sounds");
                let loaded = Gfx::open(&device, &path, size, q, &values, &cache);
                let _ = tx.send(Sendable(loaded));
                // SAFETY: a no-op post to our own hidden window so the loop wakes; fails harmlessly if it's gone.
                unsafe {
                    let _ = PostMessageW(Some(HWND(wake as _)), WM_NULL, WPARAM(0), LPARAM(0));
                }
            });
            match spawned {
                Ok(_) => _ = self.loading.insert(path, rx),
                Err(e) => {
                    let is_scene = gfx::kind(&path) == Some(gfx::What::Scene);
                    let message = load_error(&path, &e.to_string(), is_scene && wf_render::find_stock_assets().is_none());
                    self.fail(&path, message);
                }
            }
        }
    }

    /// Scenes and models that finished loading.
    fn take_loaded(&mut self) {
        let mut done = Vec::new();
        for (path, rx) in &self.loading {
            match rx.try_recv() {
                Ok(Sendable(r)) => done.push((path.clone(), r)),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => done.push((path.clone(), Err("the loader stopped".into()))),
            }
        }
        if done.is_empty() {
            return;
        }
        for (path, result) in done {
            self.loading.remove(&path);
            match result {
                Ok(mut g) => {
                    g.set_values(&self.settings.property_values); // in case they changed meanwhile
                    if let Some((events, now)) = song_so_far(self.media.as_ref()) {
                        g.queue_media(&events, now.as_ref().and_then(|n| n.art.as_ref()));
                    }
                    self.gfx.insert(path, g);
                    self.trim_at = Some(Instant::now() + TRIM_AFTER_LOAD);
                }
                Err(e) => {
                    let is_scene = gfx::kind(&path) == Some(gfx::What::Scene);
                    let message = load_error(&path, &e.to_string(), is_scene && wf_render::find_stock_assets().is_none());
                    self.fail(&path, message);
                }
            }
        }
        self.refresh();
    }

    /// Pushes pause / sound / speed to every source from the monitors that show it.
    fn apply_playback(&mut self, now: Instant) {
        let was_paused = self.all_paused;
        self.video_live = false;
        self.all_paused = true;
        for (path, src) in &mut self.sources {
            let state = playback_for(path, &self.shown, &self.verdicts, &self.settings);
            src.apply(state, now);
            self.video_live |= src.is_video() && !state.paused;
            self.all_paused &= state.paused;
        }
        for (i, l) in self.lives.iter_mut().enumerate() {
            let Some(l) = l else { continue };
            let verdict = self.verdicts.get(i).copied().unwrap_or(Verdict::Play);
            let paused = matches!(verdict, Verdict::Pause(_));
            let muted = self.settings.sound.muted || self.settings.sound_for(&l.path).muted || verdict == Verdict::PlayMuted;
            // Paused pages aren't told about songs, so they catch up when they go on.
            if l.is_paused()
                && !paused
                && let Some((events, _)) = song_so_far(self.media.as_ref())
            {
                l.send_media(&events);
            }
            l.apply(paused, muted, self.settings.speed_for(&l.path));
            self.all_paused &= paused;
        }
        for (path, g) in &mut self.gfx {
            let state = playback_for(path, &self.shown, &self.verdicts, &self.settings);
            if g.is_paused()
                && !state.paused
                && let Some((events, now)) = song_so_far(self.media.as_ref())
            {
                g.queue_media(&events, now.as_ref().and_then(|n| n.art.as_ref()));
            }
            g.apply(state.paused, state.muted, state.volume, state.speed);
            self.video_live |= !state.paused; // frames are paced by the display, like video
            self.all_paused &= state.paused;
        }
        let around = |id: &str| {
            let verdict = self.monitors.iter().position(|m| m.id == id).and_then(|i| self.verdicts.get(i)).copied();
            widgets::conditions(verdict.unwrap_or(Verdict::Play), self.decided.get(id).is_some_and(|d| d.1))
        };
        self.widgets.set_conditions(around, now);
        self.sync_listeners(now);
        if self.all_paused && !was_paused {
            system::trim_memory();
        }
    }

    /// Matches the widgets on the desktop to the settings, and keeps them in front of the
    /// wallpaper windows.
    fn sync_widgets(&mut self) {
        let Some(target) = self.target else { return };
        let (list, stage) = match &self.arranging {
            Some(a) => (a.board.widgets(), Some((a.board.monitor().id.as_str(), &a.stage.widgets))),
            None => (self.settings.widgets.as_slice(), None),
        };
        self.widgets.sync(&self.gpu, target, &self.monitors, list, stage);
        desktop::keep_in_front(&self.widgets.windows(), target);
    }

    /// Once a second while there are widgets: in front of the wallpapers, and laid out for the
    /// monitors' current scaling and taskbar.
    fn look_after_widgets(&mut self) {
        let (windows, Some(target)) = (self.widgets.windows(), self.target) else { return };
        if windows.is_empty() && self.arranging.is_none() {
            return;
        }
        desktop::keep_in_front(&windows, target);
        self.widgets.retry();
        let now = system::monitors();
        // Moved, resized, new and gone monitors arrive as a display change, which recreates everything.
        let same = now.len() == self.monitors.len() && now.iter().zip(&self.monitors).all(|(a, b)| (&a.id, a.rect) == (&b.id, b.rect));
        if same && now != self.monitors {
            self.monitors = now;
            self.stop_arranging(false); // it was laid out for the old ones
            self.sync_widgets();
        }
    }

    /// Starts audio capture and now-playing while a web page, scene or widget that wants them runs.
    fn sync_listeners(&mut self, now: Instant) {
        let web = live::listeners_wanted(self.lives.iter().flatten().map(|l| (l.what(), l.is_paused())));
        let playing = || self.gfx.values().filter(|g| !g.is_paused());
        let scenes = (playing().any(|g| g.audio), playing().any(|g| g.scripts));
        self.pages_listen = web || scenes.0;
        let (audio, media) = listeners(web, scenes, self.widgets.needs());
        if !audio {
            self.capture = None; // dropping stops and joins the threads
            self.spectrum = None;
        } else if self.capture.is_none() {
            self.capture = wf_audio::LoopbackCapture::start().ok();
            self.next_audio = now;
        }
        if !media {
            self.media = None;
        } else if self.media.is_none() {
            self.media = Some(wf_media::MediaWatcher::start(Duration::from_millis(500)));
            self.widgets.media_started(now);
        }
    }

    /// Feeds playing web pages, scenes and widgets the audio spectrum and now-playing changes.
    fn feed_pages(&mut self, now: Instant) {
        if let Some(c) = &self.capture
            && now >= self.next_audio
        {
            let spectrum = c.latest_spectrum();
            // In silence a widget alone needs no quick updates.
            let quiet = self.widgets.hear(&spectrum) && !self.pages_listen;
            self.next_audio = now + if quiet { COMMAND_POLL } else { live::AUDIO_EVERY };
            for l in self.lives.iter().flatten().filter(|l| !l.is_paused()) {
                l.send_audio(&spectrum);
            }
            self.spectrum = Some(spectrum);
        }
        if let Some(m) = &self.media {
            for ev in m.events().try_iter() {
                self.widgets.media_changed();
                let events = live::media_events(ev.now.as_ref(), ev.changes);
                for l in self.lives.iter().flatten().filter(|l| !l.is_paused()) {
                    l.send_media(&events);
                }
                for g in self.gfx.values_mut().filter(|g| !g.is_paused()) {
                    g.queue_media(&events, ev.now.as_ref().and_then(|n| n.art.as_ref()));
                }
            }
        }
    }

    /// Timers: housekeeping, loaded scenes, scene sounds, delayed memory trim, playback errors.
    fn tick(&mut self, now: Instant) {
        self.tick_arranging();
        if now >= self.next_housekeeping {
            self.next_housekeeping = now + HOUSEKEEPING_EVERY;
            if let Some(t) = self.target {
                for s in self.surfaces.iter().flatten() {
                    desktop::keep_behind_icons(s.hwnd, t);
                }
                for l in self.lives.iter().flatten() {
                    desktop::keep_behind_icons(l.hwnd(), t);
                }
            }
            self.look_after_widgets();
            // shortcut: Auto follows the power state only here, once a second; listen for
            // WM_POWERBROADCAST power-source changes if that lags noticeably.
            if self.settings.quality_mode == wf_settings::QualityMode::Auto && wf_quality::power() != self.quality_ctx.power {
                self.retune();
            }
        }
        self.take_loaded();
        self.feed_pages(now);
        for g in self.gfx.values_mut() {
            g.tick_sounds(now);
        }
        if self.trim_at.is_some_and(|t| now >= t) {
            self.trim_at = None;
            system::trim_memory();
        }
        let broken: Vec<String> = self.sources.iter().filter(|(_, s)| s.take_failure()).map(|(p, _)| p.clone()).collect();
        if !broken.is_empty() {
            for p in &broken {
                self.fail(p, format!("Windows can't play this video:\n{p}\n\nTry an MP4 (H.264 or HEVC)."));
            }
            self.refresh();
        }
    }

    /// Tells the UI about monitors whose state changed.
    fn report_states(&mut self) {
        for (i, m) in self.monitors.iter().enumerate() {
            let shown = self.shown.get(i).cloned().flatten();
            let loading = shown.as_ref().is_some_and(|p| self.loading.contains_key(p));
            let state = monitor_state(shown.as_deref(), loading, self.verdicts.get(i).copied().unwrap_or(Verdict::Play));
            if self.reported.get(&m.id) != Some(&state) {
                self.reported.insert(m.id.clone(), state);
                report(&self.link, Report::WallpaperState { monitor: m.id.clone(), state, detail: shown });
            }
        }
    }

    /// Draws new frames, and monitors that need a redraw. Paused monitors keep their last frame.
    fn render(&mut self, now: Instant) {
        let mut fresh = HashSet::new();
        for (path, src) in &mut self.sources {
            if src.update(&self.gpu, now) {
                fresh.insert(path.clone());
            }
        }
        for (i, surface) in self.surfaces.iter().enumerate() {
            let Some(surface) = surface else { continue };
            let path = self.shown.get(i).cloned().flatten();
            if path.as_deref().is_some_and(|p| gfx::kind(p).is_some()) {
                continue; // drawn below; while it loads the previous picture stays
            }
            let playing = !matches!(self.verdicts.get(i), Some(Verdict::Pause(_)));
            let new_frame = path.as_ref().is_some_and(|p| fresh.contains(p));
            if !(self.dirty[i] || (new_frame && playing)) {
                continue;
            }
            let source = path.as_ref().and_then(|p| self.sources.get(p));
            let picture = source.and_then(|s| {
                Some((s.bitmap()?, plan::placement(self.settings.layout, &self.fits, &self.rects, i, s.size()?)))
            });
            if source.is_some() && picture.is_none() {
                continue; // first video frame not decoded yet: keep what's there instead of flashing black
            }
            let _ = self.gpu.draw(surface, picture);
            self.dirty[i] = false;
        }
        self.render_gfx(now);
        self.widgets.update(&self.gpu, now, self.media.as_ref());
        self.render_arranging();
    }

    /// Scenes and models whose next frame is due, each drawn once per monitor showing it;
    /// frame times feed the governor.
    fn render_gfx(&mut self, now: Instant) {
        if !self.gfx.values().any(|g| g.next_due().is_some_and(|t| t <= now)) {
            return;
        }
        let mut cursor = windows::Win32::Foundation::POINT::default();
        // SAFETY: read-only cursor query.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cursor) };
        let frame = gfx::Frame {
            cursor,
            desktop_down: desktop::pressed_on_desktop(cursor),
            audio: self.spectrum.as_ref(),
            fps: self.knobs.fps,
            render_scale: self.knobs.render_scale,
        };
        let mut work = Vec::new();
        for (path, g) in &mut self.gfx {
            let targets: Vec<(&Surface, windows::Win32::Foundation::RECT)> = self
                .shown
                .iter()
                .zip(&self.surfaces)
                .zip(&self.monitors)
                .filter(|((s, _), _)| s.as_ref() == Some(path))
                .filter_map(|((_, surface), m)| Some((surface.as_ref()?, m.rect)))
                .collect();
            work.extend(g.frame(&self.gpu, &targets, now, &frame));
        }
        for w in work {
            if let Some(q) = self.governor.observe(w) {
                self.set_quality(q);
            }
        }
    }

    /// How long the loop may sleep before a timer needs it.
    fn idle_wait(&self, now: Instant) -> Duration {
        let mut next = self.next_housekeeping;
        let timers = [self.trim_at, self.widgets.next_due(), self.capture.as_ref().map(|_| self.next_audio)];
        let frames = self.gfx.values().flat_map(|g| [g.next_due(), g.next_sound()]).flatten();
        for t in timers.into_iter().flatten().chain(self.sources.values().filter_map(Source::next_due)).chain(frames) {
            next = next.min(t);
        }
        next.saturating_duration_since(now)
    }

    /// Removes our windows so the normal wallpaper shows again.
    fn shut_down(&mut self) {
        self.arranging = None;
        self.old_stage = None;
        self.capture = None;
        self.media = None;
        self.lives.clear(); // closes pages and programs
        self.gfx.clear();
        self.loading.clear();
        self.sources.clear();
        self.surfaces.clear();
        self.widgets.clear();
        if let Some(t) = self.target {
            desktop::refresh(t.parent);
        }
    }
}

/// What to tell the user when a scene or model can't load. A scene without Wallpaper
/// Engine's stock files says so instead of showing the loader's error.
fn load_error(path: &str, error: &str, scene_without_stock: bool) -> String {
    if scene_without_stock {
        format!("This scene needs Wallpaper Engine's files, which aren't installed:\n{path}")
    } else {
        format!("Couldn't open {path}:\n{error}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wf_settings::SoundTweak;

    #[test]
    fn scene_load_errors_name_missing_wallpaper_engine_files() {
        let msg = load_error(r"C:\w\scene.pkg", "materials/x.json not found", true);
        assert!(msg.starts_with("This scene needs Wallpaper Engine's files") && !msg.contains("materials"), "{msg}");
        assert_eq!(load_error("a.model3.json", "bad", false), "Couldn't open a.model3.json:\nbad");
    }

    fn shown(v: &[Option<&str>]) -> Vec<Option<String>> {
        v.iter().map(|s| s.map(str::to_string)).collect()
    }

    #[test]
    fn player_pauses_only_when_all_its_monitors_pause() {
        let s = Settings::default();
        let on = shown(&[Some("a.mp4"), Some("a.mp4"), Some("b.mp4")]);
        let v = [Verdict::Pause(Why::Fullscreen), Verdict::Play, Verdict::Pause(Why::Fullscreen)];
        assert!(!playback_for("a.mp4", &on, &v, &s).paused);
        assert!(playback_for("b.mp4", &on, &v, &s).paused);
        // Before the first decision there are no verdicts yet: play.
        assert!(!playback_for("b.mp4", &on, &[], &s).paused);
    }

    #[test]
    fn mute_comes_from_toggle_tweak_or_app_rule() {
        let mut s = Settings::default();
        let on = shown(&[Some("a.mp4")]);
        let p = playback_for("a.mp4", &on, &[Verdict::Play], &s);
        assert_eq!((p.muted, p.volume, p.speed), (false, 50, 1.0));
        assert!(playback_for("a.mp4", &on, &[Verdict::PlayMuted], &s).muted);
        s.set_sound_tweak("a.mp4", SoundTweak { muted: Some(true), volume: Some(80) });
        let p = playback_for("a.mp4", &on, &[Verdict::Play], &s);
        assert_eq!((p.muted, p.volume), (true, 80));
        s.set_sound_tweak("a.mp4", SoundTweak { muted: Some(false), volume: None });
        s.sound.muted = true;
        s.speed = 1.5;
        let p = playback_for("a.mp4", &on, &[Verdict::Play], &s);
        assert!(p.muted, "the Mute toggle silences everything");
        assert_eq!(p.speed, 1.5);
    }

    #[test]
    fn commands_become_one_batch_of_changes() {
        let mut c = Changes::default();
        let s = Settings { fps_cap: 15, ..Settings::default() };
        c.add(Command::ApplySettings { settings: serde_json::to_value(&s).unwrap() }).unwrap();
        c.add(Command::SetWallpaper { monitor: "A".into(), wallpaper: Some(json!(r"C:\v.mp4")) }).unwrap();
        c.add(Command::SetWallpaper { monitor: "B".into(), wallpaper: None }).unwrap();
        c.add(Command::SetPlayback { monitor: "A".into(), paused: true, muted: false, widgets_paused: true }).unwrap();
        c.add(Command::SetPlayback { monitor: "B".into(), paused: false, muted: true, widgets_paused: false }).unwrap();
        let props = json!({ "entry": r"C:\w\index.html", "changes": { "speed": { "value": 2 } } });
        c.add(Command::SetProperties { monitor: "A".into(), properties: props }).unwrap();
        c.add(Command::Ping { id: 4 }).unwrap();
        c.add(Command::ArrangeWidgets { monitor: "B".into() }).unwrap();
        assert_eq!(c.arrange.as_deref(), Some("B"));
        assert_eq!(c.settings, Some(s));
        assert_eq!(c.wallpapers, [("A".to_string(), Some(r"C:\v.mp4".to_string())), ("B".to_string(), None)]);
        assert_eq!(c.playback, [("A".to_string(), Verdict::Pause(Why::Manual), true), ("B".to_string(), Verdict::PlayMuted, false)]);
        assert_eq!(c.properties[0].1, r"C:\w\index.html");
        assert_eq!(c.properties[0].2.get("speed"), Some(&json!({ "value": 2 })));
        assert_eq!((c.pings.as_slice(), c.shutdown), (&[4][..], false));
        c.add(Command::Shutdown).unwrap();
        assert!(c.shutdown);
    }

    #[test]
    fn listeners_run_only_for_whoever_needs_them() {
        use wf_widgets::Needs;
        let none = Needs::default();
        assert_eq!(listeners(false, (false, false), none), (false, false));
        assert_eq!(listeners(true, (false, false), none), (true, true));
        assert_eq!(listeners(false, (true, false), none), (true, false));
        assert_eq!(listeners(false, (false, true), none), (false, true));
        assert_eq!(listeners(false, (false, false), Needs { audio: true, ..none }), (true, false));
        assert_eq!(listeners(false, (false, false), Needs { now_playing: true, ..none }), (false, true));
        let sampled = Needs { system: true, network: true, battery: true, ..none };
        assert_eq!(listeners(false, (false, false), sampled), (false, false));
    }

    #[test]
    fn malformed_payloads_are_refused_not_fatal() {
        let mut c = Changes::default();
        assert!(c.add(Command::ApplySettings { settings: json!("nope") }).is_err());
        assert!(c.add(Command::SetWallpaper { monitor: "A".into(), wallpaper: Some(json!(5)) }).is_err());
        assert!(c.add(Command::SetProperties { monitor: "A".into(), properties: json!({}) }).is_err());
        assert_eq!(c, Changes::default());
    }

    #[test]
    fn monitors_report_what_they_are_doing() {
        assert_eq!(monitor_state(None, false, Verdict::Play), WallpaperState::Stopped);
        assert_eq!(monitor_state(Some("s.json"), true, Verdict::Play), WallpaperState::Loading);
        assert_eq!(monitor_state(Some("a.mp4"), false, Verdict::Pause(Why::Fullscreen)), WallpaperState::Paused);
        assert_eq!(monitor_state(Some("a.mp4"), false, Verdict::PlayMuted), WallpaperState::Playing);
    }
}
