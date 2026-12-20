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
}

impl Default for LoadOptions {
    fn default() -> Self {
        LoadOptions { width: 1920, height: 1080, user_values: None, quality: Quality::Medium, assets_dir: None, no_stock_assets: false, shader_cache_dir: None }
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
    pub sounds: usize,
    pub lights: usize,
    pub effects_loaded: usize,
    pub effect_passes: usize,
    pub programs_compiled: usize,
    pub scripts_loaded: usize,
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
    layer_override: Option<LayerState>,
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

struct ParticleState {
    preset: String,
    definition: Json,
    instances: Vec<ParticleInstance>,
    buffer: Option<(ID3D11Buffer, usize)>,
    sheet: [f32; 2],
}

enum Content {
    /// Image (or puppet) layer; `meshes` replaces the quad for puppets.
    Image { passthrough: bool, fullscreen: bool, meshes: Vec<Mesh>, puppet: Option<Rc<wf_pkg::Model>> },
    Text { node: Box<TextNode>, style: Option<TextStyle> },
    Particles(Box<ParticleState>),
    Model { parts: Vec<(Mesh, Pass)>, model: Rc<wf_pkg::Model> },
}

struct Drawable {
    node: usize,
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
    blit: Option<Pass>,
    bloom: Option<[Pass; 4]>,
    particle_program: Option<Rc<crate::program::Program>>,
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
    particles: Option<Box<dyn ParticleSimulator>>,
    poser: Option<Box<dyn Poser>>,
    bones: Vec<BoneMatrix>,
    frames: u64,
    /// eye, center, up set by scripts (`thisScene.setCameraTransforms`).
    camera_override: Option<[[f32; 3]; 3]>,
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
            blit: None,
            bloom: None,
            particle_program: None,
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
            particles: None,
            poser: None,
            bones: Vec::new(),
            frames: 0,
            camera_override: None,
        };
        r.build()?;
        r.evaluate();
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
                layer_override: None,
            });
        }
        for (i, n) in nodes.iter().enumerate() {
            let built = match &n.kind {
                NodeKind::Image(img) => self.image_drawable(i, n, img).map(Some),
                NodeKind::Text(t) => self.text_drawable(i, n, t).map(Some),
                NodeKind::Particles(p) => self.particle_drawable(i, &p.preset).map(Some),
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
                NodeKind::Group => Ok(None),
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
        self.report.programs_compiled = self.programs.compiled;
        Ok(())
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
        let base = match self.pass(&[], &mp, img.material_override.as_ref(), &extra, None) {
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
        // padded textures: only the image part of the texture maps onto the quad
        let uv_max = match (&sprite, &tex0) {
            (None, Some(t)) if t.texture_size.0 > 0 && t.texture_size.1 > 0 => {
                [(t.image_size.0 as f32 / t.texture_size.0 as f32).clamp(0.0, 1.0), (t.image_size.1 as f32 / t.texture_size.1 as f32).clamp(0.0, 1.0)]
            }
            _ => [1.0, 1.0],
        };
        let uv_max = if uv_max[0] <= 0.0 || uv_max[1] <= 0.0 { [1.0, 1.0] } else { uv_max };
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
        Ok(Drawable {
            node: i,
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

    fn particle_drawable(&mut self, i: usize, preset: &str) -> Result<Drawable, RenderError> {
        self.report.particle_systems += 1;
        let (_, text) = self.assets.read_text(&[], preset).ok_or_else(|| RenderError::Asset(format!("particle preset {preset} not found")))?;
        let definition = wf_library::parse_relaxed(&text).map_err(|e| RenderError::Asset(format!("{preset}: {e}")))?;
        let system = wf_scene::ParticleSystem::parse(&text).map_err(|e| RenderError::Asset(format!("{preset}: {e}")))?;
        let program = match &self.particle_program {
            Some(p) => p.clone(),
            None => {
                let dirs = self.include_dirs();
                let p = self.programs.get(&Source { key: "wf/particle", vertex: builtin::PARTICLE_VS, fragment: builtin::PARTICLE_FS }, &BTreeMap::new(), AlphaOutput::Straight, &dirs, true)?;
                self.particle_program = Some(p.clone());
                p
            }
        };
        let mut blend = Blend::Additive;
        let mut tex = None;
        if let Some(path) = &system.material
            && let Ok((_, m)) = self.material(&[], path)
                && let Some(mp) = m.passes.first() {
                    blend = Blend::from_material(&mp.blending);
                    if blend == Blend::Opaque {
                        blend = Blend::Translucent;
                    }
                    if let Some(Some(name)) = mp.textures.first() {
                        tex = self.texture(&[], name);
                    }
                }
        let mut pass = Pass::new(program, blend);
        let sheet = tex.as_ref().and_then(|t| {
            let s = t.sprites.as_ref()?;
            let f = sprite_frame(s, t.texture_size, 0.0, Some(0))?;
            Some([(t.texture_size.0 as f32 / f.size[0].max(1.0)).round().max(1.0), (t.texture_size.1 as f32 / f.size[1].max(1.0)).round().max(1.0)])
        });
        pass.textures[0] = tex.map(TexRef::Asset).or_else(|| GpuTexture::from_rgba(&self.device, 1, 1, &[255; 4]).ok().map(|t| TexRef::Asset(Rc::new(t))));
        Ok(Drawable {
            node: i,
            content: Content::Particles(Box::new(ParticleState { preset: preset.to_owned(), definition, instances: Vec::new(), buffer: None, sheet: sheet.unwrap_or([1.0, 1.0]) })),
            base: Some(pass),
            effects: Vec::new(),
            size: [1.0, 1.0],
            quad: Mesh::quad(&self.device, -0.5, -0.5, 0.5, 0.5, [1.0, 1.0])?,
            fbo_quad: Some(Mesh::quad(&self.device, -1.0, -1.0, 1.0, 1.0, [1.0, 1.0])?),
            color_blend_mode: 0,
            sprite: None,
        })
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
        for mesh in &model.meshes {
            let pass = match self.material(&[], mesh.material()) {
                Ok((_, m)) => {
                    let mp = m.passes.first().cloned().unwrap_or_default();
                    let mut p = self.pass(&[], &mp, None, &[], None).or_else(|_| {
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
                    // effect passes write whole buffers: blending would mix with stale contents
                    let pass = self.pass(&prefixes, &mp, inst, &[], Some(Blend::Opaque))?;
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
            host.register_layer(&self.layer_state(i, n));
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
                match host.add_script(&n.name, kind.name(), &s.source, initial, Some(&settings)) {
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
                        match host.add_script(name, k, &sc.source, initial, Some(&Json::Object(sc.settings.clone()))) {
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
            origin: v3(&n.origin, [0.0; 3]),
            scale: v3(&n.scale, [1.0; 3]),
            angles: v3(&n.angles, [0.0; 3]),
            visible: n.visible.flag(u).unwrap_or(true),
            parallax_depth: n.parallax_depth.map(f64::from),
            parent: self.nodes[i].parent.map(|p| self.nodes[p].name.clone()),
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
            if let Some(o) = &st.layer_override {
                let f = |a: [f64; 3]| a.map(|x| x as f32);
                st.origin = f(o.origin);
                st.scale = f(o.scale);
                st.angles = f(o.angles);
                st.visible = o.visible;
                st.alpha = o.alpha as f32;
                st.color = f(o.color);
                if matches!(n.kind, NodeKind::Text(_)) {
                    st.text = o.text.clone();
                }
                st.effects_visible = o.effects.clone();
                st.frame_override = (o.texture_frame_count > 0 && o.texture_frame > 0).then_some(o.texture_frame as usize);
            }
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
        let k = 0.05 * amount;
        [(0.5 - cx) * depth[0] * (rect[1] - rect[0]) * k, (cy - 0.5) * depth[1] * (rect[3] - rect[2]) * k, 0.0]
    }

    fn camera(&self, w: u32, h: u32) -> (Mat4, Mat4, [f32; 3]) {
        let g = &self.scene.general;
        if self.perspective() {
            let c = &self.scene.camera;
            let [e, center, up] = self.camera_override.unwrap_or([c.eye, c.center, c.up]);
            let [sx, sy] = self.shake();
            let eye = [e[0] + sx * 100.0, e[1] + sy * 100.0, e[2]];
            let fov = g.perspective_fov_override.unwrap_or_else(|| g.fov.f32(&self.user).unwrap_or(50.0));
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
        }
        self.run_scripts(dt, inputs);
        self.evaluate();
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
        for (name, st) in changes {
            for n in self.nodes.iter_mut().filter(|n| n.name == name) {
                n.layer_override = Some(st.clone());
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
            let want = TextStyle {
                text: st.text.clone(),
                font,
                size: st.point_size.max(1.0) * 4.0 / 3.0,
                h_align: tn.h_align.clone(),
                v_align: tn.v_align.clone(),
                padding: tn.padding,
                box_size: tn.size.filter(|s| s[0] > 0.0 && s[1] > 0.0),
                max_width: tn.max_width.as_ref().and_then(|p| p.f32(&self.user)),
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
            let d = &mut self.drawables[di];
            d.size = [img.width as f32, img.height as f32];
            if let Some(b) = &mut d.base {
                b.textures[0] = Some(TexRef::Asset(Rc::new(tex)));
            }
            if let Content::Text { style, .. } = &mut d.content {
                *style = Some(want);
            }
        }
        Ok(())
    }

    fn prepare_particles(&mut self) -> Result<(), RenderError> {
        let Some(sim) = self.particles.as_mut() else { return Ok(()) };
        for d in &mut self.drawables {
            let Content::Particles(p) = &mut d.content else { continue };
            let n = &self.nodes[d.node];
            let transform = {
                let mut m = Mat4::IDENTITY;
                let mut at = Some(d.node);
                let mut guard = 0;
                while let Some(k) = at {
                    let s = &self.nodes[k];
                    m = m * Mat4::srt(s.scale, s.angles, s.origin);
                    at = s.parent;
                    guard += 1;
                    if guard > 64 {
                        break;
                    }
                }
                m
            };
            p.instances.clear();
            let req = ParticleRequest {
                node_id: n.id,
                node_name: &n.name,
                preset: &p.preset,
                definition: &p.definition,
                transform: transform.flat(),
                time: self.time,
                dt: self.last_dt,
                user: &self.user,
            };
            sim.simulate(&req, &mut p.instances);
            if p.instances.is_empty() {
                continue;
            }
            let need = p.instances.len();
            if p.buffer.as_ref().is_none_or(|(_, cap)| *cap < need) {
                let cap = need.next_power_of_two().max(64);
                let zeros = vec![ParticleInstance::default(); cap];
                p.buffer = Some((buffer(&self.device, as_bytes(&zeros), D3D11_BIND_VERTEX_BUFFER, true)?, cap));
            }
            gpu::write_buffer(&self.ctx, &p.buffer.as_ref().expect("made above").0, as_bytes(&p.instances))?;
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
        for d in &mut drawables {
            if !self.visible(d.node) {
                continue;
            }
            let r = self.draw_drawable(d, &canvas, &lights, rect);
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

    fn draw_drawable(&mut self, d: &mut Drawable, canvas: &Canvas, lights: &[Light], rect: [f32; 4]) -> Result<(), RenderError> {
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
                let bones = self.pose(node_id, model);
                let mut f = self.frame_context(canvas);
                f.lights = lights;
                for (mesh, pass) in parts.iter_mut() {
                    draw(pass, &f, &canvas_out, mesh, &DrawArgs { model: world, layer: Some(layer), bones: &bones, ..Default::default() })?;
                }
                return Ok(());
            }
            Content::Particles(p) => {
                let (Some(pass), Some((buf, _))) = (d.base.as_mut(), p.buffer.as_ref()) else { return Ok(()) };
                if p.instances.is_empty() {
                    return Ok(());
                }
                let alpha_only = matches!(&pass.textures[0], Some(TexRef::Asset(t)) if t.format_id == 9);
                let extra = [("g_WfSheet", vec![p.sheet[0], p.sheet[1], 0.0, 0.0]), ("g_WfAlphaOnly", vec![f32::from(u8::from(alpha_only))])];
                let mut f = self.frame_context(canvas);
                f.lights = lights;
                return draw(pass, &f, &canvas_out, &self.unit_quad, &DrawArgs { instances: Some((buf, p.instances.len() as u32)), extra: &extra, ..Default::default() });
            }
            _ => {}
        }
        let (passthrough, fullscreen, puppet_meshes, puppet) = match &d.content {
            Content::Image { passthrough, fullscreen, meshes, puppet } => (*passthrough, *fullscreen, meshes.as_slice(), puppet.clone()),
            _ => (false, false, &[][..], None),
        };
        let bones = match &puppet {
            Some(m) => self.pose(node_id, m),
            None => Vec::new(),
        };
        let size = d.size;
        let [ow, oh] = self.ortho_size();
        // quads are unit-sized: scale them to the layer; puppets are already in pixels
        let local = if puppet_meshes.is_empty() { Mat4::scale([size[0], size[1], 1.0]) } else { Mat4::IDENTITY };
        let model = if fullscreen && !self.perspective() { Mat4::scale([ow, oh, 1.0]) * Mat4::translate([ow / 2.0, oh / 2.0, 0.0]) } else { local * world };
        // fullscreen layers cover the output whatever the camera (unit quad → clip space)
        let screen_mvp = fullscreen.then(|| Mat4::scale([2.0, 2.0, 1.0]));
        let Some(base) = d.base.as_mut() else { return Ok(()) };

        if effects_on.is_empty() {
            if passthrough {
                return Ok(());
            }
            let mut f = self.frame_context(canvas);
            f.lights = lights;
            let args = DrawArgs { model, mvp: screen_mvp, layer: Some(layer), sprite, bones: &bones, ..Default::default() };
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
                extra_targets.push((t.name.clone(), self.pool.take(&self.device, tw, th)?));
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
                r = draw(base, &f, &out(&cur), m, &DrawArgs { model, mvp: Some(base_mvp), layer: Some(layer), sprite, bones: &bones, ..Default::default() });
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
                            // SAFETY: live render target view.
                            unsafe { self.ctx.ClearRenderTargetView(dest.rtv.as_ref().expect("render target"), &[0.0; 4]) };
                            draw(pass, &f, &out(dest), &self.fullscreen, &DrawArgs { model, mvp: Some(Mat4::IDENTITY), previous: Some(&cur), named: &named, ..Default::default() })?;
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
            draw(&mut compose, &f, &canvas_out, &self.unit_quad, &DrawArgs { model: compose_model, mvp: screen_mvp, previous: Some(&cur), ..Default::default() })
        })();
        if with_mode {
            self.compose_modes.insert(mode, Some(compose));
        } else {
            self.compose = Some(compose);
        }
        self.pool.give(cur);
        self.pool.give(other);
        for (_, t) in extra_targets {
            self.pool.give(t);
        }
        result
    }

    fn pose(&mut self, node_id: i64, model: &wf_pkg::Model) -> Vec<BoneMatrix> {
        let Some(p) = self.poser.as_mut() else { return Vec::new() };
        self.bones.clear();
        p.pose(&PoseRequest { node_id, model, time: self.time, dt: self.last_dt }, &mut self.bones);
        self.bones.clone()
    }
}

fn mdl_mesh(device: &ID3D11Device, m: &wf_pkg::mdl::Mesh) -> Result<Mesh, RenderError> {
    let verts: Vec<Vertex> = m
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
        .collect();
    if verts.is_empty() || m.indices.is_empty() {
        return Err(RenderError::Asset("empty mesh".into()));
    }
    Mesh::new(device, &verts, &m.indices)
}
