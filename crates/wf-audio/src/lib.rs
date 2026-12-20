//! Audio for wallpaper frame.
//!
//! * [`Spectrum`] — pure analyser: interleaved stereo samples in, 128 smoothed
//!   0..1 band levels out (64 left, then 64 right), with soft auto gain.
//! * [`LoopbackCapture`] — listens to whatever Windows is playing and keeps a
//!   live [`Spectrum`] up to date on a background thread.
//! * [`SoundPlayer`] — plays a wallpaper's own music file (mp3/ogg/wav/flac…).
//! * [`other_apps_playing`] — is any other program making sound right now?

mod convert;
mod spectrum;

pub use convert::{SampleFormat, append_stereo};
pub use spectrum::{BANDS, Spectrum};

#[cfg(windows)]
mod activity;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod com;
#[cfg(windows)]
mod sound;

#[cfg(windows)]
pub use activity::other_apps_playing;
#[cfg(windows)]
pub use capture::LoopbackCapture;
#[cfg(windows)]
pub use sound::SoundPlayer;
