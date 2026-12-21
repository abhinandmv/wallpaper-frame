//! The manager window and the background jobs it starts (Workshop and online searches,
//! downloads, imports, the subscription watcher). Everything that touches windows or COM
//! stays on the UI thread; workers only do network and disk work and send results back
//! through a channel, posting a no-op message so the app loop wakes up.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_NULL};
use wf_manager::ipc::{HotkeyInfo, NoticeLevel, RemoteQuery, State};
use wf_manager::{Event, Manager, ManagerBackend, Request, Response};
use wf_system::hotkeys::{self, HotkeyAction};
use wf_system::startup;
use wf_workshop::{Picture, PicturePage, WatchHandle, WorkshopPage};

use super::App;
use crate::library;
use crate::manage::{self, Effect};
use crate::system;
use crate::tray;

/// How often installed workshop items are checked for changes.
const WATCH_EVERY: Duration = Duration::from_secs(15);
/// Shortest gap between two download progress events.
const PROGRESS_EVERY: Duration = Duration::from_millis(150);

/// A finished (or progressing) background job.
enum Done {
    Workshop(RemoteQuery, Result<WorkshopPage, String>),
    Online(RemoteQuery, Result<PicturePage, String>),
    Progress { key: String, done: u64, total: u64 },
    Downloaded { key: String, result: Result<PathBuf, String> },
    Imported(Result<wf_import::ImportReport, String>),
    Subscriptions(wf_workshop::Changes),
    UpdateChecked { manual: bool, result: Result<Option<wf_update::ReleaseInfo>, String> },
    UpdateDownloaded(Result<wf_update::Staged, String>),
}

/// Key of the update download in progress events.
const UPDATE_KEY: &str = "update";
/// How often to look for a new version (when the user allows it and updates are set up).
const UPDATE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

fn updater() -> wf_update::Updater {
    wf_update::Updater::new(wf_update::UpdateConfig::default())
}

pub(super) struct Hub {
    manager: Option<Manager>,
    /// Requests the page sent; carried out by the app loop, outside WebView2's callback.
    inbox: Rc<RefCell<Vec<Request>>>,
    /// What `get_state` answers with; refreshed on every change.
    snapshot: Rc<RefCell<State>>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    /// Tray window, as a number so workers can post to it.
    wake: isize,
    downloads: HashMap<String, Arc<AtomicBool>>,
    /// Last online results, so a download request can find its picture.
    pictures: HashMap<String, Picture>,
    _watch: WatchHandle,
    /// The user asked for this scan: tell them when it ends.
    announce_scan: bool,
    /// A newer release found by the last check, and the verified download once installed.
    update: Option<wf_update::ReleaseInfo>,
    staged: Option<wf_update::Staged>,
    next_update_check: Instant,
    update_busy: bool,
}

impl Hub {
    pub fn new(tray: HWND) -> Self {
        let (tx, rx) = channel();
        let wake = tray.0 as isize;
        let watch_tx = tx.clone();
        let watch = wf_workshop::SubscriptionWatcher::installed().spawn(WATCH_EVERY, move |c| {
            let _ = watch_tx.send(Done::Subscriptions(c));
            wake_up(wake);
        });
        Hub {
            manager: None,
            inbox: Rc::default(),
            snapshot: Rc::default(),
            tx,
            rx,
            wake,
            downloads: HashMap::new(),
            pictures: HashMap::new(),
            _watch: watch,
            announce_scan: false,
            update: None,
            staged: None,
            // Not right at start: let the wallpaper come up first.
            next_update_check: Instant::now() + Duration::from_secs(60),
            update_busy: false,
        }
    }

    fn open(&self) -> bool {
        self.manager.as_ref().is_some_and(Manager::is_open)
    }

    fn push(&self, event: Event) {
        if let Some(m) = self.manager.as_ref().filter(|m| m.is_open()) {
            m.push(event);
        }
    }

    /// Runs `job` on a worker thread and hands its result to the app loop.
    fn spawn(&self, name: &str, job: impl FnOnce(&Sender<Done>) -> Done + Send + 'static) {
        let (tx, wake) = (self.tx.clone(), self.wake);
        let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
            let done = job(&tx);
            let _ = tx.send(done);
            wake_up(wake);
        });
    }
}

fn wake_up(hwnd: isize) {
    // SAFETY: posting a no-op to our tray window; if it is gone the post just fails.
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as _)), WM_NULL, WPARAM(0), LPARAM(0));
    }
}

/// What the manager window talks to. Requests are queued and carried out by the app loop
/// (they may open dialogs or restart wallpapers, which must not happen inside WebView2's
/// callback); the page hears about the result through `state_changed` and notices.
struct Bridge {
    inbox: Rc<RefCell<Vec<Request>>>,
    snapshot: Rc<RefCell<State>>,
}

impl ManagerBackend for Bridge {
    fn get_state(&mut self) -> State {
        self.snapshot.borrow().clone()
    }

    fn apply(&mut self, request: Request) -> Response {
        self.inbox.borrow_mut().push(request);
        Response::Ok
    }
}

fn hotkey_label(a: HotkeyAction) -> &'static str {
    match a {
        HotkeyAction::TogglePause => "Pause / resume",
        HotkeyAction::ToggleMute => "Mute / unmute",
        HotkeyAction::NextWallpaper => "Next wallpaper",
    }
}

impl App {
    /// Opens the manager window, or brings it to the front.
    pub fn open_manager(&mut self) {
        if let Some(m) = self.hub.manager.as_ref().filter(|m| m.is_open()) {
            m.focus();
            return;
        }
        self.hub.manager = None;
        self.publish();
        let bridge = Bridge { inbox: self.hub.inbox.clone(), snapshot: self.hub.snapshot.clone() };
        match Manager::open(None, Box::new(bridge)) {
            Ok(m) => {
                m.focus();
                self.hub.manager = Some(m);
            }
            Err(e) => system::message(&format!("Couldn't open the wallpaper frame window: {e}"), true),
        }
    }

    /// What [`manage::shown_fill`] adds to the page's copy of the settings.
    fn fill(&self) -> std::collections::BTreeMap<String, String> {
        let ids: Vec<String> = self.monitors.iter().map(|m| m.id.clone()).collect();
        manage::shown_fill(&self.settings, &ids, &self.shown)
    }

    /// Everything the page shows.
    fn page_state(&self) -> State {
        let s = &self.settings;
        State {
            items: self.infos.iter().map(|i| manage::with_values(i.clone(), s.property_values.get(&i.id))).collect(),
            monitors: wf_manager::monitors(),
            settings: manage::to_page(s, &self.catalog, &self.fill()),
            library_folders: s.library_folders.clone(),
            favourites: s.favourites.clone(),
            paused: self.user_paused,
            pause_maximized: s.pause_maximized,
            scanning: self.library_scan.is_some(),
            adapters: self
                .adapters
                .iter()
                .map(|a| wf_manager::ipc::AdapterView { name: a.name.clone(), luid: a.luid, integrated: a.integrated })
                .collect(),
            gpu_in_use: self.gpu.adapter_name(),
            quality_now: crate::quality::label(self.quality_now).into(),
            update: self.update_version(),
            hotkeys: HotkeyAction::ALL
                .iter()
                .map(|&a| HotkeyInfo { action: hotkey_label(a).into(), keys: a.combo() })
                .collect(),
        }
    }

    /// Refreshes what the page sees, and tells an open page.
    pub(super) fn publish(&mut self) {
        let state = self.page_state();
        *self.hub.snapshot.borrow_mut() = state.clone();
        self.hub.push(Event::StateChanged { state: Box::new(state) });
    }

    /// Tells the user something: in the window when it's open, else from the tray icon.
    fn notice(&self, level: NoticeLevel, text: &str) {
        if self.hub.open() {
            self.hub.push(Event::Notice { level, text: text.into() });
        } else {
            tray::balloon(self.tray, "wallpaper frame", text);
        }
    }

    pub(super) fn rescan(&mut self) {
        self.library_scan = Some(library::scan_in_background(self.settings.library_folders.clone()));
    }

    /// A finished library scan.
    pub(super) fn scanned(&mut self, scan: library::Scan) {
        self.library = Some(library::menu_entries(&scan.items));
        self.catalog = scan.items;
        self.infos = scan.infos;
        self.library_scan = None;
        self.publish();
        if std::mem::take(&mut self.hub.announce_scan) {
            let found = self.catalog.len() as u32;
            self.hub.push(Event::ScanFinished { found, warnings: scan.warnings });
        }
    }

    /// Page requests, worker results and a closed window; called every loop turn.
    pub(super) fn serve(&mut self, now: Instant) {
        if self.hub.manager.as_ref().is_some_and(|m| !m.is_open()) {
            // Dropping it releases WebView2; hand the memory back once its processes are gone.
            self.hub.manager = None;
            self.trim_at = Some(now + Duration::from_secs(2));
        }
        let requests = std::mem::take(&mut *self.hub.inbox.borrow_mut());
        let any = !requests.is_empty();
        for req in requests {
            if let Err(e) = self.request(req) {
                self.notice(NoticeLevel::Error, &e);
            }
        }
        if any {
            self.publish();
        }
        while let Ok(done) = self.hub.rx.try_recv() {
            self.finished(done);
        }
        // Daily check; pointless (and silent) while this copy can't verify updates.
        if self.settings.check_updates && manage::updates_configured() && now >= self.hub.next_update_check {
            self.check_updates(false);
        }
    }

    pub fn update_version(&self) -> Option<String> {
        self.hub.update.as_ref().map(|r| r.version.to_string())
    }

    /// Asks GitHub for a newer release on a worker thread. Never downloads.
    fn check_updates(&mut self, manual: bool) {
        self.hub.next_update_check = Instant::now() + UPDATE_EVERY;
        if self.hub.update_busy {
            return;
        }
        self.hub.update_busy = true;
        self.hub.spawn("update check", move |_| Done::UpdateChecked { manual, result: updater().check().map_err(|e| e.to_string()) });
    }

    /// Downloads and verifies the announced update; the app then exits to install it.
    pub fn install_update(&mut self) {
        let Some(release) = self.hub.update.clone() else { return };
        if self.hub.update_busy {
            return;
        }
        self.hub.update_busy = true;
        let wake = self.hub.wake;
        self.hub.spawn("update download", move |tx| {
            let cancel = AtomicBool::new(false);
            let mut last: Option<Instant> = None;
            let mut progress = |done: u64, total: Option<u64>| {
                if last.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                    last = Some(Instant::now());
                    let _ = tx.send(Done::Progress { key: UPDATE_KEY.into(), done, total: total.unwrap_or(0) });
                    wake_up(wake);
                }
            };
            Done::UpdateDownloaded(updater().download(&release, &mut progress, &cancel).map_err(|e| e.to_string()))
        });
    }

    /// A verified update waiting for the app to close; main installs it after releasing everything.
    pub fn take_staged_update(&mut self) -> Option<(wf_update::Updater, wf_update::Staged)> {
        self.hub.staged.take().map(|s| (updater(), s))
    }

    fn request(&mut self, req: Request) -> Result<(), String> {
        if matches!(req, Request::ScanLibrary) {
            self.hub.announce_scan = true;
        }
        let managed = library::downloads_dir();
        let fill = self.fill();
        let effects = manage::plan(req, &mut self.settings, &self.catalog, &managed, &fill)?;
        for e in effects {
            self.effect(e)?;
        }
        Ok(())
    }

    fn effect(&mut self, e: Effect) -> Result<(), String> {
        match e {
            Effect::Save => self.save(),
            Effect::Rescan => self.rescan(),
            Effect::Wallpaper { path, key } => self.set_wallpaper(path, &key),
            Effect::Recycle { path, id } => {
                if self.shown.iter().flatten().any(|s| Path::new(s).starts_with(&path)) {
                    return Err("That wallpaper is showing right now. Choose another one first.".into());
                }
                system::recycle(&path)?;
                self.settings.favourites.retain(|f| *f != id);
                self.settings.property_values.remove(&id);
                self.save();
                self.rescan();
                self.notice(NoticeLevel::Info, "Moved to the Recycle Bin.");
            }
            Effect::Properties { entry, changes } => {
                for l in self.lives.iter().flatten().filter(|l| l.path.eq_ignore_ascii_case(&entry)) {
                    l.send_properties(&changes);
                }
                for g in self.gfx.iter_mut().flatten().filter(|g| g.path.eq_ignore_ascii_case(&entry)) {
                    g.set_values(&self.settings.property_values);
                }
            }
            Effect::CheckUpdates => self.check_updates(true),
            Effect::InstallUpdate => {
                if self.hub.update.is_none() {
                    return Err("There's no update to install. Check for updates first.".into());
                }
                self.install_update();
            }
            Effect::Settings(old) => self.settings_changed(*old),
            Effect::Paused(p) => {
                self.user_paused = p;
                self.next_probe = Instant::now();
            }
            Effect::Probe => self.next_probe = Instant::now(),
            Effect::Reveal(p) => system::reveal(&p),
            Effect::WorkshopSearch(q) => self.hub.spawn("workshop search", move |_| {
                let page = wf_workshop::browse(&manage::workshop_query(&q)).map_err(|e| e.to_string());
                Done::Workshop(q, page)
            }),
            Effect::OpenInSteam { id, subscribe } => {
                wf_workshop::open_in_steam(&id).map_err(|e| format!("Couldn't open Steam: {e}"))?;
                let what = if subscribe { "Subscribe" } else { "Unsubscribe" };
                self.notice(NoticeLevel::Info, &format!("{what} in Steam; your library follows once Steam is done."));
            }
            Effect::OnlineSearch(q) => self.hub.spawn("online search", move |_| {
                let page = manage::online_search(&q).map_err(|e| e.to_string());
                Done::Online(q, page)
            }),
            Effect::Download { source, id } => {
                let key = format!("{source}:{id}");
                let picture = self.hub.pictures.get(&key).cloned().ok_or("Search again, then download.")?;
                if self.hub.downloads.contains_key(&key) {
                    return Ok(());
                }
                let cancel = Arc::new(AtomicBool::new(false));
                self.hub.downloads.insert(key.clone(), cancel.clone());
                let wake = self.hub.wake;
                self.hub.spawn("download", move |tx| {
                    let mut last: Option<Instant> = None;
                    let mut progress = |done: u64, total: Option<u64>| {
                        if last.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                            last = Some(Instant::now());
                            let _ = tx.send(Done::Progress { key: key.clone(), done, total: total.unwrap_or(0) });
                            wake_up(wake);
                        }
                    };
                    let result = wf_workshop::download_picture(&picture, &library::online_dir(), &mut progress, &cancel)
                        .map_err(|e| e.to_string());
                    Done::Downloaded { key, result }
                });
            }
            Effect::Cancel(key) => {
                if let Some(flag) = self.hub.downloads.get(&key) {
                    flag.store(true, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }

    /// Applies settings the page replaced: hotkeys, start with Windows, frame cap, then
    /// everything shown (fit, layout, playlists, speed, sound) and the pause rules.
    fn settings_changed(&mut self, old: wf_settings::Settings) {
        if old.hotkeys != self.settings.hotkeys {
            self.hotkeys = None; // unregister before registering again
            self.hotkeys = self.settings.hotkeys.then(|| hotkeys::register(Some(self.tray)));
        }
        if old.start_with_windows != self.settings.start_with_windows {
            let result = if self.settings.start_with_windows {
                std::env::current_exe().and_then(|exe| startup::enable(&exe)).map(drop)
            } else {
                startup::disable()
            };
            if let Err(e) = result {
                self.settings.start_with_windows = old.start_with_windows;
                self.notice(NoticeLevel::Error, &format!("Couldn't change start with Windows: {e}"));
            }
        }
        let s = &self.settings;
        if old.gpu_policy != s.gpu_policy {
            self.switch_gpu();
        } else if (old.quality_mode, old.quality, old.fps_cap) != (s.quality_mode, s.quality, s.fps_cap) {
            self.retune();
        }
        self.save();
        self.playlists.sync(&self.settings, &mut self.rng, Instant::now());
        self.refresh();
        self.next_probe = Instant::now();
    }

    /// Imports a file the user picked, on a worker thread.
    pub(super) fn import(&mut self, source: PathBuf) {
        self.hub.spawn("import", move |_| {
            let options = wf_import::ImportOptions { library: library::imports_dir(), ..Default::default() };
            Done::Imported(wf_import::import(&source, &options).map_err(|e| e.to_string()))
        });
    }

    fn finished(&mut self, done: Done) {
        match done {
            Done::Workshop(query, Ok(page)) => {
                let installed: HashSet<String> =
                    self.catalog.iter().filter_map(|i| i.manifest.as_ref()?.workshop_id.clone()).collect();
                let page = manage::workshop_page(query, page, &installed);
                self.hub.push(Event::WorkshopResults { page });
            }
            Done::Online(query, Ok(page)) => {
                for p in &page.items {
                    self.hub.pictures.insert(format!("{}:{}", p.source.name(), p.id), p.clone());
                }
                let page = manage::online_page(query, &page, &library::online_dir());
                self.hub.push(Event::OnlineResults { page });
            }
            Done::Workshop(query, Err(e)) | Done::Online(query, Err(e)) => {
                // An empty page clears the page's "Searching…" state.
                let page = wf_manager::ipc::RemotePage { query: query.clone(), items: Vec::new(), more: false };
                let event = if query.source.is_empty() {
                    Event::WorkshopResults { page }
                } else {
                    Event::OnlineResults { page }
                };
                self.hub.push(event);
                self.notice(NoticeLevel::Error, &format!("Search failed: {e}"));
            }
            Done::Progress { key, done, total } => self.hub.push(Event::DownloadProgress { key, done, total }),
            Done::Downloaded { key, result } => {
                self.hub.downloads.remove(&key);
                let (id, error) = match result {
                    Ok(path) => {
                        self.rescan();
                        (Some(wf_library::stable_id(&path)), None)
                    }
                    Err(e) => (None, Some(e)),
                };
                self.hub.push(Event::DownloadFinished { key, id, error });
            }
            Done::Imported(Ok(report)) => {
                self.rescan();
                let mut text = format!("Imported \"{}\" into your library.", report.title);
                if !report.warnings.is_empty() {
                    text.push_str(&format!(" ({} files skipped)", report.warnings.len()));
                }
                self.notice(NoticeLevel::Info, &text);
            }
            Done::Imported(Err(e)) => self.notice(NoticeLevel::Error, &format!("Couldn't import: {e}")),
            Done::UpdateChecked { manual, result } => {
                self.hub.update_busy = false;
                let configured = manage::updates_configured();
                let found = result.as_ref().ok().cloned().flatten();
                if let Some(rel) = found.filter(|_| configured) {
                    self.hub.push(Event::UpdateAvailable { version: rel.version.to_string(), notes: rel.notes.clone() });
                    if !self.hub.open() {
                        tray::balloon(self.tray, "Update available", &format!("Version {} — right-click the tray icon to install.", rel.version));
                    }
                    self.hub.update = Some(rel);
                    self.publish();
                } else if let Some((level, text)) = manage::update_notice(configured, &result.map(|r| r.map(|r| r.version.to_string())), manual) {
                    self.notice(level, &text);
                }
            }
            Done::UpdateDownloaded(result) => {
                self.hub.update_busy = false;
                let error = result.as_ref().err().cloned();
                self.hub.push(Event::DownloadFinished { key: UPDATE_KEY.into(), id: None, error: error.clone() });
                match result {
                    Ok(staged) => {
                        self.hub.staged = Some(staged);
                        self.exit = true; // main installs it once our windows and lock are gone
                    }
                    Err(e) => self.notice(NoticeLevel::Error, &format!("Couldn't download the update: {e}")),
                }
            }
            Done::Subscriptions(changes) => {
                self.rescan();
                if let Some(text) = manage::subscription_notice(&changes) {
                    self.notice(NoticeLevel::Info, &text);
                }
            }
        }
    }

    /// Closes the window (and WebView2) before the app goes away.
    pub(super) fn close_manager(&mut self) {
        self.hub.manager = None;
    }
}
