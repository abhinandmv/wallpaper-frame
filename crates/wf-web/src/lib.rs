//! Web (HTML/JS) wallpapers hosted in Microsoft Edge WebView2.
//!
//! - [`serve`]: private-origin file serving (path safety, MIME types, byte ranges).
//! - [`props`]: project.json user properties in the shape web wallpapers expect.
//! - [`shim`]: the Wallpaper Engine–compatible page bridge and the calls sent to it.
//! - [`WebWallpaper`]: the WebView2 host itself.

pub mod props;
pub mod serve;
pub mod shim;
mod view;

pub use props::{
    color_to_hex, hex_to_color, normalize_property, properties_from_project, strip_label_tags,
};
pub use shim::{MediaEvent, Playback};
pub use view::{WebError, WebOptions, WebResult, WebWallpaper, default_data_dir, runtime_version};
