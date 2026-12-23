//! The UI process: settings, monitors, playlists, pause decisions, the tray and what each
//! command does. Drawing happens in the supervised worker process (`worker.rs`); this side
//! tells it what to show through wf-worker and hears back what happened.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde_json::Value;
use windows::Win32::Foundation::HWND;
use wf_manager::ipc::NoticeLevel;
use wf_pause::{Policy, Reach, Verdict};
use wf_settings::{AppAction, FullscreenScope, MonitorLayout, Settings};
use wf_system::hotkeys::{self, Hotkeys, Shortcut};
use wf_system::startup;
use wf_worker::{Command, Report, Status, Supervisor, WallpaperState, WorkerSpec};

use crate::desktop;
use crate::library::{self, Entry};
use crate::live::{self, Approvals, What};
use crate::manage;
use crate::plan::{self, ALL_SCREENS};
use crate::playlist::{Playlists, Rng};
use crate::system::{self, Monitor};
use crate::tray::{self, Cmd, MenuState, Pick};

mod hub;

const PROBE_EVERY: Duration = Duration::from_secs(1);
/// How long a closing app waits for the worker to put the normal wallpaper back.
const WORKER_EXIT: Duration = Duration::from_secs(5);

/// What the worker was last told, so only changes are sent. The supervisor replays its own
/// copy to a restarted worker, so this stays true across restarts.
#[derive(Default)]
struct Sent {
    settings: Option<Value>,
    wallpapers: HashMap<String, Option<String>>,
    playback: HashMap<String, Play>,
}

/// The pause decision for one monitor, as [`Command::SetPlayback`] carries it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Play {
    paused: bool,
    muted: bool,
    widgets_paused: bool,
}

fn play_for(verdict: Verdict, hidden: bool) -> Play {
    Play { paused: matches!(verdict, Verdict::Pause(_)), muted: verdict == Verdict::PlayMuted, widgets_paused: hidden }
}

/// Commands that bring the worker from what it was `sent` to the current state: the settings
/// snapshot first, then each monitor's wallpaper, then queued property changes, then each
/// monitor's pause / mute. `monitors[i]` shows `shown[i]` and plays as `playback[i]`.
fn commands_for(
    sent: &mut Sent,
    settings: Value,
    monitors: &[String],
    shown: &[Option<String>],
    properties: Vec<(String, Value)>,
    playback: &[Play],
) -> Vec<Command> {
    let mut out = Vec::new();
    if sent.settings.as_ref() != Some(&settings) {
        sent.settings = Some(settings.clone());
        out.push(Command::ApplySettings { settings });
    }
    for (id, path) in monitors.iter().zip(shown) {
        if sent.wallpapers.get(id) != Some(path) {
            sent.wallpapers.insert(id.clone(), path.clone());
            out.push(Command::SetWallpaper { monitor: id.clone(), wallpaper: path.clone().map(Value::String) });
        }
    }
    out.extend(properties.into_iter().map(|(monitor, properties)| Command::SetProperties { monitor, properties }));
    for (id, &play) in monitors.iter().zip(playback) {
        if sent.playback.insert(id.clone(), play) != Some(play) {
            let Play { paused, muted, widgets_paused } = play;
            out.push(Command::SetPlayback { monitor: id.clone(), paused, muted, widgets_paused });
        }
    }
    out
}

/// What the UI makes of a worker report.
#[derive(Debug, PartialEq)]
enum Heard {
    /// Tell the user.
    Notice(NoticeLevel, String),
    /// This wallpaper can't be shown; stop sending it until it is picked again.
    Failed(String),
    Quality { preset: String, adapter: String },
    /// "Arrange on real desktop" was saved: changed widgets and the ids of removed ones.
    Arranged { changed: Vec<Value>, removed: Vec<String> },
    Nothing,
}

fn heard(r: Report) -> Heard {
    match r {
        Report::Error { message } => Heard::Notice(NoticeLevel::Error, message),
        Report::Notice { message } => Heard::Notice(NoticeLevel::Info, message),
        Report::WallpaperState { state: WallpaperState::Failed, detail: Some(path), .. } => Heard::Failed(path),
        Report::Quality { preset, adapter } => Heard::Quality { preset, adapter },
        Report::WidgetsArranged { changed, removed } => Heard::Arranged { changed, removed },
        _ => Heard::Nothing,
    }
}

pub struct App {
    tray: HWND,
    pub settings: Settings,
    settings_path: Option<PathBuf>,
    monitors: Vec<Monitor>,
    /// Wallpaper shown on each monitor.
    shown: Vec<Option<String>>,
    verdicts: Vec<Verdict>,
    /// Monitors nobody can see right now, where desktop widgets stop too.
    hidden: Vec<bool>,
    /// Files that failed to open; not retried until picked again.
    failed: HashSet<String>,
    user_paused: bool,
    locked: bool,
    display_off: bool,
    playlists: Playlists,
    rng: Rng,
    library: Option<Vec<Entry>>,
    library_scan: Option<Receiver<library::Scan>>,
    /// Everything the last scan found, and the manager's view of it.
    catalog: Vec<wf_library::Item>,
    infos: Vec<wf_manager::ipc::WallpaperInfo>,
    /// Installed Workshop items as the manager's Workshop page shows them.
    workshop_infos: Vec<wf_manager::ipc::WallpaperInfo>,
    /// Why the Workshop may be empty.
    steam: wf_library::SteamStatus,
    hub: hub::Hub,
    hotkeys: Option<Hotkeys>,
    approvals: Approvals,
    next_probe: Instant,
    trim_at: Option<Instant>,
    adapters: Vec<wf_quality::AdapterInfo>,
    /// Preset in effect and GPU drawing, as the worker last reported them.
    quality_now: String,
    gpu_in_use: String,
    /// The worker that draws everything, and what it was last told.
    worker: Supervisor,
    sent: Sent,
    /// Property changes for the worker: `(monitor, {entry, changes})`.
    outgoing: Vec<(String, Value)>,
    /// The worker crashed too often and was given up on; the tray offers a restart.
    worker_failed: bool,
    /// Set when the loop should end (e.g. to finish installing an update).
    pub exit: bool,
}

impl App {
    pub fn new(tray: HWND, settings: Settings, settings_path: Option<PathBuf>) -> std::io::Result<Self> {
        let worker = Supervisor::start(WorkerSpec::current_exe()?)?;
        let hotkeys = settings.hotkeys.then(|| hotkeys::register(Some(tray)));
        let scan = library::scan_in_background(settings.library_dir(), wf_manager::guard::thumbs_dir());
        let approvals = Approvals::load(settings_path.as_ref().and_then(|p| Some(p.parent()?.join("approved-apps.json"))));
        let adapters = wf_quality::list_adapters().unwrap_or_default().into_iter().filter(|a| !a.software).collect();
        let mut app = Self {
            tray,
            settings,
            settings_path,
            monitors: Vec::new(),
            shown: Vec::new(),
            verdicts: Vec::new(),
            hidden: Vec::new(),
            failed: HashSet::new(),
            user_paused: false,
            locked: false,
            display_off: false,
            playlists: Playlists::default(),
            rng: Rng::from_clock(),
            library: None,
            library_scan: Some(scan),
            catalog: Vec::new(),
            infos: Vec::new(),
            workshop_infos: Vec::new(),
            steam: wf_library::SteamStatus::default(),
            hub: hub::Hub::new(tray),
            hotkeys,
            approvals,
            next_probe: Instant::now(),
            trim_at: None,
            adapters,
            quality_now: String::new(),
            gpu_in_use: String::new(),
            worker,
            sent: Sent::default(),
            outgoing: Vec::new(),
            worker_failed: false,
            exit: false,
        };
        app.playlists.sync(&app.settings, &mut app.rng, Instant::now());
        Ok(app)
    }

    /// Monitors changed (or Explorer restarted): look at them again.
    pub fn reattach(&mut self) {
        self.monitors = system::monitors();
        self.refresh();
    }

    /// Works out what every monitor shows; [`Self::sync_worker`] passes it on.
    pub fn refresh(&mut self) {
        let ids: Vec<String> = self.monitors.iter().map(|m| m.id.clone()).collect();
        let mut shown = plan::assign(&self.settings, &ids, |k| self.playlists.current(k));
        let library = self.settings.library_dir();
        for slot in &mut shown {
            let Some(mut path) = slot.clone() else { continue };
            if let Some(copy) = crate::archive::copy_of_missing(&path, &library) {
                path = copy;
                *slot = Some(path.clone());
            }
            if live::live_kind(&path) == Some(What::App) && !self.failed.contains(&path) && !self.approve(&path) {
                self.failed.insert(path.clone());
            }
            if self.failed.contains(&path) {
                *slot = None;
            }
        }
        self.shown = shown;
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

    fn check_pause(&mut self) {
        let mut snap = wf_pause::probe();
        snap.session_away |= self.locked || self.display_off;
        if let Some(active) = &mut snap.active
            && desktop::foreground_is_ours()
        {
            active.is_ours = true;
        }
        let policy = self.policy();
        let verdicts = wf_pause::decide(&snap, &policy);
        let covered = wf_pause::covered(&snap, &policy);
        self.hidden = self.monitors.iter().map(|m| snap.session_away || covered.contains(&m.handle)).collect();
        self.verdicts = self
            .monitors
            .iter()
            .map(|m| verdicts.iter().find(|(id, _)| *id == m.handle).map_or(Verdict::Play, |v| v.1))
            .collect();
    }

    /// True when no monitor that shows something is playing.
    fn all_paused(&self) -> bool {
        self.shown.iter().enumerate().all(|(i, s)| s.is_none() || matches!(self.verdicts.get(i), Some(Verdict::Pause(_))))
    }

    /// Sends the worker whatever changed since last time.
    fn sync_worker(&mut self) {
        let Ok(settings) = serde_json::to_value(&self.settings) else { return };
        let ids: Vec<String> = self.monitors.iter().map(|m| m.id.clone()).collect();
        let playback: Vec<Play> = (0..ids.len())
            .map(|i| {
                let verdict = self.verdicts.get(i).copied().unwrap_or(Verdict::Play);
                play_for(verdict, self.hidden.get(i).copied().unwrap_or(false))
            })
            .collect();
        let props = std::mem::take(&mut self.outgoing);
        for cmd in commands_for(&mut self.sent, settings, &ids, &self.shown, props, &playback) {
            let _ = self.worker.send(cmd); // kept and replayed even while it restarts
        }
    }

    /// What the worker said, and how it is doing.
    fn hear_worker(&mut self) {
        while let Ok(r) = self.worker.reports().try_recv() {
            match heard(r) {
                Heard::Notice(level, text) => self.notice(level, &text),
                Heard::Failed(path) => {
                    self.failed.insert(path);
                    self.refresh();
                }
                Heard::Quality { preset, adapter } => {
                    (self.quality_now, self.gpu_in_use) = (preset, adapter);
                    self.publish();
                }
                Heard::Arranged { changed, removed } => {
                    if manage::arranged(&mut self.settings, &changed, &removed) {
                        self.save();
                        self.publish();
                    }
                }
                Heard::Nothing => {}
            }
        }
        while let Ok(status) = self.worker.status_changes().try_recv() {
            match status {
                Status::Failed { .. } => {
                    self.worker_failed = true;
                    tray::balloon(
                        self.tray,
                        "Wallpapers stopped",
                        "The wallpaper process kept crashing. Right-click the tray icon and choose Restart wallpapers.",
                    );
                }
                Status::Running => self.worker_failed = false,
                _ => {}
            }
        }
    }

    /// Timers: pause probe, playlists, library scan, delayed memory trim, the worker.
    pub fn tick(&mut self, now: Instant) {
        if now >= self.next_probe {
            self.next_probe = now + PROBE_EVERY;
            self.check_pause();
        }
        if !self.all_paused() && self.playlists.tick(&mut self.rng, now, false) {
            self.refresh();
            self.publish(); // the open window shows what each monitor has
        }
        if let Some(rx) = &self.library_scan
            && let Ok(found) = rx.try_recv()
        {
            self.scanned(found);
        }
        self.serve(now);
        self.hear_worker();
        if self.trim_at.is_some_and(|t| now >= t) {
            self.trim_at = None;
            system::trim_memory();
        }
        self.sync_worker();
    }

    /// How long the loop may sleep before a timer needs it.
    pub fn idle_wait(&self, now: Instant) -> Duration {
        let mut next = self.next_probe;
        for t in [self.playlists.next_due(), self.trim_at].into_iter().flatten() {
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
        self.next_in_library(self.pick_target());
    }

    /// Next on one monitor: its playlist's next item, else the next Library item just there.
    pub(crate) fn next_on(&mut self, monitor: &str) {
        let has_own = self.settings.screens.get(monitor).is_some_and(|s| s.wallpaper.is_some());
        let mut keys = [monitor, ALL_SCREENS].into_iter().take(if has_own { 1 } else { 2 });
        if keys.any(|k| self.playlists.skip(k, &mut self.rng, Instant::now())) {
            self.refresh();
        } else {
            self.next_in_library(monitor.to_string());
        }
    }

    fn next_in_library(&mut self, key: String) {
        let Some(lib) = self.library.as_ref().filter(|l| !l.is_empty()) else { return };
        let i = self.monitors.iter().position(|m| m.id == key).unwrap_or(0);
        let current = self.shown.get(i).cloned().flatten();
        let at = lib.iter().position(|e| Some(&e.path) == current.as_ref()).map_or(0, |at| (at + 1) % lib.len());
        let path = lib[at].path.clone();
        self.set_wallpaper(path, &key);
    }

    fn toggle_mute(&mut self) {
        self.settings.sound.muted = !self.settings.sound.muted;
        self.save();
    }

    fn toggle_pause(&mut self) {
        self.user_paused = !self.user_paused;
        self.next_probe = Instant::now();
    }

    /// Handles one queued command; false means "exit".
    pub fn handle(&mut self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Menu => {
                let running = self.menu();
                self.publish();
                return running;
            }
            Cmd::Manager => self.open_manager(),
            // Copied into the wallpaper folder, then shown.
            Cmd::Choose => self.add_wallpapers(Vec::new(), true),
            Cmd::Reattach => {
                tray::add_icon(self.tray); // Explorer restarted: our tray icon is gone too
                self.reattach();
            }
            Cmd::Hotkey(key) => {
                match key {
                    Shortcut::Pause => self.toggle_pause(),
                    Shortcut::Mute => self.toggle_mute(),
                    Shortcut::Skip => self.next(),
                }
                self.publish(); // the open window's Pause and Mute buttons follow
            }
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
            worker_failed: self.worker_failed,
        };
        let Some(pick) = tray::show_menu(self.tray, &state) else { return true };
        match pick {
            Pick::Manager => self.open_manager(),
            Pick::Add => self.add_wallpapers(Vec::new(), false),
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
            }
            Pick::Layout(layout) => {
                self.settings.layout = layout;
                self.save();
                self.refresh();
            }
            Pick::Speed(speed) => {
                self.settings.speed = speed;
                self.save();
            }
            Pick::Fps(fps) => {
                self.settings.fps_cap = fps;
                self.save();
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
                self.publish();
            }
            Pick::Gpu(g) => {
                self.settings.gpu_policy = g;
                self.save();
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
            Pick::RestartWallpapers => {
                self.worker_failed = false;
                self.worker.restart();
            }
            Pick::Exit => return false,
        }
        true
    }

    /// Closes the window, stops the worker (which puts the normal wallpaper back) and removes
    /// the tray icon.
    pub fn shut_down(&mut self) {
        self.close_manager();
        self.worker.shutdown(WORKER_EXIT);
        tray::remove_icon(self.tray);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids() -> Vec<String> {
        vec!["A".into(), "B".into()]
    }

    #[test]
    fn only_changes_reach_the_worker_settings_first() {
        let mut sent = Sent::default();
        let shown = vec![Some("a.mp4".to_string()), None];
        let paused = Play { paused: true, ..Play::default() };
        let play = [Play::default(), paused];
        let first = commands_for(&mut sent, json!({"fps_cap": 30}), &ids(), &shown, Vec::new(), &play);
        assert_eq!(
            first,
            [
                Command::ApplySettings { settings: json!({"fps_cap": 30}) },
                Command::SetWallpaper { monitor: "A".into(), wallpaper: Some(json!("a.mp4")) },
                Command::SetWallpaper { monitor: "B".into(), wallpaper: None },
                Command::SetPlayback { monitor: "A".into(), paused: false, muted: false, widgets_paused: false },
                Command::SetPlayback { monitor: "B".into(), paused: true, muted: false, widgets_paused: false },
            ]
        );
        assert!(commands_for(&mut sent, json!({"fps_cap": 30}), &ids(), &shown, Vec::new(), &play).is_empty(), "nothing changed");

        let shown = vec![Some("a.mp4".to_string()), Some("s/scene.json".to_string())];
        let props = vec![("B".to_string(), json!({"entry": "s/scene.json", "changes": {"rain": false}}))];
        let next = commands_for(&mut sent, json!({"fps_cap": 30}), &ids(), &shown, props.clone(), &[Play { muted: true, ..Play::default() }, paused]);
        assert_eq!(
            next,
            [
                Command::SetWallpaper { monitor: "B".into(), wallpaper: Some(json!("s/scene.json")) },
                Command::SetProperties { monitor: "B".into(), properties: props[0].1.clone() },
                Command::SetPlayback { monitor: "A".into(), paused: false, muted: true, widgets_paused: false },
            ]
        );

        // Paused by hand already; now a fullscreen app hides the monitor too.
        let play = [Play { muted: true, ..Play::default() }, Play { widgets_paused: true, ..paused }];
        assert_eq!(
            commands_for(&mut sent, json!({"fps_cap": 30}), &ids(), &shown, Vec::new(), &play),
            [Command::SetPlayback { monitor: "B".into(), paused: true, muted: false, widgets_paused: true }]
        );
    }

    #[test]
    fn verdicts_become_playback_and_only_hidden_monitors_stop_widgets() {
        use wf_pause::Why;
        let play = |paused, muted, widgets_paused| Play { paused, muted, widgets_paused };
        assert_eq!(play_for(Verdict::Play, false), play(false, false, false));
        assert_eq!(play_for(Verdict::PlayMuted, false), play(false, true, false));
        assert_eq!(play_for(Verdict::Pause(Why::Manual), false), play(true, false, false));
        assert_eq!(play_for(Verdict::Pause(Why::Manual), true), play(true, false, true));
    }

    #[test]
    fn reports_become_notices_failures_and_quality() {
        let failed = Report::WallpaperState { monitor: "A".into(), state: WallpaperState::Failed, detail: Some("x.mp4".into()) };
        assert_eq!(heard(failed), Heard::Failed("x.mp4".into()));
        let playing = Report::WallpaperState { monitor: "A".into(), state: WallpaperState::Playing, detail: Some("x.mp4".into()) };
        assert_eq!(heard(playing), Heard::Nothing);
        assert_eq!(heard(Report::Error { message: "e".into() }), Heard::Notice(NoticeLevel::Error, "e".into()));
        assert_eq!(heard(Report::Notice { message: "n".into() }), Heard::Notice(NoticeLevel::Info, "n".into()));
        let q = Report::Quality { preset: "High".into(), adapter: "GPU".into() };
        assert_eq!(heard(q), Heard::Quality { preset: "High".into(), adapter: "GPU".into() });
        let (changed, removed) = (vec![json!({"id": "w1"})], vec!["w2".to_string()]);
        let done = Report::WidgetsArranged { changed: changed.clone(), removed: removed.clone() };
        assert_eq!(heard(done), Heard::Arranged { changed, removed });
        assert_eq!(heard(Report::ArrangeCancelled), Heard::Nothing);
        assert_eq!(heard(Report::Heartbeat { ram_bytes: 1, cpu_percent: 0.0 }), Heard::Nothing);
    }
}
