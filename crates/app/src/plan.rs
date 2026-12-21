//! Pure decisions: which wallpaper each monitor shows, which monitors share a source,
//! where the picture lands, how big to decode images, and the speed menu.

use wf_fit::{Fit, Layout, Placement, Rect, Size};
use wf_images::SizeCap;
use wf_settings::{FitMode, MonitorLayout, Settings};

/// Settings `screens` key for "every monitor" (Clone/Span layouts, or the fallback in PerMonitor).
pub const ALL_SCREENS: &str = "*";

/// Playback speeds offered in the tray menu.
pub const SPEEDS: [f32; 8] = [0.1, 0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

/// Menu position of `speed`, if it is one of [`SPEEDS`].
pub fn speed_index(speed: f32) -> Option<usize> {
    SPEEDS.iter().position(|s| (s - speed).abs() < 0.01)
}

pub fn fit(mode: FitMode) -> Fit {
    match mode {
        FitMode::Cover => Fit::Cover,
        FitMode::Contain => Fit::Contain,
        FitMode::Stretch => Fit::Stretch,
        FitMode::Center => Fit::Center,
    }
}

/// Wallpaper path for each monitor id. `current` gives a running playlist's item for a screens key.
pub fn assign(settings: &Settings, monitors: &[String], current: impl Fn(&str) -> Option<String>) -> Vec<Option<String>> {
    let choice = |key: &str| current(key).or_else(|| settings.screens.get(key)?.wallpaper.clone());
    let all = choice(ALL_SCREENS);
    match settings.layout {
        MonitorLayout::PerMonitor => monitors.iter().map(|m| choice(m).or_else(|| all.clone())).collect(),
        // One picture for everyone; fall back to whatever a monitor showed before switching layout.
        _ => {
            let one = all.or_else(|| monitors.iter().find_map(|m| choice(m)));
            vec![one; monitors.len()]
        }
    }
}

/// Distinct wallpapers in first-seen order, each with the monitor indices that show it.
/// One player serves every monitor in its group.
pub fn group(assigned: &[Option<String>]) -> Vec<(String, Vec<usize>)> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, path) in assigned.iter().enumerate() {
        let Some(path) = path else { continue };
        match groups.iter_mut().find(|(p, _)| p == path) {
            Some((_, monitors)) => monitors.push(i),
            None => groups.push((path.clone(), vec![i])),
        }
    }
    groups
}

/// Where a `size` picture lands on monitor `i` (dest relative to that monitor).
pub fn placement(layout: MonitorLayout, fits: &[Fit], monitors: &[Rect], i: usize, size: Size) -> Placement {
    match layout {
        // Span uses the global fit (first entry) over the whole desktop.
        MonitorLayout::Span => wf_fit::arrange(Layout::Span, fits[0], monitors, &[size])[i],
        _ => wf_fit::place(size, monitors[i].size(), fits[i]),
    }
}

/// Largest size an image needs to be decoded at for the monitors in `group`.
/// `None` (full size) when a monitor shows it at native size.
pub fn decode_cap(layout: MonitorLayout, fits: &[Fit], monitors: &[Rect], group: &[usize]) -> Option<SizeCap> {
    if layout == MonitorLayout::Span {
        if fits[0] == Fit::Center {
            return None;
        }
        let (l, t) = monitors.iter().fold((i32::MAX, i32::MAX), |(l, t), m| (l.min(m.x), t.min(m.y)));
        let (r, b) = monitors.iter().fold((i32::MIN, i32::MIN), |(r, b), m| (r.max(m.x + m.width), b.max(m.y + m.height)));
        return Some(SizeCap::Fill((r - l).max(1) as u32, (b - t).max(1) as u32));
    }
    if group.iter().any(|&i| fits[i] == Fit::Center) {
        return None;
    }
    let w = group.iter().map(|&i| monitors[i].width).max()?;
    let h = group.iter().map(|&i| monitors[i].height).max()?;
    // Fill is big enough for every fit mode: it covers both sides of the target.
    Some(SizeCap::Fill(w.max(1) as u32, h.max(1) as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_settings::Screen;

    fn screens(s: &mut Settings, entries: &[(&str, &str)]) {
        for (key, path) in entries {
            s.screen_mut(key).wallpaper = Some(path.to_string());
        }
    }

    fn ids(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("DISPLAY{i}")).collect()
    }

    #[test]
    fn per_monitor_uses_own_choice_then_the_all_screens_one() {
        let mut s = Settings::default();
        screens(&mut s, &[("*", "all.mp4"), ("DISPLAY2", "two.png")]);
        let got = assign(&s, &ids(3), |_| None);
        assert_eq!(got, [Some("all.mp4".into()), Some("two.png".into()), Some("all.mp4".into())]);
    }

    #[test]
    fn clone_and_span_show_one_wallpaper_everywhere() {
        for layout in [MonitorLayout::Clone, MonitorLayout::Span] {
            let mut s = Settings { layout, ..Settings::default() };
            screens(&mut s, &[("DISPLAY2", "two.png")]);
            assert_eq!(assign(&s, &ids(2), |_| None), vec![Some("two.png".to_string()); 2]);
            screens(&mut s, &[("*", "all.mp4")]);
            assert_eq!(assign(&s, &ids(2), |_| None), vec![Some("all.mp4".to_string()); 2]);
        }
    }

    #[test]
    fn running_playlist_wins_over_the_fixed_choice() {
        let mut s = Settings::default();
        screens(&mut s, &[("DISPLAY1", "fixed.mp4")]);
        let got = assign(&s, &ids(2), |k| (k == "DISPLAY1").then(|| "from-list.gif".into()));
        assert_eq!(got, [Some("from-list.gif".into()), None]);
    }

    #[test]
    fn nothing_configured_shows_nothing() {
        let mut s = Settings::default();
        s.screens.insert("DISPLAY1".into(), Screen::default());
        assert_eq!(assign(&s, &ids(2), |_| None), [None, None]);
    }

    #[test]
    fn monitors_showing_the_same_wallpaper_share_one_player() {
        let a = Some("a.mp4".to_string());
        let b = Some("b.png".to_string());
        let got = group(&[a.clone(), None, b, a]);
        assert_eq!(got, [("a.mp4".to_string(), vec![0, 3]), ("b.png".to_string(), vec![2])]);
        assert!(group(&[None, None]).is_empty());
    }

    #[test]
    fn placement_uses_each_monitors_fit_or_spans_the_desktop() {
        let mons = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)];
        let src = Size::new(3840, 1080);
        let fits = [Fit::Contain, Fit::Stretch];
        let p = placement(MonitorLayout::PerMonitor, &fits, &mons, 0, src);
        assert_eq!(p.dest, Rect::new(0, 270, 1920, 540)); // letterboxed: black above and below
        let p = placement(MonitorLayout::PerMonitor, &fits, &mons, 1, src);
        assert_eq!(p.dest, Rect::new(0, 0, 1920, 1080));
        let p = placement(MonitorLayout::Span, &fits, &mons, 1, src);
        assert_eq!((p.source.left, p.dest), (0.5, Rect::new(0, 0, 1920, 1080)));
    }

    #[test]
    fn decode_cap_matches_the_monitors_showing_the_image() {
        let mons = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 2560, 1440)];
        let fits = [Fit::Cover, Fit::Contain];
        assert_eq!(decode_cap(MonitorLayout::PerMonitor, &fits, &mons, &[0]), Some(SizeCap::Fill(1920, 1080)));
        assert_eq!(decode_cap(MonitorLayout::Clone, &fits, &mons, &[0, 1]), Some(SizeCap::Fill(2560, 1440)));
        assert_eq!(decode_cap(MonitorLayout::Span, &fits, &mons, &[0, 1]), Some(SizeCap::Fill(4480, 1440)));
        assert_eq!(decode_cap(MonitorLayout::PerMonitor, &[Fit::Center, Fit::Cover], &mons, &[0, 1]), None);
    }

    #[test]
    fn speed_menu_maps_both_ways() {
        for (i, s) in SPEEDS.iter().enumerate() {
            assert_eq!(speed_index(*s), Some(i));
        }
        assert_eq!(speed_index(1.0), Some(4));
        assert_eq!(speed_index(0.3), None);
        assert_eq!(SPEEDS[0], wf_settings::SPEED_RANGE.0);
        assert_eq!(SPEEDS[SPEEDS.len() - 1], wf_settings::SPEED_RANGE.1);
    }
}
