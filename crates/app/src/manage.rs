//! What the manager page's requests mean for the app, kept pure so it can be tested without
//! windows: [`plan`] turns a request into settings changes plus [`Effect`]s that `App`
//! carries out, and the helpers here build what the page sees.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use wf_library::{Item, Kind, Manifest, Setting};
use wf_manager::Request;
use wf_manager::ipc::{NoticeLevel, RemoteItem, RemotePage, RemoteQuery, WallpaperInfo};
use wf_settings::{Settings, Widget};
use wf_system::stats::Battery;
use wf_workshop::{
    CommonsSet, NasaQuery, PicturePage, WallhavenQuery, WikimediaQuery, WorkshopPage, WorkshopQuery, WorkshopSort,
};

use crate::plan::ALL_SCREENS;
use wf_library::SteamStatus;

/// Something the app has to do after a request changed (or didn't change) the settings.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Save,
    Rescan,
    Wallpaper { path: String, key: String },
    /// Next wallpaper on this monitor (`None`: all of them).
    Next(Option<String>),
    /// Move to the Recycle Bin, then forget the id's favourite and property values.
    Recycle { path: PathBuf, id: String },
    /// Live update for the page showing `entry`: `{ key: { value } }`.
    Properties { entry: String, changes: Map<String, Value> },
    /// Settings were replaced; carries the old ones so the app applies what changed.
    Settings(Box<Settings>),
    Paused(bool),
    Probe,
    Reveal(PathBuf),
    WorkshopSearch(RemoteQuery),
    /// Hand the item to the Steam client (subscribe or unsubscribe happen there).
    OpenInSteam { id: String, subscribe: bool },
    OnlineSearch(RemoteQuery),
    Download { source: String, id: String },
    Cancel(String),
    /// Copy these files into the wallpaper folder; empty asks with a file dialog first.
    AddWallpapers(Vec<PathBuf>),
    /// Copy these installed Workshop items (by id) into the wallpaper folder.
    CopyWorkshop(Vec<String>),
    /// Open a folder in Explorer.
    OpenDir(PathBuf),
    /// Open [`store_url`] for the current Steam state.
    OpenSteamStore,
    /// Arrange this monitor's widgets on the real desktop.
    ArrangeWidgets(String),
    CheckUpdates,
    InstallUpdate,
}

const ONLINE_SOURCES: [&str; 3] = ["wallhaven", "nasa", "wikimedia"];

/// Applies `req` to `s` and lists what else must happen. `fill` is what [`shown_fill`] put
/// into the page's copy of the settings, so it can be taken out again on save.
pub fn plan(
    req: Request,
    s: &mut Settings,
    items: &[Item],
    managed: &Path,
    fill: &BTreeMap<String, String>,
) -> Result<Vec<Effect>, String> {
    let find = |id: &str| {
        items.iter().find(|i| i.id == id).ok_or_else(|| "That wallpaper is no longer in the library.".to_string())
    };
    Ok(match req {
        Request::ScanLibrary => vec![Effect::Rescan],
        Request::SetWallpaper { id, monitor } => {
            let path = playable(find(&id)?)?;
            vec![Effect::Wallpaper { path, key: monitor.unwrap_or_else(|| ALL_SCREENS.into()) }]
        }
        Request::NextWallpaper { monitor } => vec![Effect::Next(monitor)],
        Request::SetFavourite { id, on } => {
            s.favourites.retain(|f| *f != id);
            if on {
                s.favourites.push(id);
            }
            vec![Effect::Save]
        }
        Request::DeleteItem { id } => {
            let path = own_path(find(&id)?);
            wf_manager::guard::check_deletable(&path, managed)
                .map_err(|_| "Only wallpapers inside your wallpaper folder can be deleted.".to_string())?;
            vec![Effect::Recycle { path, id }]
        }
        Request::SetProperty { id, key, value } => {
            let item = find(&id)?;
            let setting = settings_of(item)
                .iter()
                .find(|p| p.key == key)
                .ok_or_else(|| "This wallpaper has no such setting.".to_string())?;
            let stored = if is_color(setting) {
                let hex = value.as_str().and_then(wf_web::hex_to_color);
                Value::from(hex.ok_or_else(|| "Colours must look like #rrggbb.".to_string())?)
            } else {
                value
            };
            let mut changes = Map::new();
            if let Some(v) = wf_web::normalize_property(&setting.control, &stored) {
                changes.insert(key.clone(), json!({ "value": v }));
            }
            s.property_values.entry(id).or_default().insert(key, stored);
            live_update(item, changes).into_iter().chain([Effect::Save]).collect()
        }
        Request::ResetProperties { id } => {
            let item = find(&id)?;
            s.property_values.remove(&id);
            let defaults = settings_of(item)
                .iter()
                .filter_map(|p| Some((p.key.clone(), json!({ "value": wf_web::normalize_property(&p.control, &p.default)? }))))
                .collect();
            live_update(item, defaults).into_iter().chain([Effect::Save]).collect()
        }
        Request::SetSpeed { id, speed } => {
            let entry = find(&id)?.entry.as_ref().ok_or_else(|| "This wallpaper has no file to show.".to_string())?;
            s.set_speed_tweak(&entry.to_string_lossy(), speed);
            vec![Effect::Save]
        }
        Request::SaveSettings { settings } => {
            let mut new = from_page(settings, items, fill);
            // Changed only by SetLibraryFolder, so a late save from the page can't undo it.
            new.library_folder = s.library_folder.clone();
            new.tidy();
            let old = std::mem::replace(s, new);
            vec![Effect::Settings(Box::new(old))]
        }
        Request::SetPaused { paused } => vec![Effect::Paused(paused)],
        Request::SetPauseMaximized { on } => {
            s.pause_maximized = on;
            vec![Effect::Save, Effect::Probe]
        }
        Request::SetLibraryFolder { path } => {
            if !Path::new(path.trim()).is_absolute() {
                return Err("Choose a folder with a full path.".into());
            }
            s.library_folder = Some(path);
            s.tidy();
            vec![Effect::Save, Effect::Rescan]
        }
        Request::OpenLibraryFolder => vec![Effect::OpenDir(s.library_dir())],
        Request::AddWallpapers { paths } => vec![Effect::AddWallpapers(paths.into_iter().map(PathBuf::from).collect())],
        Request::OpenSteamStore => vec![Effect::OpenSteamStore],
        Request::OpenFolder { id } => vec![Effect::Reveal(own_path(find(&id)?))],
        Request::CheckUpdates => vec![Effect::CheckUpdates],
        Request::InstallUpdate => vec![Effect::InstallUpdate],
        Request::WorkshopSearch { query } => vec![Effect::WorkshopSearch(query)],
        Request::WorkshopSubscribe { id } | Request::WorkshopUnsubscribe { id } if !wf_workshop::is_workshop_id(&id) => {
            return Err("That isn't a Workshop item.".into());
        }
        Request::WorkshopSubscribe { id } => vec![Effect::OpenInSteam { id, subscribe: true }],
        Request::WorkshopUnsubscribe { id } => vec![Effect::OpenInSteam { id, subscribe: false }],
        Request::OnlineSearch { query } => {
            if !ONLINE_SOURCES.contains(&query.source.as_str()) {
                return Err(format!("Unknown source {:?}.", query.source));
            }
            vec![Effect::OnlineSearch(query)]
        }
        Request::OnlineDownload { source, id } => vec![Effect::Download { source, id }],
        Request::CancelDownload { key } => vec![Effect::Cancel(key)],
        Request::WorkshopCopy { ids } if ids.is_empty() => return Err("Choose Workshop wallpapers to copy first.".into()),
        Request::WorkshopCopy { ids } => vec![Effect::CopyWorkshop(ids)],
        Request::ArrangeWidgets { monitor } => vec![Effect::ArrangeWidgets(monitor)],
        // Answered by the manager itself.
        Request::Ready | Request::GetState | Request::PickPath { .. } | Request::WidgetLayout { .. } | Request::Fonts | Request::Clock => Vec::new(),
    })
}

fn live_update(item: &Item, changes: Map<String, Value>) -> Option<Effect> {
    let entry = item.entry.as_ref()?.to_string_lossy().into_owned();
    (!changes.is_empty()).then_some(Effect::Properties { entry, changes })
}

fn settings_of(item: &Item) -> &[Setting] {
    item.manifest.as_ref().map_or(&[], |m| m.settings.as_slice())
}

fn is_color(s: &Setting) -> bool {
    s.control.eq_ignore_ascii_case("color")
}

/// The file to show for an item we can play today.
fn playable(item: &Item) -> Result<String, String> {
    match item.kind {
        Kind::Video | Kind::Image | Kind::Gif | Kind::Web | Kind::Application | Kind::Scene | Kind::Live2d => item
            .entry
            .as_ref()
            .map(|e| e.to_string_lossy().into_owned())
            .ok_or_else(|| "This wallpaper has no file to show.".into()),
        _ => Err("This kind of wallpaper can't be shown yet.".into()),
    }
}

/// What deleting or revealing an item means: a loose file is itself, a project its folder.
pub fn own_path(item: &Item) -> PathBuf {
    match (&item.manifest, &item.entry) {
        (None, Some(entry)) => entry.clone(),
        _ => item.folder.clone(),
    }
}

/// Takes over what "Arrange on real desktop" changed: places and sizes of widgets that still
/// exist, and removals. Entries that make no sense are left out. True when anything changed.
pub fn arranged(s: &mut Settings, changed: &[Value], removed: &[String]) -> bool {
    let before = s.widgets.clone();
    for new in changed.iter().filter_map(|v| serde_json::from_value::<Widget>(v.clone()).ok()) {
        if let Some(w) = s.widgets.iter_mut().find(|w| w.id == new.id) {
            // The rest may have been edited in the window meanwhile.
            let Widget { anchor_x, anchor_y, x, y, width, height, font_size, .. } = new;
            *w = Widget { anchor_x, anchor_y, x, y, width, height, font_size, ..w.clone() };
        }
    }
    s.widgets.retain(|w| !removed.contains(&w.id));
    s.tidy();
    s.widgets != before
}

// ---- paths in settings vs. ids on the page ----

fn path_key(p: &str) -> String {
    p.trim().replace('/', "\\").to_lowercase()
}

/// Monitors showing something their own `screens` entry doesn't name (the "*" fallback, a
/// layout's shared picture), so the page can show every monitor's current wallpaper.
/// Monitors running a playlist are left alone.
pub fn shown_fill(s: &Settings, monitors: &[String], shown: &[Option<String>]) -> BTreeMap<String, String> {
    monitors
        .iter()
        .zip(shown)
        .filter_map(|(id, path)| {
            let screen = s.screens.get(id);
            let named = screen.is_some_and(|sc| sc.wallpaper.is_some() || sc.playlist.is_some());
            (!named).then(|| Some((id.clone(), path.clone()?)))?
        })
        .collect()
}

/// What each monitor shows right now, as the page names it: library ids, else the path.
pub fn shown_ids(monitors: &[String], shown: &[Option<String>], items: &[Item]) -> BTreeMap<String, String> {
    let id_of = |path: &str| {
        let key = path_key(path);
        let same = |i: &&Item| i.entry.as_ref().is_some_and(|e| path_key(&e.to_string_lossy()) == key);
        items.iter().find(same).map_or_else(|| path.to_string(), |i| i.id.clone())
    };
    monitors.iter().zip(shown).filter_map(|(m, path)| Some((m.clone(), id_of(path.as_ref()?)))).collect()
}

/// The page's copy of the settings: library wallpapers named by id, monitors filled in.
pub fn to_page(s: &Settings, items: &[Item], fill: &BTreeMap<String, String>) -> Settings {
    let ids: HashMap<String, &str> = items
        .iter()
        .filter_map(|i| Some((path_key(&i.entry.as_ref()?.to_string_lossy()), i.id.as_str())))
        .collect();
    let to_id = |p: &mut String| {
        if let Some(id) = ids.get(&path_key(p)) {
            *p = (*id).to_string();
        }
    };
    let mut out = s.clone();
    for (monitor, path) in fill {
        out.screen_mut(monitor).wallpaper = Some(path.clone());
    }
    out.screens.values_mut().filter_map(|sc| sc.wallpaper.as_mut()).for_each(to_id);
    out.playlists.iter_mut().flat_map(|p| p.items.iter_mut()).for_each(to_id);
    out
}

/// Back from the page: ids become paths again and filled-in monitors are dropped.
pub fn from_page(mut page: Settings, items: &[Item], fill: &BTreeMap<String, String>) -> Settings {
    let paths: HashMap<&str, String> = items
        .iter()
        .filter_map(|i| Some((i.id.as_str(), i.entry.as_ref()?.to_string_lossy().into_owned())))
        .collect();
    let to_path = |p: &mut String| {
        if let Some(path) = paths.get(p.as_str()) {
            *p = path.clone();
        }
    };
    for (monitor, screen) in &mut page.screens {
        if let Some(w) = screen.wallpaper.as_mut() {
            to_path(w);
        }
        if screen.wallpaper.as_ref().zip(fill.get(monitor)).is_some_and(|(w, f)| path_key(w) == path_key(f)) {
            screen.wallpaper = None;
        }
    }
    page.screens.retain(|_, sc| *sc != wf_settings::Screen::default());
    page.playlists.iter_mut().flat_map(|p| p.items.iter_mut()).for_each(to_path);
    page
}

/// Whether to offer the battery widget: always, unless Windows says there is no battery.
pub fn has_battery(reading: Option<Battery>) -> bool {
    reading != Some(Battery::Absent)
}

// ---- user properties ----

/// The page's view of an item with the user's stored values and own speed in place of the
/// defaults.
pub fn with_values(mut info: WallpaperInfo, s: &Settings) -> WallpaperInfo {
    info.speed = info.entry.as_ref().and_then(|e| s.speed_tweaks.get(e)).copied();
    let Some(stored) = s.property_values.get(&info.id) else { return info };
    for p in &mut info.properties {
        let Some(v) = stored.get(&p.key) else { continue };
        let shown = if p.control == "color" {
            v.as_str().and_then(wf_web::color_to_hex).map(Value::from)
        } else {
            wf_web::normalize_property(&p.control, v)
        };
        if let Some(shown) = shown {
            p.value = shown;
        }
    }
    info
}

/// Starting properties for the web page in `folder`: project.json defaults with the user's
/// values for that wallpaper on top.
pub fn merged_properties(folder: &Path, values: &BTreeMap<String, Map<String, Value>>) -> Map<String, Value> {
    let mut props = crate::live::web_properties(folder);
    let Ok(m) = Manifest::load(folder) else { return props };
    // Same id the library gives this folder.
    let id = m.workshop_id.clone().unwrap_or_else(|| wf_library::stable_id(folder));
    for (key, value) in values.get(&id).into_iter().flatten() {
        let Some(setting) = m.settings.iter().find(|s| s.key == *key) else { continue };
        if let Some(v) = wf_web::normalize_property(&setting.control, value) {
            props.insert(key.clone(), json!({ "value": v }));
        }
    }
    props
}

// ---- updates ----

/// True when this copy can verify (and so install) updates.
pub fn updates_configured() -> bool {
    wf_update::RELEASE_PUBLIC_KEY.is_some()
}

/// What to tell the user after a check that found no installable update. `result` holds
/// the newer version, if any. Automatic checks only speak up about errors worth seeing.
pub fn update_notice(configured: bool, result: &Result<Option<String>, String>, manual: bool) -> Option<(NoticeLevel, String)> {
    if !configured {
        return manual.then(|| (NoticeLevel::Info, "Updates aren't set up yet.".into()));
    }
    match result {
        Ok(Some(v)) => Some((NoticeLevel::Info, format!("Version {v} is available."))),
        Ok(None) => manual.then(|| (NoticeLevel::Info, "You're up to date.".into())),
        Err(e) => manual.then(|| (NoticeLevel::Error, format!("Couldn't check for updates: {e}"))),
    }
}

// ---- workshop and online sources ----

pub fn workshop_query(q: &RemoteQuery) -> WorkshopQuery {
    let sort = match q.sort.as_str() {
        "recent" => WorkshopSort::MostRecent,
        "updated" => WorkshopSort::LastUpdated,
        "top" => WorkshopSort::TopRated,
        "subscribed" => WorkshopSort::MostSubscribed,
        "" | "relevance" if !q.text.trim().is_empty() => WorkshopSort::Relevance,
        _ => WorkshopSort::Trending { days: 7 },
    };
    WorkshopQuery { sort, text: q.text.trim().to_string(), tags: q.tags.clone(), page: q.page.max(1), ..WorkshopQuery::default() }
}

pub fn workshop_page(query: RemoteQuery, page: WorkshopPage, installed: &HashSet<String>) -> RemotePage {
    let more = page.page < page.total_pages;
    let items = page
        .items
        .into_iter()
        .map(|w| RemoteItem {
            source: "workshop".into(),
            installed: installed.contains(&w.id),
            kind: w.kind.and_then(|k| serde_json::to_value(k).ok()?.as_str().map(str::to_owned)).unwrap_or_default(),
            size_bytes: (w.file_size > 0).then_some(w.file_size),
            id: w.id,
            title: w.title,
            author: String::new(),
            preview_url: w.preview_url,
            tags: w.tags,
        })
        .collect();
    RemotePage { query, items, more }
}

/// Runs an online search (blocking; call it on a worker thread).
pub fn online_search(q: &RemoteQuery) -> Result<PicturePage, wf_workshop::Error> {
    let text = q.text.trim().to_string();
    let page = q.page.max(1);
    match q.source.as_str() {
        "nasa" => wf_workshop::search_nasa(&NasaQuery { text, page, ..NasaQuery::default() }),
        "wikimedia" => {
            let set = if text.is_empty() { CommonsSet::Featured } else { CommonsSet::All };
            wf_workshop::search_wikimedia(&WikimediaQuery { text, set, page })
        }
        _ => wf_workshop::search_wallhaven(&WallhavenQuery { text, page, ..WallhavenQuery::default() }),
    }
}

/// Page view of online results; `installed` when the file is already in `dir`.
pub fn online_page(query: RemoteQuery, page: &PicturePage, dir: &Path) -> RemotePage {
    let items = page
        .items
        .iter()
        .map(|p| RemoteItem {
            source: p.source.name().into(),
            id: p.id.clone(),
            title: p.title.clone(),
            author: p.author.clone(),
            preview_url: p.thumb_url.clone(),
            kind: "image".into(),
            tags: Vec::new(),
            size_bytes: None,
            installed: dir.join(wf_workshop::picture_file_name(p)).is_file(),
        })
        .collect();
    RemotePage { query, items, more: page.has_more }
}

/// Where the user gets what the Workshop needs: Steam itself, else Wallpaper Engine.
pub fn store_url(status: SteamStatus) -> &'static str {
    match status {
        SteamStatus::NoSteam => "https://store.steampowered.com/about/",
        _ => "steam://store/431960",
    }
}

/// Wallpaper Engine's store page in the browser, for when `steam://` doesn't open.
pub const STORE_PAGE: &str = "https://store.steampowered.com/app/431960/";

/// Why subscribing can't work here, if it can't: without Steam or Wallpaper Engine, Steam
/// never downloads the item, so sending the user there would just look broken.
pub fn subscribe_blocked(status: SteamStatus) -> Option<&'static str> {
    match status {
        SteamStatus::NoSteam => Some("Steam isn't installed. Workshop wallpapers come through Steam."),
        SteamStatus::NoWallpaperEngine => Some(
            "Wallpaper Engine isn't installed on this PC. Steam only downloads Workshop wallpapers for people who own Wallpaper Engine.",
        ),
        SteamStatus::NoItems | SteamStatus::Ready => None,
    }
}

/// Text for the user when Steam added, updated or removed workshop wallpapers.
pub fn subscription_notice(c: &wf_workshop::Changes) -> Option<String> {
    let parts: Vec<String> = [(c.added.len(), "added"), (c.updated.len(), "updated"), (c.removed.len(), "removed")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
    (!parts.is_empty()).then(|| format!("Workshop wallpapers changed: {}.", parts.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_library::Catalog;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wf-manage-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A library with a web project (with properties), a video and a scene, plus a managed
    /// folder holding one picture.
    fn library(tag: &str) -> (PathBuf, Vec<Item>, PathBuf) {
        let d = scratch(tag);
        let lib = d.join("lib");
        std::fs::create_dir_all(lib.join("web")).unwrap();
        std::fs::write(lib.join("web/index.html"), "<p>").unwrap();
        std::fs::write(
            lib.join("web/project.json"),
            r#"{ "title": "Glow", "type": "web", "file": "index.html", "general": { "properties": {
                "speed": { "type": "slider", "value": 2, "min": 0, "max": 10 },
                "tint": { "type": "color", "text": "Clock colour", "value": "0 0 1" },
                "label": { "type": "text", "text": "hello" } } } }"#,
        )
        .unwrap();
        std::fs::write(lib.join("sea.mp4"), "x").unwrap();
        std::fs::create_dir_all(lib.join("scene")).unwrap();
        std::fs::write(lib.join("scene/scene.json"), "{}").unwrap();
        std::fs::write(lib.join("scene/project.json"), r#"{ "title": "Scene", "type": "scene", "file": "scene.json" }"#)
            .unwrap();
        let managed = d.join("downloads");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join("peak.png"), "x").unwrap();
        let items = Catalog::scan(&[lib, managed.clone()]).items;
        (d, items, managed)
    }

    fn by_title<'a>(items: &'a [Item], title: &str) -> &'a Item {
        items.iter().find(|i| i.title == title).unwrap()
    }

    fn run(req: Request, s: &mut Settings, items: &[Item], managed: &Path) -> Result<Vec<Effect>, String> {
        plan(req, s, items, managed, &BTreeMap::new())
    }

    #[test]
    fn the_page_sees_what_every_monitor_shows() {
        let (d, items, _) = library("shown");
        let sea = by_title(&items, "sea");
        let path = sea.entry.as_ref().unwrap().to_string_lossy().to_uppercase();
        let monitors = ["A", "B", "C"].map(String::from);
        let got = shown_ids(&monitors, &[Some(path), None, Some(r"D:\old.mp4".into())], &items);
        assert_eq!(got, BTreeMap::from([("A".into(), sea.id.clone()), ("C".into(), r"D:\old.mp4".into())]));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn set_wallpaper_routes_to_a_monitor_or_everywhere() {
        let (d, items, managed) = library("route");
        let mut s = Settings::default();
        let sea = by_title(&items, "sea");
        let path = sea.entry.as_ref().unwrap().to_string_lossy().into_owned();
        let all = run(Request::SetWallpaper { id: sea.id.clone(), monitor: None }, &mut s, &items, &managed).unwrap();
        assert_eq!(all, [Effect::Wallpaper { path: path.clone(), key: "*".into() }]);
        let one = Request::SetWallpaper { id: sea.id.clone(), monitor: Some(r"\\.\DISPLAY2".into()) };
        assert_eq!(run(one, &mut s, &items, &managed).unwrap(), [Effect::Wallpaper { path, key: r"\\.\DISPLAY2".into() }]);
        let scene = by_title(&items, "Scene");
        let fx = run(Request::SetWallpaper { id: scene.id.clone(), monitor: None }, &mut s, &items, &managed).unwrap();
        let path = scene.entry.as_ref().unwrap().to_string_lossy().into_owned();
        assert_eq!(fx, [Effect::Wallpaper { path, key: "*".into() }], "scenes play now");
        let gone = Request::SetWallpaper { id: "wf-0".into(), monitor: None };
        assert!(run(gone, &mut s, &items, &managed).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn favourites_toggle_without_duplicates() {
        let mut s = Settings::default();
        let fav = |on| Request::SetFavourite { id: "a".into(), on };
        assert_eq!(run(fav(true), &mut s, &[], Path::new("C:\\x")).unwrap(), [Effect::Save]);
        run(fav(true), &mut s, &[], Path::new("C:\\x")).unwrap();
        assert_eq!(s.favourites, ["a"]);
        run(fav(false), &mut s, &[], Path::new("C:\\x")).unwrap();
        assert!(s.favourites.is_empty());
    }

    #[test]
    fn delete_is_refused_outside_the_wallpaper_folder() {
        let (d, items, managed) = library("delete");
        let mut s = Settings::default();
        let sea = by_title(&items, "sea").id.clone();
        let err = run(Request::DeleteItem { id: sea }, &mut s, &items, &managed).unwrap_err();
        assert!(err.contains("wallpaper folder"), "{err}");
        let web = by_title(&items, "Glow").id.clone();
        assert!(run(Request::DeleteItem { id: web }, &mut s, &items, &managed).is_err(), "project folders outside too");
        let peak = by_title(&items, "peak");
        let ok = run(Request::DeleteItem { id: peak.id.clone() }, &mut s, &items, &managed).unwrap();
        assert_eq!(ok, [Effect::Recycle { path: peak.entry.clone().unwrap(), id: peak.id.clone() }]);
        assert!(managed.join("peak.png").is_file(), "planning never deletes");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn properties_persist_push_live_and_merge_into_new_pages() {
        let (d, items, managed) = library("props");
        let mut s = Settings::default();
        let web = by_title(&items, "Glow");
        let entry = web.entry.as_ref().unwrap().to_string_lossy().into_owned();
        let set = |key: &str, value: Value| Request::SetProperty { id: web.id.clone(), key: key.into(), value };

        let fx = run(set("speed", json!(7)), &mut s, &items, &managed).unwrap();
        assert_eq!(fx[0], Effect::Properties { entry: entry.clone(), changes: json!({ "speed": { "value": 7 } }).as_object().unwrap().clone() });
        assert_eq!(fx[1], Effect::Save);
        run(set("tint", json!("#ff0000")), &mut s, &items, &managed).unwrap();
        assert_eq!(s.property_values[&web.id]["tint"], "1.00000 0.00000 0.00000", "stored the project.json way");
        assert!(run(set("tint", json!("red")), &mut s, &items, &managed).is_err());
        assert!(run(set("nope", json!(1)), &mut s, &items, &managed).is_err());

        // The page sees the stored values, colours as hex.
        let info = WallpaperInfo::from_item(web, &managed);
        let shown = with_values(info, &s);
        let value = |k: &str| shown.properties.iter().find(|p| p.key == k).unwrap().value.clone();
        assert_eq!((value("speed"), value("tint")), (json!(7), json!("#ff0000")));

        // A page starting later gets defaults with the stored values on top.
        let merged = merged_properties(&web.folder, &s.property_values);
        assert_eq!(merged["speed"], json!({ "value": 7 }));
        assert_eq!(merged["tint"], json!({ "value": "1.00000 0.00000 0.00000" }));

        let fx = run(Request::ResetProperties { id: web.id.clone() }, &mut s, &items, &managed).unwrap();
        assert!(s.property_values.is_empty());
        let Effect::Properties { changes, .. } = &fx[0] else { panic!("{fx:?}") };
        assert_eq!((changes["speed"].clone(), changes["tint"].clone()), (json!({ "value": 2 }), json!({ "value": "0 0 1" })));
        assert_eq!(merged_properties(&web.folder, &s.property_values)["speed"], json!({ "value": 2 }));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn speed_is_kept_per_wallpaper_and_shown_on_the_page() {
        let (d, items, managed) = library("speed");
        let mut s = Settings { speed: 0.5, ..Settings::default() };
        let sea = by_title(&items, "sea");
        let path = sea.entry.as_ref().unwrap().to_string_lossy().into_owned();
        let set = |speed| Request::SetSpeed { id: sea.id.clone(), speed };
        assert_eq!(run(set(Some(0.1)), &mut s, &items, &managed).unwrap(), [Effect::Save]);
        assert_eq!((s.speed_for(&path), s.speed), (0.1, 0.5), "global speed untouched");
        let info = with_values(WallpaperInfo::from_item(sea, &managed), &s);
        assert_eq!(info.speed, Some(0.1));
        run(set(None), &mut s, &items, &managed).unwrap();
        assert_eq!(s.speed_for(&path), 0.5);
        assert_eq!(with_values(WallpaperInfo::from_item(sea, &managed), &s).speed, None);
        assert!(run(Request::SetSpeed { id: "gone".into(), speed: Some(1.0) }, &mut s, &items, &managed).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn save_settings_replaces_settings_and_maps_ids_back_to_paths() {
        let (d, items, managed) = library("save");
        let sea = by_title(&items, "sea");
        let sea_path = sea.entry.as_ref().unwrap().to_string_lossy().into_owned();
        let mut s = Settings::default();
        s.screen_mut("*").wallpaper = Some(sea_path.clone());
        s.playlists.push(wf_settings::Playlist { name: "Day".into(), items: vec![sea_path.clone(), r"C:\elsewhere.png".into()], ..Default::default() });

        // What the page sees: ids, and DISPLAY1 filled in from what it shows.
        let fill = shown_fill(&s, &[r"\\.\DISPLAY1".into()], &[Some(sea_path.clone())]);
        let page = to_page(&s, &items, &fill);
        assert_eq!(page.screens["*"].wallpaper.as_deref(), Some(sea.id.as_str()));
        assert_eq!(page.screens[r"\\.\DISPLAY1"].wallpaper.as_deref(), Some(sea.id.as_str()));
        assert_eq!(page.playlists[0].items, [sea.id.clone(), r"C:\elsewhere.png".into()]);

        // The page changes speed, fit and layout and saves everything back.
        let mut edited = page.clone();
        edited.speed = 1.5;
        edited.fit = wf_settings::FitMode::Contain;
        edited.layout = wf_settings::MonitorLayout::Span;
        edited.fps_cap = 30;
        let old = s.clone();
        let fx = plan(Request::SaveSettings { settings: edited }, &mut s, &items, &managed, &fill).unwrap();
        assert_eq!(fx, [Effect::Settings(Box::new(old))]);
        assert_eq!((s.speed, s.fit, s.layout, s.fps_cap), (1.5, wf_settings::FitMode::Contain, wf_settings::MonitorLayout::Span, 30));
        assert_eq!(s.screens["*"].wallpaper.as_deref(), Some(sea_path.as_str()));
        assert!(!s.screens.contains_key(r"\\.\DISPLAY1"), "filled-in monitor isn't saved");
        assert_eq!(s.playlists[0].items, [sea_path, r"C:\elsewhere.png".to_string()]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn small_requests() {
        let mut s = Settings::default();
        let m = Path::new(r"C:\x\y\z");
        assert_eq!(run(Request::SetPaused { paused: true }, &mut s, &[], m).unwrap(), [Effect::Paused(true)]);
        assert_eq!(run(Request::SetPauseMaximized { on: true }, &mut s, &[], m).unwrap(), [Effect::Save, Effect::Probe]);
        assert!(s.pause_maximized);
        let set = |p: &str| Request::SetLibraryFolder { path: p.into() };
        assert_eq!(run(set(r" D:\Walls "), &mut s, &[], m).unwrap(), [Effect::Save, Effect::Rescan]);
        assert_eq!(s.library_dir(), PathBuf::from(r"D:\Walls"));
        assert!(run(set("relative"), &mut s, &[], m).is_err());
        assert_eq!(s.library_folder.as_deref(), Some(r"D:\Walls"), "a bad path changes nothing");
        assert_eq!(run(Request::OpenLibraryFolder, &mut s, &[], m).unwrap(), [Effect::OpenDir(PathBuf::from(r"D:\Walls"))]);
        // A save from the page never moves the wallpaper folder.
        let page = Settings { library_folder: Some(r"E:\Old".into()), ..s.clone() };
        run(Request::SaveSettings { settings: page }, &mut s, &[], m).unwrap();
        assert_eq!(s.library_folder.as_deref(), Some(r"D:\Walls"));
        let add = Request::AddWallpapers { paths: vec![r"C:\a.mp4".into()] };
        assert_eq!(run(add, &mut s, &[], m).unwrap(), [Effect::AddWallpapers(vec![PathBuf::from(r"C:\a.mp4")])]);
        assert_eq!(run(Request::OpenSteamStore, &mut s, &[], m).unwrap(), [Effect::OpenSteamStore]);
        assert_eq!(run(Request::NextWallpaper { monitor: Some("M".into()) }, &mut s, &[], m).unwrap(), [Effect::Next(Some("M".into()))]);
        assert_eq!(run(Request::ArrangeWidgets { monitor: "M".into() }, &mut s, &[], m).unwrap(), [Effect::ArrangeWidgets("M".into())]);
        assert_eq!(run(Request::CheckUpdates, &mut s, &[], m).unwrap(), [Effect::CheckUpdates]);
        assert_eq!(run(Request::InstallUpdate, &mut s, &[], m).unwrap(), [Effect::InstallUpdate]);
        assert!(run(Request::WorkshopSubscribe { id: "../x".into() }, &mut s, &[], m).is_err());
        assert!(run(Request::WorkshopCopy { ids: Vec::new() }, &mut s, &[], m).is_err());
        let ids = vec!["123".to_string()];
        assert_eq!(run(Request::WorkshopCopy { ids: ids.clone() }, &mut s, &[], m).unwrap(), [Effect::CopyWorkshop(ids)]);
        assert_eq!(
            run(Request::WorkshopSubscribe { id: "123456".into() }, &mut s, &[], m).unwrap(),
            [Effect::OpenInSteam { id: "123456".into(), subscribe: true }]
        );
        let bad = RemoteQuery { source: "evil".into(), ..RemoteQuery::default() };
        assert!(run(Request::OnlineSearch { query: bad }, &mut s, &[], m).is_err());
    }

    #[test]
    fn widgets_travel_with_the_settings() {
        let w = wf_settings::Widget {
            opacity: 0.5,
            ..serde_json::from_value(json!({ "id": "w1", "kind": "clock", "monitor": "A", "x": 5 })).unwrap()
        };
        let mut s = Settings { widgets: vec![w], ..Settings::default() };
        s.tidy();
        let page = to_page(&s, &[], &BTreeMap::new());
        assert_eq!(page.widgets, s.widgets);
        let mut now = Settings::default();
        run(Request::SaveSettings { settings: page }, &mut now, &[], Path::new("")).unwrap();
        assert_eq!(now.widgets, s.widgets);
    }

    #[test]
    fn the_battery_widget_is_offered_unless_there_is_no_battery() {
        assert!(!has_battery(Some(Battery::Absent)));
        assert!(has_battery(Some(Battery::Present { percent: 80, charging: false, plugged_in: true })));
        assert!(has_battery(None), "unknown");
    }

    #[test]
    fn steam_problems_explain_themselves() {
        assert_eq!(store_url(SteamStatus::NoSteam), "https://store.steampowered.com/about/");
        for s in [SteamStatus::NoWallpaperEngine, SteamStatus::NoItems, SteamStatus::Ready] {
            assert_eq!(store_url(s), "steam://store/431960");
        }
        assert!(subscribe_blocked(SteamStatus::NoSteam).unwrap().contains("Steam isn't installed"));
        assert!(subscribe_blocked(SteamStatus::NoWallpaperEngine).unwrap().contains("Wallpaper Engine isn't installed"));
        assert_eq!(subscribe_blocked(SteamStatus::NoItems), None, "subscribing is how the first item arrives");
        assert_eq!(subscribe_blocked(SteamStatus::Ready), None);
    }

    #[test]
    fn update_checks_say_the_right_thing() {
        let not_set_up = Some((NoticeLevel::Info, "Updates aren't set up yet.".to_string()));
        assert_eq!(update_notice(false, &Ok(None), true), not_set_up);
        assert_eq!(update_notice(false, &Err("HTTP 404".into()), true), not_set_up, "no error while unconfigured");
        assert_eq!(update_notice(false, &Ok(None), false), None, "automatic checks stay quiet");
        assert_eq!(update_notice(true, &Ok(None), true).unwrap().1, "You're up to date.");
        assert_eq!(update_notice(true, &Ok(None), false), None);
        assert_eq!(update_notice(true, &Err("offline".into()), true).unwrap().0, NoticeLevel::Error);
        assert_eq!(update_notice(true, &Err("offline".into()), false), None);
        assert!(update_notice(true, &Ok(Some("1.2.3".into())), false).unwrap().1.contains("1.2.3"));
        assert!(!updates_configured(), "no release key is built in yet");
    }

    #[test]
    fn workshop_queries_and_notices() {
        let q = |sort: &str, text: &str| workshop_query(&RemoteQuery { sort: sort.into(), text: text.into(), page: 0, ..RemoteQuery::default() });
        assert_eq!(q("trend", "").sort, WorkshopSort::Trending { days: 7 });
        assert_eq!(q("recent", "").sort, WorkshopSort::MostRecent);
        assert_eq!(q("", "cats").sort, WorkshopSort::Relevance);
        assert_eq!(q("top", "cats").page, 1);

        let c = |a: usize, u: usize, r: usize| wf_workshop::Changes {
            added: vec!["1".into(); a],
            updated: vec!["2".into(); u],
            removed: vec!["3".into(); r],
        };
        assert_eq!(subscription_notice(&c(0, 0, 0)), None);
        assert_eq!(subscription_notice(&c(2, 0, 1)).unwrap(), "Workshop wallpapers changed: 2 added, 1 removed.");
    }
}
