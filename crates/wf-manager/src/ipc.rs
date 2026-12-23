//! The typed JSON protocol between the manager page and the app.
//!
//! Page → app: `{"seq": 7, "req": {"op": "set_wallpaper", "id": "…", "monitor": null}}`.
//! App → page: `{"seq": 7, "res": {"kind": "ok"}}` answers a request;
//! `{"event": {"event": "scan_progress", "done": 3, "total": 9}}` is a push.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf_library::Item;
use wf_settings::{Settings, Widget, WidgetKind};

use crate::guard;
use crate::palette::Theme;

/// What the page asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// The page has loaded; answered by the manager itself with [`Response::Welcome`].
    Ready,
    GetState,
    /// Rescan the wallpaper folder (and installed Workshop items); progress arrives as
    /// [`Event::ScanProgress`].
    ScanLibrary,
    /// `monitor: None` means every monitor.
    SetWallpaper {
        id: String,
        #[serde(default)]
        monitor: Option<String>,
    },
    /// The next item of this monitor's playlist, else the next Library wallpaper.
    /// `monitor: None` means every monitor.
    NextWallpaper {
        #[serde(default)]
        monitor: Option<String>,
    },
    SetFavourite {
        id: String,
        on: bool,
    },
    /// Only for items inside the wallpaper folder; check with [`guard::check_deletable`].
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
    /// This wallpaper's own speed (0.1–2); `None` goes back to the global speed.
    SetSpeed {
        id: String,
        #[serde(default)]
        speed: Option<f32>,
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
    /// Make `path` the wallpaper folder; the Library then shows only what is inside it.
    SetLibraryFolder {
        path: String,
    },
    /// Open the wallpaper folder in Explorer.
    OpenLibraryFolder,
    /// Copy files into the wallpaper folder (archives are unpacked there). The window sets
    /// `paths` to the files dropped on the page; empty means "ask with a file dialog".
    AddWallpapers {
        #[serde(default)]
        paths: Vec<String>,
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
    /// Where to get what the Workshop needs: Steam's download page without Steam, else
    /// Wallpaper Engine's store page.
    OpenSteamStore,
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
    /// Copy these installed Workshop items (ids from [`State::workshop`]) into the wallpaper
    /// folder, so they outlive Wallpaper Engine. Progress arrives as
    /// [`Event::WorkshopCopyProgress`]; the summary as a [`Event::Notice`].
    WorkshopCopy {
        ids: Vec<String>,
    },
    /// Lays out `widgets` (the page's copy, which may be newer than what is saved) after
    /// `change`. Answered by the manager itself with [`Response::WidgetLayout`]; saves nothing,
    /// so it also does for every step of a drag. The page keeps a result with `SaveSettings`.
    WidgetLayout {
        widgets: Vec<Widget>,
        #[serde(default)]
        change: Option<WidgetChange>,
    },
    /// Arrange this monitor's widgets on the real desktop.
    ArrangeWidgets {
        monitor: String,
    },
    /// The font families a widget can use. Answered by the manager itself with
    /// [`Response::Fonts`]; the page asks once, when a widget's settings first open.
    Fonts,
    /// The time and date as the desktop clock and date widgets show them. Answered by the
    /// manager itself with [`Response::Clock`], so the preview reads the same as the desktop.
    Clock,
}

/// One change to a widget. `to` and `at` are pixels from the monitor's top left corner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum WidgetChange {
    /// A new widget centred on `at`, else in the middle of the monitor.
    Add {
        kind: WidgetKind,
        monitor: String,
        #[serde(default)]
        at: Option<(i32, i32)>,
    },
    /// Drag so that its top left corner is at `to`.
    Move { id: String, to: (i32, i32), snap: bool },
    /// Drag a corner (the `left` or right, `top` or bottom one) to `to`.
    Resize { id: String, left: bool, top: bool, to: (i32, i32), snap: bool },
    /// Font size in 96-dpi units; the box scales along.
    Font { id: String, size: f32 },
    /// Font family; empty for the app's own.
    Family { id: String, family: String },
    /// Font weight, 100 to 900; 0 for the kind's own.
    Weight { id: String, weight: u16 },
    /// Typed left, top, width or height, in 96-dpi units.
    Place {
        id: String,
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default)]
        width: Option<f32>,
        #[serde(default)]
        height: Option<f32>,
    },
    Monitor { id: String, monitor: String },
}

impl WidgetChange {
    /// The widget it changes; empty for a new one.
    pub fn id(&self) -> &str {
        match self {
            WidgetChange::Add { .. } => "",
            WidgetChange::Move { id, .. }
            | WidgetChange::Resize { id, .. }
            | WidgetChange::Font { id, .. }
            | WidgetChange::Family { id, .. }
            | WidgetChange::Weight { id, .. }
            | WidgetChange::Place { id, .. }
            | WidgetChange::Monitor { id, .. } => id,
        }
    }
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
    /// `widget` is the changed or new one as it should be stored.
    WidgetLayout { widget: Option<Widget>, placed: Vec<PlacedWidget>, guides: Guides },
    /// Installed font families, sorted.
    Fonts { families: Vec<String> },
    /// The time (digits only: as Windows is set up, 12-hour and 24-hour) and the date (weekday,
    /// day and month) in Windows' format.
    Clock { time: String, time_12: String, time_24: String, date: String },
    Error { message: String },
}

impl Response {
    pub fn error(message: impl Into<String>) -> Self {
        Response::Error {
            message: message.into(),
        }
    }
}

/// Where a widget is drawn, in pixels from the top left corner of `monitor`. Its text is
/// aligned to its `anchor_x`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlacedWidget {
    pub id: String,
    /// The monitor it is on right now: the main one while its own is not connected.
    pub monitor: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub font_px: f32,
    /// Font weight (100 to 900) of its text, and of a title in it.
    pub weight: u16,
    pub title_weight: u16,
}

/// Lines a dragged widget snapped to: vertical ones at `x`, horizontal ones at `y`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Guides {
    pub x: Vec<i32>,
    pub y: Vec<i32>,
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
    /// Sent when a Workshop copy starts (`done` 0) and after each item; `done == total` ends it.
    WorkshopCopyProgress {
        done: u32,
        total: u32,
        /// Id of the item that was just copied, when that worked.
        copied: Option<String>,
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
    /// Monitor id → id of the wallpaper on it right now, playlists included (a path when the
    /// wallpaper isn't in the Library or the Workshop list).
    pub shown: BTreeMap<String, String>,
    pub settings: Settings,
    /// Where `settings.widgets` are drawn, hidden ones included.
    pub placed: Vec<PlacedWidget>,
    /// False on a PC without a battery.
    pub has_battery: bool,
    /// The wallpaper folder the Library shows.
    pub library_folder: String,
    /// Installed Steam Workshop wallpapers (not part of the Library).
    pub workshop: Vec<WallpaperInfo>,
    /// Why the Workshop may have nothing: no Steam, no Wallpaper Engine, no items yet.
    pub steam: wf_library::SteamStatus,
    pub favourites: Vec<String>,
    pub paused: bool,
    pub pause_maximized: bool,
    pub scanning: bool,
    pub hotkeys: Vec<HotkeyInfo>,
    /// Graphics adapters the user can pick in Settings.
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
    /// 96 at 100% scaling.
    pub dpi: u32,
    /// Pixels at the bottom that the taskbar takes.
    pub reserved_bottom: i32,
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
    /// Its own speed, when it has one (else the global speed applies).
    pub speed: Option<f32>,
    /// True when the item lives inside the wallpaper folder and may be deleted.
    pub deletable: bool,
    /// Workshop items: a copy is in the wallpaper folder.
    pub copied: bool,
    /// Workshop items: it was copied once and the user deleted the copy ("Copy all" skips it).
    pub copy_deleted: bool,
}

/// One user property, ready for an editor control.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Property {
    pub key: String,
    /// Lower-case: `bool`, `slider`, `color`, `combo`, `textinput`, `file`, `directory`, `text`, …
    pub control: String,
    /// Plain text (HTML tags stripped), cleaned up: see [`friendly_label`].
    pub label: String,
    /// The whole label when `label` had to be shortened (for a tooltip); else empty.
    pub full_label: String,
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
    /// Builds the page view of a scanned item. `managed_root` is the wallpaper folder.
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
                .map(|m| {
                    m.settings
                        .iter()
                        .filter(|s| is_music_or_time(&s.key, &wf_web::strip_label_tags(&s.label)))
                        .map(Property::from_setting)
                        .collect()
                })
                .unwrap_or_default(),
            speed: None,
            deletable: guard::check_deletable(&own_path, managed_root).is_ok(),
            copied: false,
            copy_deleted: false,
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
        let (label, full_label) = friendly_label(&s.key, &control, &s.label);
        Property {
            key: s.key.clone(),
            label,
            full_label,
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

/// Found anywhere in the key or label (lower-cased).
const MUSIC_TIME_STEMS: [&str; 24] = [
    "clock", "music", "audio", "visualiz", "visualis", "spectrum", "nowplaying", "calendar",
    "weekday", "24h", "12h", "24hour", "12hour", // keys like `use24hsystem`, `_12hmode`
    "音乐", "音频", "歌", "时钟", "时间", "日期", "星期", "музык", "часы", "время", "дата",
];
/// Whole words of the label or key, or how the key starts (`daycolor`, `mediainfo`).
const MUSIC_TIME_WORDS: [&str; 15] = [
    "time", "date", "dates", "day", "days", "hour", "hours", "minute", "minutes", "seconds",
    "media", "song", "artist", "volume", "визуализатор",
];
/// Look like time or music but are not: simulation speed, particle life, credits.
const NOT_MUSIC_TIME: [&str; 11] = [
    "timescale", "time speed", "timespeed", "time factor", "timeline", "lifetime", "birth time", "时间倍",
    "运行时间", "music:", "制作", // credits: "Music: <artist>", "制作" (made by)
];

/// Whether a Wallpaper Engine property is about music/audio or the time/date, the only ones
/// the settings panel shows (plus a plain `speed`/`volume`). Others keep their values, unseen.
/// Effects that merely react to sound ("Rain for sounds") count as other.
pub fn is_music_or_time(key: &str, label: &str) -> bool {
    let key = key.to_lowercase();
    let mut label = label.trim().to_lowercase();
    // Longer labels are credits or instructions that only mention music/time in passing.
    if label.chars().count() > LABEL_MAX {
        label.clear();
    }
    if ["speed", "volume"].iter().any(|w| key == *w || label == *w) {
        return true;
    }
    let text = format!("{key} {label}");
    if NOT_MUSIC_TIME.iter().any(|x| text.contains(x)) {
        return false;
    }
    MUSIC_TIME_STEMS.iter().any(|s| text.contains(s))
        || text
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| MUSIC_TIME_WORDS.contains(&w))
        || MUSIC_TIME_WORDS.iter().any(|w| key.starts_with(w))
}

/// Longest label shown in full; longer ones are cut with "…".
const LABEL_MAX: usize = 60;

/// Wallpaper Engine's own property names (localisation keys) and what to call them.
const BUILT_IN_LABELS: [(&str, &str); 6] = [
    ("ui_browse_properties_scheme_color", "Scheme colour"),
    ("ui_browse_properties_alignment", "Alignment"),
    ("ui_browse_properties_volume", "Volume"),
    ("ui_browse_properties_playback_rate", "Playback speed"),
    ("ui_browse_properties_image", "Image"),
    ("ui_browse_properties_audio_processing", "Audio processing"),
];

/// A readable label and, when it was shortened, the full text. Known Wallpaper Engine names
/// get proper words; labels that are only an image, a link or squashed markup fall back to
/// the key in words (or nothing, for headings); very long text is cut.
pub fn friendly_label(key: &str, control: &str, raw: &str) -> (String, String) {
    let text = wf_web::strip_label_tags(raw);
    let lookup = |k: &str| BUILT_IN_LABELS.iter().find(|(id, _)| k.eq_ignore_ascii_case(id)).map(|(_, l)| l.to_string());
    if let Some(known) = lookup(text.trim()).or_else(|| lookup(key)) {
        return (known, String::new());
    }
    let lower = text.to_ascii_lowercase();
    let junk = text.trim().is_empty()
        || lower.contains("http")
        || lower.contains("www.")
        || lower.starts_with("imgsrc")
        || lower.starts_with("ui_")
        || text.split_whitespace().any(|w| w.chars().count() > 40);
    if junk {
        let heading = matches!(control, "text" | "group");
        return (if heading { String::new() } else { humanise(key) }, String::new());
    }
    if text.chars().count() > LABEL_MAX {
        let cut: String = text.chars().take(LABEL_MAX - 1).collect();
        return (format!("{}…", cut.trim_end()), text);
    }
    (text, String::new())
}

/// `scheme_color`, `schemeColor`, `ui_browse_properties_x` → "Scheme color", "X".
fn humanise(key: &str) -> String {
    let key = ["ui_browse_properties_", "ui_editor_properties_"]
        .iter()
        .find_map(|p| key.strip_prefix(p))
        .unwrap_or(key);
    let mut words = String::new();
    let mut prev_lower = false;
    for c in key.chars() {
        if c == '_' || c == '-' || c == '.' || c == ' ' {
            words.push(' ');
            prev_lower = false;
        } else {
            if c.is_uppercase() && prev_lower {
                words.push(' ');
            }
            prev_lower = c.is_lowercase() || c.is_ascii_digit();
            words.extend(c.to_lowercase());
        }
    }
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = words.chars();
    chars.next().map_or_else(|| key.to_string(), |f| f.to_uppercase().chain(chars).collect())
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
