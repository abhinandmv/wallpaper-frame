//! Direct3D 11 renderer for Wallpaper Engine scenes.
//!
//! ```no_run
//! # fn main() -> Result<(), wf_render::RenderError> {
//! let (device, _ctx) = wf_render::create_device()?;
//! let opts = wf_render::LoadOptions { width: 1280, height: 720, ..Default::default() };
//! let mut scene = wf_render::SceneRenderer::load(&device, "C:/wallpapers/123".as_ref(), opts)?;
//! scene.update(1.0 / 60.0, &wf_render::FrameInputs::default());
//! scene.capture()?.save_png("frame.png").ok();
//! # Ok(()) }
//! ```
//!
//! How a frame is built:
//! - Nodes are drawn in scene order into an RGBA8 canvas the size of the output. Ortho scenes
//!   are cover-fitted (cropped, never letterboxed); scenes without an orthographic projection
//!   use a perspective camera from `camera` + `general.fov`.
//! - Image layers draw their material (shader through wf-shader, textures straight from .tex
//!   with block-compressed data uploaded as-is). With effects, the layer is first drawn into a
//!   pooled buffer, each effect pass ping-pongs between buffers (plus the effect's own named
//!   buffers), and the result is composed onto the canvas with the layer's transform/blending.
//! - `_rt_FullFrameBuffer` reads a copy of the canvas, refreshed only when something drew since.
//! - Properties follow user settings, keyframes and SceneScripts every `update`.
//! - Text renders through DirectWrite. Particles run on `wf-particles` and puppets/models on
//!   `wf-puppet` (apps can swap in their own, see [`extend`]). Video textures decode with
//!   Media Foundation and follow scene time.
//!
//! Assets resolve from the wallpaper's `scene.pkg`, then its folder, then the stock assets.

mod assets;
mod builtin;
mod compare;
mod draw;
pub mod extend;
mod gpu;
mod image;
mod math;
mod program;
mod renderer;
mod text;
mod texture;
mod video;

pub use assets::{find_stock_assets, installed_stock_assets, stock_assets_copy};
pub use compare::{Comparison, compare};
pub use extend::{BoneMatrix, ParticleInstance, ParticleRequest, ParticleSimulator, PoseRequest, Poser};
pub use gpu::create_device;
pub use image::{Rgba, decode as decode_image, encode_png};
pub use math::Mat4;
pub use renderer::{FrameInputs, LoadOptions, LoadReport, Quality, SceneRenderer, SoundSpec};
pub use text::{TextRenderer, TextStyle};
pub use texture::{SpriteFrameUv, sprite_frame};
pub use wf_script::{CursorKind, MediaEvent, MediaProperties, PlaybackState};

/// Reads an RGBA8/BGRA8 texture back as RGBA (uses the device's immediate context).
pub fn read_texture(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    texture: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
) -> Result<Rgba, RenderError> {
    // SAFETY: returns the device's immediate context.
    let ctx = unsafe { device.GetImmediateContext()? };
    let (width, height, pixels) = gpu::read_rgba(device, &ctx, texture)?;
    Ok(Rgba { width, height, pixels })
}

#[derive(Debug)]
pub enum RenderError {
    /// A file is missing or malformed.
    Asset(String),
    /// Shader translation or compilation failed.
    Shader(String),
    /// Direct3D refused something.
    Gpu(String),
    Text(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::Asset(m) => write!(f, "asset: {m}"),
            RenderError::Shader(m) => write!(f, "shader: {m}"),
            RenderError::Gpu(m) => write!(f, "gpu: {m}"),
            RenderError::Text(m) => write!(f, "text: {m}"),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<windows_core::Error> for RenderError {
    fn from(e: windows_core::Error) -> Self {
        RenderError::Gpu(e.to_string())
    }
}
