//! SceneScript runtime: runs the small JavaScript snippets scene wallpapers attach to layer
//! properties, inside a sandboxed QuickJS runtime with a per-call time budget and a memory cap.
//!
//! Each script is evaluated as its own ES module (so top-level variables never leak between
//! scripts). `import ... from 'WEMath'` style lines are rewritten to read our built-in modules,
//! because the runtime has no module loader (and so no file or network access). All the
//! JavaScript-side globals (`engine`, `thisScene`, `thisLayer`, `WEMath`, ...) live in
//! `prelude.js`; this file only moves data across the boundary as JSON.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::function::IntoArgs;
use rquickjs::{CaughtError, Context, Function, Module, Object, Runtime};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

const PRELUDE: &str = include_str!("prelude.js");

/// A property value flowing into and out of a script.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Vec2([f64; 2]),
    Vec3([f64; 3]),
    Vec4([f64; 4]),
}

impl Value {
    fn to_json(&self) -> Json {
        match self {
            Value::Null => Json::Null,
            Value::Bool(b) => json!(b),
            Value::Number(n) => json!(n),
            Value::Text(s) => json!(s),
            Value::Vec2([x, y]) => json!({ "x": x, "y": y }),
            Value::Vec3([x, y, z]) => json!({ "x": x, "y": y, "z": z }),
            Value::Vec4([x, y, z, w]) => json!({ "x": x, "y": y, "z": z, "w": w }),
        }
    }

    fn from_json(v: &Json) -> Value {
        match v {
            Json::Bool(b) => Value::Bool(*b),
            Json::Number(n) => Value::Number(n.as_f64().unwrap_or(0.0)),
            Json::String(s) => Value::Text(s.clone()),
            Json::Object(o) => {
                let c = |k: &str| o.get(k).and_then(Json::as_f64);
                match (c("x"), c("y"), c("z"), c("w")) {
                    (Some(x), Some(y), Some(z), Some(w)) => Value::Vec4([x, y, z, w]),
                    (Some(x), Some(y), Some(z), None) => Value::Vec3([x, y, z]),
                    (Some(x), Some(y), None, _) => Value::Vec2([x, y]),
                    _ => Value::Null,
                }
            }
            _ => Value::Null,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// What scripts can see and change of a layer. Changed layers come back from
/// [`ScriptHost::drain_layer_changes`] with their full current state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LayerState {
    pub name: String,
    /// Unique key for this layer (e.g. the scene node id). Empty means the name, which only works
    /// when names are unique; names may repeat once keys are given. Scripts still find layers by
    /// name (`thisScene.getLayer(name)` returns the first registered with it).
    pub key: String,
    pub origin: [f64; 3],
    pub scale: [f64; 3],
    pub angles: [f64; 3],
    pub size: [f64; 2],
    pub parallax_depth: [f64; 2],
    pub alpha: f64,
    pub visible: bool,
    pub text: String,
    pub color: [f64; 3],
    /// Text layer alignment strings ("left", "center", "top", ...).
    pub alignment: String,
    pub horizontal_align: String,
    pub vertical_align: String,
    /// Parent layer key (or name), for `getParent()` and world transforms.
    pub parent: Option<String>,
    /// Sound/video playback state set by `play()` / `pause()` / `stop()`.
    pub playing: bool,
    /// Last seek requested through `getVideoTexture().setCurrentTime()` (or `stop()` → 0).
    pub video_time: Option<f64>,
    /// Playback speed set through `getVideoTexture().rate` (1 = normal).
    pub video_rate: f64,
    /// `getVideoTexture().loop`: false stops on the last frame instead of starting over.
    pub video_loop: bool,
    /// Set on layers made by `thisScene.createLayer(asset)`: the asset the host should spawn.
    pub created_from: Option<String>,
    /// `thisScene.destroyLayer()` was called: the host should remove the layer.
    pub destroyed: bool,
    /// Draw-order slot requested by `thisScene.sortLayer()`.
    pub sort_index: Option<u32>,
    /// Current sprite-sheet frame. Only driven by us once a script called `getTextureAnimation()`.
    pub texture_frame: u32,
    pub texture_frame_count: u32,
    /// Seconds for one full pass through the sprite sheet.
    pub texture_duration: f64,
    /// Effect visibility set by scripts (`thisLayer.getEffect(name).visible = false`).
    pub effects: BTreeMap<String, bool>,
}

impl Default for LayerState {
    fn default() -> Self {
        Self {
            name: String::new(),
            key: String::new(),
            origin: [0.0; 3],
            scale: [1.0; 3],
            angles: [0.0; 3],
            size: [0.0; 2],
            parallax_depth: [1.0; 2],
            alpha: 1.0,
            visible: true,
            text: String::new(),
            color: [1.0; 3],
            alignment: "center".into(),
            horizontal_align: "center".into(),
            vertical_align: "center".into(),
            parent: None,
            playing: true,
            video_time: None,
            video_rate: 1.0,
            video_loop: true,
            created_from: None,
            destroyed: false,
            sort_index: None,
            texture_frame: 0,
            texture_frame_count: 0,
            texture_duration: 0.0,
            effects: BTreeMap::new(),
        }
    }
}

/// Scene camera as seen by `thisScene.getCameraTransforms()`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraTransforms {
    pub eye: [f64; 3],
    pub center: [f64; 3],
    pub up: [f64; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

pub type LogFn = Rc<dyn Fn(LogLevel, &str)>;

pub struct HostOptions {
    pub screen_resolution: [f64; 2],
    pub canvas_size: [f64; 2],
    pub desktop: bool,
    /// Longest a single script call may run before it is aborted and the script disabled.
    pub call_budget: Duration,
    /// Heap cap for the whole runtime, in bytes.
    pub memory_limit: usize,
    /// Wallpaper user properties (`engine.userProperties`); `{ "value": x }` wrappers are unwrapped.
    pub user_properties: Map<String, Json>,
    /// Saved `localStorage` contents (`{ "global": {...}, "screen": {...} }`), see [`ScriptHost::storage`].
    pub storage: Json,
    /// `Date` follows scene time (`engine.runtime`) instead of the real clock: offline renders.
    pub scene_clock: bool,
    pub log: LogFn,
}

impl Default for HostOptions {
    fn default() -> Self {
        Self {
            screen_resolution: [1920.0, 1080.0],
            canvas_size: [1920.0, 1080.0],
            desktop: true,
            call_budget: Duration::from_millis(100),
            memory_limit: 64 << 20,
            user_properties: Map::new(),
            storage: Json::Null,
            scene_clock: false,
            log: Rc::new(|level, msg| eprintln!("[script {level:?}] {msg}")),
        }
    }
}

/// Per-frame inputs. Audio spectra may be any length (resampled to what scripts registered);
/// empty means silence.
#[derive(Clone, Debug, Default)]
pub struct FrameInput<'a> {
    pub frametime: f64,
    pub runtime: f64,
    pub audio_left: &'a [f32],
    pub audio_right: &'a [f32],
    pub cursor_world: [f64; 3],
    pub cursor_screen: [f64; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    Down,
    Up,
    Click,
    Enter,
    Leave,
    Move,
}

#[derive(Clone, Debug)]
pub struct CursorEvent {
    pub kind: CursorKind,
    pub world: [f64; 3],
    pub screen: [f64; 2],
    /// Only scripts on this layer get the event (hit-tested by the caller); `None` = every script.
    pub layer: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped = 0,
    Playing = 1,
    Paused = 2,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaProperties {
    pub title: String,
    pub artist: String,
    pub sub_title: String,
    pub album_title: String,
    pub album_artist: String,
    pub genre: String,
    pub content_type: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MediaEvent {
    Status { enabled: bool },
    Playback(PlaybackState),
    Properties(MediaProperties),
    /// `image` is the encoded cover art (PNG/JPEG) the renderer shows as `$mediaThumbnail`; scripts get the rest.
    Thumbnail {
        has_thumbnail: bool,
        primary: [f64; 3],
        secondary: [f64; 3],
        tertiary: [f64; 3],
        text: [f64; 3],
        high_contrast: [f64; 3],
        image: Option<std::sync::Arc<Vec<u8>>>,
    },
    Timeline { position: f64, duration: f64 },
}

impl MediaEvent {
    fn handler_and_payload(&self) -> (&'static str, Json) {
        let c = |v: &[f64; 3]| Value::Vec3(*v).to_json();
        match self {
            MediaEvent::Status { enabled } => ("mediaStatusChanged", json!({ "enabled": enabled })),
            MediaEvent::Playback(s) => ("mediaPlaybackChanged", json!({ "state": *s as u8 })),
            MediaEvent::Properties(p) => (
                "mediaPropertiesChanged",
                json!({ "title": p.title, "artist": p.artist, "subTitle": p.sub_title, "albumTitle": p.album_title,
                        "albumArtist": p.album_artist, "genre": p.genre, "contentType": p.content_type }),
            ),
            MediaEvent::Thumbnail { has_thumbnail, primary, secondary, tertiary, text, high_contrast, .. } => (
                "mediaThumbnailChanged",
                json!({ "hasThumbnail": has_thumbnail, "primaryColor": c(primary), "secondaryColor": c(secondary),
                        "tertiaryColor": c(tertiary), "textColor": c(text), "highContrastColor": c(high_contrast) }),
            ),
            MediaEvent::Timeline { position, duration } => {
                ("mediaTimelineChanged", json!({ "position": position, "duration": duration }))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScriptId(u32);

struct Slot {
    layer: String,
    property: String,
    value: Value,
    error: Option<String>,
}

/// Which optional inputs the loaded scripts actually use, so the app can skip capturing the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Needs {
    pub audio: bool,
    pub media: bool,
    pub cursor: bool,
}

pub struct ScriptHost {
    // Field order matters: the context must drop before the runtime.
    ctx: Context,
    _rt: Runtime,
    deadline: Rc<Cell<Option<Instant>>>,
    budget: Duration,
    log: LogFn,
    scripts: BTreeMap<ScriptId, Slot>,
    next_id: u32,
}

impl ScriptHost {
    pub fn new(options: HostOptions) -> Result<Self, String> {
        let rt = Runtime::new().map_err(|e| e.to_string())?;
        rt.set_memory_limit(options.memory_limit);
        rt.set_max_stack_size(1 << 20);
        let deadline: Rc<Cell<Option<Instant>>> = Rc::default();
        let d = deadline.clone();
        rt.set_interrupt_handler(Some(Box::new(move || d.get().is_some_and(|t| Instant::now() > t))));
        let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
        let log = options.log.clone();
        ctx.with(|ctx| -> rquickjs::Result<()> {
            let l = log.clone();
            let f = Function::new(ctx.clone(), move |level: u32, msg: String| {
                let level = match level {
                    0 => LogLevel::Info,
                    1 => LogLevel::Warn,
                    _ => LogLevel::Error,
                };
                l(level, &msg)
            })?;
            ctx.globals().set("__wfLog", f)?;
            ctx.eval::<(), _>(PRELUDE)
        })
        .map_err(|e| format!("prelude failed: {e}"))?;
        let host = Self { ctx, _rt: rt, deadline, budget: options.call_budget, log, scripts: BTreeMap::new(), next_id: 1 };
        let setup = json!({
            "screen": options.screen_resolution, "canvas": options.canvas_size, "desktop": options.desktop,
            "user": options.user_properties, "storage": options.storage, "sceneClock": options.scene_clock,
        });
        host.call("setup", (setup.to_string(),))?;
        Ok(host)
    }

    /// Adds or refreshes a layer that scripts can reach through `thisScene.getLayer`.
    pub fn register_layer(&mut self, layer: &LayerState) {
        let json = serde_json::to_string(layer).expect("layer state serializes");
        self.call_logged("addLayer", (json,));
    }

    /// Compiles `source`, runs its top level and `init(value)`. `layer` is the layer's key (or its
    /// name when it was registered without one). `script_properties` is the scene's
    /// `scriptproperties` object (plain values or `{ "user": name, "value": v }` bindings).
    /// On any error the script is dropped and the message returned.
    pub fn add_script(
        &mut self,
        layer: &str,
        property: &str,
        source: &str,
        initial: Value,
        script_properties: Option<&Json>,
    ) -> Result<ScriptId, String> {
        let id = ScriptId(self.next_id);
        self.next_id += 1;
        let props = script_properties.map(Json::to_string);
        let name = format!("{layer}.{property}#{}", id.0);
        let source = rewrite_imports(source);
        let result = self.call("prepare", (id.0, layer, property, props)).and_then(|_| {
            self.guarded(|ctx| {
                let (module, promise) = Module::declare(ctx.clone(), name.as_str(), source.as_str())?.eval()?;
                promise.finish::<()>()?;
                let ns = module.namespace()?;
                let api: Object = ctx.globals().get("__wf")?;
                api.get::<_, Function>("attach")?.call::<_, ()>((id.0, ns))
            })
        });
        let result = result.and_then(|_| self.call("invoke", (id.0, "init", Some(initial.to_json().to_string()))));
        match result {
            Ok(out) => {
                let value = out.map(|s| parse_value(&s)).filter(|v| *v != Value::Null).unwrap_or(initial);
                self.scripts.insert(id, Slot { layer: layer.into(), property: property.into(), value, error: None });
                Ok(id)
            }
            Err(e) => {
                self.call_logged("remove", (id.0,));
                Err(format!("{name}: {e}"))
            }
        }
    }

    /// Calls `destroy()` and forgets the script. (The compiled module stays in QuickJS memory.)
    pub fn remove_script(&mut self, id: ScriptId) {
        if self.scripts.remove(&id).is_some() {
            let _ = self.call("invoke", (id.0, "destroy", None::<String>));
            self.call_logged("remove", (id.0,));
        }
    }

    /// Advances clocks, audio, sprite animations and timers, then runs every enabled script's
    /// `update(value)`. Returns the current value of every script (faulted ones keep their last).
    pub fn update(&mut self, frame: &FrameInput) -> Vec<(ScriptId, Value)> {
        let input = json!({
            "frametime": frame.frametime, "runtime": frame.runtime,
            "left": frame.audio_left, "right": frame.audio_right,
            "cursorWorld": frame.cursor_world, "cursorScreen": frame.cursor_screen,
        });
        let due: Vec<(u32, i64)> = self
            .call_logged("beginFrame", (input.to_string(),))
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        for (timer, owner) in due {
            if let Err(e) = self.call("fireTimer", (timer,))
                && let Ok(owner) = u32::try_from(owner)
            {
                self.fault(ScriptId(owner), &e);
            }
        }
        let ids: Vec<ScriptId> = self.enabled().collect();
        for id in ids {
            let arg = self.scripts[&id].value.to_json().to_string();
            match self.call("invoke", (id.0, "update", Some(arg))) {
                Ok(Some(out)) => {
                    let v = parse_value(&out);
                    if v != Value::Null {
                        self.scripts.get_mut(&id).expect("script exists").value = v;
                    }
                }
                Ok(None) => {}
                Err(e) => self.fault(id, &e),
            }
        }
        self.scripts.iter().map(|(id, s)| (*id, s.value.clone())).collect()
    }

    pub fn dispatch_cursor(&mut self, event: &CursorEvent) {
        let handler = match event.kind {
            CursorKind::Down => "cursorDown",
            CursorKind::Up => "cursorUp",
            CursorKind::Click => "cursorClick",
            CursorKind::Enter => "cursorEnter",
            CursorKind::Leave => "cursorLeave",
            CursorKind::Move => "cursorMove",
        };
        let payload = json!({
            "worldPosition": Value::Vec3(event.world).to_json(),
            "screenPosition": Value::Vec2(event.screen).to_json(),
        })
        .to_string();
        self.call_logged("cursor", (handler, payload.clone()));
        let targets: Vec<ScriptId> = self
            .enabled()
            .filter(|id| event.layer.as_ref().is_none_or(|l| *l == self.scripts[id].layer))
            .collect();
        self.broadcast(&targets, handler, &payload);
    }

    pub fn dispatch_media(&mut self, event: &MediaEvent) {
        let (handler, payload) = event.handler_and_payload();
        let targets: Vec<ScriptId> = self.enabled().collect();
        self.broadcast(&targets, handler, &payload.to_string());
    }

    /// Merges changed user properties, re-binds linked script properties and calls
    /// `applyUserProperties(changes)` on every script.
    pub fn set_user_properties(&mut self, changes: &Map<String, Json>) {
        let Some(unwrapped) = self.call_logged("setUser", (Json::Object(changes.clone()).to_string(),)) else {
            return;
        };
        let targets: Vec<ScriptId> = self.enabled().collect();
        self.broadcast(&targets, "applyUserProperties", &unwrapped);
    }

    /// Layers scripts changed since the last drain, by key (the name for layers registered
    /// without a key), with their full current state.
    pub fn drain_layer_changes(&mut self) -> BTreeMap<String, LayerState> {
        let json = self.call_logged("drain", ()).unwrap_or_default();
        let layers: Vec<LayerState> = serde_json::from_str(&json).unwrap_or_default();
        layers.into_iter().map(|l| (if l.key.is_empty() { l.name.clone() } else { l.key.clone() }, l)).collect()
    }

    /// A video layer reached its end: callbacks from `getVideoTexture().addEndedCallback` run on the next update.
    pub fn notify_video_ended(&mut self, layer: &str) {
        self.call_logged("videoEnded", (layer,));
    }

    /// Reports a video layer's playback position and clip length (seconds) and whether it is
    /// playing (a clip that ends without looping stops), for `getVideoTexture().getCurrentTime()`,
    /// `.duration` and `.isPlaying()`. Does not mark the layer changed.
    pub fn set_video_progress(&mut self, layer: &str, position: f64, duration: f64, playing: bool) {
        self.call_logged("videoProgress", (layer, position, duration, playing));
    }

    /// Tells scripts where the scene camera is.
    pub fn set_camera(&mut self, camera: &CameraTransforms) {
        let json = serde_json::to_string(camera).expect("camera serializes");
        self.call_logged("setCamera", (json,));
    }

    /// The camera a script set with `setCameraTransforms` since the last call, if any.
    pub fn take_camera_change(&mut self) -> Option<CameraTransforms> {
        self.call_logged("takeCamera", ()).and_then(|s| serde_json::from_str(&s).ok())
    }

    /// Current `localStorage` contents, to persist and pass back via [`HostOptions::storage`].
    pub fn storage(&mut self) -> Json {
        self.call_logged("storage", ()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Json::Null)
    }

    pub fn needs(&mut self) -> Needs {
        self.call_logged("flags", ()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn value(&self, id: ScriptId) -> Option<&Value> {
        self.scripts.get(&id).map(|s| &s.value)
    }

    /// The error that disabled this script, if any.
    pub fn error(&self, id: ScriptId) -> Option<&str> {
        self.scripts.get(&id).and_then(|s| s.error.as_deref())
    }

    pub fn is_enabled(&self, id: ScriptId) -> bool {
        self.scripts.get(&id).is_some_and(|s| s.error.is_none())
    }

    fn enabled(&self) -> impl Iterator<Item = ScriptId> + '_ {
        self.scripts.iter().filter(|(_, s)| s.error.is_none()).map(|(id, _)| *id)
    }

    fn broadcast(&mut self, targets: &[ScriptId], handler: &str, payload: &str) {
        for &id in targets {
            if self.is_enabled(id)
                && let Err(e) = self.call("invoke", (id.0, handler, Some(payload)))
            {
                self.fault(id, &e);
            }
        }
    }

    fn fault(&mut self, id: ScriptId, error: &str) {
        let Some(slot) = self.scripts.get_mut(&id) else { return };
        if slot.error.is_some() {
            return;
        }
        (self.log)(LogLevel::Error, &format!("{}.{} disabled: {error}", slot.layer, slot.property));
        slot.error = Some(error.to_string());
        self.call_logged("disable", (id.0,));
    }

    /// Runs `f` with the time budget armed; JS exceptions become their message + stack.
    fn guarded<T>(&self, f: impl for<'js> FnOnce(&rquickjs::Ctx<'js>) -> rquickjs::Result<T>) -> Result<T, String> {
        self.deadline.set(Some(Instant::now() + self.budget));
        let out = self.ctx.with(|ctx| {
            // The host may be built on a loader thread and run on another: QuickJS measures
            // stack depth from the thread it last saw, so re-anchor it here or every call
            // fails as a stack overflow.
            // SAFETY: the context (and so its runtime) is live and locked for this closure.
            unsafe { rquickjs::qjs::JS_UpdateStackTop(rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr())) };
            f(&ctx).map_err(|e| {
                let caught = CaughtError::from_error(&ctx, e);
                match &caught {
                    CaughtError::Exception(ex) => {
                        let msg = ex.message().unwrap_or_default();
                        match ex.stack().filter(|s| !s.trim().is_empty()) {
                            Some(stack) => format!("{msg}\n{}", stack.trim_end()),
                            None => msg,
                        }
                    }
                    other => other.to_string().trim().to_string(),
                }
            })
        });
        self.deadline.set(None);
        out
    }

    fn call<A>(&self, func: &str, args: A) -> Result<Option<String>, String>
    where
        A: for<'js> IntoArgs<'js>,
    {
        self.guarded(|ctx| {
            let api: Object = ctx.globals().get("__wf")?;
            api.get::<_, Function>(func)?.call(args)
        })
    }

    /// For host-API calls that are not attributable to a script: log failures instead of returning them.
    fn call_logged<A>(&self, func: &str, args: A) -> Option<String>
    where
        A: for<'js> IntoArgs<'js>,
    {
        self.call(func, args).unwrap_or_else(|e| {
            (self.log)(LogLevel::Error, &format!("script host {func}: {e}"));
            None
        })
    }
}

fn parse_value(json: &str) -> Value {
    serde_json::from_str(json).map(|j| Value::from_json(&j)).unwrap_or(Value::Null)
}

/// Rewrites static `import` statements to read our built-in modules (`__wfModule(name)`),
/// keeping line numbers intact so error positions still match the original source.
pub fn rewrite_imports(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut lines = source.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let is_import = trimmed.strip_prefix("import").is_some_and(|rest| {
            rest.starts_with(|c: char| c.is_whitespace() || c == '{' || c == '*' || c == '\'' || c == '"')
        });
        if !is_import {
            out.push_str(line);
            continue;
        }
        let mut stmt = line.to_string();
        while !import_complete(&stmt) {
            match lines.next() {
                Some(next) => stmt.push_str(next),
                None => break,
            }
        }
        out.push_str(&translate_import(&stmt));
        out.extend(std::iter::repeat_n('\n', stmt.matches('\n').count()));
    }
    out
}

fn import_complete(stmt: &str) -> bool {
    let body = stmt.trim_start().trim_start_matches("import").trim_start();
    if body.starts_with(['\'', '"']) {
        return body[1..].contains(['\'', '"']);
    }
    stmt.find(" from").or_else(|| stmt.find("}from")).is_some_and(|i| stmt[i..].matches(['\'', '"']).count() >= 2)
}

fn translate_import(stmt: &str) -> String {
    let body = stmt.trim().trim_start_matches("import").trim().trim_end_matches(';').trim();
    let Some(from) = body.rfind("from") else {
        return String::new(); // side-effect import: nothing to bind
    };
    let module = body[from + 4..].trim().trim_matches(['\'', '"']);
    let source = format!("__wfModule({module:?})");
    let clause = body[..from].trim();
    let (default, rest) = match clause.find(',') {
        Some(i) if !clause.starts_with('{') => (Some(clause[..i].trim()), clause[i + 1..].trim()),
        _ if clause.starts_with(['{', '*']) => (None, clause),
        _ => (Some(clause), ""),
    };
    let mut out = String::new();
    if let Some(d) = default {
        out.push_str(&format!("const {d} = {source}.default; "));
    }
    if let Some(ns) = rest.strip_prefix('*') {
        let name = ns.trim().trim_start_matches("as").trim();
        out.push_str(&format!("const {name} = {source}; "));
    } else if rest.starts_with('{') {
        let names: Vec<String> = rest
            .trim_matches(['{', '}'])
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(|n| match n.split_once(" as ") {
                Some((a, b)) => format!("{}: {}", a.trim(), b.trim()),
                None => n.to_string(),
            })
            .collect();
        out.push_str(&format!("const {{ {} }} = {source}; ", names.join(", ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_are_rewritten_to_builtin_modules() {
        let src = "'use strict';\nimport * as WEMath from 'WEMath';\nimport { Vec3, angleVector2 as av } from \"WEVector\";\nimport {\n  hsv2rgb\n} from 'WEColor';\nexport function update(v) { return v; }\n";
        let out = rewrite_imports(src);
        assert!(out.contains("const WEMath = __wfModule(\"WEMath\");"), "{out}");
        assert!(out.contains("const { Vec3, angleVector2: av } = __wfModule(\"WEVector\");"), "{out}");
        assert!(out.contains("const { hsv2rgb } = __wfModule(\"WEColor\");"), "{out}");
        assert_eq!(out.lines().count(), src.lines().count(), "line numbers must be preserved");
        assert!(out.contains("export function update"));
    }

    #[test]
    fn values_round_trip_through_json() {
        for v in [
            Value::Bool(true),
            Value::Number(2.5),
            Value::Text("hi".into()),
            Value::Vec2([1.0, 2.0]),
            Value::Vec3([1.0, 2.0, 3.0]),
            Value::Vec4([1.0, 2.0, 3.0, 4.0]),
        ] {
            assert_eq!(Value::from_json(&v.to_json()), v);
        }
    }
}
