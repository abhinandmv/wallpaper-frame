//! Wallpapers drawn with Direct3D frame by frame into a monitor's surface: Wallpaper Engine
//! scenes (wf-render) and Live2D models (wf-live2d). One renderer per wallpaper draws into
//! every monitor that shows it. Loading only needs the device, so it can run off the loop thread.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use serde_json::{Map, Value};
use windows::Win32::Foundation::{POINT, RECT};
use wf_library::{Kind, Manifest};
use wf_live2d::{Input, Model, ModelState, Renderer};
use wf_render::{CursorKind, FrameInputs, LoadOptions, SceneRenderer};

use crate::gpu::{Gpu, Surface};
use crate::playlist::Rng;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    Scene,
    Live2d,
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// `Some` for wallpapers this module draws.
pub fn kind(path: &str) -> Option<What> {
    let name = file_name(path);
    if name.eq_ignore_ascii_case("scene.pkg") {
        return Some(What::Scene);
    }
    match Kind::from_file_name(name) {
        Kind::Live2d => Some(What::Live2d),
        Kind::Scene => Some(What::Scene),
        _ => None,
    }
}

/// The folder whose project.json describes `path`: its own folder or up to two above.
fn project_folder(path: &Path) -> Option<PathBuf> {
    let own = path.parent()?;
    Some(own.ancestors().take(3).find(|d| d.join("project.json").is_file()).unwrap_or(own).to_path_buf())
}

/// The wallpaper's id in `settings.property_values` (same as the library's).
fn wallpaper_id(folder: &Path, m: &Manifest) -> String {
    m.workshop_id.clone().unwrap_or_else(|| wf_library::stable_id(folder))
}

/// Scene user settings: project.json defaults and presets, then the user's own values.
pub fn scene_values(path: &str, values: &BTreeMap<String, Map<String, Value>>) -> wf_scene::UserValues {
    let Some(folder) = project_folder(Path::new(path)) else { return Default::default() };
    let Ok(m) = Manifest::load(&folder) else { return Default::default() };
    let mut user = wf_scene::UserValues::from_manifest(&m);
    for (k, v) in values.get(&wallpaper_id(&folder, &m)).into_iter().flatten() {
        user.set(k, v.clone());
    }
    user
}

/// True when project.json says the scene reacts to sound.
fn wants_audio(path: &str) -> bool {
    let Some(folder) = project_folder(Path::new(path)) else { return false };
    std::fs::read_to_string(folder.join("project.json"))
        .ok()
        .and_then(|t| wf_library::parse_relaxed(&t).ok())
        .and_then(|p| p.get("general")?.get("supportsaudioprocessing")?.as_bool())
        .unwrap_or(false)
}

/// Live2D background: a user property whose key mentions "background", else black.
pub fn background(path: &str, values: &BTreeMap<String, Map<String, Value>>) -> [f32; 3] {
    let Some(folder) = project_folder(Path::new(path)) else { return [0.0; 3] };
    let props = crate::manage::merged_properties(&folder, values);
    props
        .iter()
        .filter(|(k, _)| k.to_ascii_lowercase().contains("background"))
        .find_map(|(_, v)| wf_live2d::parse_color(v.get("value")?.as_str()?))
        .unwrap_or([0.0; 3])
}

/// Cursor as seen by one monitor: `[0,1]²` with y down, clamped to the monitor.
pub fn cursor_in(pt: POINT, rect: RECT) -> [f32; 2] {
    let w = (rect.right - rect.left).max(1) as f32;
    let h = (rect.bottom - rect.top).max(1) as f32;
    [((pt.x - rect.left) as f32 / w).clamp(0.0, 1.0), ((pt.y - rect.top) as f32 / h).clamp(0.0, 1.0)]
}

fn inside(pt: POINT, r: RECT) -> bool {
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

/// Scene cursor events from the left button's state this frame and last frame.
pub fn cursor_events(was_down: bool, down: bool, moved: bool) -> Vec<CursorKind> {
    let mut out = Vec::new();
    if moved {
        out.push(CursorKind::Move);
    }
    match (was_down, down) {
        (false, true) => out.push(CursorKind::Down),
        (true, false) => out.extend([CursorKind::Up, CursorKind::Click]),
        _ => {}
    }
    out
}

/// Now-playing events in the form scenes take; a thumbnail carries the cover `art` bytes.
pub fn scene_media(e: &wf_web::MediaEvent, art: Option<&Arc<Vec<u8>>>) -> wf_render::MediaEvent {
    use wf_render::MediaEvent as S;
    use wf_web::MediaEvent as W;
    let rgb = |hex: &str| {
        let n = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0);
        [(n >> 16) & 255, (n >> 8) & 255, n & 255].map(|c| f64::from(c) / 255.0)
    };
    match e {
        W::Status { enabled } => S::Status { enabled: *enabled },
        W::Properties { title, artist, sub_title, album_title, album_artist, genres, content_type } => {
            S::Properties(wf_render::MediaProperties {
                title: title.clone(),
                artist: artist.clone(),
                sub_title: sub_title.clone(),
                album_title: album_title.clone(),
                album_artist: album_artist.clone(),
                genre: genres.clone(),
                content_type: content_type.clone(),
            })
        }
        W::Thumbnail { thumbnail, primary_color, secondary_color, tertiary_color, text_color, high_contrast_color } => S::Thumbnail {
            has_thumbnail: !thumbnail.is_empty(),
            primary: rgb(primary_color),
            secondary: rgb(secondary_color),
            tertiary: rgb(tertiary_color),
            text: rgb(text_color),
            high_contrast: rgb(high_contrast_color),
            image: art.filter(|_| !thumbnail.is_empty()).cloned(),
        },
        W::Playback { state } => S::Playback(match state {
            wf_web::Playback::Playing => wf_render::PlaybackState::Playing,
            wf_web::Playback::Paused => wf_render::PlaybackState::Paused,
            _ => wf_render::PlaybackState::Stopped,
        }),
        W::Timeline { position, duration } => S::Timeline { position: *position, duration: *duration },
    }
}

/// The events a scene hears when no media session exists.
fn nothing_playing() -> Vec<wf_render::MediaEvent> {
    let session = wf_media::Changes { session: true, ..Default::default() };
    crate::live::media_events(None, session).iter().map(|e| scene_media(e, None)).collect()
}

/// A Live2D model with its animation state, which borrows the model.
struct Puppet {
    // Field order matters: the state (borrowing `model`) drops first.
    state: ModelState<'static>,
    renderer: Renderer,
    _model: Box<Model>,
    background: [f32; 3],
}

impl Puppet {
    fn open(device: &ID3D11Device, path: &str, background: [f32; 3]) -> Result<Self, String> {
        let model = Box::new(Model::load(path).map_err(|e| e.to_string())?);
        let renderer = Renderer::new(device, &model).map_err(|e| e.message())?;
        // SAFETY: the model lives on the heap for as long as `self`, never moves or changes,
        // and the state that borrows it is dropped before it (field order).
        let model_ref: &'static Model = unsafe { &*std::ptr::from_ref::<Model>(&*model) };
        Ok(Self { state: ModelState::new(model_ref), renderer, _model: model, background })
    }
}

enum View {
    Scene(Box<SceneRenderer>),
    Live2d(Box<Puppet>),
}

/// What one frame needs from the app.
pub struct Frame<'a> {
    pub cursor: POINT,
    /// The left button is down over the desktop (not over a window).
    pub desktop_down: bool,
    pub audio: Option<&'a [f32; 128]>,
    pub fps: u32,
    pub render_scale: f32,
}

/// A scene or model, drawn into every monitor that shows it.
pub struct Gfx {
    pub path: String,
    view: View,
    /// Wants the system audio spectrum (scenes that say so in project.json).
    pub audio: bool,
    /// Runs scripts or shows cover art, which want now-playing.
    pub scripts: bool,
    paused: bool,
    /// Time scale: 0.5 animates at half speed.
    speed: f32,
    next_at: Instant,
    last: Option<Instant>,
    last_cursor: POINT,
    was_down: bool,
    media: Vec<wf_render::MediaEvent>,
    sounds: Vec<SoundNode>,
    /// Sound state for players that start later: (muted, volume 0..=100).
    sound: (bool, u8),
    rng: Rng,
}

impl Gfx {
    /// Loads `path` for a `size` (pixels) target; scenes also follow each target's own size.
    /// The scene's sounds are found (and unpacked into `sound_cache`) but start with [`Self::apply`].
    pub fn open(
        device: &ID3D11Device,
        path: &str,
        (w, h): (u32, u32),
        quality: wf_render::Quality,
        values: &BTreeMap<String, Map<String, Value>>,
        sound_cache: &Path,
    ) -> Result<Self, String> {
        let (view, audio, scripts) = match kind(path) {
            Some(What::Live2d) => (View::Live2d(Box::new(Puppet::open(device, path, background(path, values))?)), false, false),
            Some(What::Scene) => {
                let folder = Path::new(path).parent().ok_or("not a file")?;
                let options = LoadOptions { width: w.max(1), height: h.max(1), user_values: Some(scene_values(path, values)), quality, ..LoadOptions::default() };
                let scene = SceneRenderer::load(device, folder, options).map_err(|e| e.to_string())?;
                let scripts = scene.report().scripts_loaded > 0 || scene.report().media_textures > 0;
                (View::Scene(Box::new(scene)), wants_audio(path), scripts)
            }
            None => return Err("not a scene or Live2D model".into()),
        };
        let mut g = Self {
            path: path.to_string(),
            view,
            audio,
            scripts,
            paused: false,
            next_at: Instant::now(),
            last: None,
            speed: 1.0,
            last_cursor: POINT::default(),
            was_down: false,
            // "nothing playing" until now-playing says otherwise (its watcher may start later, or never report)
            media: if scripts { nothing_playing() } else { Vec::new() },
            sounds: Vec::new(),
            sound: (true, 0),
            rng: Rng::from_clock(),
        };
        g.find_sounds(sound_cache);
        Ok(g)
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// When the next frame is due; `None` while paused.
    pub fn next_due(&self) -> Option<Instant> {
        (!self.paused).then_some(self.next_at)
    }

    /// Pauses (keeping the last frame on screen) and sets the sound.
    pub fn apply(&mut self, paused: bool, muted: bool, volume: u8, speed: f32) {
        self.speed = speed;
        if self.paused != paused {
            self.paused = paused;
            self.last = None; // no catch-up jump after a pause
            if let View::Scene(s) = &mut self.view {
                s.pause(paused);
            }
        }
        self.sound = (muted, volume);
        for s in &self.sounds {
            if let Some(p) = &s.player {
                s.set_sound(p, paused, self.sound);
            }
        }
        if !paused {
            self.tick_sounds(Instant::now());
        }
    }

    /// The scene's sound nodes and their files (unpacked into `cache` when only in the package).
    fn find_sounds(&mut self, cache: &Path) {
        let View::Scene(scene) = &self.view else { return };
        let folder = Path::new(&self.path).parent().map(Path::to_path_buf).unwrap_or_default();
        for spec in scene.sounds().iter().filter(|s| !s.start_silent) {
            let files: Vec<PathBuf> = spec.files.iter().filter_map(|(rel, bytes)| sound_file(&folder, rel, bytes.as_deref(), cache)).collect();
            if files.is_empty() {
                continue;
            }
            let at = if spec.mode == "random" { self.rng.below(files.len()) } else { 0 };
            self.sounds.push(SoundNode {
                files,
                mode: spec.mode.clone(),
                delay: (spec.min_time, spec.max_time),
                gain: spec.volume.clamp(0.0, 1.0),
                at,
                player: None,
                next_at: Some(Instant::now()),
            });
        }
    }

    /// Moves sound nodes along their playlists: starts files that are due, schedules the next
    /// one when a file ends. Call while playing.
    pub fn tick_sounds(&mut self, now: Instant) {
        if self.paused {
            return;
        }
        for s in &mut self.sounds {
            if s.player.as_ref().is_some_and(wf_audio::SoundPlayer::is_finished) {
                s.player = None;
                let (pick, roll) = (self.rng.below(s.files.len()), self.rng.below(1000) as f32 / 1000.0);
                s.next_at = after_end(&s.mode, s.at, s.files.len(), pick, roll, s.delay).map(|(at, wait)| {
                    s.at = at;
                    now + wait
                });
            }
            if s.player.is_none() && s.next_at.is_some_and(|t| t <= now) {
                s.next_at = None;
                // A one-file loop loops inside the player, without a gap.
                let looping = s.files.len() == 1 && !matches!(s.mode.as_str(), "single" | "random");
                if let Ok(p) = wf_audio::SoundPlayer::open(&s.files[s.at], 0, looping) {
                    s.set_sound(&p, false, self.sound);
                    s.player = Some(p);
                }
            }
        }
    }

    /// When a sound node waits to start its next file.
    pub fn next_sound(&self) -> Option<Instant> {
        if self.paused {
            return None;
        }
        self.sounds.iter().filter_map(|s| s.next_at).min()
    }

    /// Queues now-playing changes for the next frame; `art` is the current track's cover.
    pub fn queue_media(&mut self, events: &[wf_web::MediaEvent], art: Option<&Arc<Vec<u8>>>) {
        if self.scripts {
            self.media.extend(events.iter().map(|e| scene_media(e, art)));
        }
    }

    /// New user settings from the manager.
    pub fn set_values(&mut self, values: &BTreeMap<String, Map<String, Value>>) {
        match &mut self.view {
            View::Scene(s) => s.set_user_values(scene_values(&self.path, values)),
            View::Live2d(p) => p.background = background(&self.path, values),
        }
        self.next_at = Instant::now();
    }

    /// Draws a frame into each `(surface, monitor rect)` if one is due; returns how long the work took.
    pub fn frame(&mut self, gpu: &Gpu, targets: &[(&Surface, RECT)], now: Instant, f: &Frame) -> Option<Duration> {
        let rect = targets.iter().map(|t| t.1).find(|r| inside(f.cursor, *r)).or(targets.first().map(|t| t.1))?;
        if self.paused || now < self.next_at {
            return None;
        }
        let gap = Duration::from_secs_f64(1.0 / f64::from(f.fps.clamp(1, 1000)));
        // Keep the rhythm, but don't try to catch up after a stall.
        self.next_at = if self.next_at + gap > now { self.next_at + gap } else { now + gap };
        // Everything a scene or model animates (particles, timelines, scripts, puppets) runs
        // on this clock, so scaling it slows or speeds the whole wallpaper.
        let dt = self.last.map_or(0.0, |t| (now - t).as_secs_f32()) * self.speed;
        self.last = Some(now);
        let start = Instant::now();

        let here = inside(f.cursor, rect);
        let down = f.desktop_down && here;
        let moved = here && (f.cursor.x, f.cursor.y) != (self.last_cursor.x, self.last_cursor.y);
        let events = cursor_events(self.was_down, down, moved);
        self.was_down = down;
        self.last_cursor = f.cursor;
        let at = cursor_in(f.cursor, rect);

        let mut drawn = false;
        match &mut self.view {
            View::Scene(scene) => {
                let media = std::mem::take(&mut self.media);
                let inputs = FrameInputs { cursor: Some(at), audio: f.audio, media: &media, cursor_events: &events };
                scene.update(dt, &inputs);
                for (surface, _) in targets {
                    let r = gpu.draw_3d(surface, f.render_scale, |_, rtv, _, _| {
                        scene.render(rtv).map_err(|e| windows::core::Error::new(windows::Win32::Foundation::E_FAIL, e.to_string()))
                    });
                    drawn |= r.is_ok();
                }
            }
            View::Live2d(p) => {
                let (w, h) = targets.iter().find(|t| t.1 == rect).map_or((1, 1), |t| t.0.size);
                let clip = [at[0] * 2.0 - 1.0, 1.0 - at[1] * 2.0];
                let click = events
                    .contains(&CursorKind::Down)
                    .then(|| wf_live2d::unproject(&wf_live2d::fit(p.renderer.bounds, w, h), clip));
                let look = Some(clip.map(|v| v.clamp(-1.0, 1.0)));
                p.state.update(dt, &Input { look_at: look, click });
                let bg = p.background;
                for (surface, _) in targets {
                    let r = gpu.draw_3d(surface, f.render_scale, |ctx, rtv, w, h| p.renderer.render(ctx, &p.state, rtv, w, h, Some(bg)));
                    drawn |= r.is_ok();
                }
            }
        }
        drawn.then(|| start.elapsed())
    }
}

/// One scene sound node, playing its files the way its playback mode says.
struct SoundNode {
    files: Vec<PathBuf>,
    mode: String,
    /// Wait range in seconds between files in "random" mode.
    delay: (f32, f32),
    gain: f32,
    /// File playing or next to play.
    at: usize,
    player: Option<wf_audio::SoundPlayer>,
    /// When file `at` starts; `None` while one plays or after a "single" node is done.
    next_at: Option<Instant>,
}

impl SoundNode {
    fn set_sound(&self, p: &wf_audio::SoundPlayer, paused: bool, (muted, volume): (bool, u8)) {
        p.set_paused(paused);
        p.set_muted(muted);
        p.set_volume((f32::from(volume) * self.gain).round().clamp(0.0, 100.0) as u8);
    }
}

/// After file `at` of `n` ends: which file comes next and how long to wait first; `None` when
/// the node is done. "single" plays once, "random" picks file `pick` after a wait of
/// `min..max` seconds (`roll` in 0..1), anything else ("loop") plays the files in order forever.
fn after_end(mode: &str, at: usize, n: usize, pick: usize, roll: f32, (min, max): (f32, f32)) -> Option<(usize, Duration)> {
    match mode {
        "single" => None,
        "random" => {
            let wait = min.max(0.0) + (max - min).max(0.0) * roll.clamp(0.0, 1.0);
            Some((pick % n.max(1), Duration::from_secs_f32(wait)))
        }
        _ => Some(((at + 1) % n.max(1), Duration::ZERO)),
    }
}

/// A playable file for a scene sound: the file next to the scene, else its bytes from the
/// package written once into `cache`.
fn sound_file(folder: &Path, rel: &str, bytes: Option<&[u8]>, cache: &Path) -> Option<PathBuf> {
    let beside = wf_library::join_inside(folder, rel).ok().filter(|p| p.is_file());
    if beside.is_some() {
        return beside;
    }
    let bytes = bytes?;
    let name = format!("{}-{}", wf_library::stable_id(&folder.join(rel)), file_name(rel));
    let out = cache.join(name);
    if !out.is_file() {
        std::fs::create_dir_all(cache).ok()?;
        std::fs::write(&out, bytes).ok()?;
    }
    Some(out)
}

#[cfg(test)]
pub mod fixture;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenes_and_models_are_drawn_here() {
        assert_eq!(kind(r"C:\w\123\scene.json"), Some(What::Scene));
        assert_eq!(kind(r"C:\w\123\SCENE.PKG"), Some(What::Scene));
        assert_eq!(kind(r"C:\w\hiyori\hiyori.model3.json"), Some(What::Live2d));
        for other in [r"C:\w\a.mp4", r"C:\w\index.html", r"C:\w\a.png", r"C:\w\x.exe"] {
            assert_eq!(kind(other), None, "{other}");
        }
    }

    #[test]
    fn cursor_maps_into_each_monitor_and_clamps() {
        let r = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert_eq!(cursor_in(POINT { x: 2880, y: 540 }, r), [0.5, 0.5]);
        assert_eq!(cursor_in(POINT { x: 100, y: 2000 }, r), [0.0, 1.0], "off this monitor: clamped");
        assert!(inside(POINT { x: 1920, y: 0 }, r) && !inside(POINT { x: 3840, y: 0 }, r));
    }

    #[test]
    fn button_edges_become_cursor_events() {
        assert!(cursor_events(false, false, false).is_empty());
        assert_eq!(cursor_events(false, true, true), [CursorKind::Move, CursorKind::Down]);
        assert_eq!(cursor_events(true, true, false), []);
        assert_eq!(cursor_events(true, false, false), [CursorKind::Up, CursorKind::Click]);
    }

    #[test]
    fn media_events_convert_for_scene_scripts() {
        use wf_web::MediaEvent as W;
        let thumb = W::Thumbnail {
            thumbnail: "data:x".into(),
            primary_color: "#ff8000".into(),
            secondary_color: "#000000".into(),
            tertiary_color: "#000000".into(),
            text_color: "#ffffff".into(),
            high_contrast_color: "#ffffff".into(),
        };
        assert_eq!(
            nothing_playing(),
            [wf_render::MediaEvent::Status { enabled: false }, wf_render::MediaEvent::Playback(wf_render::PlaybackState::Stopped)]
        );
        let art = Arc::new(vec![1, 2, 3]);
        let wf_render::MediaEvent::Thumbnail { has_thumbnail, primary, text, image, .. } = scene_media(&thumb, Some(&art)) else { panic!() };
        assert!(has_thumbnail && image == Some(art.clone()));
        assert_eq!((primary, text), ([1.0, 128.0 / 255.0, 0.0], [1.0; 3]));
        let W::Thumbnail { primary_color, secondary_color, tertiary_color, text_color, high_contrast_color, .. } = thumb else { unreachable!() };
        let none = W::Thumbnail { thumbnail: String::new(), primary_color, secondary_color, tertiary_color, text_color, high_contrast_color };
        assert!(matches!(scene_media(&none, Some(&art)), wf_render::MediaEvent::Thumbnail { has_thumbnail: false, image: None, .. }));
        assert_eq!(scene_media(&W::Timeline { position: 3.0, duration: 9.0 }, None), wf_render::MediaEvent::Timeline { position: 3.0, duration: 9.0 });
        assert_eq!(
            scene_media(&W::Playback { state: wf_web::Playback::Paused }, None),
            wf_render::MediaEvent::Playback(wf_render::PlaybackState::Paused)
        );
    }

    #[test]
    fn scene_values_and_background_come_from_project_json_and_the_user() {
        let d = std::env::temp_dir().join(format!("wf-gfx-props-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("project.json"),
            r#"{ "type": "scene", "file": "scene.json", "general": { "supportsaudioprocessing": true, "properties": {
                "rain": { "type": "bool", "value": true },
                "backgroundcolor": { "type": "color", "value": "0 0 1" } } } }"#,
        )
        .unwrap();
        let path = d.join("scene.json").to_string_lossy().into_owned();
        let mut values = BTreeMap::new();
        assert_eq!(scene_values(&path, &values).get("rain"), Some(&Value::Bool(true)));
        assert_eq!(background(&path, &values), [0.0, 0.0, 1.0]);
        assert!(wants_audio(&path));
        let id = wf_library::stable_id(&d);
        let mine: Map<String, Value> = serde_json::from_str(r#"{ "rain": false, "backgroundcolor": "1 0 0" }"#).unwrap();
        values.insert(id, mine);
        assert_eq!(scene_values(&path, &values).get("rain"), Some(&Value::Bool(false)));
        assert_eq!(background(&path, &values), [1.0, 0.0, 0.0]);
        assert_eq!(background(r"C:\nowhere\m.model3.json", &values), [0.0; 3]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sound_nodes_follow_their_playback_mode() {
        assert_eq!(after_end("single", 0, 3, 2, 0.5, (1.0, 3.0)), None);
        assert_eq!(after_end("loop", 2, 3, 0, 0.0, (0.0, 0.0)), Some((0, Duration::ZERO)), "loops through every file in order");
        assert_eq!(after_end("loop", 0, 3, 0, 0.0, (0.0, 0.0)), Some((1, Duration::ZERO)));
        assert_eq!(after_end("random", 0, 3, 2, 0.5, (1.0, 3.0)), Some((2, Duration::from_secs(2))), "random file after a random wait");
        assert_eq!(after_end("random", 0, 3, 7, 1.0, (4.0, 2.0)), Some((1, Duration::from_secs(4))), "a reversed range waits the minimum");
    }

    #[test]
    fn sounds_play_from_the_folder_or_a_cached_copy() {
        let d = std::env::temp_dir().join(format!("wf-gfx-sound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sounds")).unwrap();
        std::fs::write(d.join("sounds/a.mp3"), "x").unwrap();
        let cache = d.join("cache");
        assert_eq!(sound_file(&d, "sounds/a.mp3", None, &cache), Some(d.join("sounds").join("a.mp3")));
        let packed = sound_file(&d, "sounds/b.mp3", Some(b"y"), &cache).unwrap();
        assert!(packed.starts_with(&cache) && std::fs::read(&packed).unwrap() == b"y");
        assert_eq!(sound_file(&d, "../escape.mp3", None, &cache), None);
        assert_eq!(sound_file(&d, "sounds/c.mp3", None, &cache), None, "missing and not packed");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn live2d_model_draws_into_a_surface_sized_target() {
        use windows::Win32::Graphics::Direct3D11::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        let dir = fixture::write(&std::env::temp_dir().join(format!("wf-gfx-l2d-{}", std::process::id())));
        let Ok(gpu) = Gpu::new(wf_quality::GpuPolicy::Auto) else { return eprintln!("no GPU; skipped") };
        let path = dir.join("m.model3.json").to_string_lossy().into_owned();
        assert_eq!(kind(&path), Some(What::Live2d));
        let mut p = Puppet::open(&gpu.device, &path, [0.0, 1.0, 0.0]).unwrap();
        const N: u32 = 64;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: N,
            Height: N,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let staging = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc };
        // SAFETY: test-only GPU calls on objects created here; the map is read within its pitch.
        let mut draw = |dt: f32| unsafe {
            let (mut tex, mut st, mut rtv) = (None, None, None);
            gpu.device.CreateTexture2D(&desc, None, Some(&mut tex)).unwrap();
            gpu.device.CreateTexture2D(&staging, None, Some(&mut st)).unwrap();
            let (tex, st) = (tex.unwrap(), st.unwrap());
            gpu.device.CreateRenderTargetView(&tex, None, Some(&mut rtv)).unwrap();
            let ctx = gpu.device.GetImmediateContext().unwrap();
            p.state.update(dt, &Input { look_at: Some([0.5, 0.0]), click: None });
            p.renderer.render(&ctx, &p.state, &rtv.unwrap(), N, N, Some(p.background)).unwrap();
            ctx.CopyResource(&st, &tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            let mut rgb = Vec::new();
            for y in 0..N as usize {
                for x in 0..N as usize {
                    let p = (m.pData as *const u8).add(y * m.RowPitch as usize + x * 4);
                    rgb.push([*p.add(2), *p.add(1), *p]);
                }
            }
            ctx.Unmap(&st, 0);
            rgb
        };
        let first = draw(0.0);
        let at = |px: &[[u8; 3]], x: u32, y: u32| px[(y * N + x) as usize];
        assert_eq!(at(&first, 1, 1), [0, 255, 0], "background colour");
        assert_ne!(at(&first, 32, 32), [0, 255, 0], "the model covers the middle");
        let later = draw(0.5);
        assert_ne!(first, later, "the idle motion moves the model");
        let _ = std::fs::remove_dir_all(dir);
    }
}
