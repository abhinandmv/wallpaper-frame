//! What a widget shows, coarse enough that tiny changes do not cause a redraw.

/// Everything visible in a widget. Redraw it only when this differs from what is on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Clock { text: String },
    Date { text: String },
    /// From [`percent`].
    System { cpu_pct: u8, mem_pct: u8 },
    /// From [`speed`].
    Network { down: String, up: String },
    Battery { pct: u8, charging: bool },
    NoBattery,
    /// `progress` is 0 to 100, from [`progress`].
    NowPlaying { title: String, artist: String, progress: u8 },
    NothingPlaying,
    /// From [`bars`].
    Visualizer { bars: Vec<u8> },
}

/// Height of a full visualizer bar.
pub const BAR_STEPS: u8 = 64;

/// A percentage (0 to 100) as a whole number.
pub fn percent(value: f32) -> u8 {
    value.clamp(0.0, 100.0).round() as u8
}

/// How far a track is, in whole percent; 0 when its length is unknown.
pub fn progress(position_secs: f64, duration_secs: Option<f64>) -> u8 {
    match duration_secs {
        Some(d) if d > 0.0 => (position_secs / d * 100.0).clamp(0.0, 100.0) as u8,
        _ => 0,
    }
}

/// Audio levels (0 to 1) as bar heights from 0 to [`BAR_STEPS`].
pub fn bars(levels: &[f32]) -> Vec<u8> {
    levels.iter().map(|l| (l.clamp(0.0, 1.0) * f32::from(BAR_STEPS)).round() as u8).collect()
}

/// A transfer rate as text: `0 KB/s`, `800 KB/s`, `12.4 MB/s`. A KB is 1024 bytes, as in Windows;
/// from 100 KB/s the KB are rounded to tens.
pub fn speed(bytes_per_sec: f64) -> String {
    const STEP: f64 = 1024.0;
    let kb = bytes_per_sec.max(0.0) / STEP;
    let mb = kb / STEP;
    if kb < 100.0 {
        format!("{kb:.0} KB/s")
    } else if kb < STEP {
        format!("{:.0} KB/s", (kb / 10.0).round() * 10.0)
    } else if mb < STEP - 0.05 {
        format!("{mb:.1} MB/s")
    } else {
        format!("{:.1} GB/s", mb / STEP)
    }
}

/// Seconds until the next minute starts, 1 to 60: when a clock or date must look again.
pub fn next_clock_wake(now_unix_secs: u64) -> u64 {
    60 - now_unix_secs % 60
}
