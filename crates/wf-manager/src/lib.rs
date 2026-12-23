//! The manager window: browse and set wallpapers, arrange monitors, edit playlists and
//! settings. A WebView2 window running our own embedded HTML/CSS/JS page that talks to the
//! app through a typed JSON protocol.
//!
//! - [`Manager`]: open/focus/push/close the window; the app implements [`ManagerBackend`].
//! - [`ipc`]: every request, response and event the page and app exchange.
//! - [`palette`]: light/dark palettes from the Windows accent colour.
//! - [`guard`]: which paths may be deleted; thumbnail cache keys.
//! - [`serve`]: the page's private origin (embedded files, thumbnails).
//! - [`thumbs`]: thumbnails from previews, images and video frames.
//! - [`widgets`]: where desktop widgets are drawn, and dragging them.
//! - [`fonts`]: the font families a widget can use.
//! - [`demo`]: an in-memory backend over a folder, for trying the window out.

pub mod demo;
pub mod fonts;
pub mod guard;
pub mod ipc;
pub mod palette;
pub mod serve;
pub mod thumbs;
pub mod widgets;
mod window;

pub use ipc::{Event, Request, Response, State};
pub use window::{Manager, ManagerBackend, ManagerOptions, monitors};

#[cfg(test)]
mod tests;
