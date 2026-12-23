//! A self-contained backend over a folder of wallpapers. Changes live in memory only;
//! nothing on disk is touched. Used by the example and the integration tests.

use std::path::PathBuf;

use wf_library::Catalog;

use crate::ipc::{HotkeyInfo, Request, Response, State, WallpaperInfo};
use crate::window::{ManagerBackend, monitors};

/// A valid 24-bit BMP with a colour gradient (`hue` shifts the colours).
pub fn sample_bmp(w: u32, h: u32, hue: u8) -> Vec<u8> {
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut b = Vec::with_capacity(size as usize);
    b.extend_from_slice(b"BM");
    for v in [size, 0, 54, 40, w, h] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    for v in [0u32, row * h, 2835, 2835, 0, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for y in 0..h {
        for x in 0..w {
            b.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, hue]);
        }
        b.resize(b.len() + (row - w * 3) as usize, 0);
    }
    b
}

/// Writes a small library under `dir` (a project with every property control, a web
/// project, loose images) and returns `(library folder, managed downloads folder)`.
/// The managed folder holds one deletable wallpaper.
pub fn sample_library(dir: &std::path::Path) -> std::io::Result<(PathBuf, PathBuf)> {
    let lib = dir.join("library");
    let managed = dir.join("downloads");
    let put = |p: PathBuf, body: &[u8]| -> std::io::Result<()> {
        std::fs::create_dir_all(p.parent().unwrap_or(dir))?;
        std::fs::write(p, body)
    };
    put(lib.join("aurora").join("preview.bmp"), &sample_bmp(640, 360, 200))?;
    put(lib.join("aurora").join("index.html"), b"<!doctype html><body style='background:#123'>")?;
    put(
        lib.join("aurora").join("project.json"),
        br##"{"title":"Aurora Drift","type":"web","file":"index.html","preview":"preview.bmp","tags":["Nature","Sky"],"contentrating":"Everyone",
        "general":{"properties":{
          "head":{"type":"text","text":"<h4>Look</h4>","order":0},
          "stars":{"type":"bool","text":"Show stars","value":true,"order":1},
          "speed":{"type":"slider","text":"Drift speed","value":0.4,"min":0,"max":1,"order":2},
          "count":{"type":"slider","text":"Layers","value":3,"min":1,"max":8,"fraction":false,"order":3},
          "tint":{"type":"color","text":"Tint","value":"0.2 0.8 0.6","order":4},
          "mode":{"type":"combo","text":"Mode","value":"calm","order":5,"options":[{"label":"Calm","value":"calm"},{"label":"Storm","value":"storm"}]},
          "caption":{"type":"textinput","text":"Caption","value":"","order":6},
          "music":{"type":"file","text":"Music","value":"","order":7}
        }}}"##,
    )?;
    put(lib.join("Dunes.bmp"), &sample_bmp(800, 450, 40))?;
    put(lib.join("Harbour Night.bmp"), &sample_bmp(800, 450, 120))?;
    put(managed.join("Downloaded Peak.bmp"), &sample_bmp(800, 450, 90))?;
    Ok((lib, managed))
}

pub struct DemoBackend {
    state: State,
    folders: Vec<PathBuf>,
    managed: PathBuf,
    /// Every request seen, for tests.
    pub log: Vec<Request>,
}

impl DemoBackend {
    /// Scans `folders`; `managed` plays the role of the wallpaper folder.
    pub fn new(folders: Vec<PathBuf>, managed: PathBuf) -> Self {
        let mut me = DemoBackend {
            state: State {
                monitors: monitors(),
                has_battery: true,
                library_folder: managed.to_string_lossy().into_owned(),
                hotkeys: vec![
                    HotkeyInfo { action: "Pause / resume".into(), keys: "Ctrl+Alt+P".into() },
                    HotkeyInfo { action: "Next wallpaper".into(), keys: "Ctrl+Alt+Right".into() },
                    HotkeyInfo { action: "Open manager".into(), keys: "Ctrl+Alt+W".into() },
                ],
                ..State::default()
            },
            folders,
            managed,
            log: Vec::new(),
        };
        me.rescan();
        me
    }

    fn rescan(&mut self) {
        let cat = Catalog::scan(&self.folders);
        self.state.items = cat.items.iter().map(|i| WallpaperInfo::from_item(i, &self.managed)).collect();
    }

    fn item_mut(&mut self, id: &str) -> Option<&mut WallpaperInfo> {
        self.state.items.iter_mut().find(|i| i.id == id)
    }

    fn show(&mut self, monitor: String, id: String) {
        self.state.settings.screen_mut(&monitor).wallpaper = Some(id.clone());
        self.state.shown.insert(monitor, id);
    }

    fn state(&self) -> Response {
        let placed = crate::widgets::place(&self.state.settings.widgets, &self.state.monitors);
        Response::State { state: Box::new(State { placed, ..self.state.clone() }) }
    }
}

impl ManagerBackend for DemoBackend {
    fn get_state(&mut self) -> State {
        self.state.clone()
    }

    fn apply(&mut self, request: Request) -> Response {
        self.log.push(request.clone());
        match request {
            Request::ScanLibrary => self.rescan(),
            Request::SetWallpaper { id, monitor } => {
                let targets: Vec<String> = match monitor {
                    Some(m) => vec![m],
                    None => self.state.monitors.iter().map(|m| m.id.clone()).collect(),
                };
                for m in targets {
                    self.show(m, id.clone());
                }
            }
            Request::NextWallpaper { monitor } => {
                let targets: Vec<String> = self.state.monitors.iter().map(|m| m.id.clone()).filter(|m| monitor.as_ref().is_none_or(|x| x == m)).collect();
                for m in targets {
                    let at = self.state.items.iter().position(|i| Some(&i.id) == self.state.shown.get(&m)).map_or(0, |i| i + 1);
                    if let Some(next) = self.state.items.iter().cycle().nth(at) {
                        self.show(m, next.id.clone());
                    }
                }
            }
            Request::SetFavourite { id, on } => {
                self.state.favourites.retain(|f| *f != id);
                if on {
                    self.state.favourites.push(id);
                }
            }
            Request::DeleteItem { id } => {
                let Some(item) = self.state.items.iter().find(|i| i.id == id) else {
                    return Response::error("no such wallpaper");
                };
                if !item.deletable {
                    return Response::error("only wallpapers downloaded by wallpaper frame can be deleted");
                }
                // Demo only forgets the item; the real app removes the files.
                self.state.items.retain(|i| i.id != id);
            }
            Request::SetProperty { id, key, value } => {
                let Some(item) = self.item_mut(&id) else { return Response::error("no such wallpaper") };
                if let Some(p) = item.properties.iter_mut().find(|p| p.key == key) {
                    p.value = value;
                }
            }
            Request::SetSpeed { id, speed } => {
                let Some(item) = self.item_mut(&id) else { return Response::error("no such wallpaper") };
                item.speed = speed.map(|s| s.clamp(wf_settings::SPEED_RANGE.0, wf_settings::SPEED_RANGE.1));
            }
            Request::ResetProperties { id } => {
                let cat = Catalog::scan(&self.folders);
                let fresh = cat.items.iter().find(|i| i.id == id).map(|i| WallpaperInfo::from_item(i, &self.managed));
                if let (Some(fresh), Some(item)) = (fresh, self.item_mut(&id)) {
                    item.properties = fresh.properties;
                }
            }
            Request::SaveSettings { settings } => {
                self.state.settings = settings;
                self.state.settings.tidy();
            }
            Request::SetPaused { paused } => self.state.paused = paused,
            Request::SetPauseMaximized { on } => self.state.pause_maximized = on,
            Request::SetLibraryFolder { path } => {
                self.state.library_folder = path.clone();
                self.folders = vec![PathBuf::from(path)];
                self.rescan();
            }
            Request::AddWallpapers { paths } => {
                return Response::error(format!("The demo can't add wallpapers ({} files given).", paths.len()));
            }
            Request::OpenFolder { .. }
            | Request::OpenLibraryFolder
            | Request::OpenSteamStore
            | Request::CheckUpdates
            | Request::InstallUpdate => {
                return Response::Ok;
            }
            Request::WorkshopSearch { .. }
            | Request::WorkshopSubscribe { .. }
            | Request::WorkshopUnsubscribe { .. }
            | Request::OnlineSearch { .. }
            | Request::OnlineDownload { .. }
            | Request::CancelDownload { .. }
            | Request::WorkshopCopy { .. } => {
                return Response::error("Workshop and online sources are not available in the demo");
            }
            Request::Ready | Request::GetState | Request::PickPath { .. } | Request::WidgetLayout { .. } | Request::ArrangeWidgets { .. } | Request::Fonts | Request::Clock => {}
        }
        self.state()
    }
}
