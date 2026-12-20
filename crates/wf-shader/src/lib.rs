//! Translates Wallpaper Engine shaders (a GLSL dialect with engine macros and annotations) to
//! HLSL Shader Model 5 and compiles them with `D3DCompile` for our Direct3D 11 renderer.
//!
//! ```no_run
//! # fn main() -> Result<(), wf_shader::ShaderError> {
//! let opts = wf_shader::TranslateOptions::default();
//! let cache = wf_shader::ShaderCache::new(wf_shader::ShaderCache::default_dir());
//! let program = cache.program("void main() {}", "void main() {}", &opts)?;
//! println!("{} bytes of vertex bytecode", program.bytecode.vertex.len());
//! # Ok(()) }
//! ```
//!
//! Conventions the renderer must follow:
//! - Each stage has one cbuffer at `b0` (`Translated::vertex_constants` / `pixel_constants`,
//!   byte offsets per uniform). Matrices are `row_major`: upload the row-vector matrix `M`
//!   (clip = pos × M, as WE's `mul(v, M)` expects) row by row. Arrays use a 16-byte stride.
//! - Texture `g_TextureN` binds at `tN` with its sampler at `sN`; others get the free slots.
//! - Vertex inputs: `Translated::inputs` (semantic name + index) for the input layout.

mod compile;
mod lex;
mod preprocess;
mod translate;

pub use compile::{Bytecode, Program, ShaderCache, compile};
pub use translate::TEXTURE_FORMAT_DEFINES;

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Bumped whenever generated HLSL changes; part of the cache key.
pub const TRANSLATOR_VERSION: u32 = 1;

#[derive(Debug)]
pub enum ShaderError {
    Preprocess(String),
    Translate(String),
    /// D3DCompile failed; carries the stage and compiler log.
    Compile { stage: &'static str, log: String },
    Io(std::io::Error),
}

impl std::fmt::Display for ShaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShaderError::Preprocess(m) => write!(f, "preprocess: {m}"),
            ShaderError::Translate(m) => write!(f, "translate: {m}"),
            ShaderError::Compile { stage, log } => write!(f, "compile {stage}: {log}"),
            ShaderError::Io(e) => write!(f, "io: {e}"),
        }
    }
}

impl std::error::Error for ShaderError {}

impl From<std::io::Error> for ShaderError {
    fn from(e: std::io::Error) -> Self {
        ShaderError::Io(e)
    }
}

/// How the pixel shader's colour output is post-processed (for blend modes that need it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AlphaOutput {
    #[default]
    Straight,
    /// rgb *= a (screen / multiply / lighten style blending).
    Premultiplied,
    /// rgb = lerp(1, rgb, a) (darken style blending).
    MixToWhite,
}

#[derive(Clone, Debug)]
pub struct TranslateOptions {
    /// Combo values; override `// [COMBO]` defaults. Also used for engine values like `BONECOUNT`.
    pub combos: BTreeMap<String, i64>,
    /// Searched in order for `#include` (after the including file's own folder):
    /// typically the wallpaper's folder, then `assets\shaders`.
    pub include_dirs: Vec<PathBuf>,
    pub alpha_output: AlphaOutput,
    /// Value of `SHADERVERSION`.
    pub shader_version: i64,
}

impl Default for TranslateOptions {
    fn default() -> Self {
        TranslateOptions { combos: BTreeMap::new(), include_dirs: Vec::new(), alpha_output: AlphaOutput::Straight, shader_version: 62 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComboInfo {
    pub name: String,
    pub default: i64,
    /// The full `// [COMBO] {...}` JSON.
    pub annotation: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UniformField {
    pub name: String,
    /// HLSL type, e.g. `float3`, `float4x4`.
    pub hlsl_type: String,
    pub array_len: Option<u32>,
    /// Byte offset in the stage cbuffer.
    pub offset: u32,
    /// Bytes occupied (arrays: up to the end of the last element).
    pub size: u32,
    pub material: Option<String>,
    pub label: Option<String>,
    pub default: Option<serde_json::Value>,
    pub range: Option<(f64, f64)>,
    pub annotation: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConstantBuffer {
    pub fields: Vec<UniformField>,
    /// Total size, a multiple of 16.
    pub size: u32,
}

impl ConstantBuffer {
    pub fn field(&self, name: &str) -> Option<&UniformField> {
        self.fields.iter().find(|f| f.name == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureKind {
    Texture2D,
    /// Texture2D sampled with a comparison sampler (shadow maps).
    Comparison,
    Texture3D,
    Cube,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextureBinding {
    pub name: String,
    /// Both the `t` and the `s` register.
    pub slot: u32,
    pub kind: TextureKind,
    /// Annotation `default`, e.g. `_rt_FullFrameBuffer` or `util/noise`.
    pub default: Option<String>,
    /// Combo set to 1 when a texture is bound here.
    pub combo: Option<String>,
    pub material: Option<String>,
    pub label: Option<String>,
    pub annotation: Option<serde_json::Value>,
    pub in_vertex: bool,
    pub in_pixel: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VertexInput {
    pub name: String,
    pub semantic: String,
    pub semantic_index: u32,
    pub hlsl_type: String,
}

#[derive(Clone, Debug)]
pub struct Translated {
    /// Entry point `wf_vs_main`, target `vs_5_0`.
    pub vertex_hlsl: String,
    /// Entry point `wf_ps_main`, target `ps_5_0`.
    pub pixel_hlsl: String,
    pub vertex_constants: ConstantBuffer,
    pub pixel_constants: ConstantBuffer,
    pub textures: Vec<TextureBinding>,
    pub inputs: Vec<VertexInput>,
    pub combos: Vec<ComboInfo>,
    /// `#require` names (e.g. `LightingV1`).
    pub requires: Vec<String>,
}

/// Translates a vertex + fragment shader pair to HLSL.
pub fn translate(vertex: &str, fragment: &str, opts: &TranslateOptions) -> Result<Translated, ShaderError> {
    translate::translate(vertex, fragment, opts)
}

#[cfg(test)]
mod tests;
