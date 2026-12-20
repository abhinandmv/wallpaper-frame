//! Live2D Cubism 3/4/5 models: our own clean-room loader, animator and
//! Direct3D 11 renderer (no Live2D SDK code or binaries).
//!
//! ```no_run
//! # fn demo(device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
//! #         ctx: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
//! #         target: &windows::Win32::Graphics::Direct3D11::ID3D11RenderTargetView) -> Result<(), Box<dyn std::error::Error>> {
//! use wf_live2d::{Input, Model, ModelState, Renderer};
//! let model = Model::load("hiyori/hiyori.model3.json")?;
//! let mut state = ModelState::new(&model);
//! let mut renderer = Renderer::new(device, &model)?;
//! state.update(1.0 / 60.0, &Input { look_at: Some([0.2, 0.1]), click: None });
//! renderer.render(ctx, &state, target, 1920, 1080, Some([0.0, 0.0, 0.0]))?;
//! # Ok(()) }
//! ```

use std::fmt;
use std::path::PathBuf;

pub mod d3d11;
pub mod layers;
pub mod model;
pub mod moc;
pub mod motion;
pub mod physics;
pub mod rig;
pub mod view;

#[cfg(test)]
mod tests;

pub use d3d11::Renderer;
pub use model::{Behaviour, HitArea, Input, Model, ModelState};
pub use moc::{BlendMode, Moc, MocError, MocVersion};
pub use motion::{Motion, Priority};
pub use rig::Snapshot;
pub use view::{fit, parse_color, unproject, Bounds};

/// Why a model could not be loaded.
#[derive(Debug)]
pub enum Error {
    /// A required file could not be read.
    Io { path: PathBuf, source: std::io::Error },
    /// `model3.json` is not valid JSON.
    Json { path: PathBuf, source: serde_json::Error },
    /// The moc3 file is corrupt or unsupported.
    Moc(MocError),
    /// A texture could not be decoded.
    Texture(wf_images::ImageError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Error::Json { path, source } => write!(f, "bad JSON in {}: {source}", path.display()),
            Error::Moc(e) => e.fmt(f),
            Error::Texture(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Json { source, .. } => Some(source),
            Error::Moc(e) => Some(e),
            Error::Texture(e) => Some(e),
        }
    }
}
