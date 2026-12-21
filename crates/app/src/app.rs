//! The running app: settings, monitors, sources, pause state, and what each command does.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use wf_fit::{Fit, Rect};
use wf_pause::{Policy, Reach, Verdict};
use wf_quality::{Governor, QualityKnobs};
use wf_settings::{AppAction, FullscreenScope, MonitorLayout, Settings};
use wf_system::hotkeys::{self, HotkeyAction, Hotkeys};
use wf_system::startup;

use crate::gfx::{self, Gfx};
use crate::gpu::{Gpu, Surface};
use crate::library::{self, Entry};
use crate::live::{self, Approvals, Live, What};
use crate::plan::{self, ALL_SCREENS};
use crate::playlist::{Playlists, Rng};
use crate::quality;
use crate::source::{Playback, Source};
use crate::system::{self, Monitor};
use crate::tray::{self, Cmd, MenuState, Pick};
use crate::desktop;

mod hub;

const PROBE_EVERY: Duration = Duration::from_secs(1);
/// Media Foundation keeps allocating for a moment after a file opens; trim after that.
const TRIM_AFTER_LOAD: Duration = Duration::from_secs(4);

pub struct App {
    /// Web page or program shown on each monitor (outside the shared-source path).
    lives: Vec<Option<Live>>,
    // Field order matters: sources (media engines), scenes / models and surfaces drop before the GPU.
    sources: HashMap<String, Source>,
    /// Scene or Live2D model drawn on each monitor.
    gfx: Vec<Option<Gfx>>,
    surfaces: Vec<Option<Surface>>,
    gpu: Gpu,
    tray: HWND,
    pub settings: Settings,
    settings_path: Option<PathBuf>,
    target: Option<desktop::Target>,
    monitors: Vec<Monitor>,
    rects: Vec<Rect>,
    fits: Vec<Fit>,
    /// Wallpaper shown on each monitor.
    shown: Vec<Option<String>>,
    /// Monitor needs a redraw even without a new frame.
    dirty: Vec<bool>,
    verdicts: Vec<Verdict>,
    /// Files that failed to open; not retried until picked again.
    failed: HashSet<String>,
    user_paused: bool,
    locked: bool,
    display_off: bool,
    video_live: bool,
    all_paused: bool,
    playlists: Playlists,
    rng: Rng,
    library: Option<Vec<Entry>>,
    library_scan: Option<Receiver<library::Scan>>,
    /// Everything the last scan found, and the manager's view of it.
    catalog: Vec<wf_library::Item>,
    infos: Vec<wf_manager::ipc::WallpaperInfo>,
    hub: hub::Hub,
    hotkeys: Option<Hotkeys>,
    approvals: Approvals,
    /// System audio for web pages; only while one plays.
    capture: Option<wf_audio::LoopbackCapture>,
    next_audio: Instant,
    /// Now-playing for web pages; only while one plays.
    media: Option<wf_media::MediaWatcher>,
    next_probe: Instant,
    trim_at: Option<Instant>,
    /// What presets look at, the preset in effect, and its knobs.
    quality_ctx: wf_quality::Context,
    quality_now: wf_settings::Quality,
    knobs: QualityKnobs,
    governor: Governor,
    adapters: Vec<wf_quality::AdapterInfo>,
    /// Latest system audio spectrum, for scenes that react to sound.
    spectrum: Option<[f32; 128]>,
    /// Set when the loop should end (e.g. to finish installing an update).
    pub exit: bool,
}

impl App {
    pub fn new(gpu: Gpu, tray: HWND, settings: Settings, settings_path: Option<PathBuf>) -> Self {
        let hotkeys = settings.hotkeys.then(|| hotkeys::register(Some(tray)));
        let scan = library::scan_in_background(settings.library_folders.clone());
        let approvals = Approvals::load(settings_path.as_ref().and_then(|p| Some(p.parent()?.join("approved-apps.json"))));
        let ceiling = wf_settings::Quality::default();
        let knobs = QualityKnobs::for_preset(ceiling, &wf_quality::Context::default());
        let mut app = Self {
            lives: Vec::new(),
            sources: HashMap::new(),
            gfx: Vec::new(),
            surfaces: Vec::new(),
            gpu,
            tray,
            settings,
            settings_path,
            target: None,
            monitors: Vec::new(),
            rects: Vec::new(),
            fits: Vec::new(),
            shown: Vec::new(),
            dirty: Vec::new(),
            verdicts: Vec::new(),
            failed: HashSet::new(),
            user_paused: false,
            locked: false,
            display_off: false,
            video_live: false,
            all_paused: false,
            playlists: Playlists::default(),
            rng: Rng::from_clock(),
            library: None,
            library_scan: Some(scan),
            catalog: Vec::new(),
            infos: Vec::new(),
            hub: hub::Hub::new(tray),
            hotkeys,
            approvals,
            capture: None,
            next_audio: Instant::now(),
            media: None,
            next_probe: Instant::now(),
            trim_at: None,
            quality_ctx: wf_quality::Context::default(),
            quality_now: ceiling,
            knobs,
            governor: Governor::new(ceiling, knobs.fps),
            adapters: Vec::new(),
            spectrum: None,
            exit: false,
        };
        app.playlists.sync(&app.settings, &mut app.rng, Instant::now());
        app.retune();
        app
    }

    /// Works out the preset (Auto's pick or the fixed one) from the GPU, monitors and power,
    /// and restarts the frame-time governor under it.
    pub fn retune(&mut self) {
        let ctx = wf_quality::Context {
            gpu: self.gpu.adapter.clone(),
            monitors: wf_quality::monitors(),
            power: wf_quality::power(),
            fps_cap: self.settings.fps_cap,
        };
        self.adapters = wf_quality::list_adapters().unwrap_or_default().into_iter().filter(|a| !a.software).collect();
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
    }

    /// Recreates the graphics device on the adapter the settings ask for, and everything on it.
    pub fn switch_gpu(&mut self) {
        self.gfx.clear();
        self.sources.clear();
        self.surfaces.clear();
        match Gpu::new(quality::gpu_policy(self.settings.gpu_policy)) {
            Ok(g) => self.gpu = g,
            Err(e) => system::message(&format!("Couldn't switch the graphics card: {}", e.message()), true),
        }
        self.retune();
        self.reattach();
    }

    /// Recreates one wallpaper window per monitor behind the desktop icons.
    pub fn reattach(&mut self) {
        self.lives.clear();
        self.surfaces.clear();
        self.target = desktop::find_target();
        let Some(target) = self.target else {
            system::message("Couldn't find the Windows desktop to draw on.", true);
            return;
        };
        self.monitors = system::monitors();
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
                        system::message(&format!("Couldn't draw on a monitor: {}", e.message()), true);
                        None
                    }
                }
            })
            .collect();
        self.refresh();
    }

    /// Works out what every monitor shows, opening and closing sources to match.
    pub fn refresh(&mut self) {
        let now = Instant::now();
        let s = &self.settings;
        let ids: Vec<String> = self.monitors.iter().map(|m| m.id.clone()).collect();
        self.rects = self
            .monitors
            .iter()
            .map(|m| Rect::new(m.rect.left, m.rect.top, m.rect.right - m.rect.left, m.rect.bottom - m.rect.top))
            .collect();
        self.fits = ids
            .iter()
            .map(|id| plan::fit(if s.layout == MonitorLayout::Span { s.fit } else { s.fit_for(id) }))
            .collect();
        let mut shown = plan::assign(s, &ids, |k| self.playlists.current(k));
        for slot in &mut shown {
            if slot.as_ref().is_some_and(|p| self.failed.contains(p)) {
                *slot = None;
            }
        }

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
                        self.failed.insert(path.clone());
                        system::message(&format!("Couldn't open {path}:\n{e}"), true);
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
        for ((slot, live), g) in shown.iter_mut().zip(&self.lives).zip(&self.gfx) {
            if slot.as_ref().is_some_and(|p| !self.sources.contains_key(p)) && live.is_none() && g.is_none() {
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
            if self.failed.contains(&path) || (what == What::App && !self.approve(&path)) {
                self.failed.insert(path);
                continue;
            }
            let muted = self.settings.sound.muted || self.settings.sound_for(&path).muted;
            match Live::open(what, &path, target, rect, (self.settings.fps_cap, muted), &self.settings.property_values) {
                Ok(l) => {
                    // Pages that start while now-playing already runs get the current state.
                    if let Some(m) = &self.media {
                        let all = wf_media::Changes { session: true, ..Default::default() };
                        l.send_media(&live::media_events(m.latest().as_ref(), all));
                    }
                    self.lives[i] = Some(l);
                    self.trim_at = Some(Instant::now() + TRIM_AFTER_LOAD);
                }
                Err(e) => {
                    system::message(&format!("Couldn't open {path}:\n{e}"), true);
                    self.failed.insert(path);
                }
            }
        }
    }

    /// Opens / closes the scene or Live2D model each monitor shows; kept like [`Self::sync_lives`].
    fn sync_gfx(&mut self, shown: &[Option<String>]) {
        let n = self.monitors.len();
        self.gfx.truncate(n);
        self.gfx.resize_with(n, || None);
        for i in 0..n {
            let rect = self.monitors[i].rect;
            let want = shown.get(i).cloned().flatten().filter(|p| gfx::kind(p).is_some());
            if let (Some(g), Some(p)) = (&self.gfx[i], &want)
                && &g.path == p
                && g.rect == rect
            {
                continue;
            }
            self.gfx[i] = None;
            let Some(path) = want else { continue };
            if self.failed.contains(&path) {
                continue;
            }
            let q = quality::scene_quality(self.quality_now);
            match Gfx::open(&self.gpu, &path, rect, q, &self.settings.property_values) {
                Ok(mut g) => {
                    if let Some(m) = &self.media {
                        let all = wf_media::Changes { session: true, ..Default::default() };
                        g.queue_media(&live::media_events(m.latest().as_ref(), all));
                    }
                    self.gfx[i] = Some(g);
                    self.trim_at = Some(Instant::now() + TRIM_AFTER_LOAD);
                }
                Err(e) => {
                    system::message(&format!("Couldn't open {path}:\n{e}"), true);
                    self.failed.insert(path);
                }
            }
        }
        // A scene's own sounds play once, from the first monitor showing it.
        let cache = library::downloads_dir().with_file_name("sounds");
        let mut sounding: HashSet<String> = self.gfx.iter().flatten().filter(|g| g.has_sounds()).map(|g| g.path.clone()).collect();
        for g in self.gfx.iter_mut().flatten() {
            if sounding.insert(g.path.clone()) {
                g.start_sounds(&cache);
            }
        }
    }

    /// Asks once per program before running it as a wallpaper.
    fn approve(&mut self, exe: &str) -> bool {
        if self.approvals.contains(exe) {
            return true;
        }
        let ok = system::confirm(&format!(
            "This wallpaper is a program:\n{exe}\n\nwallpaper frame will run it behind your desktop icons, \
             with the same rights as you. Only allow programs you trust.\n\nRun it?"
        ));
        if ok && let Err(e) = self.approvals.approve(exe) {
            system::message(&format!("Couldn't remember this choice: {e}"), true);
        }
        ok
    }

    fn policy(&self) -> Policy {
        let p = &self.settings.pause;
        Policy {
            pause_on_fullscreen: p.fullscreen,
            reach: match p.fullscreen_scope {
                FullscreenScope::SameMonitor => Reach::ThatDisplay,
                FullscreenScope::AllMonitors => Reach::Everywhere,
            },
            pause_on_battery: p.on_battery,
            pause_on_battery_saver: p.battery_saver,
            app_rules: self
                .settings
                .app_rules
                .iter()
                .map(|r| {
                    let rule = match r.action {
                        AppAction::Pause => wf_pause::AppRule::Pause,
                        AppAction::KeepRunning => wf_pause::AppRule::KeepRunning,
                        AppAction::Mute => wf_pause::AppRule::Mute,
                    };
                    (r.exe.clone(), rule)
                })
                .collect(),
            pause_on_maximized: self.settings.pause_maximized,
            manual_pause: self.user_paused,
            ..Policy::default()
        }
    }

    fn check_pause(&mut self, now: Instant) {
        let mut snap = wf_pause::probe();
        snap.session_away |= self.locked || self.display_off;
        if let Some(active) = &mut snap.active
            && desktop::foreground_inside(self.lives.iter().flatten().map(Live::hwnd))
        {
            active.is_ours = true;
        }
        let verdicts = wf_pause::decide(&snap, &self.policy());
        self.verdicts = self
            .monitors
            .iter()
            .map(|m| verdicts.iter().find(|(id, _)| *id == m.handle).map_or(Verdict::Play, |v| v.1))
            .collect();
        self.apply_playback(now);
        if let Some(t) = self.target {
            for s in self.surfaces.iter().flatten() {
                desktop::keep_behind_icons(s.hwnd, t);
            }
            for l in self.lives.iter().flatten() {
                desktop::keep_behind_icons(l.hwnd(), t);
            }
        }
        // shortcut: Auto follows the power state only here, once a second via the pause probe;
        // listen for WM_POWERBROADCAST power-source changes if that lags noticeably.
        if self.settings.quality_mode == wf_settings::QualityMode::Auto && wf_quality::power() != self.quality_ctx.power {
            self.retune();
        }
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
            l.apply(paused, muted);
            self.all_paused &= paused;
        }
        for (i, g) in self.gfx.iter_mut().enumerate() {
            let Some(g) = g else { continue };
            let verdict = self.verdicts.get(i).copied().unwrap_or(Verdict::Play);
            let paused = matches!(verdict, Verdict::Pause(_));
            let sound = self.settings.sound_for(&g.path);
            g.apply(paused, self.settings.sound.muted || sound.muted || verdict == Verdict::PlayMuted, sound.volume);
            self.video_live |= !paused; // frames are paced by the display, like video
            self.all_paused &= paused;
        }
        self.sync_listeners(now);
        if self.all_paused && !was_paused {
            system::trim_memory();
        }
    }

    /// Starts audio capture and now-playing while a web page plays; stops them otherwise.
    fn sync_listeners(&mut self, now: Instant) {
        let web = live::listeners_wanted(self.lives.iter().flatten().map(|l| (l.what(), l.is_paused())));
        let playing = || self.gfx.iter().flatten().filter(|g| !g.is_paused());
        let (audio, media) = (web || playing().any(|g| g.audio), web || playing().any(|g| g.scripts));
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
        }
    }

    /// Feeds playing web pages the audio spectrum and now-playing changes.
    fn feed_pages(&mut self, now: Instant) {
        if let Some(c) = &self.capture
            && now >= self.next_audio
        {
            self.next_audio = now + live::AUDIO_EVERY;
            let spectrum = c.latest_spectrum();
            for l in self.lives.iter().flatten().filter(|l| !l.is_paused()) {
                l.send_audio(&spectrum);
            }
            self.spectrum = Some(spectrum);
        }
        if let Some(m) = &self.media {
            for ev in m.events().try_iter() {
                let events = live::media_events(ev.now.as_ref(), ev.changes);
                for l in self.lives.iter().flatten() {
                    l.send_media(&events);
                }
                for g in self.gfx.iter_mut().flatten() {
                    g.queue_media(&events);
                }
            }
        }
    }

    /// Timers: pause probe, playlists, library scan, delayed memory trim, playback errors.
    pub fn tick(&mut self, now: Instant) {
        if now >= self.next_probe {
            self.next_probe = now + PROBE_EVERY;
            self.check_pause(now);
        }
        self.feed_pages(now);
        if !self.all_paused && self.playlists.tick(&mut self.rng, now, false) {
            self.refresh();
        }
        if let Some(rx) = &self.library_scan
            && let Ok(found) = rx.try_recv()
        {
            self.scanned(found);
        }
        self.serve(now);
        if self.trim_at.is_some_and(|t| now >= t) {
            self.trim_at = None;
            system::trim_memory();
        }
        let broken: Vec<String> = self.sources.iter().filter(|(_, s)| s.take_failure()).map(|(p, _)| p.clone()).collect();
        if !broken.is_empty() {
            for p in &broken {
                system::message(&format!("Windows can't play this video:\n{p}\n\nTry an MP4 (H.264 or HEVC)."), true);
            }
            self.failed.extend(broken);
            self.refresh();
        }
    }

    /// Draws new frames, and monitors that need a redraw. Paused monitors keep their last frame.
    pub fn render(&mut self, now: Instant) {
        let mut fresh = HashSet::new();
        for (path, src) in &mut self.sources {
            if src.update(&self.gpu, now) {
                fresh.insert(path.clone());
            }
        }
        for (i, surface) in self.surfaces.iter().enumerate() {
            let Some(surface) = surface else { continue };
            if self.gfx.get(i).is_some_and(Option::is_some) {
                continue; // drawn below
            }
            let path = self.shown.get(i).cloned().flatten();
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
    }

    /// Scenes and models whose next frame is due; frame times feed the governor.
    fn render_gfx(&mut self, now: Instant) {
        if !self.gfx.iter().flatten().any(|g| g.next_due().is_some_and(|t| t <= now)) {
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
        for (g, surface) in self.gfx.iter_mut().zip(&self.surfaces) {
            if let (Some(g), Some(surface)) = (g, surface) {
                work.extend(g.frame(&self.gpu, surface, now, &frame));
            }
        }
        for w in work {
            if let Some(q) = self.governor.observe(w) {
                self.set_quality(q);
                self.publish();
            }
        }
    }

    /// True while a video plays: the loop then runs at the display's refresh rate.
    pub fn video_live(&self) -> bool {
        self.video_live
    }

    /// How long the loop may sleep before a timer needs it.
    pub fn idle_wait(&self, now: Instant) -> Duration {
        let mut next = self.next_probe;
        let timers = [self.playlists.next_due(), self.trim_at, self.capture.as_ref().map(|_| self.next_audio)];
        let frames = self.gfx.iter().flatten().filter_map(Gfx::next_due);
        for t in timers.into_iter().flatten().chain(self.sources.values().filter_map(Source::next_due)).chain(frames) {
            next = next.min(t);
        }
        next.saturating_duration_since(now)
    }

    fn save(&self) {
        let Some(path) = &self.settings_path else { return };
        if let Err(e) = wf_settings::save(&self.settings, path) {
            system::message(&format!("Couldn't save settings to {}: {e}", path.display()), true);
        }
    }

    /// Screens key a newly picked wallpaper goes to: the monitor under the cursor when
    /// monitors show different wallpapers, otherwise all of them.
    fn pick_target(&self) -> String {
        if self.settings.layout == MonitorLayout::PerMonitor && self.monitors.len() > 1 {
            let under = system::monitor_under_cursor();
            if let Some(m) = self.monitors.iter().find(|m| m.handle == under) {
                return m.id.clone();
            }
        }
        ALL_SCREENS.to_string()
    }

    pub fn set_wallpaper(&mut self, path: String, key: &str) {
        if key == ALL_SCREENS {
            for s in self.settings.screens.values_mut() {
                s.wallpaper = None;
                s.playlist = None;
            }
        }
        let screen = self.settings.screen_mut(key);
        screen.wallpaper = Some(path.clone());
        screen.playlist = None;
        self.failed.remove(&path);
        self.save();
        self.playlists.sync(&self.settings, &mut self.rng, Instant::now());
        self.refresh();
    }

    /// Next playlist item; without a running playlist, the next Library item.
    fn next(&mut self) {
        if !self.playlists.is_empty() {
            self.playlists.tick(&mut self.rng, Instant::now(), true);
            self.refresh();
            return;
        }
        let Some(lib) = self.library.as_ref().filter(|l| !l.is_empty()) else { return };
        let key = self.pick_target();
        let i = self.monitors.iter().position(|m| m.id == key).unwrap_or(0);
        let current = self.shown.get(i).cloned().flatten();
        let at = lib.iter().position(|e| Some(&e.path) == current.as_ref()).map_or(0, |at| (at + 1) % lib.len());
        let path = lib[at].path.clone();
        self.set_wallpaper(path, &key);
    }

    fn toggle_mute(&mut self) {
        self.settings.sound.muted = !self.settings.sound.muted;
        self.save();
        self.apply_playback(Instant::now());
    }

    fn toggle_pause(&mut self) {
        self.user_paused = !self.user_paused;
        self.next_probe = Instant::now();
    }

    /// Handles one queued command; false means "exit".
    pub fn handle(&mut self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Menu => return self.menu(),
            Cmd::Manager => self.open_manager(),
            Cmd::Choose => {
                if let Some(p) = system::choose_file().map(live::resolve_pick) {
                    let key = self.pick_target();
                    self.set_wallpaper(p, &key);
                }
            }
            Cmd::Reattach => {
                tray::add_icon(self.tray); // Explorer restarted: our tray icon is gone too
                self.reattach();
            }
            Cmd::Hotkey(HotkeyAction::TogglePause) => self.toggle_pause(),
            Cmd::Hotkey(HotkeyAction::ToggleMute) => self.toggle_mute(),
            Cmd::Hotkey(HotkeyAction::NextWallpaper) => self.next(),
            Cmd::Locked(on) => {
                self.locked = on;
                self.next_probe = Instant::now();
            }
            Cmd::DisplayOff(off) => {
                self.display_off = off;
                self.next_probe = Instant::now();
            }
            Cmd::Exit => return false,
        }
        true
    }

    fn menu(&mut self) -> bool {
        let state = MenuState {
            paused: self.user_paused,
            muted: self.settings.sound.muted,
            fit: self.settings.fit,
            layout: self.settings.layout,
            speed: self.settings.speed,
            fps_cap: self.settings.fps_cap,
            pause_fullscreen: self.settings.pause.fullscreen,
            start_with_windows: matches!(startup::status(), Ok(Some(_))),
            quality: (self.settings.quality_mode == wf_settings::QualityMode::Fixed).then_some(self.settings.quality),
            gpu: self.settings.gpu_policy,
            update: self.update_version(),
            library: self.library.as_deref(),
        };
        let Some(pick) = tray::show_menu(self.tray, &state) else { return true };
        match pick {
            Pick::Manager => self.open_manager(),
            Pick::Import => {
                if let Some(p) = system::choose_import() {
                    self.import(p.into());
                }
            }
            Pick::Choose => return self.handle(Cmd::Choose),
            Pick::Library(i) => {
                if let Some(e) = self.library.as_ref().and_then(|l| l.get(i)) {
                    let (path, key) = (e.path.clone(), self.pick_target());
                    self.set_wallpaper(path, &key);
                }
            }
            Pick::Next => self.next(),
            Pick::Pause => self.toggle_pause(),
            Pick::Mute => self.toggle_mute(),
            Pick::Fit(fit) => {
                self.settings.fit = fit;
                // The menu sets one fit for everything, so per-monitor overrides would hide the change.
                self.settings.screens.values_mut().for_each(|s| s.fit = None);
                self.save();
                self.refresh();
            }
            Pick::Layout(layout) => {
                self.settings.layout = layout;
                self.save();
                self.refresh();
            }
            Pick::Speed(speed) => {
                self.settings.speed = speed;
                self.save();
                self.apply_playback(Instant::now());
            }
            Pick::Fps(fps) => {
                self.settings.fps_cap = fps;
                self.save();
                self.retune();
            }
            Pick::Quality(q) => {
                match q {
                    None => self.settings.quality_mode = wf_settings::QualityMode::Auto,
                    Some(q) => {
                        self.settings.quality_mode = wf_settings::QualityMode::Fixed;
                        self.settings.quality = q;
                    }
                }
                self.save();
                self.retune();
                self.refresh();
                self.publish();
            }
            Pick::Gpu(g) => {
                self.settings.gpu_policy = g;
                self.save();
                self.switch_gpu();
                self.publish();
            }
            Pick::InstallUpdate => self.install_update(),
            Pick::PauseFullscreen => {
                self.settings.pause.fullscreen = !self.settings.pause.fullscreen;
                self.save();
                self.next_probe = Instant::now();
            }
            Pick::StartWithWindows => {
                let result = if state.start_with_windows {
                    startup::disable().map(|_| false)
                } else {
                    std::env::current_exe().and_then(|exe| startup::enable(&exe)).map(|_| true)
                };
                match result {
                    Ok(on) => {
                        self.settings.start_with_windows = on;
                        self.save();
                    }
                    Err(e) => system::message(&format!("Couldn't change start with Windows: {e}"), true),
                }
            }
            Pick::Exit => return false,
        }
        true
    }

    /// Removes our windows so the normal wallpaper shows again.
    pub fn shut_down(&mut self) {
        self.close_manager();
        self.capture = None;
        self.media = None;
        self.lives.clear(); // closes pages and programs
        self.gfx.clear();
        self.sources.clear();
        self.surfaces.clear();
        if let Some(t) = self.target {
            desktop::refresh(t.parent);
        }
        tray::remove_icon(self.tray);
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
        speed: settings.speed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_pause::Why;
    use wf_settings::SoundTweak;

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
        // Before the first probe there are no verdicts yet: play.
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
}
