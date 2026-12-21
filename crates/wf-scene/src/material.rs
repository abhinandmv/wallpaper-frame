//! Materials (`materials/*.json`), effects (`effects/*/effect.json`) and model
//! descriptors (`models/*.json`).

use crate::coerce::{Fields, text};
use crate::prop::{Prop, UserValues};
use crate::{SceneError, root_object};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A texture slot filled by the engine at runtime (e.g. `$mediaThumbnail`).
#[derive(Debug, Clone, PartialEq)]
pub struct UserTexture {
    pub name: String,
    pub kind: String,
}

/// One draw pass of a material.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MaterialPass {
    pub shader: Option<String>,
    /// `normal`, `translucent`, `additive`, ...
    pub blending: String,
    /// `nocull`, `normal`, ...
    pub cull: String,
    pub depth_test: bool,
    pub depth_write: bool,
    /// Texture per slot; `None` keeps whatever the slot already has.
    pub textures: Vec<Option<String>>,
    pub combos: BTreeMap<String, i64>,
    pub constants: BTreeMap<String, Prop>,
    /// User-setting key → shader constant it feeds.
    pub user_shader_values: BTreeMap<String, String>,
    pub user_textures: Vec<Option<UserTexture>>,
    pub extra: Map<String, Value>,
}

/// A material: an ordered list of passes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Material {
    pub passes: Vec<MaterialPass>,
    pub extra: Map<String, Value>,
}

/// Feeds an input of an effect pass from a named buffer (`previous` = the layer so far).
#[derive(Debug, Clone, PartialEq)]
pub struct Bind {
    pub name: String,
    pub index: u32,
}

/// One step of an effect.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectStep {
    /// Draw `material`, sampling `binds`, into `target` (or the layer when `None`).
    Draw {
        material: String,
        target: Option<String>,
        binds: Vec<Bind>,
        compose: bool,
    },
    /// A buffer operation such as `copy` from `source` to `target`.
    Command {
        command: String,
        source: Option<String>,
        target: Option<String>,
    },
}

/// An off-screen buffer an effect renders into.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderTarget {
    pub name: String,
    /// Divisor of the layer size (2 = half size).
    pub scale: f32,
    pub format: String,
    /// Fixed pixel size, overriding `scale`.
    pub size: Option<[u32; 2]>,
    pub unique: bool,
    pub repeat: bool,
    pub fit: Option<i64>,
}

/// A multi-pass image effect.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Effect {
    pub name: String,
    pub group: Option<String>,
    pub steps: Vec<EffectStep>,
    pub targets: Vec<RenderTarget>,
    pub dependencies: Vec<String>,
    pub extra: Map<String, Value>,
}

/// A model descriptor: what an image layer's `image` path points at.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelDesc {
    pub material: Option<String>,
    pub autosize: bool,
    /// Skeleton/puppet file for puppet-warped layers.
    pub puppet: Option<String>,
    pub size: Option<[f32; 2]>,
    pub crop_offset: Option<[f32; 2]>,
    pub solid_layer: bool,
    pub passthrough: bool,
    pub fullscreen: bool,
    pub no_padding: bool,
    pub instanced: bool,
    pub extra: Map<String, Value>,
}

pub(crate) fn slots(list: Vec<Value>) -> Vec<Option<String>> {
    list.iter().map(text).collect()
}

pub(crate) fn user_textures(list: Vec<Value>) -> Vec<Option<UserTexture>> {
    list.iter()
        .map(|v| {
            let m = v.as_object()?;
            Some(UserTexture {
                name: m.get("name").and_then(text)?,
                kind: m.get("type").and_then(text).unwrap_or_default(),
            })
        })
        .collect()
}

pub(crate) fn combos(m: Map<String, Value>) -> BTreeMap<String, i64> {
    m.into_iter()
        .filter_map(|(k, v)| Some((k, crate::coerce::integer(&v)?)))
        .collect()
}

pub(crate) fn constants(m: Map<String, Value>) -> BTreeMap<String, Prop> {
    m.into_iter()
        .map(|(k, v)| (k, Prop::parse(Some(v), Value::Null)))
        .collect()
}

/// `"enabled"` / `"disabled"` or any flag shape.
pub(crate) fn switch(v: Option<Value>) -> Option<bool> {
    match v? {
        Value::String(s) if s.eq_ignore_ascii_case("enabled") => Some(true),
        Value::String(s) if s.eq_ignore_ascii_case("disabled") => Some(false),
        other => crate::coerce::flag(&other),
    }
}

impl MaterialPass {
    fn read(v: Value) -> Option<MaterialPass> {
        let mut f = Fields::of(v)?;
        Some(MaterialPass {
            shader: f.text("shader"),
            blending: f.text("blending").unwrap_or_else(|| "normal".into()),
            cull: f.text("cullmode").or_else(|| f.text("culling")).unwrap_or_else(|| "nocull".into()),
            depth_test: switch(f.take("depthtest")).unwrap_or(false),
            depth_write: switch(f.take("depthwrite")).unwrap_or(false),
            textures: slots(f.list("textures")),
            combos: combos(f.map("combos")),
            constants: constants(f.map("constantshadervalues")),
            user_shader_values: f
                .map("usershadervalues")
                .into_iter()
                .filter_map(|(k, v)| Some((k, text(&v)?)))
                .collect(),
            user_textures: user_textures(f.list("usertextures")),
            extra: f.rest(),
        })
    }
}

impl Material {
    pub fn parse(text: &str) -> Result<Material, SceneError> {
        let mut f = Fields(root_object(text)?);
        Ok(Material {
            passes: f.list("passes").into_iter().filter_map(MaterialPass::read).collect(),
            extra: f.rest(),
        })
    }
}

impl Effect {
    pub fn parse(text: &str) -> Result<Effect, SceneError> {
        let mut f = Fields(root_object(text)?);
        let steps = f
            .list("passes")
            .into_iter()
            .filter_map(|p| {
                let mut p = Fields::of(p)?;
                if let Some(command) = p.text("command") {
                    return Some(EffectStep::Command {
                        command,
                        source: p.text("source"),
                        target: p.text("target"),
                    });
                }
                Some(EffectStep::Draw {
                    material: p.text("material")?,
                    target: p.text("target"),
                    binds: p
                        .list("bind")
                        .into_iter()
                        .filter_map(|b| {
                            let mut b = Fields::of(b)?;
                            Some(Bind { name: b.text("name")?, index: b.int("index")?.max(0) as u32 })
                        })
                        .collect(),
                    compose: p.flag("compose").unwrap_or(false),
                })
            })
            .collect();
        let targets = f
            .list("fbos")
            .into_iter()
            .filter_map(|t| {
                let mut t = Fields::of(t)?;
                let w = t.int("width");
                let h = t.int("height");
                Some(RenderTarget {
                    name: t.text("name")?,
                    scale: t.f32("scale").filter(|s| *s > 0.0).unwrap_or(1.0),
                    format: t.text("format").unwrap_or_else(|| "rgba8888".into()),
                    size: w.zip(h).map(|(w, h)| [w.max(1) as u32, h.max(1) as u32]),
                    unique: t.flag("unique").unwrap_or(false),
                    repeat: t.text("uvs").as_deref() == Some("repeat"),
                    fit: t.int("fit"),
                })
            })
            .collect();
        Ok(Effect {
            name: f.text("name").unwrap_or_default(),
            group: f.text("group"),
            steps,
            targets,
            dependencies: f.texts("dependencies"),
            extra: f.rest(),
        })
    }
}

impl ModelDesc {
    pub fn parse(text: &str) -> Result<ModelDesc, SceneError> {
        let mut f = Fields(root_object(text)?);
        let w = f.f32("width");
        let h = f.f32("height");
        Ok(ModelDesc {
            material: f.text("material"),
            autosize: f.flag("autosize").unwrap_or(false),
            puppet: f.text("puppet"),
            size: w.zip(h).map(|(w, h)| [w, h]),
            crop_offset: f.vec("cropoffset", [0.0; 2]),
            solid_layer: f.flag("solidlayer").unwrap_or(false),
            passthrough: f.flag("passthrough").unwrap_or(false),
            fullscreen: f.flag("fullscreen").unwrap_or(false),
            no_padding: f.flag("nopadding").unwrap_or(false),
            instanced: f.flag("instanced").unwrap_or(false),
            extra: f.rest(),
        })
    }
}

/// Writes each user setting a pass routes through `usershadervalues` into the constant it
/// feeds. Settings without a user value leave their constant as it was.
pub fn bind_user_settings(
    routes: &BTreeMap<String, String>,
    user: &UserValues,
    constants: &mut BTreeMap<String, Value>,
) {
    let resolved = routes
        .iter()
        .filter_map(|(setting, target)| Some((target.clone(), user.get(setting)?.clone())));
    constants.extend(resolved);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn effect_with_render_targets_binds_and_copy_command() {
        let e = Effect::parse(
            r#"{
            "version": 2, "name": "haze", "group": "atmosphere",
            "passes": [
                { "material": "materials/haze_shrink.json",
                  "target": "tmp_small", "bind": [{ "name": "previous", "index": 0 }] },
                { "command": "copy", "source": "tmp_small", "target": "tmp_keep" },
                { "material": "materials/haze_merge.json",
                  "bind": [{ "name": "tmp_small", "index": 2 }, { "name": "previous", "index": "3" }] }
            ],
            "fbos": [
                { "name": "tmp_small", "scale": 4, "format": "rgba16f" },
                { "name": "grain", "width": 128, "height": 64, "format": "r8", "uvs": "repeat" },
            ],
            "dependencies": ["materials/haze_merge.json", "shaders/haze.frag"],
        }"#,
        )
        .unwrap();
        assert_eq!(e.steps.len(), 3);
        let EffectStep::Draw { target, .. } = &e.steps[0] else { panic!() };
        assert_eq!(target.as_deref(), Some("tmp_small"));
        assert!(matches!(&e.steps[1], EffectStep::Command { command, .. } if command == "copy"));
        let EffectStep::Draw { binds, target, .. } = &e.steps[2] else { panic!() };
        assert_eq!(binds[1], Bind { name: "previous".into(), index: 3 });
        assert!(target.is_none());
        assert_eq!((e.name.as_str(), e.group.as_deref()), ("haze", Some("atmosphere")));
        assert_eq!(e.targets[0].scale, 4.0);
        assert_eq!(e.targets[1].size, Some([128, 64]));
        assert!(e.targets[1].repeat);
        assert_eq!(e.dependencies.len(), 2);
    }

    #[test]
    fn material_with_comments_keeps_url_slashes() {
        let m = Material::parse(
            r#"{
            "passes": [{
                "blending": "additive", // why: glow sprite
                "shader": "sparkle",
                // full line comment
                "depthtest": "disabled", "depthwrite": "enabled", "cullmode": "nocull",
                "textures": [null, "https://cdn.example.test//double/slash"],
                "combos": { "LAYERS": "4" },
                "constantshadervalues": { "twinkle": { "user": "twinkle_rate", "value": 0.75 } },
                "usershadervalues": { "accent": "glowcolor" },
                "usertextures": [null, { "name": "$mediaThumbnail", "type": "system" }],
                "alphawriting": true
            }]
        }"#,
        )
        .unwrap();
        let p = &m.passes[0];
        assert_eq!((p.shader.as_deref(), p.blending.as_str()), (Some("sparkle"), "additive"));
        assert_eq!(p.textures, vec![None, Some("https://cdn.example.test//double/slash".into())]);
        assert!(!p.depth_test && p.depth_write);
        assert_eq!(p.combos["LAYERS"], 4);
        assert_eq!(p.constants["twinkle"].user_key(), Some("twinkle_rate"));
        assert_eq!(p.user_shader_values["accent"], "glowcolor");
        assert_eq!(p.user_textures[1].as_ref().unwrap().name, "$mediaThumbnail");
        assert!(p.extra.contains_key("alphawriting"));
    }

    #[test]
    fn user_shader_values_route_settings_to_constants() {
        let mut map = BTreeMap::new();
        map.insert("accent".to_string(), "glowcolor".to_string());
        map.insert("wobble".to_string(), "amplitude".to_string());
        map.insert("unset_setting".to_string(), "untouched".to_string());
        let mut user = UserValues::default();
        user.set("accent", json!("0.3 0.9 0.6"));
        user.set("wobble", json!(14));
        let mut constants = BTreeMap::new();
        constants.insert("untouched".to_string(), json!(1));
        bind_user_settings(&map, &user, &mut constants);
        assert_eq!(constants["glowcolor"], json!("0.3 0.9 0.6"));
        assert_eq!(constants["amplitude"], json!(14));
        assert_eq!(constants["untouched"], json!(1));
    }

    #[test]
    fn model_descriptor() {
        let m = ModelDesc::parse(r#"{ "autosize": true, "material": "materials/a.json", "puppet": "models/a_puppet.mdl", "width": 100, "height": "50", "cropoffset": "1 2" }"#).unwrap();
        assert_eq!(m.material.as_deref(), Some("materials/a.json"));
        assert!(m.autosize);
        assert_eq!(m.puppet.as_deref(), Some("models/a_puppet.mdl"));
        assert_eq!(m.size, Some([100.0, 50.0]));
        assert_eq!(m.crop_offset, Some([1.0, 2.0]));
        assert!(matches!(ModelDesc::parse("[1]"), Err(SceneError::NotAnObject)));
    }
}
