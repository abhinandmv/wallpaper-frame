//! The typed JSON protocol between the manager page and the app.
//!
//! Page → app: `{"seq": 7, "req": {"op": "set_wallpaper", "id": "…", "monitor": null}}`.
//! App → page: `{"seq": 7, "res": {"kind": "ok"}}` answers a request;
//! `{"event": {"event": "scan_progress", "done": 3, "total": 9}}` is a push.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf_library::Item;
use wf_settings::Settings;

use crate::guard;
use crate::palette::Theme;

/// What the page asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// The page has loaded; answered by the manager itself with [`Response::Welcome`].
    Ready,
    GetState,
    /// Rescan every library folder; progress arrives as [`Event::ScanProgress`].
    ScanLibrary,
    /// `monitor: None` means every monitor.
    SetWallpaper {
        id: String,
        #[serde(default)]
        monitor: Option<String>,
    },
    SetFavourite {
        id: String,
        on: bool,
    },
    /// Only for items inside our own downloads folder; check with [`guard::check_deletable`].
    DeleteItem {
        id: String,
    },
    /// Colours travel as `#rrggbb`; store them with `wf_web::hex_to_color`.
    SetProperty {
        id: String,
        key: String,
        value: Value,
    },
    ResetProperties {
        id: String,
    },
    /// Replaces all settings (layout, fit, playlists, pause rules, sound, …).
    SaveSettings {
        settings: Settings,
    },
    SetPaused {
        paused: bool,
    },
    /// Pause while any window is maximised (not part of Settings yet).
    SetPauseMaximized {
        on: bool,
    },
    AddLibraryFolder {
        path: String,
    },
    RemoveLibraryFolder {
        path: String,
    },
    /// Show the wallpaper's folder in Explorer.
    OpenFolder {
        id: String,
    },
    /// Native picker; answered by the manager itself with [`Response::Path`].
    PickPath {
        pick: PickKind,
    },
    CheckUpdates,
    /// Download and install the update announced by [`Event::UpdateAvailable`]; progress
    /// arrives as [`Event::DownloadProgress`] with key `"update"`.
    InstallUpdate,
    /// Results arrive as [`Event::WorkshopResults`].
    WorkshopSearch {
        query: RemoteQuery,
    },
    WorkshopSubscribe {
        id: String,
    },
    WorkshopUnsubscribe {
        id: String,
    },
    /// Free online sources; results arrive as [`Event::OnlineResults`].
    OnlineSearch {
        query: RemoteQuery,
    },
    /// Progress arrives as [`Event::DownloadProgress`] / [`Event::DownloadFinished`].
    OnlineDownload {
        source: String,
        id: String,
    },
    CancelDownload {
        key: String,
    },
}

/// What [`Request::PickPath`] picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickKind {
    Folder,
    Exe,
    File,
}

/// The answer to one request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Welcome { version: String, theme: Box<Theme> },
    State { state: Box<State> },
    /// `None` when the picker was cancelled.
    Path { path: Option<String> },
    Error { message: String },
}

impl Response {
    pub fn error(message: impl Into<String>) -> Self {
        Response::Error {
            message: message.into(),
        }
    }
}

/// Something the app tells the page without being asked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    StateChanged {
        state: Box<State>,
    },
    ScanProgress {
        done: u32,
        total: u32,
    },
    ScanFinished {
        found: u32,
        warnings: Vec<String>,
    },
    /// Sent by the manager when Windows' accent colour or light/dark mode changes.
    Theme {
        theme: Box<Theme>,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
    UpdateAvailable {
        version: String,
        notes: String,
    },
    WorkshopResults {
        page: RemotePage,
    },
    OnlineResults {
        page: RemotePage,
    },
    DownloadProgress {
        key: String,
        done: u64,
        total: u64,
    },
    DownloadFinished {
        key: String,
        /// Library id of the new wallpaper, when it worked.
        id: Option<String>,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// A search on the Workshop or an online source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteQuery {
    /// Source name for online searches (ignored for the Workshop).
    pub source: String,
    pub text: String,
    pub sort: String,
    pub tags: Vec<String>,
    /// 1-based.
    pub page: u32,
}

impl Default for RemoteQuery {
    fn default() -> Self {
        RemoteQuery {
            source: String::new(),
            text: String::new(),
            sort: String::new(),
            tags: Vec::new(),
            page: 1,
        }
    }
}

/// One page of remote results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePage {
    pub query: RemoteQuery,
    pub items: Vec<RemoteItem>,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteItem {
    pub source: String,
    pub id: String,
    pub title: String,
    pub author: String,
    pub preview_url: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub size_bytes: Option<u64>,
    pub installed: bool,
}

/// Everything the page shows.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub items: Vec<WallpaperInfo>,
    pub monitors: Vec<MonitorInfo>,
    pub settings: Settings,
    pub library_folders: Vec<String>,
    pub favourites: Vec<String>,
    pub paused: bool,
    pub pause_maximized: bool,
    pub scanning: bool,
    pub hotkeys: Vec<HotkeyInfo>,
    /// Graphics adapters the user can pick on the Performance page.
    pub adapters: Vec<AdapterView>,
    /// Name of the adapter drawing right now.
    pub gpu_in_use: String,
    /// Quality preset in effect (Auto's pick, or lower while frames run slow).
    pub quality_now: String,
    /// Version of an update ready to install, if any.
    pub update: Option<String>,
}

/// One graphics adapter, for the GPU picker.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AdapterView {
    pub name: String,
    /// Stored in `Settings::gpu_policy` as `{ "adapter": luid }`.
    pub luid: i64,
    pub integrated: bool,
}

/// One key binding, for display.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyInfo {
    pub action: String,
    pub keys: String,
}

/// A monitor in virtual-desktop pixels.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorInfo {
    /// Stable id (the device name, e.g. `\\.\DISPLAY1`); keys `Settings::screens`.
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

/// One library wallpaper as the page sees it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperInfo {
    pub id: String,
    pub title: String,
    /// `video`, `image`, `gif`, `web`, `application`, `scene`, `live2d`, `preset`, `unknown`.
    pub kind: String,
    pub folder: String,
    pub entry: Option<String>,
    pub preview: Option<String>,
    pub size_bytes: u64,
    pub tags: Vec<String>,
    pub rating: Option<String>,
    pub workshop_id: Option<String>,
    pub properties: Vec<Property>,
    /// True when the item lives inside our downloads folder and may be deleted.
    pub deletable: bool,
}

/// One user property, ready for an editor control.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Property {
    pub key: String,
    /// Lower-case: `bool`, `slider`, `color`, `combo`, `textinput`, `file`, `directory`, `text`, …
    pub control: String,
    /// Plain text (HTML tags stripped).
    pub label: String,
    /// Current value; colours as `#rrggbb`.
    pub value: Value,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub options: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub label: String,
    pub value: Value,
}

impl WallpaperInfo {
    /// Builds the page view of a scanned item. `managed_root` is our downloads folder.
    pub fn from_item(item: &Item, managed_root: &Path) -> Self {
        let kind = serde_json::to_value(item.kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".into());
        let path_text = |p: &Path| p.to_string_lossy().into_owned();
        // A loose file is its own item; a project item is its whole folder.
        let own_path = match (&item.manifest, &item.entry) {
            (None, Some(entry)) => entry.clone(),
            _ => item.folder.clone(),
        };
        let manifest = item.manifest.as_ref();
        WallpaperInfo {
            id: item.id.clone(),
            title: item.title.clone(),
            kind,
            folder: path_text(&item.folder),
            entry: item.entry.as_deref().map(path_text),
            preview: item.preview.as_deref().map(path_text),
            size_bytes: disk_size(&own_path),
            tags: manifest.map(|m| m.tags.clone()).unwrap_or_default(),
            rating: manifest.and_then(|m| m.rating.clone()),
            workshop_id: manifest.and_then(|m| m.workshop_id.clone()),
            properties: manifest
                .map(|m| m.settings.iter().map(Property::from_setting).collect())
                .unwrap_or_default(),
            deletable: guard::check_deletable(&own_path, managed_root).is_ok(),
        }
    }
}

impl Property {
    /// Editor view of a project.json property, with its default as the value.
    pub fn from_setting(s: &wf_library::Setting) -> Self {
        let control = s.control.to_ascii_lowercase();
        let num = |k: &str| s.extra.get(k).and_then(Value::as_f64);
        let value = match control.as_str() {
            "color" => s
                .default
                .as_str()
                .and_then(wf_web::color_to_hex)
                .map_or(Value::from("#000000"), Value::from),
            other => wf_web::normalize_property(other, &s.default).unwrap_or(Value::Null),
        };
        let options = s
            .extra
            .get("options")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|o| Choice {
                        label: wf_web::strip_label_tags(
                            o.get("label").and_then(Value::as_str).unwrap_or_default(),
                        ),
                        value: o.get("value").cloned().unwrap_or(Value::Null),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Property {
            key: s.key.clone(),
            label: wf_web::strip_label_tags(&s.label),
            control,
            value,
            min: num("min"),
            max: num("max"),
            step: num("step").or_else(|| {
                // Wallpaper Engine sliders without "fraction" move in whole steps.
                (s.extra.get("fraction").and_then(Value::as_bool) == Some(false)).then_some(1.0)
            }),
            options,
        }
    }
}

/// Bytes used by a file or a folder tree (unreadable parts count as 0).
fn disk_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|entries| entries.flatten().map(|e| disk_size(&e.path())).sum())
        .unwrap_or(0)
}

/// Page → app envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Incoming {
    pub seq: u64,
    pub req: Request,
}

/// App → page reply envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub seq: u64,
    pub res: Response,
}

/// App → page push envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Push {
    pub event: Event,
}

/// Parses a page message. On failure returns the `seq` (if readable) and the reason.
pub fn parse_incoming(json: &str) -> Result<Incoming, (Option<u64>, String)> {
    serde_json::from_str(json).map_err(|e| {
        let seq = serde_json::from_str::<Value>(json)
            .ok()
            .and_then(|v| v.get("seq").and_then(Value::as_u64));
        (seq, format!("bad request: {e}"))
    })
}
