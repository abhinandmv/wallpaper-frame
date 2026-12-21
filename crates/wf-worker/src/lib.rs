//! Split the app into a light UI process and a supervised wallpaper worker.
//!
//! The UI side runs a [`Supervisor`]: it launches the worker exe suspended, puts it in a
//! kill-on-close Job Object, talks to it over a per-launch named pipe that only the current
//! user (and SYSTEM) can open, watches its heartbeats and restarts it with backoff when it
//! crashes or hangs. State-bearing commands (settings, wallpapers, properties, pause) are
//! remembered and replayed to every new worker, so a restart is invisible to the user.
//!
//! The worker side calls [`WorkerLink::connect_from_args`], reads [`Command`]s and sends
//! [`Report`]s. Wire format: little-endian `u32` length + JSON body, capped at
//! [`protocol::MAX_FRAME`]; the first frame each way is a [`Hello`] that must match.

mod link;
mod pipe;
pub mod protocol;
mod supervisor;

pub use link::{WorkerLink, is_worker_launch};
pub use protocol::{Command, Hello, Report, WallpaperState};
pub use supervisor::{Status, Supervisor, WorkerSpec};
