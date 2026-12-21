//! Quality presets, Auto mode, a frame-time governor and GPU choice.
//!
//! The pure parts (knob tables, Auto pick, governor) take plain data so they
//! can be tested without hardware; [`Context::probe`], [`list_adapters`],
//! [`pick_adapter`] and [`monitors`] read the real machine.

use std::time::Duration;

pub use wf_settings::Quality;

mod win;
pub use win::{PickedAdapter, list_adapters, monitors, pick_adapter, power};

/// Presets from cheapest to most expensive.
pub const PRESETS: [Quality; 4] = [Quality::Low, Quality::Medium, Quality::High, Quality::Ultra];

fn rank(q: Quality) -> usize {
    PRESETS.iter().position(|p| *p == q).unwrap_or(2)
}

/// `q` moved `delta` steps, clamped to Low..=Ultra.
pub fn step(q: Quality, delta: i32) -> Quality {
    PRESETS[(rank(q) as i32 + delta).clamp(0, 3) as usize]
}

/// What the user picked: a fixed preset or Auto.
/// `wf_settings::Quality` has no Auto yet, so the app stores this choice itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityMode {
    Auto,
    Fixed(Quality),
}

impl QualityMode {
    pub fn resolve(self, ctx: &Context) -> Quality {
        match self {
            QualityMode::Auto => auto_quality(ctx),
            QualityMode::Fixed(q) => q,
        }
    }
}

/// One graphics adapter, as shown in a settings UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterInfo {
    pub name: String,
    /// `(HighPart << 32) | LowPart`; stable until reboot, store it in settings.
    pub luid: i64,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_video_memory: u64,
    pub shared_system_memory: u64,
    /// shortcut: guessed from dedicated VRAM < 1 GiB; APUs with a large UMA carve-out read as
    /// dedicated. Upgrade to D3D12 `UMA` architecture info if that misclassifies real machines.
    pub integrated: bool,
    /// Microsoft Basic Render Driver (WARP). Never picked.
    pub software: bool,
}

/// Both an integrated and a discrete hardware adapter are present.
pub fn is_hybrid(adapters: &[AdapterInfo]) -> bool {
    let hw = || adapters.iter().filter(|a| !a.software);
    hw().any(|a| a.integrated) && hw().any(|a| !a.integrated)
}

/// Which GPU to render on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuPolicy {
    /// Power saving on battery, otherwise the Windows default (Graphics settings).
    #[default]
    Auto,
    PowerSaving,
    HighPerformance,
    /// A specific adapter by LUID; falls back to Auto when it is gone.
    Adapter(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    /// GDI device name, e.g. `\\.\DISPLAY1`.
    pub device: String,
    pub width: u32,
    pub height: u32,
    /// 0 when unknown.
    pub refresh_hz: u32,
    pub dpi: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Power {
    pub on_battery: bool,
    pub battery_saver: bool,
}

/// Everything presets and Auto mode look at.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Context {
    /// The adapter the renderer will use; `None` means no hardware GPU (WARP).
    pub gpu: Option<AdapterInfo>,
    pub monitors: Vec<MonitorInfo>,
    pub power: Power,
    /// The user's `fps_cap` setting; 0 means no cap.
    pub fps_cap: u32,
}

impl Context {
    /// Reads the adapter `policy` would pick, the monitors and the power state.
    pub fn probe(policy: GpuPolicy, fps_cap: u32) -> Self {
        let power = power();
        Context {
            gpu: pick_adapter(policy, power.on_battery).ok().map(|p| p.info),
            monitors: monitors(),
            power,
            fps_cap,
        }
    }
}

/// Lighting/shadow detail level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Detail {
    Off,
    Low,
    Medium,
    High,
}

/// Concrete settings every part of the engine reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualityKnobs {
    /// Fraction of monitor resolution scenes and web wallpapers render at.
    pub render_scale: f32,
    /// Frame cap for scenes and GIFs (already limited by the user cap and refresh rate).
    pub fps: u32,
    /// Frame cap for web wallpapers.
    pub web_fps: u32,
    /// Multiplier on authored particle counts/rates.
    pub particle_multiplier: f32,
    pub max_particles: u32,
    pub bloom: bool,
    pub bloom_passes: u32,
    pub lighting: Detail,
    pub msaa_samples: u32,
    /// Added to texture LOD; positive = blurrier, cheaper.
    pub mip_bias: f32,
    pub max_texture_size: u32,
    /// Videos are decoded no taller than this (u32::MAX = native).
    pub video_max_height: u32,
    /// Trim caches/working set after this long idle or paused.
    pub idle_trim_after_secs: u32,
}

/// Ultra's own fps cap: none, only refresh rate / user cap apply.
const NO_CAP: u32 = u32::MAX;

impl QualityKnobs {
    /// Knobs for the most demanding monitor in `ctx` (largest, highest refresh).
    pub fn for_preset(q: Quality, ctx: &Context) -> Self {
        let worst = MonitorInfo {
            device: String::new(),
            width: ctx.monitors.iter().map(|m| m.width).max().unwrap_or(1920),
            height: ctx.monitors.iter().map(|m| m.height).max().unwrap_or(1080),
            refresh_hz: ctx.monitors.iter().map(|m| m.refresh_hz).max().unwrap_or(0),
            dpi: 96,
        };
        Self::for_monitor(q, ctx.fps_cap, &worst)
    }

    /// Knobs for one monitor; `fps_cap` is the user's setting (0 = none).
    pub fn for_monitor(q: Quality, fps_cap: u32, m: &MonitorInfo) -> Self {
        use Quality::*;
        let refresh = if m.refresh_hz == 0 { 60 } else { m.refresh_hz };
        let user = if fps_cap == 0 { NO_CAP } else { fps_cap };
        let cap = |preset: u32| preset.min(user).min(refresh);
        let h = m.height.max(1);
        let (scale, fps, web, pmul, pmax, passes, light, msaa, bias, tex, video, trim) = match q {
            Low => (
                0.5,
                30,
                15,
                0.25,
                2_000,
                0,
                Detail::Off,
                1,
                1.0,
                2048,
                h.min(720),
                10,
            ),
            Medium => (
                0.75,
                60,
                30,
                0.5,
                8_000,
                2,
                Detail::Low,
                2,
                0.5,
                4096,
                // never below the monitor: upscaling a smaller decode blurs the picture
                h,
                30,
            ),
            High => (
                1.0,
                60,
                30,
                0.75,
                32_000,
                4,
                Detail::Medium,
                4,
                0.0,
                8192,
                // native: the GPU scales the full frame once, as sharp as the source allows
                u32::MAX,
                60,
            ),
            Ultra => (
                1.0,
                NO_CAP,
                60,
                1.0,
                100_000,
                6,
                Detail::High,
                8,
                0.0,
                16384,
                u32::MAX,
                120,
            ),
        };
        QualityKnobs {
            render_scale: scale,
            fps: cap(fps),
            web_fps: cap(web),
            particle_multiplier: pmul,
            max_particles: pmax,
            bloom: passes > 0,
            bloom_passes: passes,
            lighting: light,
            msaa_samples: msaa,
            mip_bias: bias,
            max_texture_size: tex,
            video_max_height: video,
            idle_trim_after_secs: trim,
        }
    }
}

/// Pixels per second the monitors need, relative to one 1080p60 screen.
fn pixel_load(ctx: &Context) -> f64 {
    let user = if ctx.fps_cap == 0 {
        NO_CAP
    } else {
        ctx.fps_cap
    };
    let base = 1920.0 * 1080.0 * 60.0;
    let sum: f64 = ctx
        .monitors
        .iter()
        .map(|m| {
            let hz = if m.refresh_hz == 0 { 60 } else { m.refresh_hz }.min(user);
            m.width as f64 * m.height as f64 * hz as f64
        })
        .sum();
    if sum == 0.0 { 1.0 } else { sum / base }
}

/// Auto mode: preset from GPU tier, pixel load and power state.
pub fn auto_quality(ctx: &Context) -> Quality {
    const GIB: u64 = 1 << 30;
    let base = match &ctx.gpu {
        None => Quality::Low,
        Some(g) if g.software => Quality::Low,
        Some(g) if g.integrated => Quality::Medium,
        Some(g) if g.dedicated_video_memory >= 6 * GIB => Quality::Ultra,
        Some(g) if g.dedicated_video_memory >= 3 * GIB => Quality::High,
        Some(_) => Quality::Medium,
    };
    let load = pixel_load(ctx);
    let load_steps = (load > 4.0) as i32 + (load > 8.0) as i32;
    let power_steps = if ctx.power.battery_saver {
        2
    } else {
        ctx.power.on_battery as i32
    };
    step(base, -(load_steps + power_steps))
}

/// Steps the preset down when frames are consistently over budget and back up
/// after a long stable period. Feed it per-frame CPU+GPU work time (not vsync waits).
#[derive(Debug, Clone)]
pub struct Governor {
    ceiling: Quality,
    current: Quality,
    budget_ms: f32,
    window: Vec<f32>,
    slow_windows: u32,
    calm_windows: u32,
    calm_needed: u32,
}

const WINDOW: usize = 60;
/// A window is "slow" when this share of its frames is over budget.
const SLOW_SHARE: f32 = 0.7;
const SLOW_WINDOWS: u32 = 2;
/// A window is "calm" when its 90th percentile is under this share of the budget.
const CALM_HEADROOM: f32 = 0.7;
const CALM_WINDOWS: u32 = 10;
const CALM_WINDOWS_MAX: u32 = 160;

impl Governor {
    /// Starts at `ceiling` (the user's or Auto's preset) and never goes above it.
    pub fn new(ceiling: Quality, target_fps: u32) -> Self {
        let fps = if target_fps == 0 { 60 } else { target_fps };
        Governor {
            ceiling,
            current: ceiling,
            budget_ms: 1000.0 / fps as f32,
            window: Vec::with_capacity(WINDOW),
            slow_windows: 0,
            calm_windows: 0,
            calm_needed: CALM_WINDOWS,
        }
    }

    pub fn current(&self) -> Quality {
        self.current
    }

    /// Records one frame; returns the new preset when it changes.
    pub fn observe(&mut self, work: Duration) -> Option<Quality> {
        self.window.push(work.as_secs_f32() * 1000.0);
        if self.window.len() < WINDOW {
            return None;
        }
        let slow = self.window.iter().filter(|t| **t > self.budget_ms).count() as f32;
        self.window.sort_by(f32::total_cmp);
        let p90 = self.window[WINDOW * 9 / 10];
        self.window.clear();

        if slow / WINDOW as f32 >= SLOW_SHARE {
            self.slow_windows += 1;
            self.calm_windows = 0;
        } else {
            self.slow_windows = 0;
            if p90 < self.budget_ms * CALM_HEADROOM {
                self.calm_windows += 1;
            } else {
                self.calm_windows = 0;
            }
        }

        let next = if self.slow_windows >= SLOW_WINDOWS && self.current != Quality::Low {
            // Each step down makes the next step up wait longer, so a preset that
            // only just fits doesn't bounce up and down forever.
            self.calm_needed = (self.calm_needed * 2).min(CALM_WINDOWS_MAX);
            step(self.current, -1)
        } else if self.calm_windows >= self.calm_needed && rank(self.current) < rank(self.ceiling) {
            step(self.current, 1)
        } else {
            return None;
        };
        self.slow_windows = 0;
        self.calm_windows = 0;
        self.current = next;
        Some(next)
    }
}

#[cfg(test)]
mod tests;
