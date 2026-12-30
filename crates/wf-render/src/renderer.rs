//! `SceneRenderer`: loads a scene, advances it over time and draws it with Direct3D 11.

use crate::assets::{Assets, find_stock_assets};
use crate::builtin;
use crate::draw::{DrawArgs, Frame, LayerValues, Light, Mesh, Output, Pass, TexRef, draw, prop_floats};
use crate::extend::{BoneMatrix, ParticleInstance, ParticleRequest, ParticleSimulator, PoseRequest, Poser};
use crate::gpu::{self, Blend, States, Tex, as_bytes, buffer, made};
use crate::math::Mat4;
use crate::program::{Programs, Source, Vertex};
use crate::text::{TextRenderer, TextStyle, system_family};
use crate::texture::{GpuTexture, SpriteFrameUv, sprite_frame};
use crate::{RenderError, Rgba};
use serde_json::Value as Json;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use wf_scene::{Bind, Effect, EffectPass, EffectStep, Material, MaterialPass, ModelDesc, Node, NodeKind, Prop, RenderTarget, Scene, TextNode, UserValues};
use wf_script::{CursorEvent, CursorKind, FrameInput, HostOptions, LayerState, MediaEvent, ScriptHost, ScriptId};
use wf_shader::{AlphaOutput, ShaderCache};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

/// Detail/performance trade-off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    /// Half-resolution effect buffers, no bloom.
    Low,
    #[default]
    Medium,
    High,
}

#[derive(Clone, Debug)]
pub struct LoadOptions {
    /// Initial output size (render() follows the target's real size afterwards).
    pub width: u32,
    pub height: u32,
    /// Wallpaper settings; `None` reads defaults from the wallpaper's project.json.
    pub user_values: Option<UserValues>,
    pub quality: Quality,
    /// Stock `wallpaper_engine\assets`; `None` finds it through Steam.
    pub assets_dir: Option<PathBuf>,
    /// Skip the stock assets entirely (tests).
    pub no_stock_assets: bool,
    /// Compiled shader cache; `None` uses wf-shader's default folder.
    pub shader_cache_dir: Option<PathBuf>,
    /// Decode videos on the CPU even when the device can decode them.
    pub software_video: bool,
    /// Scripts' `Date` follows scene time, so offline renders match a live run of the same length.
    pub scene_clock: bool,
}

impl Default for LoadOptions {
    fn default() -> Self {
        LoadOptions { width: 1920, height: 1080, user_values: None, quality: Quality::Medium, assets_dir: None, no_stock_assets: false, shader_cache_dir: None, software_video: false, scene_clock: false }
    }
}

/// Inputs for one [`SceneRenderer::update`].
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameInputs<'a> {
    /// Cursor over the output, 0..1 with y down; `None` keeps the last position.
    pub cursor: Option<[f32; 2]>,
    /// Audio spectrum: 64 left bins then 64 right bins, 0..1.
    pub audio: Option<&'a [f32; 128]>,
    pub media: &'a [MediaEvent],
    pub cursor_events: &'a [CursorKind],
}

/// A sound node the app should play (the renderer never plays audio).
#[derive(Clone, Debug, PartialEq)]
pub struct SoundSpec {
    pub name: String,
    /// (scene-relative path, bytes if found).
    pub files: Vec<(String, Option<Vec<u8>>)>,
    pub volume: f32,
    /// `loop`, `random`, `single`, ...
    pub mode: String,
    pub min_time: f32,
    pub max_time: f32,
    pub start_silent: bool,
}

/// What loading found and built.
#[derive(Clone, Debug, Default)]
pub struct LoadReport {
    pub nodes: usize,
    pub image_layers: usize,
    pub text_layers: usize,
    pub particle_systems: usize,
    pub models: usize,
    /// Textures playing video.
    pub videos: usize,
    /// Of those, decoded on the GPU.
    pub videos_hardware: usize,
    /// Puppets and models animated by the built-in player (bones and/or blend shapes).
    pub skinned: usize,
    pub sounds: usize,
    pub lights: usize,
    pub effects_loaded: usize,
    pub effect_passes: usize,
    pub programs_compiled: usize,
    pub scripts_loaded: usize,
    /// Texture slots showing now-playing cover art (`$mediaThumbnail`, `$mediaPreviousThumbnail`).
    pub media_textures: usize,
    /// Layers drawn with our plain textured shader because their own failed.
    pub fallback_materials: usize,
    /// Layers or effects left out, with why.
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PropKind {
    Origin,
    Scale,
    Angles,
    Visible,
    Alpha,
    Color,
    Brightness,
    Text,
    PointSize,
}

impl PropKind {
    fn name(self) -> &'static str {
        match self {
            PropKind::Origin => "origin",
            PropKind::Scale => "scale",
            PropKind::Angles => "angles",
            PropKind::Visible => "visible",
            PropKind::Alpha => "alpha",
            PropKind::Color => "color",
            PropKind::Brightness => "brightness",
            PropKind::Text => "text",
            PropKind::PointSize => "pointsize",
        }
    }
}

enum ScriptTarget {
    Node(usize, PropKind),
    /// drawable, effect, step, constant key
    Constant(usize, usize, usize, String),
}

/// Live per-node values after user settings, keyframes and scripts.
struct NodeState {
    id: i64,
    name: String,
    parent: Option<usize>,
    origin: [f32; 3],
    scale: [f32; 3],
    angles: [f32; 3],
    visible: bool,
    alpha: f32,
    color: [f32; 3],
    brightness: f32,
    text: String,
    point_size: f32,
    parallax: [f32; 2],
    frame_override: Option<usize>,
    effects_visible: BTreeMap<String, bool>,
    scripted: Vec<(PropKind, wf_script::Value)>,
    /// Fields scripts changed through `thisLayer` (others keep following keyframes).
    layer_override: ScriptLayer,
    /// The layer as scripts last saw it, to tell which fields a drain changed.
    script_seen: Option<LayerState>,
}

/// Layer fields a script has taken over.
#[derive(Default)]
struct ScriptLayer {
    origin: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
    angles: Option<[f32; 3]>,
    visible: Option<bool>,
    alpha: Option<f32>,
    color: Option<[f32; 3]>,
    text: Option<String>,
    frame: Option<usize>,
    effects: BTreeMap<String, bool>,
}

impl ScriptLayer {
    /// Records the fields that differ between what scripts saw before and now.
    fn merge(&mut self, before: &LayerState, now: &LayerState) {
        let f = |a: [f64; 3]| a.map(|x| x as f32);
        if now.origin != before.origin {
            self.origin = Some(f(now.origin));
        }
        if now.scale != before.scale {
            self.scale = Some(f(now.scale));
        }
        if now.angles != before.angles {
            self.angles = Some(f(now.angles));
        }
        if now.visible != before.visible {
            self.visible = Some(now.visible);
        }
        if now.alpha != before.alpha {
            self.alpha = Some(now.alpha as f32);
        }
        if now.color != before.color {
            self.color = Some(f(now.color));
        }
        if now.text != before.text {
            self.text = Some(now.text.clone());
        }
        if now.texture_frame != before.texture_frame && now.texture_frame_count > 0 {
            self.frame = Some(now.texture_frame as usize);
        }
        self.effects.extend(now.effects.iter().map(|(k, v)| (k.clone(), *v)));
    }
}

enum StepRun {
    Draw { pass: Box<Pass>, target: Option<String>, binds: Vec<Bind> },
    Copy { source: String, target: String },
}

struct EffectRun {
    name: String,
    visible: Prop,
    steps: Vec<StepRun>,
    targets: Vec<RenderTarget>,
}

/// One particle system of a node's tree (the root, then children depth-first).
struct ParticleRun {
    pass: Pass,
    /// Draws strips (ropes and rope trails) instead of instanced quads.
    strips: bool,
    /// Sprite-sheet grid (columns, rows).
    sheet: [f32; 2],
    /// `g_WfTexFormat`: (two-channel, one-channel) texture flags, two-channel refraction normal map.
    tex_format: [f32; 3],
    instances: Vec<ParticleInstance>,
    buffer: Option<(ID3D11Buffer, usize)>,
    strip_verts: Vec<Vertex>,
    strip_indices: Vec<u16>,
    /// Dynamic strip mesh with its vertex and index capacity.
    strip_mesh: Option<(Mesh, usize, usize)>,
}

struct ParticleState {
    preset: String,
    definition: Json,
    /// The built-in simulation (an app-installed simulator replaces it).
    sim: Option<wf_particles::Simulation>,
    runs: Vec<ParticleRun>,
}

/// Materials of a simulation tree, depth-first.
fn sim_materials(sim: &wf_particles::Simulation, out: &mut Vec<Option<String>>) {
    out.push(sim.material().map(str::to_owned));
    for c in sim.children() {
        sim_materials(&c.sim, out);
    }
}

fn set_sim_frames(sim: &mut wf_particles::Simulation, frames: &[u32], at: &mut usize) {
    if let Some(&f) = frames.get(*at) {
        sim.set_sprite_frames(f);
    }
    *at += 1;
    for c in sim.children_mut() {
        set_sim_frames(&mut c.sim, frames, at);
    }
}

fn xform(m: &Mat4, p: [f32; 3], w: f32) -> [f32; 3] {
    let v = m.transform([p[0], p[1], p[2], w]);
    [v[0], v[1], v[2]]
}

/// Appends a camera-facing strip through `points` (position, width, colour).
fn push_strip(verts: &mut Vec<Vertex>, indices: &mut Vec<u16>, points: &[([f32; 3], f32, [f32; 4])], eye: Option<[f32; 3]>) {
    let n = points.len();
    if n < 2 || verts.len() + 2 * n > u16::MAX as usize {
        return;
    }
    let base = verts.len() as u16;
    for (i, (p, w, c)) in points.iter().enumerate() {
        let (a, b) = (points[i.saturating_sub(1)].0, points[(i + 1).min(n - 1)].0);
        let dir = crate::math::sub(b, a);
        let side = match eye {
            Some(e) => crate::math::normalize(crate::math::cross(dir, crate::math::sub(*p, e))),
            None => crate::math::normalize([-dir[1], dir[0], 0.0]),
        };
        let side = if side == [0.0; 3] { [0.0, 1.0, 0.0] } else { side };
        let u = i as f32 / (n - 1) as f32;
        for (k, sign) in [(0.0, 0.5), (1.0, -0.5)] {
            let off = w * sign;
            verts.push(Vertex {
                position: [p[0] + side[0] * off, p[1] + side[1] * off, p[2] + side[2] * off],
                uv: [u, k],
                tangent: *c,
                ..Default::default()
            });
        }
    }
    for i in 0..(n as u16 - 1) {
        let q = base + 2 * i;
        indices.extend([q, q + 1, q + 2, q + 1, q + 3, q + 2]);
    }
}

/// Converts one simulation's output to scene space for drawing.
fn fill_run(sim: &wf_particles::Simulation, run: &mut ParticleRun, world: &Mat4, scale: f32, eye: Option<[f32; 3]>) {
    use wf_particles::Renderer as R;
    run.instances.clear();
    run.strip_verts.clear();
    run.strip_indices.clear();
    let inst = sim.instances();
    match sim.renderer() {
        R::Rope { .. } => {
            let pts: Vec<_> = inst.iter().map(|p| (xform(world, p.position, 1.0), p.size * scale, p.color)).collect();
            push_strip(&mut run.strip_verts, &mut run.strip_indices, &pts, eye);
        }
        R::RopeTrail { .. } => {
            let stride = sim.trail_stride();
            let trail = sim.trail_points();
            for (k, p) in inst.iter().enumerate() {
                let Some(points) = trail.get(k * stride..(k + 1) * stride) else { break };
                let last = points.len().max(2) as f32 - 1.0;
                let pts: Vec<_> = points
                    .iter()
                    .enumerate()
                    .map(|(j, q)| {
                        let fade = 1.0 - j as f32 / last;
                        (xform(world, *q, 1.0), p.size * scale, [p.color[0], p.color[1], p.color[2], p.color[3] * fade])
                    })
                    .collect();
                push_strip(&mut run.strip_verts, &mut run.strip_indices, &pts, eye);
            }
        }
        r => {
            let trail = match r {
                R::SpriteTrail { length, min_length, max_length } => Some((*length, *min_length, *max_length)),
                _ => None,
            };
            run.instances.extend(inst.iter().map(|p| {
                let size = p.size * scale;
                let stretch = trail.map_or([0.0; 2], |(len, lo, hi)| {
                    // the trail is the sprite size times the local speed x length, clamped
                    let speed = crate::math::dot(p.velocity, p.velocity).sqrt();
                    let v = xform(world, p.velocity, 0.0);
                    let l = (speed * len).clamp(lo.min(hi), hi.max(lo)) * size;
                    if speed > 1e-6 { [v[1].atan2(v[0]), l.max(size)] } else { [0.0; 2] }
                });
                ParticleInstance {
                    position: xform(world, p.position, 1.0),
                    size,
                    rotation: p.rotation[2],
                    frame: p.frame,
                    stretch,
                    color: p.color,
                }
            }));
        }
    }
}

/// A particle layer's tuning as the scene shows it. Its brightness is Wallpaper Engine's "HDR
/// brightness", which only shows in a scene with HDR on; elsewhere it must not whiten the particles.
fn particle_tuning(mut tuning: wf_scene::ParticleTuning, hdr: bool) -> wf_scene::ParticleTuning {
    if !hdr {
        tuning.brightness = 1.0;
    }
    tuning
}

/// How much an object's transform enlarges its particles' sprites: the smallest of its three
/// axis scales, the part of the scale that is uniform. Stretching a particle layer along one or
/// two axes only spreads its emitter out (across the screen, or in depth for parallax); scaling
/// it as a whole resizes the sprites too. Sizing them by the x scale drew the stock presets that
/// scenes stretch over the screen many times too large: a 13x wide sparkle layer got 13x sparkles.
fn sprite_scale(world: &Mat4) -> f32 {
    let len = |a: [f32; 4]| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    len(world.0[0]).min(len(world.0[1])).min(len(world.0[2]))
}

fn fill_runs(sim: &wf_particles::Simulation, runs: &mut [ParticleRun], at: &mut usize, world: &Mat4, scale: f32, eye: Option<[f32; 3]>) {
    if let Some(run) = runs.get_mut(*at) {
        fill_run(sim, run, world, scale, eye);
    }
    *at += 1;
    for c in sim.children() {
        fill_runs(&c.sim, runs, at, world, scale, eye);
    }
}

enum Content {
    /// Image (or puppet) layer; `meshes` replaces the quad for puppets.
    Image { passthrough: bool, fullscreen: bool, meshes: Vec<Mesh>, puppet: Option<Rc<wf_pkg::Model>> },
    Text { node: Box<TextNode>, style: Option<TextStyle> },
    Particles(Box<ParticleState>),
    Model { parts: Vec<(Mesh, Pass)>, model: Rc<wf_pkg::Model> },
}

/// Blend shapes of one mesh, applied on the CPU when their weights change.
struct Morph {
    base: Vec<Vertex>,
    targets: Vec<Vec<[f32; 3]>>,
    last: Vec<f32>,
    scratch: Vec<Vertex>,
}

/// Built-in skeletal and blend-shape animation for a puppet or model.
struct Skin {
    rig: wf_puppet::Rig,
    pose: wf_puppet::Pose,
    layers: Vec<wf_puppet::Layer>,
    /// Has bones and skinned meshes (GPU skinning through `g_Bones`).
    skinned: bool,
    /// Any clip animates bone opacity.
    alpha: bool,
    /// Per mesh of the model: its blend shapes, if any.
    morphs: Vec<Option<Morph>>,
}

impl Skin {
    /// A skin when the model has skinned meshes with bones, or blend shapes driven by clips.
    fn new(model: &wf_pkg::Model, layers: &[wf_scene::PuppetLayer]) -> Option<Skin> {
        let rig = wf_puppet::Rig::new(model);
        let skinned = rig.bone_count() > 0 && model.meshes.iter().any(wf_pkg::mdl::Mesh::is_skinned);
        let morphs: Vec<Option<Morph>> = model
            .meshes
            .iter()
            .map(|m| {
                (rig.morph_channels() > 0 && !m.morph_targets.is_empty()).then(|| Morph {
                    base: mdl_vertices(m),
                    targets: m.morph_targets.clone(),
                    last: Vec::new(),
                    scratch: Vec::new(),
                })
            })
            .collect();
        if !skinned && morphs.iter().all(Option::is_none) {
            return None;
        }
        let pose = wf_puppet::Pose::new(&rig);
        let alpha = skinned && model.clips.iter().any(|c| !c.bone_alpha.is_empty());
        Some(Skin { rig, pose, layers: layers.iter().map(wf_puppet::Layer::from).collect(), skinned, alpha, morphs })
    }

    /// Rewrites the vertex buffers of meshes whose blend-shape weights changed.
    fn apply_morphs(&mut self, ctx: &ID3D11DeviceContext, meshes: &[&Mesh]) -> Result<(), RenderError> {
        let weights = self.pose.morph_weights();
        for (morph, mesh) in self.morphs.iter_mut().zip(meshes) {
            let Some(m) = morph else { continue };
            if m.last == weights {
                continue;
            }
            m.last.clear();
            m.last.extend_from_slice(weights);
            m.scratch.clone_from(&m.base);
            for (target, &w) in m.targets.iter().zip(weights) {
                if w == 0.0 {
                    continue;
                }
                for (v, d) in m.scratch.iter_mut().zip(target) {
                    for k in 0..3 {
                        v.position[k] += d[k] * w;
                    }
                }
            }
            gpu::write_buffer(ctx, &mesh.vb, as_bytes(&m.scratch))?;
        }
        Ok(())
    }

    /// Shader combos a skinned draw needs.
    fn combos(&self) -> Vec<(String, i64)> {
        if !self.skinned {
            return Vec::new();
        }
        let mut c = vec![("SKINNING".to_owned(), 1), ("BONECOUNT".to_owned(), self.rig.bone_count().max(1) as i64)];
        if self.alpha {
            c.push(("SKINNING_ALPHA".to_owned(), 1));
        }
        c
    }

    /// Evaluates the pose: palette as row-major 4×3 bones, plus bone alpha.
    fn evaluate(&mut self, seconds: f32) -> (Vec<BoneMatrix>, Vec<f32>) {
        self.rig.evaluate(&self.layers, seconds, &mut self.pose);
        let bones = self.pose.palette().iter().map(|m| bone_rows(&m.0)).collect();
        (bones, self.pose.bone_alpha().to_vec())
    }
}

/// Column-major 4×4 (translation in 12..15) → the rows of `float4x3` for `pos × M`.
fn bone_rows(m: &[f32; 16]) -> BoneMatrix {
    [m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10], m[12], m[13], m[14]]
}

struct Drawable {
    node: usize,
    skin: Option<Skin>,
    /// The video player behind the base texture, for script playback control.
    video: Option<usize>,
    content: Content,
    base: Option<Pass>,
    effects: Vec<EffectRun>,
    size: [f32; 2],
    quad: Mesh,
    /// The same quad spanning clip space (±1), for drawing the layer into its own buffer.
    fbo_quad: Option<Mesh>,
    color_blend_mode: i64,
    /// Sprite sheet on slot 0 of the base pass.
    sprite: Option<Rc<GpuTexture>>,
}

struct Pool {
    free: Vec<Tex>,
}

impl Pool {
    fn take(&mut self, device: &ID3D11Device, w: u32, h: u32) -> Result<Tex, RenderError> {
        let (w, h) = (w.clamp(1, 8192), h.clamp(1, 8192));
        if let Some(i) = self.free.iter().position(|t| t.width == w && t.height == h) {
            return Ok(self.free.swap_remove(i));
        }
        gpu::render_target(device, w, h, DXGI_FORMAT_R8G8B8A8_UNORM)
    }

    fn give(&mut self, t: Tex) {
        self.free.push(t);
        // keep the pool bounded across resizes
        if self.free.len() > 48 {
            self.free.remove(0);
        }
    }
}

struct Canvas {
    color: Tex,
    copy: Tex,
    depth: ID3D11DepthStencilView,
}

/// A loaded scene. Not `Send`: create and use it on the render thread.
pub struct SceneRenderer {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    states: States,
    programs: Programs,
    assets: Assets,
    scene: Scene,
    user: UserValues,
    quality: Quality,
    software_video: bool,
    scene_clock: bool,
    /// Converts hardware-decoded video frames to RGBA.
    nv12: Option<Pass>,
    nodes: Vec<NodeState>,
    drawables: Vec<Drawable>,
    textures: HashMap<String, Option<Rc<GpuTexture>>>,
    text: Option<TextRenderer>,
    scripts: Option<ScriptHost>,
    script_targets: HashMap<ScriptId, ScriptTarget>,
    sounds: Vec<SoundSpec>,
    report: LoadReport,
    // shared GPU objects
    white: GpuTexture,
    fullscreen: Mesh,
    unit_quad: Mesh,
    defaults_float: ID3D11Buffer,
    defaults_int: ID3D11Buffer,
    compose: Option<Pass>,
    /// Compose passes for layer blend modes (`colorBlendMode`), `None` when unavailable.
    compose_modes: HashMap<i64, Option<Pass>>,
    /// Video textures, advanced with scene time.
    videos: Vec<crate::video::VideoPlayer>,
    /// Now-playing cover art (current, previous), made when a material samples it.
    media_art: Option<[Rc<GpuTexture>; 2]>,
    /// Each effect layer's latest result, by node id.
    composites: HashMap<i64, Tex>,
    /// Node ids whose composite some pass reads (`_rt_imageLayerComposite_<id>_*`): rendered every
    /// frame before the scene, even when the layer itself is hidden (masks often are).
    composite_sources: Vec<i64>,
    /// What a composite reads before its layer has ever been drawn.
    transparent: GpuTexture,
    blit: Option<Pass>,
    bloom: Option<[Pass; 4]>,
    canvas: Option<Canvas>,
    pool: Pool,
    copy_dirty: Cell<bool>,
    size: (u32, u32),
    // time and input
    time: f32,
    last_dt: f32,
    paused: bool,
    cursor: [f32; 2],
    cursor_last: [f32; 2],
    cursor_smooth: [f32; 2],
    audio: [f32; 128],
    /// The app has supplied audio at least once (audio-reactive particles start listening).
    audio_fed: bool,
    particles: Option<Box<dyn ParticleSimulator>>,
    poser: Option<Box<dyn Poser>>,
    bones: Vec<BoneMatrix>,
    frames: u64,
    /// eye, center, up set by scripts (`thisScene.setCameraTransforms`).
    camera_override: Option<[[f32; 3]; 3]>,
}

/// The key a node's layer has in the script host (its id; names may repeat).
fn script_key(id: i64) -> String {
    id.to_string()
}

fn vec3(v: &Json, fill: [f32; 3]) -> [f32; 3] {
    wf_scene::vector(v, fill).unwrap_or(fill)
}

fn script_value(kind: PropKind, v: &Json) -> wf_script::Value {
    use wf_script::Value as V;
    let v3 = |f| {
        let a = vec3(v, f);
        V::Vec3([f64::from(a[0]), f64::from(a[1]), f64::from(a[2])])
    };
    match kind {
        PropKind::Origin | PropKind::Angles => v3([0.0; 3]),
        PropKind::Scale | PropKind::Color => v3([1.0; 3]),
        PropKind::Visible => V::Bool(wf_scene::flag(v).unwrap_or(true)),
        PropKind::Text => V::Text(wf_scene::text(v).unwrap_or_default()),
        _ => V::Number(f64::from(wf_scene::number(v).unwrap_or(1.0))),
    }
}

/// Size of the `$mediaThumbnail` textures; cover art is resampled to it.
const ART_SIZE: u32 = 512;

/// Cover colours for media scripts: primary, secondary, tertiary, text, high contrast.
// shortcut: the average colour and darker shades, not a real palette; extract dominant colours if scenes need them.
fn art_colours(a: &Rgba) -> [[f64; 3]; 5] {
    let mut sum = [0f64; 3];
    for p in a.pixels.as_chunks::<4>().0 {
        for (s, &c) in sum.iter_mut().zip(p) {
            *s += f64::from(c);
        }
    }
    let n = (a.pixels.len() / 4).max(1) as f64 * 255.0;
    let avg = sum.map(|s| s / n);
    let text = if 0.2126 * avg[0] + 0.7152 * avg[1] + 0.0722 * avg[2] < 0.5 { [1.0; 3] } else { [0.0; 3] };
    [avg, avg.map(|c| c * 0.6), avg.map(|c| c * 0.3), text, text]
}

fn local_daytime() -> f32 {
    // SAFETY: GetLocalTime only fills the returned struct.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (f32::from(t.wHour) * 3600.0 + f32::from(t.wMinute) * 60.0 + f32::from(t.wSecond)) / 86400.0
}

impl SceneRenderer {
    /// Loads `source` (a wallpaper folder, its `scene.pkg` or `scene.json`).
    pub fn load(device: &ID3D11Device, source: &Path, options: LoadOptions) -> Result<SceneRenderer, RenderError> {
        let stock = if options.no_stock_assets { None } else { options.assets_dir.clone().or_else(find_stock_assets) };
        let assets = Assets::open(source, stock)?;
        let folder = if source.is_dir() { source.to_path_buf() } else { source.parent().map(Path::to_path_buf).unwrap_or_default() };
        let user = options.user_values.clone().unwrap_or_else(|| {
            wf_library::Manifest::load(&folder).map(|m| UserValues::from_manifest(&m)).unwrap_or_default()
        });
        Self::load_from(device, assets, user, options)
    }

    /// Loads from an in-memory package (tests and tools).
    pub fn load_archive(device: &ID3D11Device, pkg: wf_pkg::Archive, options: LoadOptions) -> Result<SceneRenderer, RenderError> {
        let stock = if options.no_stock_assets { None } else { options.assets_dir.clone().or_else(find_stock_assets) };
        let assets = Assets::from_archive(pkg, stock);
        let user = options.user_values.clone().unwrap_or_default();
        Self::load_from(device, assets, user, options)
    }

    fn load_from(device: &ID3D11Device, assets: Assets, user: UserValues, options: LoadOptions) -> Result<SceneRenderer, RenderError> {
        crate::image::com_init();
        let text = assets.read("scene.json").ok_or_else(|| RenderError::Asset("scene.json not found".into()))?;
        let scene = Scene::parse(&String::from_utf8_lossy(&text)).map_err(|e| RenderError::Asset(format!("scene.json: {e}")))?;
        // SAFETY: returns the device's immediate context.
        let ctx = unsafe { device.GetImmediateContext()? };
        let cache = ShaderCache::new(options.shader_cache_dir.clone().unwrap_or_else(ShaderCache::default_dir));
        let ones = [1.0f32; 4];
        let mut r = SceneRenderer {
            device: device.clone(),
            states: States::new(device)?,
            programs: Programs::new(device, cache),
            white: GpuTexture::from_rgba(device, 1, 1, &[255; 4])?,
            fullscreen: Mesh::quad(device, -1.0, -1.0, 1.0, 1.0, [1.0, 1.0])?,
            unit_quad: Mesh::quad(device, -0.5, -0.5, 0.5, 0.5, [1.0, 1.0])?,
            defaults_float: buffer(device, as_bytes(&ones), D3D11_BIND_VERTEX_BUFFER, false)?,
            defaults_int: buffer(device, &[0u8; 16], D3D11_BIND_VERTEX_BUFFER, false)?,
            ctx,
            assets,
            scene,
            user,
            quality: options.quality,
            software_video: options.software_video,
            scene_clock: options.scene_clock,
            nv12: None,
            nodes: Vec::new(),
            drawables: Vec::new(),
            textures: HashMap::new(),
            text: None,
            scripts: None,
            script_targets: HashMap::new(),
            sounds: Vec::new(),
            report: LoadReport::default(),
            compose: None,
            compose_modes: HashMap::new(),
            composites: HashMap::new(),
            composite_sources: Vec::new(),
            transparent: GpuTexture::from_rgba(device, 1, 1, &[0; 4])?,
            videos: Vec::new(),
            media_art: None,
            blit: None,
            bloom: None,
            canvas: None,
            pool: Pool { free: Vec::new() },
            copy_dirty: Cell::new(true),
            size: (options.width.max(1), options.height.max(1)),
            time: 0.0,
            last_dt: 0.0,
            paused: false,
            cursor: [0.5; 2],
            cursor_last: [0.5; 2],
            cursor_smooth: [0.5; 2],
            audio: [0.0; 128],
            audio_fed: false,
            particles: None,
            poser: None,
            bones: Vec::new(),
            frames: 0,
            camera_override: None,
        };
        r.build()?;
        r.evaluate();
        // particles prewarmed by their preset's start time show from the first frame
        r.step_particles(0.0);
        Ok(r)
    }

    fn include_dirs(&self) -> Vec<PathBuf> {
        self.assets.include_dirs.clone()
    }

    fn builtin(&mut self, key: &str, vs: &str, fs: &str, combos: &[(&str, i64)], blend: Blend) -> Result<Pass, RenderError> {
        let combos: BTreeMap<String, i64> = combos.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
        let alpha = if blend.wants_premultiplied() { AlphaOutput::Premultiplied } else { AlphaOutput::Straight };
        let dirs = self.include_dirs();
        let p = self.programs.get(&Source { key, vertex: vs, fragment: fs }, &combos, alpha, &dirs, false)?;
        Ok(Pass::new(p, blend))
    }

    fn build(&mut self) -> Result<(), RenderError> {
        self.compose = Some(self.builtin("wf/compose", builtin::MVP_VS, builtin::COMPOSE_FS, &[], Blend::Translucent)?);
        self.blit = Some(self.builtin("wf/compose", builtin::MVP_VS, builtin::COMPOSE_FS, &[], Blend::Opaque)?);
        self.report.warnings.extend(self.scene.warnings.iter().cloned());

        // node states
        let ids: HashMap<i64, usize> = self.scene.nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
        let nodes: Vec<Node> = self.scene.nodes.clone();
        self.report.nodes = nodes.len();
        for n in &nodes {
            self.nodes.push(NodeState {
                id: n.id,
                name: n.name.clone(),
                parent: n.parent.and_then(|p| ids.get(&p).copied()).filter(|&p| self.scene.nodes[p].id != n.id),
                origin: [0.0; 3],
                scale: [1.0; 3],
                angles: [0.0; 3],
                visible: true,
                alpha: 1.0,
                color: [1.0; 3],
                brightness: 1.0,
                text: String::new(),
                point_size: 32.0,
                parallax: n.parallax_depth,
                frame_override: None,
                effects_visible: BTreeMap::new(),
                scripted: Vec::new(),
                layer_override: ScriptLayer::default(),
                script_seen: None,
            });
        }
        for (i, n) in nodes.iter().enumerate() {
            let built = match &n.kind {
                NodeKind::Image(img) => self.image_drawable(i, n, img).map(Some),
                NodeKind::Text(t) => self.text_drawable(i, n, t).map(Some),
                NodeKind::Particles(p) => self.particle_drawable(i, p).map(Some),
                NodeKind::Model { path } => self.model_drawable(i, path).map(Some),
                NodeKind::Sound(s) => {
                    self.report.sounds += 1;
                    let files = s.files.iter().map(|f| (f.clone(), self.assets.read(f))).collect();
                    self.sounds.push(SoundSpec {
                        name: n.name.clone(),
                        files,
                        volume: s.volume.f32(&self.user).unwrap_or(1.0),
                        mode: s.playback.clone(),
                        min_time: s.min_time,
                        max_time: s.max_time,
                        start_silent: s.start_silent,
                    });
                    Ok(None)
                }
                NodeKind::Light(_) => {
                    self.report.lights += 1;
                    Ok(None)
                }
                NodeKind::Camera { .. } | NodeKind::Group => Ok(None),
            };
            match built {
                Ok(Some(mut d)) => {
                    if matches!(n.kind, NodeKind::Image(_) | NodeKind::Text(_)) {
                        self.attach_effects(&mut d, n);
                    }
                    self.drawables.push(d);
                }
                Ok(None) => {}
                Err(e) => self.report.skipped.push(format!("{} ({}): {e}", n.name, n.id)),
            }
        }
        self.load_scripts(&nodes);
        self.composite_sources = self.find_composite_sources();
        self.report.programs_compiled = self.programs.compiled;
        Ok(())
    }

    /// Node ids named by `_rt_imageLayerComposite_<id>_*` in any pass's textures or binds.
    fn find_composite_sources(&self) -> Vec<i64> {
        fn targets(p: &Pass) -> impl Iterator<Item = &str> {
            p.textures.iter().flatten().filter_map(|t| match t {
                TexRef::Target(n) => Some(n.as_str()),
                TexRef::Asset(_) => None,
            })
        }
        let mut ids: Vec<i64> = Vec::new();
        for d in &self.drawables {
            let mut names: Vec<&str> = Vec::new();
            if let Some(b) = &d.base {
                names.extend(targets(b));
            }
            for e in &d.effects {
                for step in &e.steps {
                    if let StepRun::Draw { pass, binds, .. } = step {
                        names.extend(targets(pass));
                        names.extend(binds.iter().map(|b| b.name.as_str()));
                    }
                }
            }
            // a layer naming its own composite means itself as drawn so far, not a source
            let own = self.nodes[d.node].id;
            ids.extend(names.iter().filter_map(|n| crate::draw::composite_id(n)).filter(|&id| id != own));
        }
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|id| self.drawables.iter().any(|d| self.nodes[d.node].id == *id));
        ids
    }

    // ---- loading helpers -------------------------------------------------------------------

    fn texture(&mut self, prefixes: &[String], name: &str) -> Option<Rc<GpuTexture>> {
        let key = format!("{prefixes:?}|{name}");
        if let Some(t) = self.textures.get(&key) {
            return t.clone();
        }
        let n = name.replace('\\', "/");
        let mut candidates = vec![format!("materials/{n}.tex"), format!("{n}.tex")];
        // editor sources sit next to (or instead of) compiled textures in stock folders
        for ext in ["png", "jpg"] {
            candidates.push(format!("materials/{n}.{ext}"));
        }
        if n.contains('.') {
            candidates.insert(0, n.clone());
            candidates.insert(1, format!("materials/{n}"));
        }
        let found = candidates.iter().find_map(|c| self.assets.read_in(prefixes, c));
        let t = match found {
            Some((path, bytes)) if let Some(mp4) = video_payload(&bytes) => {
                match crate::video::VideoPlayer::open(&self.device, &self.ctx, &mp4, self.software_video) {
                    Ok(v) => {
                        self.report.videos_hardware += usize::from(v.is_hardware());
                        let (w, h) = v.size();
                        let t = GpuTexture { pages: vec![v.tex.clone()], format_id: 0, texture_size: (w, h), image_size: (w, h), sprites: None, clamp: false, nearest: false, video: Some(self.videos.len()) };
                        self.videos.push(v);
                        self.report.videos += 1;
                        Some(Rc::new(t))
                    }
                    Err(e) => {
                        self.report.warnings.push(format!("texture {path}: {e}; showing a still"));
                        GpuTexture::load(&self.device, &bytes).ok().map(Rc::new)
                    }
                }
            }
            Some((path, bytes)) => match GpuTexture::load(&self.device, &bytes) {
                Ok(t) => Some(Rc::new(t)),
                Err(e) => {
                    self.report.warnings.push(format!("texture {path}: {e}"));
                    None
                }
            },
            None => {
                self.report.warnings.push(format!("texture {name} not found"));
                None
            }
        };
        self.textures.insert(key, t.clone());
        t
    }

    fn tex_ref(&mut self, prefixes: &[String], name: &str) -> Option<TexRef> {
        if name.starts_with("_rt_") || name == "previous" {
            return Some(TexRef::Target(name.to_owned()));
        }
        self.texture(prefixes, name).map(TexRef::Asset)
    }

    /// The cover-art texture an engine texture name stands for; transparent until a track has art.
    fn media_art(&mut self, name: &str) -> Result<Option<Rc<GpuTexture>>, RenderError> {
        let i = match name {
            "$mediaThumbnail" => 0,
            "$mediaPreviousThumbnail" => 1,
            _ => return Ok(None),
        };
        if self.media_art.is_none() {
            let clear = vec![0u8; (ART_SIZE * ART_SIZE * 4) as usize];
            let make = || -> Result<Rc<GpuTexture>, RenderError> {
                let mut t = GpuTexture::from_rgba(&self.device, ART_SIZE, ART_SIZE, &clear)?;
                t.clamp = true;
                Ok(Rc::new(t))
            };
            self.media_art = Some([make()?, make()?]);
        }
        self.report.media_textures += 1;
        Ok(self.media_art.as_ref().map(|a| a[i].clone()))
    }

    /// Puts a thumbnail event's cover art into the media textures (the old one becomes the
    /// previous) and gives scripts colours taken from it. A closed session clears the art.
    fn show_media(&mut self, m: &MediaEvent) -> MediaEvent {
        let mut m = m.clone();
        let image = match &m {
            MediaEvent::Thumbnail { image, .. } => image.clone(),
            MediaEvent::Status { enabled: false } => None,
            _ => return m,
        };
        let art = image.and_then(|b| match crate::image::decode_sized(&b, Some((ART_SIZE, ART_SIZE))) {
            Ok(a) => Some(a),
            Err(e) => {
                self.report.warnings.push(format!("cover art: {e}"));
                None
            }
        });
        if let MediaEvent::Thumbnail { has_thumbnail, primary, secondary, tertiary, text, high_contrast, .. } = &mut m {
            *has_thumbnail = art.is_some();
            if let Some(a) = &art {
                [*primary, *secondary, *tertiary, *text, *high_contrast] = art_colours(a);
            }
        }
        if let Some([now, prev]) = &self.media_art {
            let clear;
            let pixels = match &art {
                Some(a) => &a.pixels,
                None => {
                    clear = vec![0u8; (ART_SIZE * ART_SIZE * 4) as usize];
                    &clear
                }
            };
            // SAFETY: both textures are ART_SIZE² RGBA8 with one mip; `pixels` holds that many bytes.
            unsafe {
                self.ctx.CopyResource(&prev.pages[0].texture, &now.pages[0].texture);
                self.ctx.UpdateSubresource(&now.pages[0].texture, 0, None, pixels.as_ptr().cast(), ART_SIZE * 4, 0);
            }
        }
        m
    }

    fn material(&self, prefixes: &[String], path: &str) -> Result<(String, Material), RenderError> {
        let (full, text) = self.assets.read_text(prefixes, path).ok_or_else(|| RenderError::Asset(format!("material {path} not found")))?;
        let m = Material::parse(&text).map_err(|e| RenderError::Asset(format!("{full}: {e}")))?;
        Ok((full, m))
    }

    /// Builds a pass: shader sources, textures (with instance overrides), combos, constants.
    fn pass(&mut self, prefixes: &[String], mp: &MaterialPass, inst: Option<&EffectPass>, extra: &[(String, i64)], blend_override: Option<Blend>) -> Result<Pass, RenderError> {
        let shader = mp.shader.clone().ok_or_else(|| RenderError::Asset("material pass without shader".into()))?;
        let (_, vs) = self.assets.read_text(prefixes, &format!("shaders/{shader}.vert")).ok_or_else(|| RenderError::Asset(format!("shader {shader}.vert not found")))?;
        let (_, fs) = self.assets.read_text(prefixes, &format!("shaders/{shader}.frag")).ok_or_else(|| RenderError::Asset(format!("shader {shader}.frag not found")))?;
        let mut names: Vec<Option<String>> = mp.textures.clone();
        if let Some(i) = inst {
            for (slot, t) in i.textures.iter().enumerate() {
                if let Some(t) = t {
                    if names.len() <= slot {
                        names.resize(slot + 1, None);
                    }
                    names[slot] = Some(t.clone());
                }
            }
        }
        let mut textures: [Option<TexRef>; crate::draw::MAX_SLOTS] = Default::default();
        for (slot, n) in names.iter().enumerate().take(crate::draw::MAX_SLOTS) {
            if let Some(n) = n {
                textures[slot] = self.tex_ref(prefixes, n);
            }
        }
        // engine textures (`$mediaThumbnail`, ...) replace the material's placeholder
        for list in std::iter::once(&mp.user_textures).chain(inst.map(|i| &i.user_textures)) {
            for (slot, u) in list.iter().enumerate().take(crate::draw::MAX_SLOTS) {
                if let Some(t) = u.as_ref().map(|u| self.media_art(&u.name)).transpose()?.flatten() {
                    textures[slot] = Some(TexRef::Asset(t));
                }
            }
        }
        let mut combos: BTreeMap<String, i64> = mp.combos.clone();
        if let Some(i) = inst {
            combos.extend(i.combos.clone());
        }
        combos.extend(extra.iter().cloned());
        let blend = blend_override.unwrap_or_else(|| Blend::from_material(&mp.blending));
        let alpha = if blend.wants_premultiplied() { AlphaOutput::Premultiplied } else { AlphaOutput::Straight };
        let dirs = self.include_dirs();
        let key = format!("{prefixes:?}{shader}");
        let src = Source { key: &key, vertex: &vs, fragment: &fs };
        let mut program = None;
        for _ in 0..4 {
            for (slot, t) in textures.iter().enumerate() {
                if let Some(TexRef::Asset(t)) = t {
                    if t.format_id != 0 {
                        combos.insert(format!("TEX{slot}FORMAT"), t.format_id);
                    }
                    if slot == 0 && t.sprites.is_some() {
                        combos.insert("SPRITESHEET".into(), 1);
                    }
                }
            }
            let p = self.programs.get(&src, &combos, alpha, &dirs, false)?;
            let mut changed = false;
            for b in &p.textures {
                let slot = b.slot as usize;
                if slot >= crate::draw::MAX_SLOTS {
                    continue;
                }
                if textures[slot].is_none()
                    && let Some(d) = &b.default {
                        textures[slot] = self.tex_ref(prefixes, d);
                        changed |= matches!(&textures[slot], Some(TexRef::Asset(t)) if t.format_id != 0);
                    }
                if let (Some(c), Some(_)) = (&b.combo, &textures[slot])
                    && combos.get(c) != Some(&1) && !c.is_empty() {
                        combos.insert(c.clone(), 1);
                        changed = true;
                    }
            }
            program = Some(p);
            if !changed {
                break;
            }
        }
        let program = program.expect("loop runs at least once");
        let mut pass = Pass::new(program, blend);
        pass.depth_test = mp.depth_test;
        pass.depth_write = mp.depth_write;
        pass.cull = mp.cull.eq_ignore_ascii_case("normal") || mp.cull.eq_ignore_ascii_case("back");
        pass.textures = textures;
        pass.constants = mp.constants.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        if let Some(i) = inst {
            pass.constants.extend(i.constants.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        pass.user_shader_values = mp.user_shader_values.clone();
        Ok(pass)
    }

    /// Our plain textured pass, for layers whose own material cannot be built.
    fn fallback_pass(&mut self, prefixes: &[String], mp: Option<&MaterialPass>) -> Result<Pass, RenderError> {
        let blend = mp.map_or(Blend::Translucent, |m| Blend::from_material(&m.blending));
        let mut p = self.builtin("wf/compose", builtin::MVP_VS, builtin::COMPOSE_FS, &[], blend)?;
        if let Some(name) = mp.and_then(|m| m.textures.first().cloned().flatten()) {
            p.textures[0] = self.tex_ref(prefixes, &name);
        }
        if p.textures[0].is_none() {
            p.textures[0] = Some(TexRef::Asset(Rc::new(GpuTexture::from_rgba(&self.device, 1, 1, &[255; 4])?)));
        }
        Ok(p)
    }

    fn image_drawable(&mut self, i: usize, n: &Node, img: &wf_scene::ImageLayer) -> Result<Drawable, RenderError> {
        self.report.image_layers += 1;
        let (model_path, model_text) = self.assets.read_text(&[], &img.model).ok_or_else(|| RenderError::Asset(format!("model {} not found", img.model)))?;
        let desc = ModelDesc::parse(&model_text).map_err(|e| RenderError::Asset(format!("{model_path}: {e}")))?;
        let passthrough = desc.passthrough || img.passthrough;
        let mat_path = desc.material.clone().ok_or_else(|| RenderError::Asset(format!("{model_path}: no material")))?;
        let (_, mat) = self.material(&[], &mat_path)?;
        let mp = mat.passes.first().cloned().unwrap_or_default();
        let has_effects = !n.effects.is_empty();
        let mut extra = Vec::new();
        if img.blend_mode != 0 && !has_effects {
            extra.push(("BLENDMODE".to_owned(), img.blend_mode));
        }
        let mut meshes = Vec::new();
        let mut puppet = None;
        if let Some(pp) = &desc.puppet {
            match self.assets.read(pp).map(|b| wf_pkg::Model::parse(&b)) {
                Some(Ok(m)) => {
                    for mesh in &m.meshes {
                        meshes.push(mdl_mesh(&self.device, mesh)?);
                    }
                    puppet = Some(Rc::new(m));
                }
                Some(Err(e)) => self.report.warnings.push(format!("{}: puppet {pp}: {e}", n.name)),
                None => self.report.warnings.push(format!("{}: puppet {pp} not found", n.name)),
            }
        }
        let skin = puppet.as_deref().and_then(|m| Skin::new(m, &img.puppet_layers));
        let skinned_extra: Vec<(String, i64)> = extra.iter().cloned().chain(skin.iter().flat_map(Skin::combos)).collect();
        let built = self
            .pass(&[], &mp, img.material_override.as_ref(), &skinned_extra, None)
            .or_else(|_| self.pass(&[], &mp, img.material_override.as_ref(), &extra, None));
        let base = match built {
            Ok(p) => p,
            Err(e) => {
                self.report.fallback_materials += 1;
                self.report.warnings.push(format!("{}: {e}; drawing plain texture", n.name));
                self.fallback_pass(&[], Some(&mp))?
            }
        };
        let tex0 = match &base.textures[0] {
            Some(TexRef::Asset(t)) => Some(t.clone()),
            _ => None,
        };
        let ortho = self.scene.general.ortho_size.unwrap_or([1920, 1080]);
        let sprite = tex0.clone().filter(|t| t.sprites.is_some());
        // a layer authored at 0×0 (script controllers, hidden widgets) shows nothing, unless its
        // model sizes itself from the texture
        let zero_sized = img.size == Some([0.0, 0.0]) && !desc.autosize && desc.size.is_none() && !desc.fullscreen;
        let mut size = img.size.filter(|s| s[0] > 0.0 && s[1] > 0.0).or(desc.size).unwrap_or_else(|| {
            match (&sprite, &tex0) {
                (Some(t), _) => sprite_frame(t.sprites.as_ref().expect("filtered"), t.texture_size, 0.0, None).map_or([1.0; 2], |f| f.size),
                (None, Some(t)) => [t.image_size.0 as f32, t.image_size.1 as f32],
                _ => [ortho[0] as f32, ortho[1] as f32],
            }
        });
        if desc.fullscreen {
            size = [ortho[0] as f32, ortho[1] as f32];
        }
        if zero_sized {
            size = [0.0, 0.0];
        }
        // padded textures: only the image part of the texture maps onto the quad
        let uv_max = match (&sprite, &tex0) {
            (None, Some(t)) if t.texture_size.0 > 0 && t.texture_size.1 > 0 => {
                [(t.image_size.0 as f32 / t.texture_size.0 as f32).clamp(0.0, 1.0), (t.image_size.1 as f32 / t.texture_size.1 as f32).clamp(0.0, 1.0)]
            }
            _ => [1.0, 1.0],
        };
        let uv_max = if uv_max[0] <= 0.0 || uv_max[1] <= 0.0 { [1.0, 1.0] } else { uv_max };
        if skin.is_some() {
            self.report.skinned += 1;
        }
        let video = tex0.as_ref().and_then(|t| t.video);
        Ok(Drawable {
            node: i,
            video,
            skin,
            content: Content::Image { passthrough, fullscreen: desc.fullscreen, meshes, puppet },
            base: Some(base),
            effects: Vec::new(),
            size,
            quad: Mesh::quad(&self.device, -0.5, -0.5, 0.5, 0.5, uv_max)?,
            fbo_quad: Some(Mesh::quad(&self.device, -1.0, -1.0, 1.0, 1.0, uv_max)?),
            color_blend_mode: img.blend_mode,
            sprite,
        })
    }

    fn text_drawable(&mut self, i: usize, _n: &Node, t: &TextNode) -> Result<Drawable, RenderError> {
        self.report.text_layers += 1;
        if self.text.is_none() {
            self.text = Some(TextRenderer::new()?);
        }
        let base = self.builtin("wf/compose", builtin::MVP_VS, builtin::COMPOSE_FS, &[], Blend::from_material(if t.blend_mode == 0 { "translucent" } else { "additive" }))?;
        Ok(Drawable {
            node: i,
            video: None,
            skin: None,
            content: Content::Text { node: Box::new(t.clone()), style: None },
            base: Some(base),
            effects: Vec::new(),
            size: [1.0, 1.0],
            quad: Mesh::quad(&self.device, -0.5, -0.5, 0.5, 0.5, [1.0, 1.0])?,
            fbo_quad: Some(Mesh::quad(&self.device, -1.0, -1.0, 1.0, 1.0, [1.0, 1.0])?),
            color_blend_mode: 0,
            sprite: None,
        })
    }

    fn particle_drawable(&mut self, i: usize, node: &wf_scene::ParticleNode) -> Result<Drawable, RenderError> {
        self.report.particle_systems += 1;
        let preset = node.preset.as_str();
        let (_, text) = self.assets.read_text(&[], preset).ok_or_else(|| RenderError::Asset(format!("particle preset {preset} not found")))?;
        let definition = wf_library::parse_relaxed(&text).map_err(|e| RenderError::Asset(format!("{preset}: {e}")))?;
        let system = wf_scene::ParticleSystem::parse(&text).map_err(|e| RenderError::Asset(format!("{preset}: {e}")))?;
        let quality = if self.quality == Quality::Low { 0.5 } else { 1.0 };
        let seed = (self.nodes[i].id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5EED;
        let assets = &self.assets;
        let mut load = |path: &str| assets.read_text(&[], path).and_then(|(_, t)| wf_scene::ParticleSystem::parse(&t).ok());
        let tuning = particle_tuning(node.tuning(&self.user), self.scene.general.hdr);
        let mut sim = wf_particles::Simulation::new(&system, &tuning, seed, quality, &mut load);
        for u in sim.unknown_modules().iter().take(4) {
            self.report.warnings.push(format!("{preset}: unsupported particle module {u}"));
        }
        let mut materials = Vec::new();
        sim_materials(&sim, &mut materials);
        let mut runs = Vec::new();
        let mut frames = Vec::new();
        let kinds = {
            fn walk(s: &wf_particles::Simulation, out: &mut Vec<bool>) {
                out.push(matches!(s.renderer(), wf_particles::Renderer::Rope { .. } | wf_particles::Renderer::RopeTrail { .. }));
                for c in s.children() {
                    walk(&c.sim, out);
                }
            }
            let mut k = Vec::new();
            walk(&sim, &mut k);
            k
        };
        for (m, strips) in materials.iter().zip(kinds) {
            let (run, f) = self.particle_run(m.as_deref(), strips)?;
            runs.push(run);
            frames.push(f);
        }
        set_sim_frames(&mut sim, &frames, &mut 0);
        let base = runs.first().map(|r| Pass::new(r.pass.program.clone(), r.pass.blend));
        Ok(Drawable {
            node: i,
            video: None,
            skin: None,
            content: Content::Particles(Box::new(ParticleState { preset: preset.to_owned(), definition, sim: Some(sim), runs })),
            base,
            effects: Vec::new(),
            size: [1.0, 1.0],
            quad: Mesh::quad(&self.device, -0.5, -0.5, 0.5, 0.5, [1.0, 1.0])?,
            fbo_quad: Some(Mesh::quad(&self.device, -1.0, -1.0, 1.0, 1.0, [1.0, 1.0])?),
            color_blend_mode: 0,
            sprite: None,
        })
    }

    /// The pass for one particle system's material, plus its sprite frame count.
    fn particle_run(&mut self, material: Option<&str>, strips: bool) -> Result<(ParticleRun, u32), RenderError> {
        let dirs = self.include_dirs();
        let mut blend = Blend::Additive;
        let mut tex = None;
        let mut refract: Option<Option<String>> = None;
        let mut constants = Vec::new();
        if let Some(path) = material
            && let Ok((_, m)) = self.material(&[], path)
            && let Some(mp) = m.passes.first()
        {
            blend = Blend::from_material(&mp.blending);
            if blend == Blend::Opaque {
                blend = Blend::Translucent;
            }
            if let Some(Some(name)) = mp.textures.first() {
                tex = self.texture(&[], name);
            }
            if !strips && mp.combos.get("REFRACT").is_some_and(|v| *v != 0) {
                refract = Some(mp.textures.get(1).cloned().flatten());
                // g_RefractAmount picks its value from these by uniform name or material label
                constants = mp.constants.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            }
        }
        let (key, vs, combos): (&str, &str, BTreeMap<String, i64>) = match (strips, refract.is_some()) {
            (true, _) => ("wf/rope", builtin::ROPE_VS, BTreeMap::new()),
            (false, true) => ("wf/particle", builtin::PARTICLE_VS, [("REFRACT".to_owned(), 1)].into()),
            (false, false) => ("wf/particle", builtin::PARTICLE_VS, BTreeMap::new()),
        };
        let program = self.programs.get(&Source { key, vertex: vs, fragment: builtin::PARTICLE_FS }, &combos, AlphaOutput::Straight, &dirs, !strips)?;
        let mut pass = Pass::new(program, blend);
        let frames = tex.as_ref().and_then(|t| t.sprites.as_ref()).map_or(1, |s| s.frames.len().max(1) as u32);
        let sheet = tex.as_ref().and_then(|t| {
            let s = t.sprites.as_ref()?;
            let f = sprite_frame(s, t.texture_size, 0.0, Some(0))?;
            Some([(t.texture_size.0 as f32 / f.size[0].max(1.0)).round().max(1.0), (t.texture_size.1 as f32 / f.size[1].max(1.0)).round().max(1.0)])
        });
        let fmt = tex.as_ref().map_or(0, |t| t.format_id);
        let mut tex_format = [f32::from(u8::from(fmt == 8)), f32::from(u8::from(fmt == 9)), 0.0];
        pass.textures[0] = tex.map(TexRef::Asset).or_else(|| GpuTexture::from_rgba(&self.device, 1, 1, &[255; 4]).ok().map(|t| TexRef::Asset(Rc::new(t))));
        if let Some(normal) = refract {
            let normal = normal.and_then(|n| self.texture(&[], &n));
            tex_format[2] = f32::from(u8::from(normal.as_ref().is_some_and(|t| t.format_id == 8)));
            // without a normal map nothing bends: a zero mask (red) in the four-channel layout
            pass.textures[1] = normal.or_else(|| GpuTexture::from_rgba(&self.device, 1, 1, &[0, 128, 128, 128]).ok().map(Rc::new)).map(TexRef::Asset);
            pass.textures[2] = Some(TexRef::Target("_rt_FullFrameBuffer".into()));
            pass.constants = constants;
        }
        let run = ParticleRun {
            pass,
            strips,
            sheet: sheet.unwrap_or([1.0, 1.0]),
            tex_format,
            instances: Vec::new(),
            buffer: None,
            strip_verts: Vec::new(),
            strip_indices: Vec::new(),
            strip_mesh: None,
        };
        Ok((run, frames))
    }

    fn model_drawable(&mut self, i: usize, path: &str) -> Result<Drawable, RenderError> {
        self.report.models += 1;
        let mdl_path = if path.ends_with(".mdl") {
            path.to_owned()
        } else {
            let (_, t) = self.assets.read_text(&[], path).ok_or_else(|| RenderError::Asset(format!("model {path} not found")))?;
            ModelDesc::parse(&t).ok().and_then(|d| d.puppet).ok_or_else(|| RenderError::Asset(format!("model {path} names no mesh")))?
        };
        let bytes = self.assets.read(&mdl_path).ok_or_else(|| RenderError::Asset(format!("{mdl_path} not found")))?;
        let model = wf_pkg::Model::parse(&bytes).map_err(|e| RenderError::Asset(format!("{mdl_path}: {e}")))?;
        let mut parts = Vec::new();
        let skin = Skin::new(&model, &[]);
        let combos = skin.as_ref().map(Skin::combos).unwrap_or_default();
        for mesh in &model.meshes {
            let extra: &[(String, i64)] = if mesh.is_skinned() { &combos } else { &[] };
            let pass = match self.material(&[], mesh.material()) {
                Ok((_, m)) => {
                    let mp = m.passes.first().cloned().unwrap_or_default();
                    let mut p = self.pass(&[], &mp, None, extra, None).or_else(|_| self.pass(&[], &mp, None, &[], None)).or_else(|_| {
                        self.report.fallback_materials += 1;
                        self.fallback_pass(&[], Some(&mp))
                    })?;
                    p.depth_test = true;
                    p.depth_write = true;
                    p
                }
                Err(_) => {
                    self.report.fallback_materials += 1;
                    let mut p = self.fallback_pass(&[], None)?;
                    p.depth_test = true;
                    p.depth_write = true;
                    p
                }
            };
            parts.push((mdl_mesh(&self.device, mesh)?, pass));
        }
        Ok(Drawable {
            node: i,
            video: None,
            skin,
            content: Content::Model { parts, model: Rc::new(model) },
            base: None,
            effects: Vec::new(),
            size: [1.0, 1.0],
            quad: Mesh::quad(&self.device, -0.5, -0.5, 0.5, 0.5, [1.0, 1.0])?,
            fbo_quad: Some(Mesh::quad(&self.device, -1.0, -1.0, 1.0, 1.0, [1.0, 1.0])?),
            color_blend_mode: 0,
            sprite: None,
        })
    }

    fn attach_effects(&mut self, d: &mut Drawable, n: &Node) {
        for e in &n.effects {
            match self.effect(e) {
                Ok(run) => {
                    self.report.effects_loaded += 1;
                    self.report.effect_passes += run.steps.iter().filter(|s| matches!(s, StepRun::Draw { .. })).count();
                    d.effects.push(run);
                }
                Err(err) => self.report.skipped.push(format!("{} effect {}: {err}", n.name, e.file)),
            }
        }
    }

    fn effect(&mut self, e: &wf_scene::EffectLayer) -> Result<EffectRun, RenderError> {
        let (path, text) = self.assets.read_text(&[], &e.file).ok_or_else(|| RenderError::Asset(format!("{} not found", e.file)))?;
        let fx = Effect::parse(&text).map_err(|err| RenderError::Asset(format!("{path}: {err}")))?;
        let dir = path.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_owned());
        let prefixes = if dir.is_empty() { Vec::new() } else { vec![dir] };
        let mut steps = Vec::new();
        let mut draw_index = 0;
        for s in &fx.steps {
            match s {
                EffectStep::Draw { material, target, binds, .. } => {
                    let (_, m) = self.material(&prefixes, material)?;
                    let mp = m.passes.first().cloned().unwrap_or_default();
                    let inst = e.passes.get(draw_index);
                    draw_index += 1;
                    let pass = self.pass(&prefixes, &mp, inst, &[], None)?;
                    steps.push(StepRun::Draw { pass: Box::new(pass), target: target.clone(), binds: binds.clone() });
                }
                EffectStep::Command { command, source, target } => {
                    if command.eq_ignore_ascii_case("copy")
                        && let (Some(s), Some(t)) = (source, target) {
                            steps.push(StepRun::Copy { source: s.clone(), target: t.clone() });
                        }
                }
            }
        }
        Ok(EffectRun { name: e.name.clone().unwrap_or_else(|| fx.name.clone()), visible: e.visible.clone(), steps, targets: fx.targets })
    }

    fn load_scripts(&mut self, nodes: &[Node]) {
        let any_node = nodes.iter().any(|n| n.script_count() > 0);
        let any_effect = nodes.iter().any(|n| n.effects.iter().any(|e| e.passes.iter().any(|p| p.constants.values().any(|c| c.script.is_some()))));
        if !any_node && !any_effect {
            return;
        }
        let ortho = self.scene.general.ortho_size.unwrap_or([1920, 1080]);
        let user_properties = self.user.0.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let options = HostOptions {
            screen_resolution: [f64::from(self.size.0), f64::from(self.size.1)],
            canvas_size: [f64::from(ortho[0]), f64::from(ortho[1])],
            user_properties,
            scene_clock: self.scene_clock,
            log: Rc::new(|_, _| {}),
            ..HostOptions::default()
        };
        let mut host = match ScriptHost::new(options) {
            Ok(h) => h,
            Err(e) => {
                self.report.warnings.push(format!("script host: {e}"));
                return;
            }
        };
        for (i, n) in nodes.iter().enumerate() {
            let st = self.layer_state(i, n);
            host.register_layer(&st);
            self.nodes[i].script_seen = Some(st);
        }
        let c = &self.scene.camera;
        let d = |a: [f32; 3]| a.map(f64::from);
        host.set_camera(&wf_script::CameraTransforms { eye: d(c.eye), center: d(c.center), up: d(c.up) });
        for (i, n) in nodes.iter().enumerate() {
            let mut props: Vec<(PropKind, &Prop)> =
                vec![(PropKind::Origin, &n.origin), (PropKind::Scale, &n.scale), (PropKind::Angles, &n.angles), (PropKind::Visible, &n.visible)];
            match &n.kind {
                NodeKind::Image(l) => props.extend([(PropKind::Alpha, &l.alpha), (PropKind::Color, &l.color), (PropKind::Brightness, &l.brightness)]),
                NodeKind::Text(t) => props.extend([(PropKind::Text, &t.text), (PropKind::Color, &t.color), (PropKind::Alpha, &t.alpha), (PropKind::PointSize, &t.point_size)]),
                _ => {}
            }
            for (kind, p) in props {
                let Some(s) = &p.script else { continue };
                let initial = script_value(kind, &p.resolve(&self.user));
                let settings = Json::Object(s.settings.clone());
                match host.add_script(&script_key(n.id), kind.name(), &s.source, initial, Some(&settings)) {
                    Ok(id) => {
                        self.report.scripts_loaded += 1;
                        self.script_targets.insert(id, ScriptTarget::Node(i, kind));
                    }
                    Err(e) => self.report.warnings.push(format!("script {}.{}: {e}", n.name, kind.name())),
                }
            }
        }
        // scripted effect constants
        for (di, d) in self.drawables.iter().enumerate() {
            for (ei, e) in d.effects.iter().enumerate() {
                for (si, s) in e.steps.iter().enumerate() {
                    let StepRun::Draw { pass, .. } = s else { continue };
                    for (k, p) in &pass.constants {
                        let Some(sc) = &p.script else { continue };
                        let v = prop_floats(p, &self.user, 0.0);
                        let initial = match v.as_slice() {
                            [x] => wf_script::Value::Number(f64::from(*x)),
                            [x, y] => wf_script::Value::Vec2([f64::from(*x), f64::from(*y)]),
                            [x, y, z] => wf_script::Value::Vec3([f64::from(*x), f64::from(*y), f64::from(*z)]),
                            [x, y, z, w, ..] => wf_script::Value::Vec4([f64::from(*x), f64::from(*y), f64::from(*z), f64::from(*w)]),
                            [] => wf_script::Value::Null,
                        };
                        let name = &self.nodes[d.node].name;
                        match host.add_script(&script_key(self.nodes[d.node].id), k, &sc.source, initial, Some(&Json::Object(sc.settings.clone()))) {
                            Ok(id) => {
                                self.report.scripts_loaded += 1;
                                self.script_targets.insert(id, ScriptTarget::Constant(di, ei, si, k.clone()));
                            }
                            Err(err) => self.report.warnings.push(format!("script {name}.{k}: {err}")),
                        }
                    }
                }
            }
        }
        self.scripts = Some(host);
    }

    fn layer_state(&self, i: usize, n: &Node) -> LayerState {
        let u = &self.user;
        let v3 = |p: &Prop, f| p.vec3(u).unwrap_or(f).map(f64::from);
        let mut st = LayerState {
            name: n.name.clone(),
            // names repeat in real scenes ("Clock" ×4): scripts track layers by node id
            key: script_key(n.id),
            origin: v3(&n.origin, [0.0; 3]),
            scale: v3(&n.scale, [1.0; 3]),
            angles: v3(&n.angles, [0.0; 3]),
            visible: n.visible.flag(u).unwrap_or(true),
            parallax_depth: n.parallax_depth.map(f64::from),
            parent: self.nodes[i].parent.map(|p| script_key(self.nodes[p].id)),
            ..LayerState::default()
        };
        match &n.kind {
            NodeKind::Image(l) => {
                st.alpha = f64::from(l.alpha.f32(u).unwrap_or(1.0));
                st.color = l.color.color(u).unwrap_or([1.0; 3]).map(f64::from);
                if let Some(s) = l.size {
                    st.size = s.map(f64::from);
                }
                if let Some(d) = self.drawables.iter().find(|d| d.node == i) {
                    st.size = d.size.map(f64::from);
                    if let Some(sh) = d.sprite.as_ref().and_then(|t| t.sprites.as_ref()) {
                        st.texture_frame_count = sh.frames.len() as u32;
                        st.texture_duration = f64::from(sh.total_seconds());
                    }
                }
            }
            NodeKind::Text(t) => {
                st.text = t.text.text(u).unwrap_or_default();
                st.alpha = f64::from(t.alpha.f32(u).unwrap_or(1.0));
                st.color = t.color.color(u).unwrap_or([1.0; 3]).map(f64::from);
                st.horizontal_align = t.h_align.clone();
                st.vertical_align = t.v_align.clone();
            }
            _ => {}
        }
        st
    }

    // ---- per-frame state -------------------------------------------------------------------

    /// Resolves every node property for the current time.
    fn evaluate(&mut self) {
        let t = self.time;
        let u = &self.user;
        for (i, n) in self.scene.nodes.iter().enumerate() {
            let st = &mut self.nodes[i];
            let v3 = |p: &Prop, fill: [f32; 3]| {
                let base = p.vec3(u).unwrap_or(fill);
                p.animation.as_ref().map_or(base, |a| a.sample(t, base))
            };
            let f1 = |p: &Prop, fill: f32| {
                let base = p.f32(u).unwrap_or(fill);
                p.animation.as_ref().map_or(base, |a| a.sample(t, [base])[0])
            };
            st.origin = v3(&n.origin, [0.0; 3]);
            st.scale = v3(&n.scale, [1.0; 3]);
            st.angles = v3(&n.angles, [0.0; 3]);
            st.visible = match &n.visible.animation {
                Some(a) => a.sample(t, [1.0])[0] >= 0.5,
                None => n.visible.flag(u).unwrap_or(true),
            };
            match &n.kind {
                NodeKind::Image(l) => {
                    st.alpha = f1(&l.alpha, 1.0);
                    st.color = v3(&l.color, [1.0; 3]);
                    st.brightness = f1(&l.brightness, 1.0);
                }
                NodeKind::Text(tn) => {
                    st.alpha = f1(&tn.alpha, 1.0);
                    st.color = v3(&tn.color, [1.0; 3]);
                    st.brightness = f1(&tn.brightness, 1.0);
                    st.text = tn.text.text(u).unwrap_or_default();
                    st.point_size = f1(&tn.point_size, 32.0);
                }
                NodeKind::Light(l) => {
                    st.color = v3(&l.color, [1.0; 3]);
                    st.brightness = f1(&l.intensity, 1.0);
                }
                _ => {}
            }
            let o = &st.layer_override;
            st.origin = o.origin.unwrap_or(st.origin);
            st.scale = o.scale.unwrap_or(st.scale);
            st.angles = o.angles.unwrap_or(st.angles);
            st.visible = o.visible.unwrap_or(st.visible);
            st.alpha = o.alpha.unwrap_or(st.alpha);
            st.color = o.color.unwrap_or(st.color);
            if let (Some(t), NodeKind::Text(_)) = (&o.text, &n.kind) {
                st.text = t.clone();
            }
            st.effects_visible = o.effects.clone();
            st.frame_override = o.frame;
            for (kind, v) in &st.scripted {
                use wf_script::Value as V;
                let v3f = |a: &[f64; 3]| a.map(|x| x as f32);
                match (kind, v) {
                    (PropKind::Origin, V::Vec3(a)) => st.origin = v3f(a),
                    (PropKind::Scale, V::Vec3(a)) => st.scale = v3f(a),
                    (PropKind::Angles, V::Vec3(a)) => st.angles = v3f(a),
                    (PropKind::Color, V::Vec3(a)) => st.color = v3f(a),
                    (PropKind::Visible, V::Bool(b)) => st.visible = *b,
                    (PropKind::Alpha, V::Number(x)) => st.alpha = *x as f32,
                    (PropKind::Brightness, V::Number(x)) => st.brightness = *x as f32,
                    (PropKind::PointSize, V::Number(x)) => st.point_size = *x as f32,
                    (PropKind::Text, V::Text(s)) => st.text = s.clone(),
                    (PropKind::Text, V::Number(x)) => st.text = x.to_string(),
                    _ => {}
                }
            }
        }
    }

    fn world(&self, i: usize) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        let mut at = Some(i);
        let mut guard = 0;
        while let Some(k) = at {
            let n = &self.nodes[k];
            m = m * Mat4::srt(n.scale, n.angles, n.origin);
            at = n.parent;
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        m
    }

    fn visible(&self, i: usize) -> bool {
        let mut at = Some(i);
        let mut guard = 0;
        while let Some(k) = at {
            if !self.nodes[k].visible {
                return false;
            }
            at = self.nodes[k].parent;
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        true
    }

    fn ortho_size(&self) -> [f32; 2] {
        let o = self.scene.general.ortho_size.unwrap_or([1920, 1080]);
        [o[0] as f32, o[1] as f32]
    }

    fn perspective(&self) -> bool {
        self.scene.general.ortho_size.is_none()
    }

    /// The scene rectangle the output shows (ortho scenes): left, right, bottom, top.
    fn view_rect(&self, w: u32, h: u32) -> [f32; 4] {
        let [sw, sh] = self.ortho_size();
        let a = w as f32 / h.max(1) as f32;
        let (mut vw, mut vh) = if a > sw / sh { (sw, sw / a) } else { (sh * a, sh) };
        let zoom = self.scene.general.zoom.f32(&self.user).unwrap_or(1.0).max(0.01);
        vw /= zoom;
        vh /= zoom;
        let [ox, oy] = self.shake();
        let (cx, cy) = (sw / 2.0 + ox * vw, sh / 2.0 + oy * vh);
        [cx - vw / 2.0, cx + vw / 2.0, cy - vh / 2.0, cy + vh / 2.0]
    }

    /// Camera shake as a fraction of the view size.
    fn shake(&self) -> [f32; 2] {
        let g = &self.scene.general;
        if !g.shake.flag(&self.user).unwrap_or(false) {
            return [0.0; 2];
        }
        let amp = g.shake_amplitude.f32(&self.user).unwrap_or(0.5) * 0.01;
        let speed = g.shake_speed.f32(&self.user).unwrap_or(1.0);
        let rough = g.shake_roughness.f32(&self.user).unwrap_or(1.0);
        let t = self.time * speed;
        let n = |p: f32| (t * 1.3 + p).sin() * 0.6 + (t * 2.9 * (1.0 + rough) + p * 2.0).sin() * 0.4;
        [n(0.0) * amp, n(11.0) * amp]
    }

    fn parallax_offset(&self, depth: [f32; 2], rect: [f32; 4]) -> [f32; 3] {
        let g = &self.scene.general;
        if !g.parallax.flag(&self.user).unwrap_or(false) {
            return [0.0; 3];
        }
        let amount = g.parallax_amount.f32(&self.user).unwrap_or(0.5);
        let [cx, cy] = self.cursor_smooth;
        // layers lean toward the pointer by a tenth of the view, scaled by amount and mouse influence
        let k = 0.1 * amount * g.parallax_mouse_influence;
        [(cx - 0.5) * depth[0] * (rect[1] - rect[0]) * k, (0.5 - cy) * depth[1] * (rect[3] - rect[2]) * k, 0.0]
    }

    fn camera(&self, w: u32, h: u32) -> (Mat4, Mat4, [f32; 3]) {
        let g = &self.scene.general;
        if self.perspective() {
            let c = &self.scene.camera;
            // A camera object replaces the scene-level camera block: eye at its origin, looking down its -z.
            let node_cam = self.scene.nodes.iter().enumerate().find_map(|(i, n)| match &n.kind {
                NodeKind::Camera { fov } => Some((i, fov)),
                _ => None,
            });
            let (default_cam, node_fov) = match node_cam {
                Some((i, fov)) => {
                    let m = self.world(i);
                    let at = |p: [f32; 4]| -> [f32; 3] { let v = m.transform(p); [v[0], v[1], v[2]] };
                    ([at([0.0, 0.0, 0.0, 1.0]), at([0.0, 0.0, -1.0, 1.0]), at([0.0, 1.0, 0.0, 0.0])], fov.f32(&self.user))
                }
                None => ([c.eye, c.center, c.up], None),
            };
            let [e, center, up] = self.camera_override.unwrap_or(default_cam);
            let [sx, sy] = self.shake();
            let eye = [e[0] + sx * 100.0, e[1] + sy * 100.0, e[2]];
            let fov = g.perspective_fov_override.or(node_fov).unwrap_or_else(|| g.fov.f32(&self.user).unwrap_or(50.0));
            let view = Mat4::look_at(eye, center, up);
            let proj = Mat4::perspective(fov, w as f32 / h.max(1) as f32, g.near_z.max(1e-4), g.far_z.max(g.near_z + 1.0));
            (view, proj, eye)
        } else {
            let [l, r, b, t] = self.view_rect(w, h);
            let [sw, sh] = self.ortho_size();
            (Mat4::IDENTITY, Mat4::ortho(l, r, b, t, -10000.0, 10000.0), [sw / 2.0, sh / 2.0, 1000.0])
        }
    }

    // ---- public API ------------------------------------------------------------------------

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn report(&self) -> &LoadReport {
        &self.report
    }

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    /// Sound nodes for the app to play.
    pub fn sounds(&self) -> &[SoundSpec] {
        &self.sounds
    }

    pub fn time(&self) -> f32 {
        self.time
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Freezes time (rendering still works and shows the frozen frame).
    pub fn pause(&mut self, paused: bool) {
        self.paused = paused;
    }

    /// Changes the offscreen size (render() also follows its target's size).
    pub fn resize(&mut self, width: u32, height: u32) {
        let s = (width.max(1), height.max(1));
        if s != self.size {
            self.size = s;
            self.canvas = None;
        }
    }

    pub fn user_values(&self) -> &UserValues {
        &self.user
    }

    /// Applies new wallpaper settings (bindings, visibility toggles, scripts' `applyUserProperties`).
    pub fn set_user_values(&mut self, values: UserValues) {
        let changes: serde_json::Map<String, Json> = values.0.iter().filter(|(k, v)| self.user.get(k) != Some(v)).map(|(k, v)| (k.clone(), v.clone())).collect();
        self.user = values;
        if let Some(h) = &mut self.scripts
            && !changes.is_empty() {
                h.set_user_properties(&changes);
            }
        for s in &mut self.sounds {
            if let Some(n) = self.scene.nodes.iter().find(|n| n.name == s.name)
                && let NodeKind::Sound(sn) = &n.kind {
                    s.volume = sn.volume.f32(&self.user).unwrap_or(s.volume);
                }
        }
        self.evaluate();
    }

    pub fn set_particle_simulator(&mut self, sim: Box<dyn ParticleSimulator>) {
        self.particles = Some(sim);
    }

    pub fn set_poser(&mut self, poser: Box<dyn Poser>) {
        self.poser = Some(poser);
    }

    /// Jumps to an absolute time (seconds since load) without running scripts.
    pub fn seek(&mut self, seconds: f32) {
        self.time = seconds.max(0.0);
        self.evaluate();
    }

    /// Advances time by `dt` seconds, runs scripts and keyframes, feeds inputs.
    pub fn update(&mut self, dt: f32, inputs: &FrameInputs) {
        let dt = if self.paused { 0.0 } else { dt.max(0.0) };
        self.time += dt;
        self.last_dt = dt;
        self.cursor_last = self.cursor;
        if let Some(c) = inputs.cursor {
            self.cursor = c.map(|v| v.clamp(0.0, 1.0));
        }
        let delay = self.scene.general.parallax_delay.max(1e-3);
        let k = (dt / delay).min(1.0);
        for i in 0..2 {
            self.cursor_smooth[i] += (self.cursor[i] - self.cursor_smooth[i]) * if dt == 0.0 { 0.0 } else { k };
        }
        if let Some(a) = inputs.audio {
            self.audio = *a;
            self.audio_fed = true;
        }
        let media: Vec<MediaEvent> = inputs.media.iter().map(|m| self.show_media(m)).collect();
        self.run_scripts(dt, &FrameInputs { media: &media, ..*inputs });
        self.evaluate();
        self.step_particles(dt);
        for (i, v) in self.videos.iter_mut().enumerate() {
            match v.advance(&self.ctx, dt) {
                Ok(true) => {
                    // run scripts' `addEndedCallback` handlers for layers showing this video
                    if let Some(h) = &mut self.scripts {
                        for d in self.drawables.iter().filter(|d| d.video == Some(i)) {
                            h.notify_video_ended(&script_key(self.nodes[d.node].id));
                        }
                    }
                }
                Ok(false) => {}
                Err(e) => self.report.warnings.push(e.to_string()),
            }
        }
        // scripts read the real position and length (`getCurrentTime()`, `duration`)
        if let Some(h) = &mut self.scripts {
            for d in &self.drawables {
                if let Some(v) = d.video.and_then(|i| self.videos.get(i)) {
                    h.set_video_progress(&script_key(self.nodes[d.node].id), v.position(), v.duration(), v.playing);
                }
            }
        }
    }

    fn cursor_world(&self) -> [f64; 3] {
        let [l, r, b, t] = self.view_rect(self.size.0, self.size.1);
        [f64::from(l + self.cursor[0] * (r - l)), f64::from(t - self.cursor[1] * (t - b)), 0.0]
    }

    fn run_scripts(&mut self, dt: f32, inputs: &FrameInputs) {
        let world = self.cursor_world();
        let screen = [f64::from(self.cursor[0] * self.size.0 as f32), f64::from(self.cursor[1] * self.size.1 as f32)];
        let Some(host) = &mut self.scripts else { return };
        for m in inputs.media {
            host.dispatch_media(m);
        }
        for &kind in inputs.cursor_events {
            host.dispatch_cursor(&CursorEvent { kind, world, screen, layer: None });
        }
        if dt == 0.0 && self.frames > 0 {
            return;
        }
        let frame = FrameInput {
            frametime: f64::from(dt),
            runtime: f64::from(self.time),
            audio_left: &self.audio[..64],
            audio_right: &self.audio[64..],
            cursor_world: world,
            cursor_screen: screen,
        };
        let values = host.update(&frame);
        let changes = host.drain_layer_changes();
        if let Some(c) = host.take_camera_change() {
            let f = |a: [f64; 3]| a.map(|x| x as f32);
            self.camera_override = Some([f(c.eye), f(c.center), f(c.up)]);
        }
        for (id, v) in values {
            match self.script_targets.get(&id) {
                Some(ScriptTarget::Node(n, kind)) => {
                    let s = &mut self.nodes[*n].scripted;
                    s.retain(|(k, _)| k != kind);
                    s.push((*kind, v));
                }
                Some(ScriptTarget::Constant(d, e, st, key)) => {
                    if let Some(StepRun::Draw { pass, .. }) = self.drawables.get_mut(*d).and_then(|d| d.effects.get_mut(*e)).and_then(|e| e.steps.get_mut(*st)) {
                        let f: Vec<f32> = match v {
                            wf_script::Value::Number(x) => vec![x as f32],
                            wf_script::Value::Bool(b) => vec![f32::from(u8::from(b))],
                            wf_script::Value::Vec2(a) => a.iter().map(|x| *x as f32).collect(),
                            wf_script::Value::Vec3(a) => a.iter().map(|x| *x as f32).collect(),
                            wf_script::Value::Vec4(a) => a.iter().map(|x| *x as f32).collect(),
                            _ => continue,
                        };
                        pass.scripted.insert(key.clone(), f);
                    }
                }
                None => {}
            }
        }
        for (key, st) in changes {
            for (ni, n) in self.nodes.iter_mut().enumerate().filter(|(_, n)| script_key(n.id) == key) {
                let before = n.script_seen.take().unwrap_or_default();
                n.layer_override.merge(&before, &st);
                // video control: getVideoTexture().play / pause / stop / setCurrentTime
                for v in self.drawables.iter().filter(|d| d.node == ni).filter_map(|d| d.video) {
                    let Some(player) = self.videos.get_mut(v) else { continue };
                    player.rate = st.video_rate.max(0.0);
                    player.looping = st.video_loop;
                    if st.playing != player.playing
                        && let Err(e) = player.set_playing(&self.ctx, st.playing)
                    {
                        self.report.warnings.push(e.to_string());
                    }
                    if let Some(t) = st.video_time.filter(|_| st.video_time != before.video_time)
                        && let Err(e) = player.seek(&self.ctx, t)
                    {
                        self.report.warnings.push(e.to_string());
                    }
                }
                n.script_seen = Some(st.clone());
            }
        }
    }

    fn ensure_canvas(&mut self) -> Result<(), RenderError> {
        if self.canvas.is_none() {
            let (w, h) = self.size;
            self.canvas = Some(Canvas {
                color: gpu::render_target(&self.device, w, h, DXGI_FORMAT_R8G8B8A8_UNORM)?,
                copy: gpu::render_target(&self.device, w, h, DXGI_FORMAT_R8G8B8A8_UNORM)?,
                depth: gpu::depth_buffer(&self.device, w, h)?,
            });
            self.pool.free.clear();
            self.composites.clear();
        }
        Ok(())
    }

    /// Draws the current frame into `target` (any size; the canvas follows it).
    pub fn render(&mut self, target: &ID3D11RenderTargetView) -> Result<(), RenderError> {
        // SAFETY: the view's resource is a live texture; GetDesc fills a plain struct.
        let (w, h) = unsafe {
            let res = target.GetResource()?;
            let tex: ID3D11Texture2D = res.cast()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut d);
            (d.Width, d.Height)
        };
        self.resize(w, h);
        self.render_canvas()?;
        let mut blit = self.blit.take().expect("built at load");
        let canvas = self.canvas.as_ref().expect("render_canvas made it");
        let r = {
            let frame = self.frame_context(canvas);
            let out = Output { rtv: target, dsv: None, size: (w, h), is_canvas: false };
            draw(&mut blit, &frame, &out, &self.fullscreen, &DrawArgs { mvp: Some(Mat4::IDENTITY), previous: Some(&canvas.color), ..Default::default() })
        };
        self.blit = Some(blit);
        r
    }

    /// Draws into a texture created with the render-target bind flag.
    pub fn render_to_texture(&mut self, texture: &ID3D11Texture2D) -> Result<(), RenderError> {
        let mut rtv = None;
        // SAFETY: the caller's texture has the render-target bind flag.
        unsafe { self.device.CreateRenderTargetView(texture, None, Some(&mut rtv))? };
        self.render(&made(rtv)?)
    }

    /// Renders offscreen at the current size and reads the frame back.
    pub fn capture(&mut self) -> Result<Rgba, RenderError> {
        self.render_canvas()?;
        let canvas = self.canvas.as_ref().expect("render_canvas made it");
        let (w, h, pixels) = gpu::read_rgba(&self.device, &self.ctx, &canvas.color.texture)?;
        Ok(Rgba { width: w, height: h, pixels })
    }

    fn frame_context<'a>(&'a self, canvas: &'a Canvas) -> Frame<'a> {
        let (view, proj, eye) = self.camera(self.size.0, self.size.1);
        Frame {
            ctx: &self.ctx,
            states: &self.states,
            time: self.time,
            dt: self.last_dt,
            daytime: local_daytime(),
            pointer: self.cursor,
            pointer_last: self.cursor_last,
            audio: &self.audio,
            view,
            proj,
            eye,
            lights: &[],
            ambient: self.scene.general.ambient_color.color(&self.user).unwrap_or([0.2; 3]),
            skylight: self.scene.general.skylight_color.color(&self.user).unwrap_or([0.3; 3]),
            canvas: &canvas.color,
            composites: &self.composites,
            transparent: &self.transparent,
            frame_copy: &canvas.copy,
            copy_dirty: &self.copy_dirty,
            white: &self.white,
            defaults_float: &self.defaults_float,
            defaults_int: &self.defaults_int,
            user: &self.user,
        }
    }

    fn lights(&self) -> Vec<Light> {
        self.scene
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| match &n.kind {
                NodeKind::Light(l) if self.visible(i) => {
                    let w = self.world(i);
                    let st = &self.nodes[i];
                    Some(Light { position: [w.0[3][0], w.0[3][1], w.0[3][2]], color: st.color.map(|c| c * st.brightness), radius: l.radius })
                }
                _ => None,
            })
            .take(4)
            .collect()
    }

    fn prepare_text(&mut self) -> Result<(), RenderError> {
        for di in 0..self.drawables.len() {
            let node = self.drawables[di].node;
            let Content::Text { node: tn, style } = &self.drawables[di].content else { continue };
            let st = &self.nodes[node];
            let mut font = tn.font.clone().unwrap_or_default();
            if let Some(fam) = system_family(&font) {
                font = fam;
            } else if font.is_empty() {
                font = "Segoe UI".into();
            } else {
                let key = font.clone();
                let tr = self.text.as_mut().expect("created with the drawable");
                let loaded = match self.assets.read(&key) {
                    Some(bytes) => tr.add_font(&key, &bytes).is_ok(),
                    None => false,
                };
                if !loaded {
                    font = "Segoe UI".into();
                }
            }
            // rasterise at the pixel density the layer lands on screen with, so small or
            // scaled-down text stays crisp; quarter-octave steps keep scale animations cheap
            let world = self.world(node);
            let m = world.0;
            let px_per_unit = if self.perspective() {
                // perspective: pixels per world unit at the layer's depth
                let (view, proj, _) = self.camera(self.size.0, self.size.1);
                let clip = (world * view * proj).transform([0.0, 0.0, 0.0, 1.0]);
                proj.0[1][1] * self.size.1 as f32 / 2.0 / clip[3].max(1e-3)
            } else {
                let [ow, oh] = self.ortho_size();
                (self.size.0 as f32 / ow).max(self.size.1 as f32 / oh)
            };
            let density = (m[0][0].hypot(m[0][1]).hypot(m[0][2]) * px_per_unit).max(1e-3);
            let k = 2f32.powf((density.log2() * 4.0).round() / 4.0).clamp(0.125, 4.0);
            let want = TextStyle {
                text: st.text.clone(),
                font,
                // points at 300 dpi: matches the text extents Wallpaper Engine saves as `size`
                size: st.point_size.max(1.0) * 300.0 / 72.0 * k,
                h_align: tn.h_align.clone(),
                v_align: tn.v_align.clone(),
                padding: tn.padding.map(|p| p * k),
                box_size: tn.size.filter(|s| s[0] > 0.0 && s[1] > 0.0).map(|s| s.map(|v| v * k)),
                max_width: tn.max_width.as_ref().and_then(|p| p.f32(&self.user)).map(|w| w * k),
                max_rows: tn.max_rows,
                ellipsis: tn.ellipsis,
                color: st.color.map(|c| (c * st.brightness).clamp(0.0, 1.0)),
                background: tn.background_opaque.then(|| tn.background_color.color(&self.user).unwrap_or([0.0; 3]).map(|c| c * tn.background_brightness)),
            };
            if style.as_ref() == Some(&want) {
                continue;
            }
            let img = self.text.as_ref().expect("created with the drawable").render(&want)?;
            let tex = GpuTexture::from_rgba(&self.device, img.width, img.height, &img.pixels)?;
            // the aligned edge of the text area (inside the padding) sits on the layer origin:
            // left-aligned text starts there, right-aligned ends there, top-aligned hangs below it
            let [w, h] = [img.width as f32, img.height as f32];
            let [ox, oy] = text_anchor_offset(&want.h_align, &want.v_align, [w, h], want.padding);
            let quad = Mesh::quad(&self.device, ox - 0.5, oy - 0.5, ox + 0.5, oy + 0.5, [1.0, 1.0])?;
            let d = &mut self.drawables[di];
            d.size = [w / k, h / k];
            d.quad = quad;
            if let Some(b) = &mut d.base {
                b.textures[0] = Some(TexRef::Asset(Rc::new(tex)));
            }
            if let Content::Text { style, .. } = &mut d.content {
                *style = Some(want);
            }
        }
        Ok(())
    }

    /// Advances particle systems (built-in, or an app's simulator) by `dt`.
    fn step_particles(&mut self, dt: f32) {
        let mut drawables = std::mem::take(&mut self.drawables);
        let eye = self.perspective().then(|| self.camera(self.size.0, self.size.1).2);
        let cursor = self.cursor_world().map(|v| v as f32);
        for d in &mut drawables {
            let Content::Particles(p) = &mut d.content else { continue };
            let world = self.world(d.node);
            let scale = sprite_scale(&world);
            if let Some(ext) = self.particles.as_mut() {
                let n = &self.nodes[d.node];
                let Some(run) = p.runs.first_mut() else { continue };
                run.instances.clear();
                let req = ParticleRequest {
                    node_id: n.id,
                    node_name: &n.name,
                    preset: &p.preset,
                    definition: &p.definition,
                    transform: world.flat(),
                    time: self.time,
                    dt,
                    user: &self.user,
                    audio: &self.audio,
                };
                ext.simulate(&req, &mut run.instances);
                continue;
            }
            let Some(sim) = p.sim.as_mut() else { continue };
            let m = world.0;
            let (world, scale) = if sim.place_in_scene(std::array::from_fn(|r| [m[0][r], m[1][r], m[2][r]])) {
                // scene-space particles: the object only places the emitter
                (Mat4::translate([m[3][0], m[3][1], m[3][2]]), 1.0)
            } else {
                (world, scale)
            };
            sim.set_cursor(Some(xform(&world.inverse(), cursor, 1.0)));
            if self.audio_fed {
                sim.set_audio(&self.audio[..64], &self.audio[64..]);
            }
            // the simulation caps one step at a quarter second: split long frames
            let mut left = dt;
            while left > 0.0 {
                let step = left.min(0.25);
                sim.step(step);
                left -= step;
            }
            fill_runs(sim, &mut p.runs, &mut 0, &world, scale, eye);
        }
        self.drawables = drawables;
    }

    /// Uploads particle instances and strips for this frame.
    fn prepare_particles(&mut self) -> Result<(), RenderError> {
        for d in &mut self.drawables {
            let Content::Particles(p) = &mut d.content else { continue };
            for run in &mut p.runs {
                let need = run.instances.len();
                if need > 0 {
                    if run.buffer.as_ref().is_none_or(|(_, cap)| *cap < need) {
                        let cap = need.next_power_of_two().max(64);
                        let zeros = vec![ParticleInstance::default(); cap];
                        run.buffer = Some((buffer(&self.device, as_bytes(&zeros), D3D11_BIND_VERTEX_BUFFER, true)?, cap));
                    }
                    gpu::write_buffer(&self.ctx, &run.buffer.as_ref().expect("made above").0, as_bytes(&run.instances))?;
                }
                let (nv, ni) = (run.strip_verts.len(), run.strip_indices.len());
                if ni > 0 {
                    if run.strip_mesh.as_ref().is_none_or(|(_, vc, ic)| *vc < nv || *ic < ni) {
                        let (vc, ic) = (nv.next_power_of_two().max(64), ni.next_power_of_two().max(96));
                        run.strip_mesh = Some((Mesh::dynamic(&self.device, vc, ic)?, vc, ic));
                    }
                    let (mesh, _, _) = run.strip_mesh.as_mut().expect("made above");
                    gpu::write_buffer(&self.ctx, &mesh.vb, as_bytes(&run.strip_verts))?;
                    gpu::write_buffer(&self.ctx, &mesh.ib, as_bytes(&run.strip_indices))?;
                    mesh.count = ni as u32;
                }
            }
        }
        Ok(())
    }

    /// Renders the scene into the internal canvas.
    fn render_canvas(&mut self) -> Result<(), RenderError> {
        self.ensure_canvas()?;
        self.prepare_text()?;
        self.prepare_particles()?;
        if self.bloom.is_none() && self.wants_bloom() {
            self.bloom = Some([
                self.builtin("wf/bloom-extract", builtin::MVP_VS, builtin::BLOOM_EXTRACT_FS, &[], Blend::Opaque)?,
                self.builtin("wf/blur", builtin::MVP_VS, builtin::BLUR_FS, &[], Blend::Opaque)?,
                self.builtin("wf/blur", builtin::MVP_VS, builtin::BLUR_FS, &[], Blend::Opaque)?,
                self.builtin("wf/bloom-add", builtin::MVP_VS, builtin::BLOOM_ADD_FS, &[], Blend::Additive)?,
            ]);
        }
        let (w, h) = self.size;
        let lights = self.lights();
        let canvas = self.canvas.take().expect("ensured");
        if let Err(e) = self.convert_videos(&canvas) {
            self.report.warnings.push(e.to_string());
        }
        let clear = if self.scene.general.clear_enabled { self.scene.general.clear_color.color(&self.user).unwrap_or([0.0; 3]) } else { [0.0; 3] };
        // SAFETY: live views owned by the canvas.
        unsafe {
            self.ctx.ClearRenderTargetView(canvas.color.rtv.as_ref().expect("render target"), &[clear[0], clear[1], clear[2], 1.0]);
            self.ctx.ClearDepthStencilView(&canvas.depth, D3D11_CLEAR_DEPTH.0, 1.0, 0);
        }
        self.copy_dirty.set(true);
        let rect = if self.perspective() { [0.0; 4] } else { self.view_rect(w, h) };
        let mut drawables = std::mem::take(&mut self.drawables);
        let mut result = Ok(());
        // layers other passes read as `_rt_imageLayerComposite_<id>` render first, hidden or not
        for d in &mut drawables {
            if !self.composite_sources.contains(&self.nodes[d.node].id) {
                continue;
            }
            if let Err(e) = self.draw_drawable(d, &canvas, &lights, rect, false) {
                result = Err(e);
                break;
            }
        }
        for d in &mut drawables {
            if result.is_err() {
                break;
            }
            if !self.visible(d.node) {
                continue;
            }
            let r = self.draw_drawable(d, &canvas, &lights, rect, true);
            if let Err(e) = r {
                result = Err(e);
                break;
            }
        }
        self.drawables = drawables;
        if result.is_ok() && self.wants_bloom() {
            result = self.draw_bloom(&canvas, &lights);
        }
        self.canvas = Some(canvas);
        self.frames += 1;
        result
    }

    /// Turns newly decoded hardware video frames (NV12) into the RGBA textures layers sample.
    fn convert_videos(&mut self, canvas: &Canvas) -> Result<(), RenderError> {
        if !self.videos.iter().any(|v| v.planes().is_some()) {
            return Ok(());
        }
        if self.nv12.is_none() {
            self.nv12 = Some(self.builtin("wf/nv12", builtin::MVP_VS, builtin::NV12_FS, &[], Blend::Opaque)?);
        }
        let mut pass = self.nv12.take().expect("built above");
        let mut done = Vec::new();
        let r = (|| {
            let f = self.frame_context(canvas);
            for (i, v) in self.videos.iter().enumerate() {
                let Some(planes) = v.planes() else { continue };
                pass.textures[0] = Some(TexRef::Asset(planes[0].clone()));
                pass.textures[1] = Some(TexRef::Asset(planes[1].clone()));
                // the NV12 texture may be a pixel larger (even size) than the picture
                let (pw, ph) = (planes[0].texture_size.0 as f32, planes[0].texture_size.1 as f32);
                let (vw, vh) = v.size();
                let extra = [("g_WfUvScale", vec![vw as f32 / pw, vh as f32 / ph]), ("g_WfYuv", v.yuv().to_vec())];
                draw(&mut pass, &f, &Output::of(&v.tex), &self.fullscreen, &DrawArgs { mvp: Some(Mat4::IDENTITY), extra: &extra, ..Default::default() })?;
                done.push(i);
            }
            Ok(())
        })();
        self.nv12 = Some(pass);
        for i in done {
            self.videos[i].converted();
        }
        r
    }

    fn wants_bloom(&self) -> bool {
        self.quality != Quality::Low && self.scene.general.bloom.flag(&self.user).unwrap_or(false)
    }

    fn draw_bloom(&mut self, canvas: &Canvas, lights: &[Light]) -> Result<(), RenderError> {
        let Some(mut passes) = self.bloom.take() else { return Ok(()) };
        let (w, h) = self.size;
        let (qw, qh) = ((w / 4).max(1), (h / 4).max(1));
        let a = self.pool.take(&self.device, qw, qh)?;
        let b = self.pool.take(&self.device, qw, qh)?;
        let g = &self.scene.general;
        let threshold = g.bloom_threshold.f32(&self.user).unwrap_or(0.65);
        let strength = g.bloom_strength.f32(&self.user).unwrap_or(2.0);
        let tint = g.bloom_tint.color(&self.user).unwrap_or([1.0; 3]);
        let r = (|| {
            let mut f = self.frame_context(canvas);
            f.lights = lights;
            let q = Output::of;
            f.refresh_copy();
            let th = [("g_BloomThreshold", vec![threshold])];
            draw(&mut passes[0], &f, &q(&a), &self.fullscreen, &DrawArgs { mvp: Some(Mat4::IDENTITY), previous: Some(&canvas.copy), extra: &th, ..Default::default() })?;
            let hx = [("g_BlurStep", vec![1.0 / qw as f32, 0.0])];
            draw(&mut passes[1], &f, &q(&b), &self.fullscreen, &DrawArgs { mvp: Some(Mat4::IDENTITY), previous: Some(&a), extra: &hx, ..Default::default() })?;
            let vy = [("g_BlurStep", vec![0.0, 1.0 / qh as f32])];
            draw(&mut passes[2], &f, &q(&a), &self.fullscreen, &DrawArgs { mvp: Some(Mat4::IDENTITY), previous: Some(&b), extra: &vy, ..Default::default() })?;
            let add = [("g_Color4", vec![tint[0], tint[1], tint[2], strength * 0.5])];
            let out = Output { rtv: canvas.color.rtv.as_ref().expect("render target"), dsv: None, size: (w, h), is_canvas: true };
            draw(&mut passes[3], &f, &out, &self.fullscreen, &DrawArgs { mvp: Some(Mat4::IDENTITY), previous: Some(&a), extra: &add, ..Default::default() })
        })();
        self.pool.give(a);
        self.pool.give(b);
        self.bloom = Some(passes);
        r
    }

    /// Draws one layer. With `compose` false it only refreshes the layer's own composite
    /// (for `_rt_imageLayerComposite_<id>` readers) and leaves the canvas alone.
    fn draw_drawable(&mut self, d: &mut Drawable, canvas: &Canvas, lights: &[Light], rect: [f32; 4], compose_flag: bool) -> Result<(), RenderError> {
        let node = &self.nodes[d.node];
        let mut world = self.world(d.node);
        if !self.perspective() {
            let off = self.parallax_offset(node.parallax, rect);
            world = world * Mat4::translate(off);
        }
        let (w, h) = self.size;
        let layer = LayerValues { color: node.color, alpha: node.alpha, brightness: node.brightness };
        let sprite: Option<SpriteFrameUv> = d.sprite.as_ref().and_then(|t| sprite_frame(t.sprites.as_ref()?, t.texture_size, self.time, node.frame_override));
        let effects_on: Vec<usize> = d
            .effects
            .iter()
            .enumerate()
            .filter(|(_, e)| node.effects_visible.get(&e.name).copied().unwrap_or_else(|| e.visible.flag(&self.user).unwrap_or(true)))
            .map(|(i, _)| i)
            .collect();
        let canvas_out = Output { rtv: canvas.color.rtv.as_ref().expect("render target"), dsv: Some(&canvas.depth), size: (w, h), is_canvas: true };
        let node_id = node.id;

        // Models and particles never take the effect path.
        match &mut d.content {
            Content::Model { parts, model } => {
                let (bones, alpha) = self.pose(d.skin.as_mut(), node_id, model);
                if let Some(skin) = d.skin.as_mut() {
                    let meshes: Vec<&Mesh> = parts.iter().map(|(m, _)| m).collect();
                    skin.apply_morphs(&self.ctx, &meshes)?;
                }
                let extra = [("g_BonesAlpha", alpha)];
                let mut f = self.frame_context(canvas);
                f.lights = lights;
                for (mesh, pass) in parts.iter_mut() {
                    draw(pass, &f, &canvas_out, mesh, &DrawArgs { model: world, layer: Some(layer), bones: &bones, extra: &extra, ..Default::default() })?;
                }
                return Ok(());
            }
            Content::Particles(p) => {
                let mut f = self.frame_context(canvas);
                f.lights = lights;
                for run in &mut p.runs {
                    let extra = [
                        ("g_WfSheet", vec![run.sheet[0], run.sheet[1], 0.0, 0.0]),
                        ("g_WfTexFormat", run.tex_format.to_vec()),
                    ];
                    if run.strips {
                        if let Some((mesh, _, _)) = run.strip_mesh.as_ref().filter(|_| !run.strip_indices.is_empty()) {
                            draw(&mut run.pass, &f, &canvas_out, mesh, &DrawArgs { extra: &extra, ..Default::default() })?;
                        }
                    } else if let (Some((buf, _)), false) = (run.buffer.as_ref(), run.instances.is_empty()) {
                        let args = DrawArgs { instances: Some((buf, run.instances.len() as u32)), extra: &extra, ..Default::default() };
                        draw(&mut run.pass, &f, &canvas_out, &self.unit_quad, &args)?;
                    }
                }
                return Ok(());
            }
            _ => {}
        }
        let (passthrough, fullscreen, puppet_meshes, puppet) = match &d.content {
            Content::Image { passthrough, fullscreen, meshes, puppet } => (*passthrough, *fullscreen, meshes.as_slice(), puppet.clone()),
            _ => (false, false, &[][..], None),
        };
        let (bones, bone_alpha) = match &puppet {
            Some(m) => self.pose(d.skin.as_mut(), node_id, m),
            None => (Vec::new(), Vec::new()),
        };
        let bone_extra = [("g_BonesAlpha", bone_alpha)];
        if let Some(skin) = d.skin.as_mut() {
            let meshes: Vec<&Mesh> = puppet_meshes.iter().collect();
            skin.apply_morphs(&self.ctx, &meshes)?;
        }
        let size = d.size;
        if matches!(d.content, Content::Image { .. }) && (size[0] == 0.0 || size[1] == 0.0) {
            return Ok(());
        }
        let [ow, oh] = self.ortho_size();
        // quads are unit-sized: scale them to the layer; puppets are already in pixels
        let local = if puppet_meshes.is_empty() { Mat4::scale([size[0], size[1], 1.0]) } else { Mat4::IDENTITY };
        let anchor = match &self.scene.nodes[d.node].kind {
            NodeKind::Image(img) => alignment_offset(img.alignment.as_deref()),
            _ => [0.0; 2],
        };
        let local = local * Mat4::translate([anchor[0] * size[0], anchor[1] * size[1], 0.0]);
        let model = if fullscreen && !self.perspective() { Mat4::scale([ow, oh, 1.0]) * Mat4::translate([ow / 2.0, oh / 2.0, 0.0]) } else { local * world };
        // fullscreen layers cover the output whatever the camera (unit quad → clip space)
        let screen_mvp = fullscreen.then(|| Mat4::scale([2.0, 2.0, 1.0]));
        let Some(base) = d.base.as_mut() else { return Ok(()) };

        if !compose_flag && matches!(d.content, Content::Model { .. } | Content::Particles(_)) {
            return Ok(());
        }
        if effects_on.is_empty() && compose_flag {
            if passthrough {
                return Ok(());
            }
            let mut f = self.frame_context(canvas);
            f.lights = lights;
            let args = DrawArgs { model, mvp: screen_mvp, layer: Some(layer), sprite, bones: &bones, extra: &bone_extra, ..Default::default() };
            if puppet_meshes.is_empty() {
                return draw(base, &f, &canvas_out, &d.quad, &args);
            }
            for m in puppet_meshes {
                draw(base, &f, &canvas_out, m, &args)?;
            }
            return Ok(());
        }

        // effect path: layer → A, effects ping-pong, compose onto the canvas
        let scale_q = if self.quality == Quality::Low { 0.5 } else { 1.0 };
        let (fw, fh) = if fullscreen { (w, h) } else { ((size[0].abs() * scale_q).round().max(1.0) as u32, (size[1].abs() * scale_q).round().max(1.0) as u32) };
        let (fw, fh) = (fw.min(4096), fh.min(4096));
        let mut cur = self.pool.take(&self.device, fw, fh)?;
        let mut other = self.pool.take(&self.device, fw, fh)?;
        let mut extra_targets: Vec<(String, Tex)> = Vec::new();
        for &ei in &effects_on {
            for t in &d.effects[ei].targets {
                if extra_targets.iter().any(|(n, _)| n.eq_ignore_ascii_case(&t.name)) {
                    continue;
                }
                let (tw, th) = match t.size {
                    Some([a, b]) => (a, b),
                    None => (((fw as f32) / t.scale).round().max(1.0) as u32, ((fh as f32) / t.scale).round().max(1.0) as u32),
                };
                let tex = self.pool.take(&self.device, tw, th)?;
                // SAFETY: live render target view.
                unsafe { self.ctx.ClearRenderTargetView(tex.rtv.as_ref().expect("render target"), &[0.0; 4]) };
                extra_targets.push((t.name.clone(), tex));
            }
        }
        let mode = d.color_blend_mode;
        if mode != 0 && !self.compose_modes.contains_key(&mode) {
            let p = self.builtin("wf/compose", builtin::MVP_VS, builtin::COMPOSE_FS, &[("BLENDMODE", mode)], Blend::Opaque).ok().map(|mut p| {
                p.textures[1] = Some(TexRef::Target("_rt_FullFrameBuffer".into()));
                p
            });
            self.compose_modes.insert(mode, p);
        }
        let moded = self.compose_modes.get_mut(&mode).and_then(Option::take);
        let with_mode = moded.is_some();
        let mut compose = moded.unwrap_or_else(|| self.compose.take().expect("built at load"));
        let to_canvas = compose_flag;
        let quad = &d.quad;
        let fbo_quad = d.fbo_quad.as_ref();
        let effects = &mut d.effects;
        let result = (|| -> Result<(), RenderError> {
            let mut f = self.frame_context(canvas);
            f.lights = lights;
            let out = Output::of;
            // SAFETY: live render target view.
            unsafe { self.ctx.ClearRenderTargetView(cur.rtv.as_ref().expect("render target"), &[0.0; 4]) };
            let saved_blend = base.blend;
            base.blend = Blend::Opaque;
            // The ±1 quad fills the buffer as-is; passthrough shaders (composelayer) still need
            // the layer's real screen position, so their MVP maps that quad onto the layer.
            let base_mvp = if !puppet_meshes.is_empty() {
                Mat4::scale([2.0 / size[0].max(1e-6), 2.0 / size[1].max(1e-6), 1.0])
            } else if passthrough {
                Mat4::scale([0.5, 0.5, 1.0]) * screen_mvp.unwrap_or(model * f.view * f.proj)
            } else {
                Mat4::IDENTITY
            };
            let mesh_list: Vec<&Mesh> = if puppet_meshes.is_empty() { vec![fbo_quad.unwrap_or(quad)] } else { puppet_meshes.iter().collect() };
            let mut r = Ok(());
            for m in mesh_list {
                r = draw(base, &f, &out(&cur), m, &DrawArgs { model, mvp: Some(base_mvp), layer: Some(layer), sprite, bones: &bones, extra: &bone_extra, ..Default::default() });
                if r.is_err() {
                    break;
                }
            }
            base.blend = saved_blend;
            r?;
            for &ei in &effects_on {
                for step in &mut effects[ei].steps {
                    match step {
                        StepRun::Draw { pass, target, binds } => {
                            for b in binds.iter() {
                                if (b.index as usize) < crate::draw::MAX_SLOTS {
                                    pass.textures[b.index as usize] = Some(TexRef::Target(b.name.clone()));
                                }
                            }
                            let named: Vec<(String, &Tex)> = extra_targets.iter().map(|(n, t)| (n.clone(), t)).collect();
                            let fbo = target.as_deref().and_then(|t| named.iter().find(|(n, _)| n.eq_ignore_ascii_case(t)).map(|(_, x)| *x));
                            let dest: &Tex = fbo.unwrap_or(&other);
                            if matches!(pass.blend, Blend::Opaque | Blend::Disabled) {
                                // SAFETY: live render target view.
                                unsafe { self.ctx.ClearRenderTargetView(dest.rtv.as_ref().expect("render target"), &[0.0; 4]) };
                            } else if fbo.is_none() {
                                // blending passes draw over the layer as it is so far
                                // SAFETY: both ping-pong buffers share size and format.
                                unsafe { self.ctx.CopyResource(&other.texture, &cur.texture) };
                            }
                            draw(pass, &f, &out(dest), &self.fullscreen, &DrawArgs { model, mvp: Some(Mat4::IDENTITY), previous: Some(&cur), named: &named, own_layer: Some(node_id), ..Default::default() })?;
                            if fbo.is_none() {
                                std::mem::swap(&mut cur, &mut other);
                            }
                        }
                        StepRun::Copy { source, target } => {
                            let find = |n: &str| -> Option<&Tex> {
                                if n == "previous" { Some(&cur) } else { extra_targets.iter().find(|(x, _)| x.eq_ignore_ascii_case(n)).map(|(_, t)| t) }
                            };
                            if let (Some(s), Some(t)) = (find(source), find(target))
                                && (s.width, s.height) == (t.width, t.height) && s.texture != t.texture {
                                    // SAFETY: same size and format, distinct textures.
                                    unsafe { self.ctx.CopyResource(&t.texture, &s.texture) };
                                }
                        }
                    }
                }
            }
            // compose the result with the layer's transform and blending
            if !with_mode {
                compose.blend = match saved_blend {
                    Blend::Opaque | Blend::Disabled => Blend::Translucent,
                    b => b,
                };
            }
            let compose_model = if puppet_meshes.is_empty() { model } else { Mat4::scale([size[0], size[1], 1.0]) * model };
            if !to_canvas {
                return Ok(());
            }
            draw(&mut compose, &f, &canvas_out, &self.unit_quad, &DrawArgs { model: compose_model, mvp: screen_mvp, previous: Some(&cur), ..Default::default() })
        })();
        if with_mode {
            self.compose_modes.insert(mode, Some(compose));
        } else {
            self.compose = Some(compose);
        }
        // keep the layer's own result for `_rt_imageLayerComposite_<id>_*` readers
        if let Some(old) = self.composites.insert(node_id, cur) {
            self.pool.give(old);
        }
        self.pool.give(other);
        for (_, t) in extra_targets {
            self.pool.give(t);
        }
        result
    }

    /// Bone palette and bone alpha: an app-installed [`Poser`] wins, else the built-in skin.
    fn pose(&mut self, skin: Option<&mut Skin>, node_id: i64, model: &wf_pkg::Model) -> (Vec<BoneMatrix>, Vec<f32>) {
        if let Some(p) = self.poser.as_mut() {
            self.bones.clear();
            p.pose(&PoseRequest { node_id, model, time: self.time, dt: self.last_dt }, &mut self.bones);
            return (self.bones.clone(), Vec::new());
        }
        skin.map_or((Vec::new(), Vec::new()), |s| s.evaluate(self.time))
    }
}

/// The MP4 inside a video `.tex`, or a bare MP4 file.
fn video_payload(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.get(4..8) == Some(b"ftyp") {
        return Some(bytes.to_vec());
    }
    if !bytes.starts_with(b"TEXV") {
        return None;
    }
    wf_pkg::Texture::parse(bytes).ok()?.video().map(<[u8]>::to_vec)
}

/// Where an image's centre sits relative to its origin, in layer sizes, for its
/// `alignment` (the point `origin` refers to; y points up).
fn alignment_offset(alignment: Option<&str>) -> [f32; 2] {
    let a = alignment.unwrap_or("center").to_ascii_lowercase();
    let x = if a.contains("left") { 0.5 } else if a.contains("right") { -0.5 } else { 0.0 };
    let y = if a.contains("top") { -0.5 } else if a.contains("bottom") { 0.5 } else { 0.0 };
    [x, y]
}

/// Where a text image's centre sits relative to the layer origin, in image sizes (y up):
/// the aligned edge of the text area, just inside the `padding`, lands on the origin.
fn text_anchor_offset(h_align: &str, v_align: &str, size: [f32; 2], padding: [f32; 2]) -> [f32; 2] {
    let inset = |i: usize| 0.5 - (padding[i].max(0.0) / size[i].max(1e-3)).min(0.5);
    let x = match h_align {
        "left" => inset(0),
        "right" => -inset(0),
        _ => 0.0,
    };
    let y = match v_align {
        "top" => -inset(1),
        "bottom" => inset(1),
        _ => 0.0,
    };
    [x, y]
}

fn mdl_mesh(device: &ID3D11Device, m: &wf_pkg::mdl::Mesh) -> Result<Mesh, RenderError> {
    let verts = mdl_vertices(m);
    if verts.is_empty() || m.indices.is_empty() {
        return Err(RenderError::Asset("empty mesh".into()));
    }
    let narrow: Option<Vec<u16>> = m.indices.iter().map(|&i| u16::try_from(i).ok()).collect();
    let ib = match &narrow {
        Some(n) => as_bytes(n),
        None => as_bytes(&m.indices),
    };
    Ok(Mesh {
        // blend shapes rewrite the vertices: keep them in a CPU-writable buffer
        vb: buffer(device, as_bytes(&verts), D3D11_BIND_VERTEX_BUFFER, !m.morph_targets.is_empty())?,
        ib: buffer(device, ib, D3D11_BIND_INDEX_BUFFER, false)?,
        count: m.indices.len() as u32,
        wide: narrow.is_none(),
    })
}

fn mdl_vertices(m: &wf_pkg::mdl::Mesh) -> Vec<Vertex> {
    m
        .vertices
        .iter()
        .map(|v| Vertex {
            position: [v.position[0], v.position[1], v.position[2]],
            uv: v.uv,
            normal: v.normal,
            tangent: v.tangent,
            bones: v.bones,
            weights: v.weights,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{alignment_offset, particle_tuning, sprite_scale, text_anchor_offset};
    use crate::math::Mat4;

    #[test]
    fn text_aligned_edge_sits_on_the_origin_inside_the_padding() {
        // 200×100 image with 20 px padding: left text starts 20 px in, so its centre is 80 px right
        assert_eq!(text_anchor_offset("left", "center", [200.0, 100.0], [20.0, 20.0]), [0.4, 0.0]);
        assert_eq!(text_anchor_offset("right", "top", [200.0, 100.0], [20.0, 20.0]), [-0.4, -0.3]);
        assert_eq!(text_anchor_offset("center", "bottom", [200.0, 100.0], [0.0, 0.0]), [0.0, 0.5]);
    }

    #[test]
    fn alignment_moves_the_image_centre_away_from_its_origin() {
        assert_eq!(alignment_offset(None), [0.0, 0.0]);
        assert_eq!(alignment_offset(Some("center")), [0.0, 0.0]);
        assert_eq!(alignment_offset(Some("bottomleft")), [0.5, 0.5]);
        assert_eq!(alignment_offset(Some("topRight")), [-0.5, -0.5]);
        assert_eq!(alignment_offset(Some("left")), [0.5, 0.0]);
        assert_eq!(alignment_offset(Some("top")), [0.0, -0.5]);
    }

    #[test]
    fn hdr_brightness_only_counts_in_an_hdr_scene() {
        let bright = wf_scene::ParticleTuning { brightness: 6.0, size: 2.0, ..wf_particles::neutral_tuning() };
        assert_eq!(particle_tuning(bright.clone(), false), wf_scene::ParticleTuning { brightness: 1.0, ..bright.clone() });
        assert_eq!(particle_tuning(bright.clone(), true), bright);
    }

    #[test]
    fn sprites_grow_with_the_uniform_part_of_an_objects_scale() {
        let at = |s: [f32; 3], angles: [f32; 3]| sprite_scale(&Mat4::srt(s, angles, [800.0, 400.0, 0.0]));
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        // a layer stretched over the screen keeps its sprites; a uniform scale resizes them
        assert!(near(at([13.45, 9.49, 1.0], [0.0; 3]), 1.0));
        assert!(near(at([4.386; 3], [0.0; 3]), 4.386));
        assert!(near(at([0.139, 0.051, 0.092], [0.0; 3]), 0.051));
        // a layer stretched in depth for parallax keeps the size its width and height give
        assert!(near(at([4.0, 4.0, 20.0], [0.0; 3]), 4.0));
        // mirrored or turned, the size is the same
        assert!(near(at([4.9, 4.47, -0.68], [0.0; 3]), 0.68));
        assert!(near(at([2.0, 3.0, 1.5], [0.0, 0.0, 40.0]), 1.5));
    }
}
