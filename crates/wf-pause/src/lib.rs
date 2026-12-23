//! When to pause, throttle or mute: fullscreen apps, battery, per-app rules.
//!
//! [`decide`] is pure and fully testable; [`probe`] (Windows only) gathers a [`Snapshot`].

use std::collections::HashMap;

#[cfg(windows)]
mod probe;
#[cfg(windows)]
pub use probe::probe;

/// Screen rectangle in physical pixels; `right`/`bottom` are exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    /// Builds a rect from its four edges.
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }

    /// True if `self` hides all of `screen`, allowing `slack` pixels short on any edge.
    pub fn covers(&self, screen: &Rect, slack: i32) -> bool {
        self.left <= screen.left + slack
            && self.top <= screen.top + slack
            && self.right >= screen.right - slack
            && self.bottom >= screen.bottom - slack
    }
}

/// One display: an opaque id (the HMONITOR value on Windows) and its full bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Display {
    pub id: isize,
    pub bounds: Rect,
}

/// The window the user is currently working in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActiveWindow {
    /// Executable name or full path; compared case- and path-insensitively.
    pub exe: String,
    pub bounds: Rect,
    /// Display the window is mostly on.
    pub display: isize,
    pub maximized: bool,
    /// Belongs to this process (our own UI): never pauses anything.
    pub is_ours: bool,
    /// Desktop, taskbar, Progman/WorkerW: never pauses anything.
    pub is_shell: bool,
}

/// What the system looks like right now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub displays: Vec<Display>,
    pub active: Option<ActiveWindow>,
    /// Shell reports exclusive D3D fullscreen, presentation mode or busy.
    pub shell_says_fullscreen: bool,
    pub on_battery: bool,
    pub battery_saver: bool,
    /// Locked, remote-disconnected, screensaver or display off.
    pub session_away: bool,
}

/// How far a fullscreen/maximized/app-rule pause reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reach {
    /// Only the display the window is on.
    #[default]
    ThatDisplay,
    /// Every display.
    Everywhere,
}

/// What to do while a given app is in the foreground.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRule {
    /// Pause whenever the app is active, fullscreen or not.
    Pause,
    /// Never pause for this app, even if fullscreen.
    KeepRunning,
    /// Keep playing but silence the audio.
    Mute,
}

/// User settings that drive [`decide`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub pause_on_fullscreen: bool,
    pub reach: Reach,
    pub pause_on_battery: bool,
    pub pause_on_battery_saver: bool,
    pub pause_on_maximized: bool,
    /// Keyed by exe name; lookup ignores case and any directory part.
    pub app_rules: HashMap<String, AppRule>,
    pub manual_pause: bool,
    /// Pixels a window may fall short of a display edge and still count as covering it.
    pub cover_slack_px: i32,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            pause_on_fullscreen: true,
            reach: Reach::ThatDisplay,
            pause_on_battery: false,
            pause_on_battery_saver: true,
            pause_on_maximized: false,
            app_rules: HashMap::new(),
            manual_pause: false,
            cover_slack_px: 2,
        }
    }
}

/// Why a display is paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    SessionAway,
    Manual,
    BatterySaver,
    OnBattery,
    Fullscreen,
    Maximized,
    AppRule,
}

/// Verdict for one display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Play,
    PlayMuted,
    Pause(Why),
}

/// Lowercased file name without directories: `C:\Games\Foo.EXE` → `foo.exe`.
pub fn exe_key(exe: &str) -> String {
    exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase()
}

/// Decides play/pause/mute for each display, in `snap.displays` order.
pub fn decide(snap: &Snapshot, policy: &Policy) -> Vec<(isize, Verdict)> {
    let all = |v: Verdict| snap.displays.iter().map(|d| (d.id, v)).collect();

    let global = if snap.session_away {
        Some(Why::SessionAway)
    } else if policy.manual_pause {
        Some(Why::Manual)
    } else if policy.pause_on_battery_saver && snap.battery_saver {
        Some(Why::BatterySaver)
    } else if policy.pause_on_battery && snap.on_battery {
        Some(Why::OnBattery)
    } else {
        None
    };
    if let Some(why) = global {
        return all(Verdict::Pause(why));
    }

    let Some(win) = snap.active.as_ref().filter(|w| !w.is_ours && !w.is_shell) else {
        // Exclusive fullscreen without a readable foreground window still means "a game owns the screen".
        let foreign = snap.active.is_none();
        return all(if foreign && policy.pause_on_fullscreen && snap.shell_says_fullscreen {
            Verdict::Pause(Why::Fullscreen)
        } else {
            Verdict::Play
        });
    };

    let why = match rule_for(win, policy) {
        Some(AppRule::KeepRunning) => return all(Verdict::Play),
        Some(AppRule::Mute) => return all(Verdict::PlayMuted),
        Some(AppRule::Pause) => Why::AppRule,
        None => {
            if policy.pause_on_fullscreen && (covers_its_display(snap, win, policy) || snap.shell_says_fullscreen) {
                Why::Fullscreen
            } else if policy.pause_on_maximized && win.maximized {
                Why::Maximized
            } else {
                return all(Verdict::Play);
            }
        }
    };

    snap.displays
        .iter()
        .map(|d| {
            let hit = policy.reach == Reach::Everywhere || d.id == win.display;
            (d.id, if hit { Verdict::Pause(why) } else { Verdict::Play })
        })
        .collect()
}

fn rule_for(win: &ActiveWindow, policy: &Policy) -> Option<AppRule> {
    let key = exe_key(&win.exe);
    policy.app_rules.iter().find(|(name, _)| exe_key(name) == key).map(|(_, r)| *r)
}

fn covers_its_display(snap: &Snapshot, win: &ActiveWindow, policy: &Policy) -> bool {
    let home = snap.displays.iter().find(|d| d.id == win.display);
    home.is_some_and(|d| win.bounds.covers(&d.bounds, policy.cover_slack_px))
}

/// Displays a fullscreen app hides right now, so nothing behind it can be seen. Unlike
/// [`decide`] this ignores what the user chose to pause for; only a "keep running" rule (say,
/// for a see-through overlay) counts as not hiding anything.
pub fn covered(snap: &Snapshot, policy: &Policy) -> Vec<isize> {
    match &snap.active {
        // Exclusive fullscreen without a readable window: see `decide`.
        None if snap.shell_says_fullscreen => snap.displays.iter().map(|d| d.id).collect(),
        Some(win)
            if !win.is_ours
                && !win.is_shell
                && rule_for(win, policy) != Some(AppRule::KeepRunning)
                && covers_its_display(snap, win, policy) =>
        {
            vec![win.display]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
