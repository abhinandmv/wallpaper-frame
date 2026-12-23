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
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, PostMessageW, WM_NULL};
use wf_manager::ipc::{HotkeyInfo, NoticeLevel, RemoteQuery, State};
use wf_manager::{Event, Manager, ManagerBackend, Request, Response};
use wf_system::hotkeys::{self, Shortcut};
use wf_system::{startup, stats};
use wf_worker::Command;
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
    /// Files copied into the wallpaper folder; `set` is the screens key to show the first on.
    Added { added: library::Added, set: Option<String> },
    Subscriptions(wf_workshop::Changes),
    /// One Workshop item copied into the wallpaper folder (`copied` is its id when it worked).
    CopyProgress { done: u32, total: u32, copied: Option<String> },
    /// The copy the user asked for ended; lines like "Title: reason" for what failed.
    Copied { copied: u32, failed: Vec<String> },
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
    /// Warnings of the last scan, so the page hears about new ones only.
    scan_warnings: usize,
    /// A Workshop copy is running.
    copying: bool,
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
            scan_warnings: 0,
            copying: false,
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

fn hotkey_label(a: Shortcut) -> &'static str {
    match a {
        Shortcut::Pause => "Pause / resume",
        Shortcut::Mute => "Mute / unmute",
        Shortcut::Skip => "Next wallpaper",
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
        // Wallpaper Engine may have been installed (or removed) since the last look.
        self.steam = wf_library::steam_status();
        self.publish();
        let bridge = Bridge { inbox: self.hub.inbox.clone(), snapshot: self.hub.snapshot.clone() };
        match Manager::open(None, Box::new(bridge)) {
            Ok(m) => {
                tray::set_window_icon(m.hwnd());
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
        let monitors = wf_manager::monitors();
        State {
            placed: wf_manager::widgets::place(&s.widgets, &monitors),
            has_battery: manage::has_battery(stats::Sampler::new().sample(stats::Want { battery: true, ..Default::default() }).battery),
            items: self.infos.iter().map(|i| manage::with_values(i.clone(), s)).collect(),
            monitors,
            shown: manage::shown_ids(&self.monitors.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), &self.shown, &self.catalog),
            settings: manage::to_page(s, &self.catalog, &self.fill()),
            library_folder: s.library_dir().to_string_lossy().into_owned(),
            workshop: self.workshop_infos.iter().map(|i| manage::with_values(i.clone(), s)).collect(),
            steam: self.steam,
            favourites: s.favourites.clone(),
            paused: self.user_paused,
            pause_maximized: s.pause_maximized,
            scanning: self.library_scan.is_some(),
            adapters: self
                .adapters
                .iter()
                .map(|a| wf_manager::ipc::AdapterView { name: a.name.clone(), luid: a.luid, integrated: a.integrated })
                .collect(),
            gpu_in_use: self.gpu_in_use.clone(),
            quality_now: self.quality_now.clone(),
            update: self.update_version(),
            hotkeys: Shortcut::ALL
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
    pub(super) fn notice(&self, level: NoticeLevel, text: &str) {
        if self.hub.open() {
            self.hub.push(Event::Notice { level, text: text.into() });
        } else {
            tray::balloon(self.tray, "wallpaper frame", text);
        }
    }

    pub(super) fn rescan(&mut self) {
        self.library_scan = Some(library::scan_in_background(self.settings.library_dir(), wf_manager::guard::thumbs_dir()));
    }

    /// Copies the installed Workshop items `ids` (and Wallpaper Engine's assets) into the
    /// wallpaper folder on a worker thread, so they survive Wallpaper Engine being uninstalled.
    fn copy_workshop(&mut self, ids: &[String]) -> Result<(), String> {
        if self.hub.copying {
            return Err("Already copying Workshop wallpapers; wait for that to finish.".into());
        }
        let items: Vec<(PathBuf, String, String)> = self
            .workshop_infos
            .iter()
            .filter(|i| ids.contains(&i.id))
            .map(|i| (PathBuf::from(&i.folder), i.id.clone(), i.title.clone()))
            .collect();
        if items.is_empty() {
            return Err("Those Workshop wallpapers are no longer installed.".into());
        }
        self.hub.copying = true;
        let total = items.len() as u32;
        self.hub.push(Event::WorkshopCopyProgress { done: 0, total, copied: None });
        let (folder, wake) = (self.settings.library_dir(), self.hub.wake);
        self.hub.spawn("workshop copy", move |tx| {
            let dirs: Vec<PathBuf> = items.iter().map(|(d, ..)| d.clone()).collect();
            let (mut done, mut copied, mut failed) = (0, 0, Vec::new());
            crate::archive::copy_items(&dirs, &folder, |src, result| {
                let (_, id, title) = items.iter().find(|(d, ..)| d == src).expect("one of ours");
                done += 1;
                let ok = match result {
                    Ok(_) => {
                        copied += 1;
                        Some(id.clone())
                    }
                    Err(e) => {
                        failed.push(format!("{title} ({e})"));
                        None
                    }
                };
                let _ = tx.send(Done::CopyProgress { done, total, copied: ok });
                wake_up(wake);
            });
            Done::Copied { copied, failed }
        });
        Ok(())
    }

    /// Copies `paths` (asking with a file dialog when empty) into the wallpaper folder on a
    /// worker thread. With `set`, the first one becomes the wallpaper where the user is.
    pub(super) fn add_wallpapers(&mut self, paths: Vec<PathBuf>, set: bool) {
        let paths = if paths.is_empty() {
            let owner = self.hub.manager.as_ref().filter(|m| m.is_open()).map(Manager::hwnd);
            system::choose_wallpapers(owner, !set).into_iter().map(PathBuf::from).collect()
        } else {
            paths
        };
        if paths.is_empty() {
            return;
        }
        let folder = self.settings.library_dir();
        let set = set.then(|| self.pick_target());
        self.hub.spawn("add wallpapers", move |_| Done::Added { added: library::add_files(&paths, &folder), set });
    }

    /// A finished library scan.
    pub(super) fn scanned(&mut self, scan: library::Scan) {
        self.library = Some(library::menu_entries(&scan.library));
        // Workshop items aren't in the Library, but they can still be shown and set up.
        self.catalog = scan.library.into_iter().chain(scan.workshop).collect();
        self.infos = scan.infos;
        self.workshop_infos = scan.workshop_infos;
        self.steam = scan.steam;
        self.library_scan = None;
        self.publish();
        // Scans are silent; the page only hears when something new was skipped.
        let skipped = std::mem::replace(&mut self.hub.scan_warnings, scan.warnings.len());
        if scan.warnings.len() > skipped {
            self.hub.push(Event::ScanFinished { found: self.infos.len() as u32, warnings: scan.warnings });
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
        let managed = self.settings.library_dir();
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
            Effect::Next(monitor) => match monitor {
                Some(m) => self.next_on(&m),
                None => self.next(),
            },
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
                // Sent after the settings snapshot that holds the new values (see `sync_worker`).
                for (m, shown) in self.monitors.iter().zip(&self.shown) {
                    if shown.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(&entry)) {
                        self.outgoing.push((m.id.clone(), serde_json::json!({ "entry": entry, "changes": changes })));
                    }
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
                if let Some(reason) = manage::subscribe_blocked(self.steam) {
                    return Err(reason.into());
                }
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
                let dir = library::downloads_dir(&self.settings.library_dir());
                self.hub.spawn("download", move |tx| {
                    let mut last: Option<Instant> = None;
                    let mut progress = |done: u64, total: Option<u64>| {
                        if last.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                            last = Some(Instant::now());
                            let _ = tx.send(Done::Progress { key: key.clone(), done, total: total.unwrap_or(0) });
                            wake_up(wake);
                        }
                    };
                    let result = wf_workshop::download_picture(&picture, &dir, &mut progress, &cancel)
                        .map_err(|e| e.to_string());
                    Done::Downloaded { key, result }
                });
            }
            Effect::AddWallpapers(paths) => self.add_wallpapers(paths, false),
            Effect::CopyWorkshop(ids) => self.copy_workshop(&ids)?,
            Effect::ArrangeWidgets(monitor) => {
                self.sync_worker(); // it starts from the widgets as they are now
                if let Some(pid) = self.worker.worker_pid() {
                    // SAFETY: lets the worker's window take the keyboard from ours; may be refused.
                    let _ = unsafe { AllowSetForegroundWindow(pid) };
                }
                self.worker
                    .send(Command::ArrangeWidgets { monitor })
                    .map_err(|_| "The desktop isn't ready yet. Try again in a moment.")?;
            }
            Effect::OpenDir(dir) => {
                std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
                system::open(&dir.to_string_lossy())?;
            }
            Effect::OpenSteamStore => {
                let url = manage::store_url(self.steam);
                if system::open(url).is_err() {
                    system::open(manage::STORE_PAGE)?;
                }
            }
            Effect::Cancel(key) => {
                if let Some(flag) = self.hub.downloads.get(&key) {
                    flag.store(true, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }

    /// Applies settings the page replaced: hotkeys, start with Windows, then what each monitor
    /// shows and the pause rules. The worker picks up the rest from the new settings.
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
        self.save();
        self.playlists.sync(&self.settings, &mut self.rng, Instant::now());
        self.refresh();
        self.next_probe = Instant::now();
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
                let page = manage::online_page(query, &page, &library::downloads_dir(&self.settings.library_dir()));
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
            Done::Added { added, set } => {
                if !added.added.is_empty() {
                    self.rescan();
                    let n = added.added.len();
                    self.notice(NoticeLevel::Info, &format!("Added {n} wallpaper{} to your wallpaper folder.", if n == 1 { "" } else { "s" }));
                }
                if !added.errors.is_empty() {
                    self.notice(NoticeLevel::Error, &format!("Couldn't add {}", added.errors.join("; ")));
                }
                if let (Some(key), Some(path)) = (set, added.added.first().and_then(|p| library::playable(p))) {
                    self.set_wallpaper(path, &key);
                }
            }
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
            Done::CopyProgress { done, total, copied } => self.hub.push(Event::WorkshopCopyProgress { done, total, copied }),
            Done::Copied { copied, failed } => {
                self.hub.copying = false;
                self.rescan();
                if copied > 0 {
                    let s = if copied == 1 { "" } else { "s" };
                    self.notice(NoticeLevel::Info, &format!("Copied {copied} Workshop wallpaper{s} into your library."));
                }
                if !failed.is_empty() {
                    self.notice(NoticeLevel::Error, &format!("Couldn't copy {}", failed.join("; ")));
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
