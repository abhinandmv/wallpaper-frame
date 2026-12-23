//! User settings: load/save, validation, playlists, per-app rules, per-monitor choices, widgets.
//!
//! [`Settings`] is plain data. [`Settings::tidy`] brings any value back into the
//! allowed ranges; [`load`] and [`save`] call it so the file on disk and the value
//! in memory are always sane.

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Slowest and fastest playback speed.
pub const SPEED_RANGE: (f32, f32) = (0.1, 2.0);
/// Shortest playlist interval, in seconds.
pub const MIN_INTERVAL_SECS: u32 = 5;
/// Allowed FPS cap when set (0 means no cap).
pub const FPS_RANGE: (u32, u32) = (10, 360);

/// How a wallpaper fills its monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FitMode {
    /// Fill the screen, cropping overflow.
    #[default]
    Cover,
    /// Show the whole image, letterboxed.
    Contain,
    /// Fill the screen, ignoring aspect ratio.
    Stretch,
    /// Native size, centred.
    Center,
}

/// How wallpapers are spread across several monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitorLayout {
    /// Each monitor shows its own wallpaper.
    #[default]
    PerMonitor,
    /// Every monitor shows the same wallpaper.
    Clone,
    /// One wallpaper stretched over the whole desktop.
    Span,
}

/// Rendering quality preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    Low,
    Medium,
    #[default]
    High,
    Ultra,
}

/// How the quality preset is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QualityMode {
    /// Picked from the GPU, monitors and power state.
    #[default]
    Auto,
    /// Always [`Settings::quality`].
    Fixed,
}

/// Which graphics adapter draws the wallpapers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuPolicy {
    /// Power saving on battery, otherwise the Windows default.
    #[default]
    Auto,
    PowerSaving,
    HighPerformance,
    /// One adapter by LUID; Auto when it is gone.
    Adapter(i64),
}

/// Which monitors a fullscreen app pauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FullscreenScope {
    /// Only the monitor the fullscreen app is on.
    #[default]
    SameMonitor,
    /// All monitors.
    AllMonitors,
}

/// What to do while a given app is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppAction {
    Pause,
    KeepRunning,
    Mute,
}

/// When playback pauses on its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PauseWhen {
    pub fullscreen: bool,
    #[serde(deserialize_with = "or_default")]
    pub fullscreen_scope: FullscreenScope,
    pub on_battery: bool,
    pub battery_saver: bool,
}

impl Default for PauseWhen {
    fn default() -> Self {
        Self {
            fullscreen: true,
            fullscreen_scope: FullscreenScope::default(),
            on_battery: false,
            battery_saver: true,
        }
    }
}

/// Mute flag plus volume 0–100.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sound {
    pub muted: bool,
    #[serde(deserialize_with = "volume_de")]
    pub volume: u8,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            muted: false,
            volume: 50,
        }
    }
}

/// Per-wallpaper sound tweak; each `None` field falls back to the global [`Sound`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundTweak {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "opt_volume_de"
    )]
    pub volume: Option<u8>,
}

impl SoundTweak {
    /// True when the tweak changes nothing.
    pub fn is_empty(&self) -> bool {
        self.muted.is_none() && self.volume.is_none()
    }
}

/// What one monitor shows.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Screen {
    /// Wallpaper id or path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallpaper: Option<String>,
    /// Overrides the global fit mode on this monitor.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub fit: Option<FitMode>,
    /// Name of the playlist running on this monitor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playlist: Option<String>,
}

/// A named rotation of wallpapers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playlist {
    pub name: String,
    /// Wallpaper ids or paths, in play order.
    pub items: Vec<String>,
    pub interval_secs: u32,
    pub shuffle: bool,
}

impl Default for Playlist {
    fn default() -> Self {
        Self {
            name: String::new(),
            items: Vec::new(),
            interval_secs: 300,
            shuffle: false,
        }
    }
}

/// "While `exe` runs, do `action`."
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRule {
    pub exe: String,
    pub action: AppAction,
}

mod widget;
pub use widget::{
    AnchorX, AnchorY, FONT_RANGE, HourFormat, MAX_WIDGETS, OPACITY_RANGE, Widget, WidgetKind, fresh_widget_id,
};

/// Everything the user can configure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub pause: PauseWhen,
    pub sound: Sound,
    pub speed: f32,
    #[serde(deserialize_with = "or_default")]
    pub fit: FitMode,
    #[serde(deserialize_with = "or_default")]
    pub layout: MonitorLayout,
    pub start_with_windows: bool,
    pub hotkeys: bool,
    /// 0 = uncapped.
    pub fps_cap: u32,
    #[serde(deserialize_with = "or_default")]
    pub quality: Quality,
    #[serde(deserialize_with = "or_default")]
    pub quality_mode: QualityMode,
    #[serde(deserialize_with = "or_default")]
    pub gpu_policy: GpuPolicy,
    pub check_updates: bool,
    /// Keyed by stable monitor id.
    pub screens: BTreeMap<String, Screen>,
    pub playlists: Vec<Playlist>,
    /// First matching rule wins.
    pub app_rules: Vec<AppRule>,
    /// Keyed by wallpaper id or path.
    pub sound_tweaks: BTreeMap<String, SoundTweak>,
    /// Per-wallpaper speed, keyed by the wallpaper's file path; the global `speed` applies
    /// to wallpapers without one.
    #[serde(deserialize_with = "or_default")]
    pub speed_tweaks: BTreeMap<String, f32>,
    /// Pause while any window is maximised.
    #[serde(deserialize_with = "or_default")]
    pub pause_maximized: bool,
    /// The wallpaper folder: the Library shows only what is inside it. `None` means
    /// [`default_library_dir`]; see [`Settings::library_dir`].
    #[serde(deserialize_with = "or_default", skip_serializing_if = "Option::is_none")]
    pub library_folder: Option<String>,
    /// Extra folders older versions scanned. Still read so old files load, but no longer used.
    #[serde(deserialize_with = "or_default")]
    pub library_folders: Vec<String>,
    /// Favourite wallpaper ids.
    #[serde(deserialize_with = "or_default")]
    pub favourites: Vec<String>,
    /// User property values per wallpaper id: `{ id: { key: value } }`, as project.json stores them.
    #[serde(deserialize_with = "or_default")]
    pub property_values: BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
    /// Desktop widgets, on every monitor. Bad entries are dropped one by one on load.
    #[serde(deserialize_with = "widget::list_de")]
    pub widgets: Vec<Widget>,
    /// The wallpapers that come with the app were put into the wallpaper folder (done once).
    #[serde(deserialize_with = "or_default")]
    pub starter_wallpapers_added: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            pause: PauseWhen::default(),
            sound: Sound::default(),
            speed: 1.0,
            fit: FitMode::default(),
            layout: MonitorLayout::default(),
            start_with_windows: false,
            hotkeys: true,
            fps_cap: 60,
            quality: Quality::default(),
            quality_mode: QualityMode::default(),
            gpu_policy: GpuPolicy::default(),
            check_updates: true,
            screens: BTreeMap::new(),
            playlists: Vec::new(),
            app_rules: Vec::new(),
            sound_tweaks: BTreeMap::new(),
            speed_tweaks: BTreeMap::new(),
            pause_maximized: false,
            library_folder: None,
            library_folders: Vec::new(),
            favourites: Vec::new(),
            property_values: BTreeMap::new(),
            widgets: Vec::new(),
            starter_wallpapers_added: false,
        }
    }
}

impl Settings {
    /// Clamp numbers, normalise names and drop empty, duplicate or dangling entries.
    pub fn tidy(&mut self) {
        self.speed = clamp_speed(self.speed).unwrap_or(1.0);
        self.speed_tweaks.retain(|path, s| match clamp_speed(*s) {
            Some(v) if !path.trim().is_empty() => {
                *s = v;
                true
            }
            _ => false,
        });
        self.sound.volume = self.sound.volume.min(100);
        if self.fps_cap != 0 {
            self.fps_cap = self.fps_cap.clamp(FPS_RANGE.0, FPS_RANGE.1);
        }

        let mut names = HashSet::new();
        self.playlists.retain_mut(|p| {
            p.name = p.name.trim().to_string();
            p.interval_secs = p.interval_secs.max(MIN_INTERVAL_SECS);
            let mut seen = HashSet::new();
            p.items
                .retain(|i| !i.trim().is_empty() && seen.insert(item_key(i)));
            !p.name.is_empty() && names.insert(p.name.to_lowercase())
        });

        let mut exes = HashSet::new();
        self.app_rules.retain_mut(|r| match normalize_exe(&r.exe) {
            Some(exe) if exes.insert(exe.clone()) => {
                r.exe = exe;
                true
            }
            _ => false,
        });

        self.screens.retain(|id, _| !id.trim().is_empty());
        for s in self.screens.values_mut() {
            let dangling = s
                .playlist
                .as_ref()
                .is_some_and(|n| !names.contains(&n.trim().to_lowercase()));
            if dangling {
                s.playlist = None;
            }
        }
        self.sound_tweaks.retain(|id, t| {
            t.volume = t.volume.map(|v| v.min(100));
            !id.trim().is_empty() && !t.is_empty()
        });
        self.library_folder = self
            .library_folder
            .take()
            .map(|f| f.trim().to_string())
            .filter(|f| !f.is_empty());
        let mut folders = HashSet::new();
        self.library_folders.retain_mut(|f| {
            *f = f.trim().to_string();
            !f.is_empty() && folders.insert(item_key(f))
        });
        let mut favs = HashSet::new();
        self.favourites
            .retain(|id| !id.trim().is_empty() && favs.insert(id.clone()));
        self.property_values
            .retain(|id, values| !id.trim().is_empty() && !values.is_empty());
        widget::tidy_list(&mut self.widgets);
    }

    /// The wallpaper folder: the user's choice, else [`default_library_dir`].
    pub fn library_dir(&self) -> PathBuf {
        self.library_folder
            .as_deref()
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .map_or_else(default_library_dir, PathBuf::from)
    }

    /// Fit mode for a monitor: its own override, else the global one.
    pub fn fit_for(&self, monitor: &str) -> FitMode {
        self.screens
            .get(monitor)
            .and_then(|s| s.fit)
            .unwrap_or(self.fit)
    }

    /// Mutable access to a monitor's entry, creating it if needed.
    pub fn screen_mut(&mut self, monitor: &str) -> &mut Screen {
        self.screens.entry(monitor.to_string()).or_default()
    }

    /// Playlist by name (case-insensitive).
    pub fn playlist(&self, name: &str) -> Option<&Playlist> {
        self.playlists
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name.trim()))
    }

    /// What to do while `exe` runs, if any rule matches. Accepts a full path.
    pub fn app_action(&self, exe: &str) -> Option<AppAction> {
        let exe = normalize_exe(exe)?;
        self.app_rules
            .iter()
            .find(|r| r.exe == exe)
            .map(|r| r.action)
    }

    /// Speed for the wallpaper at `path`: its own, else the global one.
    pub fn speed_for(&self, path: &str) -> f32 {
        let own = self.speed_tweaks.get(path).copied().and_then(clamp_speed);
        own.or_else(|| clamp_speed(self.speed)).unwrap_or(1.0)
    }

    /// Sets (or with `None`, removes) the speed of the wallpaper at `path`.
    pub fn set_speed_tweak(&mut self, path: &str, speed: Option<f32>) {
        match speed.and_then(clamp_speed) {
            Some(s) => _ = self.speed_tweaks.insert(path.to_string(), s),
            None => _ = self.speed_tweaks.remove(path),
        }
    }

    /// Global sound with the wallpaper's tweak applied on top.
    pub fn sound_for(&self, wallpaper: &str) -> Sound {
        let t = self
            .sound_tweaks
            .get(wallpaper)
            .copied()
            .unwrap_or_default();
        Sound {
            muted: t.muted.unwrap_or(self.sound.muted),
            volume: t.volume.unwrap_or(self.sound.volume).min(100),
        }
    }

    /// Set (or, when empty, remove) a wallpaper's sound tweak.
    pub fn set_sound_tweak(&mut self, wallpaper: &str, tweak: SoundTweak) {
        if tweak.is_empty() {
            self.sound_tweaks.remove(wallpaper);
        } else {
            let volume = tweak.volume.map(|v| v.min(100));
            self.sound_tweaks
                .insert(wallpaper.to_string(), SoundTweak { volume, ..tweak });
        }
    }
}

/// A speed inside [`SPEED_RANGE`]; `None` for NaN or infinity.
fn clamp_speed(s: f32) -> Option<f32> {
    s.is_finite().then(|| s.clamp(SPEED_RANGE.0, SPEED_RANGE.1))
}

/// Lower-case file name ending in `.exe`; `None` for blank input.
pub fn normalize_exe(raw: &str) -> Option<String> {
    let name = raw.trim().rsplit(['\\', '/']).next()?.trim().to_lowercase();
    match name.as_str() {
        "" | ".exe" => None,
        _ if name.ends_with(".exe") => Some(name),
        _ => Some(name + ".exe"),
    }
}

/// Key under which two playlist items count as the same wallpaper.
fn item_key(item: &str) -> String {
    item.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

/// An unrecognised value (e.g. an enum variant from a newer version) falls back to the
/// field's default instead of making the whole file count as corrupt.
fn or_default<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(T::deserialize(serde_json::Value::deserialize(d)?).unwrap_or_default())
}

fn volume_de<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    Ok(f64::deserialize(d)?.clamp(0.0, 100.0).round() as u8)
}

fn opt_volume_de<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u8>, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.map(|v| v.clamp(0.0, 100.0).round() as u8))
}

/// `<app folder>\wallpapers`: where the Library lives until the user picks another folder.
/// It sits with the app, so the app keeps its own copies of everything it shows.
pub fn default_library_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("wallpapers")))
        .unwrap_or_else(old_default_library_dir)
}

/// `%USERPROFILE%\Pictures\wallpaper frame`: the default before 0.2.0, kept so the app can
/// move an existing folder from there once.
pub fn old_default_library_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("Pictures")
        .join("wallpaper frame")
}

/// `%APPDATA%\wallpaper-frame\settings.json`, or `None` if `APPDATA` is unset.
pub fn default_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
    Some(
        PathBuf::from(appdata)
            .join("wallpaper-frame")
            .join("settings.json"),
    )
}

/// Result of [`load`]: always usable settings, plus what went wrong, if anything.
#[derive(Debug)]
pub struct Loaded {
    pub settings: Settings,
    /// Set when the file existed but could not be read or parsed; defaults were used.
    pub problem: Option<String>,
}

/// Read settings from `path`. A missing file gives defaults silently; an
/// unreadable or corrupt one gives defaults and a `problem`. Never panics.
pub fn load(path: &Path) -> Loaded {
    let parsed = match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        Ok(text) => serde_json::from_str::<Settings>(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("bad settings file {}: {e}", path.display())),
    };
    let (mut settings, problem) = match parsed {
        Ok(s) => (s, None),
        Err(p) => (Settings::default(), Some(p)),
    };
    settings.tidy();
    Loaded { settings, problem }
}

/// Tidy and write settings to `path` atomically (temp file in the same folder, then rename).
pub fn save(settings: &Settings, path: &Path) -> io::Result<()> {
    let mut clean = settings.clone();
    clean.tidy();
    let json = serde_json::to_vec_pretty(&clean).map_err(io::Error::other)?;

    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp_name = path
        .file_name()
        .ok_or_else(|| io::Error::other("path has no file name"))?
        .to_owned();
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = dir.join(tmp_name);

    let written = fs::File::create(&tmp).and_then(|mut f| {
        f.write_all(&json)?;
        f.sync_all()
    });
    // std::fs::rename replaces an existing target on Windows (MOVEFILE_REPLACE_EXISTING).
    let result = written.and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests;
