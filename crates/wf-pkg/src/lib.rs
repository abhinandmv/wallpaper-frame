//! Readers for Wallpaper Engine scene assets.
//!
//! * [`pkg`] — `scene.pkg` archives (`PKGV0001`..`PKGV0024`).
//! * [`tex`] — `.tex` textures (raw, block-compressed, LZ4, embedded image/video, sprite sheets).
//! * [`mdl`] — `.mdl` meshes, skeletons and animation clips.
//! * [`lz4`] / [`dxt`] — the small codecs the texture reader needs.
//!
//! Pure Rust, no platform APIs, no third-party crates.

mod error;
mod read;

pub mod dxt;
pub mod lz4;
pub mod mdl;
pub mod pkg;
pub mod tex;

pub use error::{AssetError, Result};
pub use mdl::Model;
pub use pkg::{Archive, ArchiveBuilder};
pub use tex::Texture;
