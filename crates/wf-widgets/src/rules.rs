//! When widgets run, what they need while running, and which monitor they are on.

use crate::{Widget, WidgetKind};

/// What is going on around a widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Conditions {
    pub session_away: bool,
    pub display_off: bool,
    pub locked: bool,
    /// A fullscreen app covers the widget's monitor.
    pub fullscreen_on_its_monitor: bool,
    /// The wallpaper on its monitor is paused: by hand, battery saver, an app rule or a
    /// maximised window.
    pub wallpaper_paused: bool,
}

/// Whether a widget updates. Hidden widgets stop; a paused wallpaper stops only the visualizer.
pub fn runs(kind: WidgetKind, c: Conditions) -> bool {
    let hidden = c.session_away || c.display_off || c.locked || c.fullscreen_on_its_monitor;
    !hidden && !(kind == WidgetKind::Visualizer && c.wallpaper_paused)
}

/// Services that must be on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Needs {
    /// Audio capture.
    pub audio: bool,
    /// The now-playing watcher.
    pub now_playing: bool,
    /// CPU and memory sampling.
    pub system: bool,
    /// Network speed sampling.
    pub network: bool,
    pub battery: bool,
}

/// What `running` (the widgets for which [`runs`] is true) need. Disabled ones need nothing.
pub fn needs<'a>(running: impl IntoIterator<Item = &'a Widget>) -> Needs {
    let mut n = Needs::default();
    for w in running.into_iter().filter(|w| w.enabled) {
        match w.kind {
            WidgetKind::Clock | WidgetKind::Date => {}
            WidgetKind::System => n.system = true,
            WidgetKind::Network => n.network = true,
            WidgetKind::Battery => n.battery = true,
            WidgetKind::NowPlaying => n.now_playing = true,
            WidgetKind::Visualizer => n.audio = true,
        }
    }
    n
}

/// The monitor to show a widget on: its own while connected, else `main`. The widget keeps its
/// setting, so it goes back when the monitor returns.
pub fn monitor_for<'a, S: AsRef<str>>(w: &Widget, available: &'a [S], main: &'a str) -> &'a str {
    available.iter().map(AsRef::as_ref).find(|id| !id.is_empty() && *id == w.monitor).unwrap_or(main)
}
