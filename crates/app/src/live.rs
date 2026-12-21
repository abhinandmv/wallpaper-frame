//! Wallpapers that are whole programs rather than pictures: web pages (WebView2) and
//! applications (.exe). Each monitor gets its own instance inside its own host window,
//! which sits behind the desktop icons like the picture surfaces do.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
use wf_appwall::{AppSpec, AppWallpaper};
use wf_library::{Kind, Manifest};
use wf_web::{WebOptions, WebWallpaper};

use crate::desktop::{self, Target};

/// How often web pages get a new audio spectrum while they play.
pub const AUDIO_EVERY: std::time::Duration = std::time::Duration::from_millis(33);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    Web,
    App,
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// `Some` for paths hosted in a window (web pages, programs); `None` for pictures and videos.
pub fn live_kind(path: &str) -> Option<What> {
    match Kind::from_file_name(file_name(path)) {
        Kind::Web => Some(What::Web),
        Kind::Application => Some(What::App),
        _ => None,
    }
}

/// A picked `project.json` becomes the file it points at; anything else stays as picked.
pub fn resolve_pick(path: String) -> String {
    if !file_name(&path).eq_ignore_ascii_case("project.json") {
        return path;
    }
    let Some(folder) = Path::new(&path).parent() else { return path };
    Manifest::load(folder)
        .ok()
        .and_then(|m| m.entry_path(folder).ok())
        .map_or(path, |p| p.to_string_lossy().into_owned())
}

/// Folder to serve a web entry from, and the entry relative to it: the nearest folder
/// (the file's own, or up to two above it) holding a project.json, else the file's folder.
pub fn web_root(entry: &Path) -> Option<(PathBuf, String)> {
    let own = entry.parent()?;
    let root = own.ancestors().take(3).find(|d| d.join("project.json").is_file()).unwrap_or(own);
    let rel = entry.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
    Some((root.to_path_buf(), rel))
}

/// The page's starting user properties from its project.json (none without one).
pub fn web_properties(folder: &Path) -> Map<String, Value> {
    std::fs::read_to_string(folder.join("project.json"))
        .ok()
        .and_then(|text| wf_library::parse_relaxed(&text).ok())
        .map(|project| wf_web::properties_from_project(&project))
        .unwrap_or_default()
}

/// Audio capture and now-playing only run while some web page is playing.
pub fn listeners_wanted(lives: impl IntoIterator<Item = (What, bool)>) -> bool {
    lives.into_iter().any(|(what, paused)| what == What::Web && !paused)
}

// ---- approvals ----

/// Programs the user agreed to run as wallpapers, kept next to settings.json.
pub struct Approvals {
    file: Option<PathBuf>,
    exes: BTreeSet<String>,
}

fn approval_key(exe: &str) -> String {
    exe.trim().replace('/', "\\").to_lowercase()
}

impl Approvals {
    /// Reads `file` (a JSON list of paths); missing or broken files mean "nothing approved".
    pub fn load(file: Option<PathBuf>) -> Self {
        let exes = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
            .unwrap_or_default()
            .iter()
            .map(|e| approval_key(e))
            .collect();
        Self { file, exes }
    }

    pub fn contains(&self, exe: &str) -> bool {
        self.exes.contains(&approval_key(exe))
    }

    /// Remembers `exe` and saves the list (atomically: temp file then rename).
    pub fn approve(&mut self, exe: &str) -> std::io::Result<()> {
        self.exes.insert(approval_key(exe));
        let Some(file) = &self.file else { return Ok(()) };
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&self.exes)?)?;
        std::fs::rename(&tmp, file)
    }
}

// ---- running instances ----

/// Our own host window; destroyed after the content inside it has closed.
struct Host(HWND);

impl Drop for Host {
    fn drop(&mut self) {
        // SAFETY: our own window, destroyed on the thread that created it.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

enum View {
    Web(WebWallpaper),
    App(AppWallpaper),
}

/// One web page or program shown on one monitor.
pub struct Live {
    pub path: String,
    pub rect: RECT,
    paused: Option<bool>,
    muted: Option<bool>,
    speed: Option<f32>,
    // Field order matters: the page / program closes before its host window goes.
    view: View,
    host: Host,
}

impl Live {
    /// Opens `path` on the monitor at `rect` (virtual-screen pixels). Web pages start with
    /// their project.json properties and the user's `values` for them.
    pub fn open(
        what: What,
        path: &str,
        target: Target,
        rect: RECT,
        (fps, muted): (u32, bool),
        values: &std::collections::BTreeMap<String, Map<String, Value>>,
    ) -> Result<Self, String> {
        let hwnd = desktop::create_window(target, rect, true).ok_or("couldn't create a window for it")?;
        let host = Host(hwnd);
        let inner = RECT { left: 0, top: 0, right: rect.right - rect.left, bottom: rect.bottom - rect.top };
        let view = match what {
            What::Web => {
                let (folder, entry) = web_root(Path::new(path)).ok_or("not a file")?;
                let properties = crate::manage::merged_properties(&folder, values);
                let options = WebOptions { fps, properties, muted, ..WebOptions::default() };
                View::Web(WebWallpaper::create(hwnd, inner, &folder, &entry, &options).map_err(|e| e.to_string())?)
            }
            What::App => {
                let mut spec = AppSpec::new(path);
                spec.work_dir = Path::new(path).parent().map(Path::to_path_buf);
                View::App(AppWallpaper::launch(&spec, hwnd, inner).map_err(|e| e.to_string())?)
            }
        };
        Ok(Self { path: path.to_string(), rect, paused: None, muted: Some(muted), speed: None, view, host })
    }

    pub fn hwnd(&self) -> HWND {
        self.host.0
    }

    pub fn what(&self) -> What {
        match self.view {
            View::Web(_) => What::Web,
            View::App(_) => What::App,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused == Some(true)
    }

    /// Pauses / mutes / sets the speed; only calls into the page or program when something
    /// changed. Programs have no speed control of ours.
    pub fn apply(&mut self, paused: bool, muted: bool, speed: f32) {
        if self.speed != Some(speed) {
            self.speed = Some(speed);
            if let View::Web(w) = &self.view {
                let _ = w.set_speed(speed);
            }
        }
        if self.paused != Some(paused) {
            self.paused = Some(paused);
            let _ = match &mut self.view {
                View::Web(w) => w.set_paused(paused).map_err(|e| e.to_string()),
                View::App(a) => a.set_paused(paused).map_err(|e| e.to_string()),
            };
        }
        if self.muted != Some(muted) {
            self.muted = Some(muted);
            // Programs have no volume control of ours; their own settings apply.
            if let View::Web(w) = &self.view {
                let _ = w.set_muted(muted);
            }
        }
    }

    pub fn set_fps(&self, fps: u32) {
        if let View::Web(w) = &self.view {
            let _ = w.set_fps(fps);
        }
    }

    pub fn send_properties(&self, changes: &Map<String, Value>) {
        if let View::Web(w) = &self.view {
            let _ = w.send_properties(changes);
        }
    }

    pub fn send_audio(&self, spectrum: &[f32]) {
        if let View::Web(w) = &self.view {
            let _ = w.send_audio(spectrum);
        }
    }

    pub fn send_media(&self, events: &[wf_web::MediaEvent]) {
        if let View::Web(w) = &self.view {
            for e in events {
                let _ = w.send_media(e);
            }
        }
    }
}

// ---- now playing ----

/// What web pages should hear about a now-playing change. A new or vanished session
/// repeats everything, so pages that start late catch up.
pub fn media_events(now: Option<&wf_media::NowPlaying>, changes: wf_media::Changes) -> Vec<wf_web::MediaEvent> {
    use wf_web::MediaEvent as E;
    let mut out = Vec::new();
    if changes.session {
        out.push(E::Status { enabled: now.is_some() });
    }
    let Some(np) = now else {
        // widgets that hide on "stopped" need to hear it when nothing plays
        if changes.session {
            out.push(E::Playback { state: wf_web::Playback::Stopped });
        }
        return out;
    };
    let all = changes.session;
    if all || changes.track {
        out.push(E::Properties {
            title: np.title.clone(),
            artist: np.artist.clone(),
            sub_title: String::new(),
            album_title: np.album.clone(),
            album_artist: np.album_artist.clone(),
            genres: np.genres.join(", "),
            content_type: "music".into(),
        });
        // Sent without art too (empty thumbnail), so the last track's cover doesn't linger.
        // shortcut: fixed colours instead of ones picked from the cover (scenes pick their own); pick real ones if a page needs them.
        out.push(E::Thumbnail {
            thumbnail: np.art.as_ref().map(|a| data_url(a)).unwrap_or_default(),
            primary_color: "#000000".into(),
            secondary_color: "#333333".into(),
            tertiary_color: "#666666".into(),
            text_color: "#ffffff".into(),
            high_contrast_color: "#ffffff".into(),
        });
    }
    if all || changes.status {
        let state = match np.status {
            wf_media::Playback::Playing => wf_web::Playback::Playing,
            wf_media::Playback::Paused => wf_web::Playback::Paused,
            _ => wf_web::Playback::Stopped,
        };
        out.push(E::Playback { state });
    }
    if all || changes.track || changes.timeline {
        out.push(E::Timeline { position: np.position_now(), duration: np.duration().unwrap_or(0.0) });
    }
    out
}

/// Cover art bytes as a `data:` URL.
fn data_url(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mime = if bytes.starts_with(b"\x89PNG") { "image/png" } else { "image/jpeg" };
    let mut out = format!("data:{mime};base64,");
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (u32::from(b) << (16 - 8 * i)));
        for i in 0..4 {
            out.push(if i <= chunk.len() { ABC[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wf-live-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn web_pages_and_programs_are_hosted_in_windows() {
        assert_eq!(live_kind(r"C:\w\index.html"), Some(What::Web));
        assert_eq!(live_kind(r"C:\w\PAGE.HTM"), Some(What::Web));
        assert_eq!(live_kind(r"C:\w\game.exe"), Some(What::App));
        for other in [r"C:\w\a.mp4", r"C:\w\a.gif", r"C:\w\scene.json", r"C:\w.html\a.png"] {
            assert_eq!(live_kind(other), None, "{other}");
        }
    }

    #[test]
    fn picked_project_json_becomes_its_entry() {
        let d = scratch("pick");
        std::fs::create_dir_all(d.join("web")).unwrap();
        std::fs::write(d.join("web/index.html"), "<p>").unwrap();
        std::fs::write(d.join("project.json"), r#"{ "type": "web", "file": "web/index.html", }"#).unwrap();
        let picked = resolve_pick(d.join("project.json").to_string_lossy().into_owned());
        assert!(picked.ends_with("index.html"), "{picked}");
        assert_eq!(live_kind(&picked), Some(What::Web));
        // The folder with project.json is served, so the page can reach its sibling assets.
        let (root, rel) = web_root(Path::new(&picked)).unwrap();
        assert_eq!((root, rel.as_str()), (d.clone(), "web/index.html"));
        assert_eq!(resolve_pick(r"C:\x\a.mp4".into()), r"C:\x\a.mp4");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn loose_html_is_served_from_its_own_folder() {
        let d = scratch("loose");
        let (root, rel) = web_root(&d.join("page.html")).unwrap();
        assert_eq!((root, rel.as_str()), (d.clone(), "page.html"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn web_properties_come_from_project_json() {
        let d = scratch("props");
        std::fs::write(
            d.join("project.json"),
            r#"{ "general": { "properties": { "speed": { "type": "slider", "value": 3 }, // comment
                 "label": { "type": "text", "value": "hi" } } } }"#,
        )
        .unwrap();
        let p = web_properties(&d);
        assert_eq!(p.get("speed"), Some(&serde_json::json!({ "value": 3 })));
        assert!(!p.contains_key("label"), "label-only properties are not sent");
        assert!(web_properties(&d.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn listeners_run_only_while_a_web_page_plays() {
        assert!(!listeners_wanted([]));
        assert!(!listeners_wanted([(What::App, false)]), "programs get no audio feed");
        assert!(!listeners_wanted([(What::Web, true)]), "paused pages need nothing");
        assert!(listeners_wanted([(What::Web, true), (What::Web, false)]));
    }

    #[test]
    fn approvals_survive_a_restart_and_ignore_case() {
        let d = scratch("approve");
        let file = d.join("approved-apps.json");
        let mut a = Approvals::load(Some(file.clone()));
        assert!(!a.contains(r"C:\Games\Demo.exe"));
        a.approve(r"C:\Games\Demo.exe").unwrap();
        let b = Approvals::load(Some(file.clone()));
        assert!(b.contains(r"c:/games/demo.EXE"));
        assert!(!b.contains(r"C:\Games\Other.exe"));
        std::fs::write(&file, "not json").unwrap();
        assert!(!Approvals::load(Some(file)).contains(r"C:\Games\Demo.exe"), "broken file: ask again");
        let mut mem = Approvals::load(None);
        mem.approve("x.exe").unwrap();
        assert!(mem.contains("X.EXE"));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn song() -> wf_media::NowPlaying {
        wf_media::NowPlaying {
            source_app: "player".into(),
            title: "Song".into(),
            artist: "Band".into(),
            album: "LP".into(),
            album_artist: "Band".into(),
            track_number: 1,
            genres: vec!["Rock".into(), "Pop".into()],
            status: wf_media::Playback::Playing,
            position: 10.0,
            start: 0.0,
            end: 200.0,
            reported_at: None,
            art: Some(std::sync::Arc::new(b"\x89PNG..".to_vec())),
        }
    }

    #[test]
    fn media_changes_become_page_events() {
        use wf_media::Changes;
        use wf_web::MediaEvent as E;
        let np = song();
        let new_session = media_events(Some(&np), Changes { session: true, ..Changes::default() });
        assert_eq!(new_session.len(), 5, "status, properties, thumbnail, playback, timeline");
        assert_eq!(new_session[0], E::Status { enabled: true });
        assert!(matches!(&new_session[1], E::Properties { title, genres, .. } if title == "Song" && genres == "Rock, Pop"));
        assert!(matches!(&new_session[2], E::Thumbnail { thumbnail, .. } if thumbnail.starts_with("data:image/png;base64,iVBORy4u")));
        assert_eq!(new_session[3], E::Playback { state: wf_web::Playback::Playing });
        assert_eq!(new_session[4], E::Timeline { position: 10.0, duration: 200.0 });

        let paused = wf_media::NowPlaying { status: wf_media::Playback::Paused, ..np };
        let got = media_events(Some(&paused), Changes { status: true, ..Changes::default() });
        assert_eq!(got, [E::Playback { state: wf_web::Playback::Paused }]);
        let no_art = wf_media::NowPlaying { art: None, ..song() };
        let got = media_events(Some(&no_art), Changes { track: true, ..Changes::default() });
        assert!(matches!(&got[1], E::Thumbnail { thumbnail, .. } if thumbnail.is_empty()), "a track without art clears the cover");
        let gone = media_events(None, Changes { session: true, ..Changes::default() });
        assert_eq!(gone, [E::Status { enabled: false }, E::Playback { state: wf_web::Playback::Stopped }]);
    }

    #[test]
    fn base64_matches_known_values() {
        let enc = |b: &[u8]| data_url(b).split_once(',').unwrap().1.to_string();
        assert_eq!(enc(b""), "");
        assert_eq!(enc(b"f"), "Zg==");
        assert_eq!(enc(b"fo"), "Zm8=");
        assert_eq!(enc(b"foo"), "Zm9v");
        assert_eq!(enc(b"foobar"), "Zm9vYmFy");
    }
}
