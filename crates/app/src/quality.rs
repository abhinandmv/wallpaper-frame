//! Settings → wf-quality choices, and what the quality knobs mean for each kind of source.

use wf_images::SizeCap;
use wf_quality::QualityMode;
use wf_settings::{GpuPolicy, Quality, Settings};

pub fn gpu_policy(p: GpuPolicy) -> wf_quality::GpuPolicy {
    match p {
        GpuPolicy::Auto => wf_quality::GpuPolicy::Auto,
        GpuPolicy::PowerSaving => wf_quality::GpuPolicy::PowerSaving,
        GpuPolicy::HighPerformance => wf_quality::GpuPolicy::HighPerformance,
        GpuPolicy::Adapter(luid) => wf_quality::GpuPolicy::Adapter(luid),
    }
}

pub fn mode(s: &Settings) -> QualityMode {
    match s.quality_mode {
        wf_settings::QualityMode::Auto => QualityMode::Auto,
        wf_settings::QualityMode::Fixed => QualityMode::Fixed(s.quality),
    }
}

/// Scene renderer detail for a preset.
pub fn scene_quality(q: Quality) -> wf_render::Quality {
    match q {
        Quality::Low => wf_render::Quality::Low,
        Quality::Medium => wf_render::Quality::Medium,
        Quality::High | Quality::Ultra => wf_render::Quality::High,
    }
}

pub fn label(q: Quality) -> &'static str {
    match q {
        Quality::Low => "Low",
        Quality::Medium => "Medium",
        Quality::High => "High",
        Quality::Ultra => "Ultra",
    }
}

/// Video frame size for a `w` x `h` video decoded no taller than `max_h`, aspect kept.
pub fn video_size(w: u32, h: u32, max_h: u32) -> (u32, u32) {
    if h <= max_h || h == 0 {
        return (w, h);
    }
    let scaled = (u64::from(w) * u64::from(max_h) / u64::from(h)) as u32;
    (scaled.max(1), max_h.max(1))
}

/// An image decode cap shrunk so neither side exceeds `max` (the preset's texture limit).
pub fn texture_cap(cap: SizeCap, max: u32) -> SizeCap {
    let (SizeCap::Fit(w, h) | SizeCap::Fill(w, h)) = cap;
    let big = w.max(h);
    if big <= max {
        return cap;
    }
    let shrink = |v: u32| ((u64::from(v) * u64::from(max) / u64::from(big)) as u32).max(1);
    match cap {
        SizeCap::Fit(..) => SizeCap::Fit(shrink(w), shrink(h)),
        SizeCap::Fill(..) => SizeCap::Fill(shrink(w), shrink(h)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_map_to_quality_choices() {
        let mut s = Settings::default();
        assert_eq!(mode(&s), QualityMode::Auto);
        s.quality_mode = wf_settings::QualityMode::Fixed;
        s.quality = Quality::Low;
        assert_eq!(mode(&s), QualityMode::Fixed(Quality::Low));
        assert_eq!(gpu_policy(GpuPolicy::Adapter(7)), wf_quality::GpuPolicy::Adapter(7));
        assert_eq!(gpu_policy(GpuPolicy::PowerSaving), wf_quality::GpuPolicy::PowerSaving);
        assert_eq!(scene_quality(Quality::Ultra), wf_render::Quality::High);
    }

    #[test]
    fn video_is_scaled_down_to_the_height_cap_keeping_aspect() {
        assert_eq!(video_size(3840, 2160, 720), (1280, 720));
        assert_eq!(video_size(1920, 1080, 1080), (1920, 1080));
        assert_eq!(video_size(1920, 1080, u32::MAX), (1920, 1080));
    }

    #[test]
    fn image_caps_respect_the_texture_limit() {
        assert_eq!(texture_cap(SizeCap::Fill(3840, 2160), 2048), SizeCap::Fill(2048, 1152));
        assert_eq!(texture_cap(SizeCap::Fit(1920, 1080), 2048), SizeCap::Fit(1920, 1080));
    }
}
