//! `scene.json`: camera, global settings and the node list.

use crate::coerce::{Fields, integer, number};
use crate::material::{combos, constants, slots, switch, user_textures};
use crate::prop::{Prop, UserValues};
use crate::{SceneError, UserTexture, root_object};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Fields the editor writes that have no effect on how a scene looks.
const EDITOR_ONLY: &[&str] = &["locktransforms", "muteineditor", "particlesrc"];

#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    pub center: [f32; 3],
    pub eye: [f32; 3],
    pub up: [f32; 3],
    pub extra: Map<String, Value>,
}

/// Scene-wide settings (`general`). Fields authors bind to user settings are [`Prop`]s.
#[derive(Debug, Clone, PartialEq)]
pub struct General {
    pub clear_color: Prop,
    pub clear_enabled: bool,
    pub ambient_color: Prop,
    pub skylight_color: Prop,
    /// Width and height of the 2D canvas; `None` for perspective-only scenes.
    pub ortho_size: Option<[u32; 2]>,
    pub fov: Prop,
    pub near_z: f32,
    pub far_z: f32,
    pub zoom: Prop,
    pub perspective_fov_override: Option<f32>,
    pub bloom: Prop,
    pub bloom_strength: Prop,
    pub bloom_threshold: Prop,
    pub bloom_tint: Prop,
    pub hdr: bool,
    pub hdr_bloom_strength: f32,
    pub hdr_bloom_threshold: f32,
    pub hdr_bloom_feather: f32,
    pub hdr_bloom_scatter: f32,
    pub hdr_bloom_iterations: u32,
    pub parallax: Prop,
    pub parallax_amount: Prop,
    pub parallax_delay: f32,
    pub parallax_mouse_influence: f32,
    pub shake: Prop,
    pub shake_amplitude: Prop,
    pub shake_roughness: Prop,
    pub shake_speed: Prop,
    pub camera_fade: bool,
    pub wind_enabled: bool,
    pub wind_direction: [f32; 3],
    pub wind_strength: f32,
    pub gravity_direction: [f32; 3],
    pub gravity_strength: f32,
    pub extra: Map<String, Value>,
}

/// Per-pass overrides an effect instance (or a layer's material instance) applies.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EffectPass {
    pub id: Option<i64>,
    pub combos: BTreeMap<String, i64>,
    pub constants: BTreeMap<String, Prop>,
    pub textures: Vec<Option<String>>,
    pub user_textures: Vec<Option<UserTexture>>,
    pub extra: Map<String, Value>,
}

/// An effect stacked on a layer.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectLayer {
    pub id: Option<i64>,
    /// Path of the effect's `effect.json`.
    pub file: String,
    pub name: Option<String>,
    /// Name the author gave it in the editor.
    pub label: Option<String>,
    pub visible: Prop,
    pub passes: Vec<EffectPass>,
    pub extra: Map<String, Value>,
}

/// One animation track playing on a puppet-warped layer.
#[derive(Debug, Clone, PartialEq)]
pub struct PuppetLayer {
    pub id: Option<i64>,
    pub name: String,
    /// Animation id inside the puppet file.
    pub animation: i64,
    pub rate: f32,
    pub blend: f32,
    pub additive: bool,
    pub visible: bool,
}

/// A textured quad (or sprite) drawn through a model descriptor and its material.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageLayer {
    /// Model descriptor path (`models/x.json`) or sprite material path.
    pub model: String,
    /// Came from a `sprite` field rather than `image`.
    pub sprite: bool,
    pub size: Option<[f32; 2]>,
    pub alpha: Prop,
    pub color: Prop,
    pub brightness: Prop,
    /// `colorBlendMode` index.
    pub blend_mode: i64,
    pub copy_background: bool,
    pub perspective: bool,
    pub shape: Option<String>,
    /// Which point of the image `origin` refers to (`center`, `topleft`...).
    pub alignment: Option<String>,
    pub clamp_uvs: bool,
    pub camera_relative: bool,
    /// Layer-level depth test override (`None` = material decides).
    pub depth_test: Option<bool>,
    /// Feeds RGB peripheral lighting.
    pub led_source: bool,
    pub passthrough: bool,
    /// Overrides for the layer's own material (`instance`).
    pub material_override: Option<EffectPass>,
    pub puppet_layers: Vec<PuppetLayer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParticleNode {
    /// Preset path (`particles/x.json`).
    pub preset: String,
    /// Raw `instanceoverride` values; read them with [`ParticleNode::tuning`].
    pub overrides: BTreeMap<String, Prop>,
}

/// Multipliers and replacements a scene applies to a particle preset.
#[derive(Debug, Clone, PartialEq)]
pub struct ParticleTuning {
    pub count: f32,
    pub rate: f32,
    pub size: f32,
    pub speed: f32,
    pub lifetime: f32,
    pub alpha: f32,
    pub brightness: f32,
    /// Replacement colour in 0..1.
    pub color: Option<[f32; 3]>,
    /// Control point index → position.
    pub control_points: BTreeMap<u32, [f32; 3]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextNode {
    /// The text; often driven by a script (clocks, dates).
    pub text: Prop,
    pub font: Option<String>,
    pub point_size: Prop,
    pub h_align: String,
    pub v_align: String,
    pub alignment: Option<String>,
    pub anchor: Option<String>,
    /// Horizontal and vertical padding; a single number pads both.
    pub padding: [f32; 2],
    pub color: Prop,
    pub alpha: Prop,
    pub brightness: Prop,
    pub background_color: Prop,
    pub background_opaque: bool,
    pub background_brightness: f32,
    pub max_rows: Option<u32>,
    pub max_width: Option<Prop>,
    pub ellipsis: bool,
    pub block_align: bool,
    pub spacing: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
    pub blend_mode: i64,
    pub perspective: bool,
    pub clamp_uvs: bool,
    pub depth_test: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoundNode {
    pub files: Vec<String>,
    pub volume: Prop,
    /// `loop`, `random`, `single`...
    pub playback: String,
    /// Pause range in seconds between random plays.
    pub min_time: f32,
    pub max_time: f32,
    pub start_silent: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LightNode {
    /// `point`, `spot`, `directional`...
    pub kind: String,
    pub color: Prop,
    pub intensity: Prop,
    pub radius: f32,
    pub inner_cone: f32,
    pub outer_cone: f32,
    pub exponent: f32,
    pub density: f32,
    pub volumetrics_exponent: f32,
    pub cast_shadow: bool,
    pub cascade_distances: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Image(Box<ImageLayer>),
    Particles(ParticleNode),
    Text(Box<TextNode>),
    Sound(Box<SoundNode>),
    Light(Box<LightNode>),
    /// A 3D model file (`model` field).
    Model { path: String },
    /// A camera object; its transform places the view (looking down its −z) and replaces
    /// the scene-level `camera` block.
    Camera { fov: Prop },
    /// Only a transform; other nodes hang off it.
    Group,
}

/// One entry of `objects`.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: i64,
    pub name: String,
    pub parent: Option<i64>,
    /// Bone/attachment name on the parent's puppet.
    pub attachment: Option<String>,
    pub origin: Prop,
    pub scale: Prop,
    pub angles: Prop,
    pub visible: Prop,
    pub parallax_depth: [f32; 2],
    pub disable_propagation: bool,
    /// Blocks mouse input to what is behind it.
    pub solid: bool,
    pub cast_shadow: bool,
    /// Effects stacked on the node's output (images, text, and effect-only groups).
    pub effects: Vec<EffectLayer>,
    /// Ids of nodes this one needs (e.g. for scripts).
    pub dependencies: Vec<i64>,
    pub kind: NodeKind,
    /// Fields we do not model, as written.
    pub extra: Map<String, Value>,
}

/// A parsed `scene.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub version: Option<i64>,
    pub camera: Camera,
    pub general: General,
    pub nodes: Vec<Node>,
    /// Objects that were skipped or patched up, with the reason.
    pub warnings: Vec<String>,
    pub extra: Map<String, Value>,
}

fn prop(f: &mut Fields, key: &str, default: Value) -> Prop {
    Prop::parse(f.take(key), default)
}

fn effect_pass(v: Value) -> Option<EffectPass> {
    let mut f = Fields::of(v)?;
    Some(EffectPass {
        id: f.int("id"),
        combos: combos(f.map("combos")),
        constants: constants(f.map("constantshadervalues")),
        textures: slots(f.list("textures")),
        user_textures: user_textures(f.list("usertextures")),
        extra: f.rest(),
    })
}

fn effects(f: &mut Fields, warnings: &mut Vec<String>, at: &str) -> Vec<EffectLayer> {
    f.list("effects")
        .into_iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let layer = Fields::of(v).and_then(|mut e| {
                Some(EffectLayer {
                    file: e.text("file")?,
                    id: e.int("id"),
                    name: e.text("name"),
                    label: e.text("username"),
                    visible: prop(&mut e, "visible", json!(true)),
                    passes: e.list("passes").into_iter().filter_map(effect_pass).collect(),
                    extra: e.rest(),
                })
            });
            if layer.is_none() {
                warnings.push(format!("{at}.effects[{i}]: no effect file, skipped"));
            }
            layer
        })
        .collect()
}

fn image(f: &mut Fields, model: String, sprite: bool) -> ImageLayer {
    let mut config = f.map("config");
    ImageLayer {
        model,
        sprite,
        size: f.vec("size", [0.0; 2]),
        alpha: prop(f, "alpha", json!(1.0)),
        color: prop(f, "color", json!("1 1 1")),
        brightness: prop(f, "brightness", json!(1.0)),
        blend_mode: f.int("colorBlendMode").unwrap_or(0),
        copy_background: f.flag("copybackground").unwrap_or(false),
        perspective: f.flag("perspective").unwrap_or(false),
        shape: f.text("shape"),
        alignment: f.text("alignment"),
        clamp_uvs: f.flag("clampuvs").unwrap_or(false),
        camera_relative: f.flag("camerarelative").unwrap_or(false),
        depth_test: switch(f.take("depthtest")),
        led_source: f.flag("ledsource").unwrap_or(false),
        passthrough: config.remove("passthrough").as_ref().and_then(crate::coerce::flag).unwrap_or(false),
        material_override: f.take("instance").and_then(effect_pass),
        puppet_layers: f
            .list("animationlayers")
            .into_iter()
            .filter_map(|v| {
                let mut l = Fields::of(v)?;
                Some(PuppetLayer {
                    id: l.int("id"),
                    name: l.text("name").unwrap_or_default(),
                    animation: l.int("animation")?,
                    rate: l.f32("rate").unwrap_or(1.0),
                    blend: l.f32("blend").unwrap_or(1.0),
                    additive: l.flag("additive").unwrap_or(false),
                    visible: l.flag("visible").unwrap_or(true),
                })
            })
            .collect(),
    }
}

fn text_node(f: &mut Fields) -> TextNode {
    let limit_rows = f.flag("limitrows").unwrap_or(false);
    let max_rows = f.int("maxrows").map(|n| n.max(0) as u32);
    let limit_width = f.flag("limitwidth").unwrap_or(false);
    let max_width = f.take("maxwidth").map(|v| Prop::parse(Some(v), Value::Null));
    TextNode {
        text: prop(f, "text", json!("")),
        font: f.text("font"),
        point_size: prop(f, "pointsize", json!(32.0)),
        h_align: f.text("horizontalalign").unwrap_or_else(|| "center".into()),
        v_align: f.text("verticalalign").unwrap_or_else(|| "center".into()),
        alignment: f.text("alignment"),
        anchor: f.text("anchor"),
        padding: f.vec("padding", [0.0; 2]).unwrap_or([0.0; 2]),
        color: prop(f, "color", json!("1 1 1")),
        alpha: prop(f, "alpha", json!(1.0)),
        brightness: prop(f, "brightness", json!(1.0)),
        background_color: prop(f, "backgroundcolor", json!("0 0 0")),
        background_opaque: f.flag("opaquebackground").unwrap_or(false),
        background_brightness: f.f32("backgroundbrightness").unwrap_or(1.0),
        max_rows: max_rows.filter(|_| limit_rows),
        max_width: max_width.filter(|_| limit_width),
        ellipsis: f.flag("limituseellipsis").unwrap_or(false),
        block_align: f.flag("blockalign").unwrap_or(false),
        spacing: f.vec("spacing", [0.0; 2]),
        size: f.vec("size", [0.0; 2]),
        blend_mode: f.int("colorBlendMode").unwrap_or(0),
        perspective: f.flag("perspective").unwrap_or(false),
        clamp_uvs: f.flag("clampuvs").unwrap_or(false),
        depth_test: switch(f.take("depthtest")),
    }
}

fn node(v: Value, index: usize, warnings: &mut Vec<String>) -> Option<Node> {
    let at = format!("objects[{index}]");
    let Some(mut f) = Fields::of(v.clone()) else {
        warnings.push(format!("{at}: not an object ({v}), skipped"));
        return None;
    };
    let id = f.int("id").unwrap_or_else(|| {
        warnings.push(format!("{at}: no usable id, given {}", -(index as i64) - 1));
        -(index as i64) - 1
    });
    let name = f.text("name").unwrap_or_default();
    let kind = if f.has("light") {
        NodeKind::Light(Box::new(LightNode {
            kind: f.text("light").unwrap_or_default(),
            color: prop(&mut f, "color", json!("1 1 1")),
            intensity: prop(&mut f, "intensity", json!(1.0)),
            radius: f.f32("radius").unwrap_or(0.0),
            inner_cone: f.f32("innercone").unwrap_or(0.0),
            outer_cone: f.f32("outercone").unwrap_or(0.0),
            exponent: f.f32("exponent").unwrap_or(1.0),
            density: f.f32("density").unwrap_or(0.0),
            volumetrics_exponent: f.f32("volumetricsexponent").unwrap_or(1.0),
            cast_shadow: f.flag("castshadow").unwrap_or(false),
            cascade_distances: (0..4).map_while(|i| f.f32(&format!("cascadedistance{i}"))).collect(),
        }))
    } else if f.has("text") {
        NodeKind::Text(Box::new(text_node(&mut f)))
    } else if f.has("sound") {
        NodeKind::Sound(Box::new(SoundNode {
            files: f.texts("sound"),
            volume: prop(&mut f, "volume", json!(1.0)),
            playback: f.text("playbackmode").unwrap_or_else(|| "loop".into()),
            min_time: f.f32("mintime").unwrap_or(0.0),
            max_time: f.f32("maxtime").unwrap_or(0.0),
            start_silent: f.flag("startsilent").unwrap_or(false),
        }))
    } else if let Some(preset) = f.text("particle") {
        let overrides = f
            .map("instanceoverride")
            .into_iter()
            .filter(|(k, _)| k != "id")
            .map(|(k, v)| (k, Prop::parse(Some(v), Value::Null)))
            .collect();
        NodeKind::Particles(ParticleNode { preset, overrides })
    } else if let Some(model) = f.text("image") {
        NodeKind::Image(Box::new(image(&mut f, model, false)))
    } else if let Some(model) = f.text("sprite") {
        NodeKind::Image(Box::new(image(&mut f, model, true)))
    } else if let Some(path) = f.text("model") {
        NodeKind::Model { path }
    } else if f.text("camera").is_some() {
        NodeKind::Camera { fov: prop(&mut f, "fov", json!(50.0)) }
    } else {
        NodeKind::Group
    };
    for k in EDITOR_ONLY {
        f.0.remove(*k);
    }
    // A null `image`/`model` beside another kind carries no meaning.
    f.0.retain(|_, v| !v.is_null());
    Some(Node {
        id,
        name,
        parent: f.int("parent"),
        attachment: f.text("attachment"),
        origin: prop(&mut f, "origin", json!("0 0 0")),
        scale: prop(&mut f, "scale", json!("1 1 1")),
        angles: prop(&mut f, "angles", json!("0 0 0")),
        visible: prop(&mut f, "visible", json!(true)),
        parallax_depth: f.vec("parallaxDepth", [1.0; 2]).unwrap_or([1.0; 2]),
        disable_propagation: f.flag("disablepropagation").unwrap_or(false),
        solid: f.flag("solid").unwrap_or(false),
        cast_shadow: f.flag("castshadow").unwrap_or(false),
        effects: effects(&mut f, warnings, &at),
        dependencies: f.list("dependencies").iter().filter_map(integer).collect(),
        kind,
        extra: f.rest(),
    })
}

fn general(mut f: Fields) -> General {
    let ortho = f.take("orthogonalprojection").and_then(|o| {
        let o = o.as_object()?;
        let w = o.get("width").and_then(number)?;
        let h = o.get("height").and_then(number)?;
        (w > 0.0 && h > 0.0).then(|| [w.round() as u32, h.round() as u32])
    });
    General {
        clear_color: prop(&mut f, "clearcolor", json!("0 0 0")),
        clear_enabled: f.flag("clearenabled").unwrap_or(true),
        ambient_color: prop(&mut f, "ambientcolor", json!("0.2 0.2 0.2")),
        skylight_color: prop(&mut f, "skylightcolor", json!("0.3 0.3 0.3")),
        ortho_size: ortho,
        fov: prop(&mut f, "fov", json!(50.0)),
        near_z: f.f32("nearz").unwrap_or(0.01),
        far_z: f.f32("farz").unwrap_or(10000.0),
        zoom: prop(&mut f, "zoom", json!(1.0)),
        perspective_fov_override: f.f32("perspectiveoverridefov"),
        bloom: prop(&mut f, "bloom", json!(false)),
        bloom_strength: prop(&mut f, "bloomstrength", json!(2.0)),
        bloom_threshold: prop(&mut f, "bloomthreshold", json!(0.65)),
        bloom_tint: prop(&mut f, "bloomtint", json!("1 1 1")),
        hdr: f.flag("hdr").unwrap_or(false),
        hdr_bloom_strength: f.f32("bloomhdrstrength").unwrap_or(2.0),
        hdr_bloom_threshold: f.f32("bloomhdrthreshold").unwrap_or(1.0),
        hdr_bloom_feather: f.f32("bloomhdrfeather").unwrap_or(0.1),
        hdr_bloom_scatter: f.f32("bloomhdrscatter").unwrap_or(1.0),
        hdr_bloom_iterations: f.int("bloomhdriterations").map_or(8, |n| n.max(1) as u32),
        parallax: prop(&mut f, "cameraparallax", json!(false)),
        parallax_amount: prop(&mut f, "cameraparallaxamount", json!(0.5)),
        parallax_delay: f.f32("cameraparallaxdelay").unwrap_or(0.1),
        parallax_mouse_influence: f.f32("cameraparallaxmouseinfluence").unwrap_or(0.5),
        shake: prop(&mut f, "camerashake", json!(false)),
        shake_amplitude: prop(&mut f, "camerashakeamplitude", json!(0.5)),
        shake_roughness: prop(&mut f, "camerashakeroughness", json!(1.0)),
        shake_speed: prop(&mut f, "camerashakespeed", json!(1.0)),
        camera_fade: f.flag("camerafade").unwrap_or(false),
        wind_enabled: f.flag("windenabled").unwrap_or(false),
        wind_direction: f.vec("winddirection", [0.0; 3]).unwrap_or([1.0, 0.0, 0.0]),
        wind_strength: f.f32("windstrength").unwrap_or(0.0),
        gravity_direction: f.vec("gravitydirection", [0.0; 3]).unwrap_or([0.0, -1.0, 0.0]),
        gravity_strength: f.f32("gravitystrength").unwrap_or(0.0),
        extra: {
            f.0.remove("camerapreview"); // editor-only
            f.rest()
        },
    }
}

impl Scene {
    /// Parses scene.json. Only unreadable JSON or a non-object root is an error;
    /// broken nodes are skipped and listed in [`Scene::warnings`].
    pub fn parse(text_in: &str) -> Result<Scene, SceneError> {
        let mut f = Fields(root_object(text_in)?);
        let mut warnings = Vec::new();
        let mut cam = Fields(f.map("camera"));
        let camera = Camera {
            center: cam.vec("center", [0.0; 3]).unwrap_or([0.0; 3]),
            eye: cam.vec("eye", [0.0; 3]).unwrap_or([0.0, 0.0, 1.0]),
            up: cam.vec("up", [0.0; 3]).unwrap_or([0.0, 1.0, 0.0]),
            extra: cam.rest(),
        };
        let general = general(Fields(f.map("general")));
        let nodes = f
            .list("objects")
            .into_iter()
            .enumerate()
            .filter_map(|(i, v)| node(v, i, &mut warnings))
            .collect();
        Ok(Scene {
            version: f.int("version"),
            camera,
            general,
            nodes,
            warnings,
            extra: f.rest(),
        })
    }

    pub fn node(&self, id: i64) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Dotted paths of every field we kept but do not model, for diagnostics.
    pub fn unknown_fields(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut add = |at: &str, m: &Map<String, Value>| {
            out.extend(m.keys().map(|k| if at.is_empty() { k.clone() } else { format!("{at}.{k}") }));
        };
        add("", &self.extra);
        add("camera", &self.camera.extra);
        add("general", &self.general.extra);
        for (i, n) in self.nodes.iter().enumerate() {
            let at = format!("objects[{i}]");
            add(&at, &n.extra);
            for (j, e) in n.effects.iter().enumerate() {
                let at = format!("{at}.effects[{j}]");
                add(&at, &e.extra);
                for (k, p) in e.passes.iter().enumerate() {
                    add(&format!("{at}.passes[{k}]"), &p.extra);
                }
            }
        }
        out
    }
}

impl Node {
    /// How many of this node's properties are driven by a script.
    pub fn script_count(&self) -> usize {
        let mut props: Vec<&Prop> = vec![&self.origin, &self.scale, &self.angles, &self.visible];
        match &self.kind {
            NodeKind::Image(l) => props.extend([&l.alpha, &l.color, &l.brightness]),
            NodeKind::Text(t) => props.extend([&t.text, &t.color, &t.alpha, &t.point_size]),
            NodeKind::Light(l) => props.extend([&l.color, &l.intensity]),
            NodeKind::Sound(s) => props.push(&s.volume),
            _ => {}
        }
        props.iter().filter(|p| p.script.is_some()).count()
    }
}

impl ParticleNode {
    /// The overrides resolved against user settings; absent ones are neutral (1, no colour).
    pub fn tuning(&self, user: &UserValues) -> ParticleTuning {
        let get = |k: &str| self.overrides.get(k).and_then(|p| p.f32(user)).unwrap_or(1.0);
        let color = match (self.overrides.get("colorn"), self.overrides.get("color")) {
            (Some(n), _) => n.vec3(user),
            (None, Some(c)) => c.vec3(user).map(|c| c.map(|x| x / 255.0)),
            _ => None,
        };
        let control_points = self
            .overrides
            .iter()
            .filter_map(|(k, p)| {
                let i = k.strip_prefix("controlpoint")?.parse().ok()?;
                Some((i, p.vec3(user)?))
            })
            .collect();
        ParticleTuning {
            count: get("count"),
            rate: get("rate"),
            size: get("size"),
            speed: get("speed"),
            lifetime: get("lifetime"),
            alpha: get("alpha"),
            brightness: get("brightness"),
            color,
            control_points,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_of(n: &Node) -> &ImageLayer {
        match &n.kind {
            NodeKind::Image(l) => l,
            other => panic!("not an image: {other:?}"),
        }
    }

    fn text_of(n: &Node) -> &TextNode {
        match &n.kind {
            NodeKind::Text(t) => t,
            other => panic!("not text: {other:?}"),
        }
    }

    #[test]
    fn dynamic_bindings_effects_and_unknown_fields() {
        let s = Scene::parse(
            r#"{
            "camera": { "center": "1280 720 0", "eye": "1280 720 250", "up": "0 1 0", "tilt": 7 },
            "general": {
                "clearcolor": "0.1 0.1 0.2", "bloom": { "user": "glow_on", "value": false },
                "orthogonalprojection": { "width": 2560, "height": 1440 },
                "holo_mode": "beta"
            },
            "objects": [{
                "id": 17, "name": "Harbour", "image": "models/harbour.json", "origin": "1280 720 0",
                "alpha": { "user": "harbour_fade", "value": 0.65 },
                "scale": { "script": "export function update(s) { return s; }", "value": "2 2 1" },
                "effects": [{
                    "file": "effects/ripple/effect.json", "name": "Ripple", "visible": false,
                    "passes": [{ "combos": { "NOISE": 3 }, "constantshadervalues": { "amplitude": 0.125 },
                                 "textures": ["noise/perlin", null], "sparkle": "yes" }]
                }],
                "mystery_knob": [1, 2]
            }],
            "metadata_v9": {}
        }"#,
        )
        .unwrap();
        let n = &s.nodes[0];
        let l = image_of(n);
        assert_eq!((n.id, l.model.as_str()), (17, "models/harbour.json"));
        assert_eq!(l.alpha.user_key(), Some("harbour_fade"));
        assert_eq!(n.script_count(), 1);
        assert_eq!(s.camera.eye, [1280.0, 720.0, 250.0]);
        assert_eq!(s.general.ortho_size, Some([2560, 1440]));
        let mut u = UserValues::default();
        assert_eq!(n.scale.vec3(&u), Some([2.0, 2.0, 1.0]));
        assert_eq!(s.general.bloom.flag(&u), Some(false));
        u.set("glow_on", json!(true));
        u.set("harbour_fade", json!(0.3));
        assert_eq!(s.general.bloom.flag(&u), Some(true));
        assert_eq!(l.alpha.f32(&u), Some(0.3));
        let fx = &n.effects[0];
        assert_eq!(fx.visible.flag(&u), Some(false));
        let pass = &fx.passes[0];
        assert_eq!(pass.combos["NOISE"], 3);
        assert_eq!(pass.constants["amplitude"].f32(&u), Some(0.125));
        assert_eq!(pass.textures, vec![Some("noise/perlin".into()), None]);
        let unknown = s.unknown_fields();
        for want in [
            "metadata_v9",
            "camera.tilt",
            "general.holo_mode",
            "objects[0].mystery_knob",
            "objects[0].effects[0].passes[0].sparkle",
        ] {
            assert!(unknown.iter().any(|k| k == want), "{want} missing from {unknown:?}");
        }
        assert!(!unknown.iter().any(|k| k.contains("alpha") || k.contains("scale")));
    }

    #[test]
    fn conditional_visibility_switches_between_layers() {
        let s = Scene::parse(
            r#"{ "objects": [
            { "id": 30, "name": "Dawn", "image": "models/dawn.json",
              "visible": { "user": { "name": "time_of_day", "condition": "3" }, "value": false } },
            { "id": 31, "name": "Dusk", "image": "models/dusk.json",
              "visible": { "user": { "name": "time_of_day", "condition": "5" }, "value": true } }
        ] }"#,
        )
        .unwrap();
        let mut u = UserValues::default();
        let vis = |u: &UserValues| (s.nodes[0].visible.flag(u), s.nodes[1].visible.flag(u));
        assert_eq!(vis(&u), (Some(false), Some(true)), "unset: written values");
        u.set("time_of_day", json!(3));
        assert_eq!(vis(&u), (Some(true), Some(false)));
        u.set("time_of_day", json!("5"));
        assert_eq!(vis(&u), (Some(false), Some(true)));
        u.set("time_of_day", json!("9"));
        assert_eq!(vis(&u), (Some(false), Some(false)));
    }

    #[test]
    fn camera_relative_sprite_is_an_image_layer() {
        let s = Scene::parse(
            r#"{ "objects": [{ "id": 44, "name": "moon", "camerarelative": "1", "origin": "0.4 0.8 -2",
                 "sprite": "materials/sprites/moonglow.json" }] }"#,
        )
        .unwrap();
        let l = image_of(&s.nodes[0]);
        assert!(l.sprite && l.camera_relative);
        assert_eq!(l.model, "materials/sprites/moonglow.json");
        assert_eq!(s.nodes[0].origin.vec3(&UserValues::default()), Some([0.4, 0.8, -2.0]));
    }

    #[test]
    fn camera_object_is_a_camera_node() {
        let s = Scene::parse(
            r#"{ "objects": [{ "id": 443, "name": "", "camera": "default", "origin": "0 0 6",
                 "fov": { "user": "lens", "value": 50.0 }, "path": "scripts/camera_paths_443.json" }] }"#,
        )
        .unwrap();
        let NodeKind::Camera { fov } = &s.nodes[0].kind else { panic!("{:?}", s.nodes[0].kind) };
        assert_eq!(fov.user_key(), Some("lens"));
        assert_eq!(fov.f32(&UserValues::default()), Some(50.0));
        assert_eq!(s.nodes[0].origin.vec3(&UserValues::default()), Some([0.0, 0.0, 6.0]));
    }

    #[test]
    fn text_padding_scalar_or_pair_and_row_limits() {
        let s = Scene::parse(
            r#"{ "objects": [
            { "id": 1, "name": "a", "text": "Mon 07", "padding": "18.5 6.25",
              "limitrows": true, "maxrows": 2, "limitwidth": false, "maxwidth": 300 },
            { "id": 2, "name": "b", "text": { "script": "export function update(){return 'x'}", "value": "07:45" },
              "padding": 11, "font": "fonts/a.ttf", "pointsize": { "user": "sz", "value": 40 },
              "image": null }
        ] }"#,
        )
        .unwrap();
        let a = text_of(&s.nodes[0]);
        let b = text_of(&s.nodes[1]);
        assert_eq!(a.padding, [18.5, 6.25]);
        assert_eq!(b.padding, [11.0, 11.0]);
        assert_eq!(a.max_rows, Some(2));
        assert!(a.max_width.is_none());
        let mut u = UserValues::default();
        u.set("sz", json!(12));
        assert_eq!(b.point_size.f32(&u), Some(12.0));
        assert_eq!(b.text.text(&u).as_deref(), Some("07:45"));
        assert!(b.text.script.is_some());
        assert!(s.nodes[1].extra.is_empty(), "{:?}", s.nodes[1].extra);
    }

    #[test]
    fn particles_with_instance_overrides() {
        let s = Scene::parse(
            r#"{ "objects": [
            { "id": 3, "name": "rain", "particle": "particles/rain.json",
              "instanceoverride": { "id": 99, "alpha": 0.25, "rate": "2.0", "speed": { "user": "spd", "value": 0.5 },
                                    "colorn": "1 0.5 0", "controlpoint1": "10 20 0" } },
            { "id": 4, "name": "leaves", "particle": "particles/leaves.json", "instanceoverride": null,
              "parent": 3 },
            { "id": 5, "name": "embers", "particle": "particles/embers.json",
              "instanceoverride": { "color": "255 0 0", "count": 3 } }
        ] }"#,
        )
        .unwrap();
        let tune = |i: usize, u: &UserValues| match &s.nodes[i].kind {
            NodeKind::Particles(p) => p.tuning(u),
            k => panic!("{k:?}"),
        };
        let mut u = UserValues::default();
        let t = tune(0, &u);
        assert_eq!((t.alpha, t.rate, t.speed, t.size), (0.25, 2.0, 0.5, 1.0));
        assert_eq!(t.color, Some([1.0, 0.5, 0.0]));
        assert_eq!(t.control_points[&1], [10.0, 20.0, 0.0]);
        u.set("spd", json!(3));
        assert_eq!(tune(0, &u).speed, 3.0);
        let leaves = tune(1, &u);
        assert_eq!((leaves.count, leaves.color), (1.0, None));
        assert_eq!(s.nodes[1].parent, Some(3));
        let embers = tune(2, &u);
        assert_eq!((embers.count, embers.color), (3.0, Some([1.0, 0.0, 0.0])));
    }

    #[test]
    fn sound_light_model_group_and_puppet_nodes() {
        let s = Scene::parse(
            r#"{ "objects": [
            { "id": 1, "name": "music", "sound": ["sounds/a.mp3"], "playbackmode": "random",
              "volume": { "user": "vol", "value": 0.78 }, "mintime": 1, "maxtime": 5, "startsilent": false },
            { "id": 2, "name": "lamp", "light": "point", "color": { "user": "lc", "value": "1 0.5 0" },
              "intensity": { "script": "x", "value": 2 }, "radius": 300, "cascadedistance0": 3, "cascadedistance1": 10 },
            { "id": 3, "name": "statue", "model": "models/statue.mdl", "image": null },
            { "id": 4, "name": "group", "origin": "1 2 3", "image": null, "model": null, "solid": true,
              "effects": [{ "file": "effects/lightshafts/effect.json", "passes": [] }] },
            { "id": 5, "name": "girl", "image": "models/girl.json", "attachment": "head", "parent": 4,
              "animationlayers": [{ "id": 7, "name": "Idle", "animation": 281, "rate": 1.5, "blend": 1.0,
                                    "additive": false, "visible": true }],
              "instance": { "id": 9, "combos": { "version": 2 }, "textures": ["util/white"],
                            "usertextures": [{ "name": "$mediaThumbnail", "type": "system" }] },
              "config": { "passthrough": true }, "locktransforms": true, "depthtest": "disabled", "ledsource": true, "parallaxDepth": "0.5 0.5" }
        ] }"#,
        )
        .unwrap();
        let u = UserValues::default();
        match &s.nodes[0].kind {
            NodeKind::Sound(snd) => {
                assert_eq!(snd.files, vec!["sounds/a.mp3"]);
                assert_eq!(snd.playback, "random");
                assert_eq!(snd.volume.user_key(), Some("vol"));
                assert_eq!(snd.max_time, 5.0);
            }
            k => panic!("{k:?}"),
        }
        match &s.nodes[1].kind {
            NodeKind::Light(l) => {
                assert_eq!(l.kind, "point");
                assert_eq!(l.color.color(&u), Some([1.0, 0.5, 0.0]));
                assert_eq!(l.intensity.f32(&u), Some(2.0));
                assert_eq!(l.cascade_distances, vec![3.0, 10.0]);
            }
            k => panic!("{k:?}"),
        }
        assert_eq!(s.nodes[2].kind, NodeKind::Model { path: "models/statue.mdl".into() });
        assert_eq!(s.nodes[3].kind, NodeKind::Group);
        assert!(s.nodes[3].extra.is_empty());
        assert!(s.nodes[3].solid && s.nodes[3].effects.len() == 1, "effect-only group keeps its effects");
        let girl = &s.nodes[4];
        let l = image_of(girl);
        assert_eq!(girl.attachment.as_deref(), Some("head"));
        assert_eq!(l.puppet_layers[0].animation, 281);
        assert_eq!(l.puppet_layers[0].rate, 1.5);
        let inst = l.material_override.as_ref().unwrap();
        assert_eq!(inst.combos["version"], 2);
        assert_eq!(inst.user_textures[0].as_ref().unwrap().name, "$mediaThumbnail");
        assert!(l.passthrough && l.led_source);
        assert_eq!(l.depth_test, Some(false));
        assert_eq!(girl.parallax_depth, [0.5, 0.5]);
        assert!(girl.extra.is_empty(), "{:?}", girl.extra);
        assert_eq!(s.node(5).map(|n| n.name.as_str()), Some("girl"));
    }

    #[test]
    fn malformed_objects_are_isolated_and_jsonc_accepted() {
        let raw = "\u{feff}{\n  // Workshop comment\n  \"general\": { \"orthogonalprojection\": { \"width\": \"1920\", \"height\": 1080.0, }, \"clearenabled\": null },\n  \"objects\": [\n    { \"id\": 1, \"name\": \"Valid\", \"image\": \"models/bg.json\", },\n    \"completely_alien_future_node\",\n    42,\n    { \"name\": \"no id\", \"effects\": [ { \"passes\": [] }, \"junk\" ], \"image\": \"m.json\" },\n    { \"id\": \"7\", \"name\": \"string id\", \"effects\": { \"file\": \"effects/x.json\" }, \"image\": \"m.json\" },\n  ],\n}";
        let s = Scene::parse(raw).unwrap();
        assert_eq!(s.nodes.len(), 3);
        assert_eq!(s.nodes[0].name, "Valid");
        assert_eq!(s.general.ortho_size, Some([1920, 1080]));
        assert!(s.general.clear_enabled);
        assert!(s.nodes[1].id < 0);
        assert!(s.nodes[1].effects.is_empty());
        assert_eq!(s.nodes[2].id, 7);
        assert_eq!(s.nodes[2].effects.len(), 1, "lone effect object is a list of one");
        assert_eq!(s.warnings.len(), 5, "{:?}", s.warnings);
        assert!(matches!(Scene::parse("[]"), Err(SceneError::NotAnObject)));
        assert!(matches!(Scene::parse("{ nope"), Err(SceneError::Json(_))));
        let empty = Scene::parse("{}").unwrap();
        assert!(empty.nodes.is_empty() && empty.general.ortho_size.is_none());
        assert_eq!(empty.camera.up, [0.0, 1.0, 0.0]);
    }
}
