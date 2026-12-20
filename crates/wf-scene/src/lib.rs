//! Typed, renderer-friendly model of Wallpaper Engine scene descriptions.
//!
//! Everything here is pure: text in, plain Rust values out. Input JSON may carry
//! comments and trailing commas, values arrive in many shapes (`"1 2 3"`, arrays,
//! numbers as strings, `{ "value": .. }` wrappers) and are normalised. A broken
//! scene object is skipped with a warning instead of failing the whole scene, and
//! fields we do not model are kept in per-object `extra` maps for diagnostics.

mod coerce;
mod material;
mod particle;
mod prop;
mod scene;
mod timeline;

pub use coerce::{color, flag, integer, number, numbers, text, texts, vector};
pub use material::{
    Bind, Effect, EffectStep, Material, MaterialPass, ModelDesc, RenderTarget, UserTexture,
    apply_user_shader_values,
};
pub use particle::{ChildSystem, ControlPoint, Emitter, EmitterShape, Module, ParticleSystem};
pub use prop::{Prop, Script, UserBinding, UserValues};
pub use scene::{
    Camera, EffectLayer, EffectPass, General, ImageLayer, LightNode, Node, NodeKind,
    ParticleNode, ParticleTuning, PuppetLayer, Scene, SoundNode, TextNode,
};
pub use timeline::{Key, Playback, Timeline};

/// Why a document could not be read at all.
#[derive(Debug)]
pub enum SceneError {
    Json(serde_json::Error),
    /// The document parsed but its root is not a JSON object.
    NotAnObject,
}

impl std::fmt::Display for SceneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SceneError::Json(e) => write!(f, "bad json: {e}"),
            SceneError::NotAnObject => f.write_str("document root is not a JSON object"),
        }
    }
}

impl std::error::Error for SceneError {}

/// Parses relaxed JSON and insists on an object root.
pub(crate) fn root_object(
    text: &str,
) -> Result<serde_json::Map<String, serde_json::Value>, SceneError> {
    match wf_library::parse_relaxed(text).map_err(SceneError::Json)? {
        serde_json::Value::Object(m) => Ok(m),
        _ => Err(SceneError::NotAnObject),
    }
}
