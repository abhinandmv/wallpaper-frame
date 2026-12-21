//! Pure geometry: how a picture or video fits each monitor, and multi-monitor layouts.
//!
//! Every function works the same way: the whole picture is laid out as a floating
//! rectangle over an *area* (one monitor, or the bounding box of all monitors), then
//! each monitor *views* the part of that rectangle that falls on it.

/// A width and height in pixels. Zero or negative means "nothing to show".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }

    /// True when either side is zero or negative.
    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

/// An integer pixel rectangle: origin plus size. Origins may be negative.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn size(self) -> Size {
        Size::new(self.width, self.height)
    }
}

/// A part of the source picture in normalised coordinates (0..1 on both axes).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UvRect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl UvRect {
    /// The whole picture.
    pub const FULL: Self = Self {
        left: 0.0,
        top: 0.0,
        right: 1.0,
        bottom: 1.0,
    };
}

/// How the picture is scaled into its area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    /// Fill the area, keep aspect, crop what overflows.
    #[default]
    Cover,
    /// Fit inside the area, keep aspect, leave bars.
    Contain,
    /// Fill the area exactly, ignore aspect.
    Stretch,
    /// Native size, centred; cropped if larger than the area.
    Center,
}

/// How one wallpaper relates to several monitors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    /// Each monitor shows its own source, fitted to that monitor.
    #[default]
    PerMonitor,
    /// Every monitor shows the first source, fitted to each monitor.
    Clone,
    /// The first source covers the bounding box of all monitors; each monitor shows its slice.
    Span,
}

/// What to draw: `source` part of the picture goes to `dest` pixels.
/// An empty `dest` (zero size) means nothing is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    pub source: UvRect,
    pub dest: Rect,
}

/// Fits `source` onto one screen of size `screen`. `dest` is in screen pixels.
pub fn place(source: Size, screen: Size, fit: Fit) -> Placement {
    let area = Rect::new(0, 0, screen.width, screen.height);
    project(source, area, area, fit)
}

/// Fits sources onto `monitors` (virtual-screen pixels) with `layout`.
///
/// Returns one placement per monitor, in the same order; each `dest` is relative to
/// that monitor's top-left corner. `PerMonitor` uses `sources[i]` for monitor `i`
/// (a missing source gives an empty placement); `Clone` and `Span` use `sources[0]`.
pub fn arrange(layout: Layout, fit: Fit, monitors: &[Rect], sources: &[Size]) -> Vec<Placement> {
    let first = sources.first().copied().unwrap_or_default();
    match layout {
        Layout::Span => {
            let area = bounds(monitors);
            monitors
                .iter()
                .map(|&m| project(first, area, m, fit))
                .collect()
        }
        Layout::Clone => monitors
            .iter()
            .map(|&m| project(first, m, m, fit))
            .collect(),
        Layout::PerMonitor => monitors
            .iter()
            .enumerate()
            .map(|(i, &m)| project(sources.get(i).copied().unwrap_or_default(), m, m, fit))
            .collect(),
    }
}

/// Smallest rectangle containing every non-empty monitor.
fn bounds(monitors: &[Rect]) -> Rect {
    let edges = monitors.iter().filter(|m| !m.size().is_empty()).map(|m| {
        let (x, y) = (i64::from(m.x), i64::from(m.y));
        (x, y, x + i64::from(m.width), y + i64::from(m.height))
    });
    let Some((l, t, r, b)) =
        edges.reduce(|a, e| (a.0.min(e.0), a.1.min(e.1), a.2.max(e.2), a.3.max(e.3)))
    else {
        return Rect::default();
    };
    let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    Rect::new(clamp(l), clamp(t), clamp(r - l), clamp(b - t))
}

/// Lays `source` over `area` with `fit`, then returns the part visible through `view`.
fn project(source: Size, area: Rect, view: Rect, fit: Fit) -> Placement {
    if source.is_empty() || area.size().is_empty() || view.size().is_empty() {
        return Placement::default();
    }
    let (sw, sh) = (f64::from(source.width), f64::from(source.height));
    let (aw, ah) = (f64::from(area.width), f64::from(area.height));
    let (w, h) = match fit {
        Fit::Stretch => (aw, ah),
        Fit::Center => (sw, sh),
        Fit::Cover => {
            let k = (aw / sw).max(ah / sh);
            (sw * k, sh * k)
        }
        Fit::Contain => {
            let k = (aw / sw).min(ah / sh);
            (sw * k, sh * k)
        }
    };
    let x0 = f64::from(area.x) + (aw - w) / 2.0;
    let y0 = f64::from(area.y) + (ah - h) / 2.0;
    let (vx, vy) = (f64::from(view.x), f64::from(view.y));

    let left = x0.max(vx);
    let top = y0.max(vy);
    let right = (x0 + w).min(vx + f64::from(view.width));
    let bottom = (y0 + h).min(vy + f64::from(view.height));
    if right <= left || bottom <= top {
        return Placement::default();
    }

    // Round edges (not sizes) so neighbouring slices share their pixel boundary.
    let (dl, dt) = ((left - vx).round() as i32, (top - vy).round() as i32);
    let (dr, db) = ((right - vx).round() as i32, (bottom - vy).round() as i32);
    Placement {
        source: UvRect {
            left: (left - x0) / w,
            top: (top - y0) / h,
            right: (right - x0) / w,
            bottom: (bottom - y0) / h,
        },
        dest: Rect::new(dl, dt, dr.saturating_sub(dl), db.saturating_sub(dt)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-9;
    const HD: Size = Size::new(1920, 1080);

    fn uv(left: f64, top: f64, right: f64, bottom: f64) -> UvRect {
        UvRect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[track_caller]
    fn check(p: Placement, source: UvRect, dest: Rect) {
        assert_eq!(p.dest, dest, "dest of {p:?}");
        let pairs = [
            (p.source.left, source.left),
            (p.source.top, source.top),
            (p.source.right, source.right),
            (p.source.bottom, source.bottom),
        ];
        for (got, want) in pairs {
            assert!(
                (got - want).abs() < EPS,
                "source {:?} != {:?}",
                p.source,
                source
            );
        }
    }

    fn full(s: Size) -> Rect {
        Rect::new(0, 0, s.width, s.height)
    }

    // ---- single screen: same aspect ----

    #[test]
    fn same_aspect_fills_screen_in_every_scaling_mode() {
        let screen = Size::new(3840, 2160);
        for fit in [Fit::Cover, Fit::Contain, Fit::Stretch] {
            check(place(HD, screen, fit), UvRect::FULL, full(screen));
        }
    }

    #[test]
    fn same_aspect_center_keeps_native_size() {
        let p = place(HD, Size::new(3840, 2160), Fit::Center);
        check(p, UvRect::FULL, Rect::new(960, 540, 1920, 1080));
    }

    // ---- single screen: wider source ----

    #[test]
    fn wider_source_cover_crops_sides() {
        let p = place(Size::new(2560, 1080), HD, Fit::Cover);
        check(p, uv(0.125, 0.0, 0.875, 1.0), full(HD));
    }

    #[test]
    fn wider_source_contain_letterboxes() {
        let p = place(Size::new(2560, 1080), HD, Fit::Contain);
        check(p, UvRect::FULL, Rect::new(0, 135, 1920, 810));
    }

    #[test]
    fn wider_source_stretch_ignores_aspect() {
        check(
            place(Size::new(2560, 1080), HD, Fit::Stretch),
            UvRect::FULL,
            full(HD),
        );
    }

    #[test]
    fn wider_source_center_is_cropped_horizontally() {
        // 2560 wide on 1920: 320 px hidden on each side.
        let p = place(Size::new(2560, 1080), HD, Fit::Center);
        check(p, uv(0.125, 0.0, 0.875, 1.0), full(HD));
    }

    // ---- single screen: taller source ----

    #[test]
    fn taller_source_cover_crops_top_and_bottom() {
        // 1080x1920 scaled by 16/9 -> 1920 x 3413.33; visible fraction 0.31640625.
        let p = place(Size::new(1080, 1920), HD, Fit::Cover);
        check(p, uv(0.0, 0.341_796_875, 1.0, 0.658_203_125), full(HD));
    }

    #[test]
    fn taller_source_contain_pillarboxes() {
        // 607.5 x 1080 at x = 656.25; edges round to 656 and 1264.
        let p = place(Size::new(1080, 1920), HD, Fit::Contain);
        check(p, UvRect::FULL, Rect::new(656, 0, 608, 1080));
    }

    #[test]
    fn taller_source_stretch_ignores_aspect() {
        check(
            place(Size::new(1080, 1920), HD, Fit::Stretch),
            UvRect::FULL,
            full(HD),
        );
    }

    #[test]
    fn taller_source_center_is_cropped_vertically() {
        let p = place(Size::new(1080, 1920), HD, Fit::Center);
        check(
            p,
            uv(0.0, 0.21875, 1.0, 0.78125),
            Rect::new(420, 0, 1080, 1080),
        );
    }

    // ---- ultrawide ----

    #[test]
    fn sixteen_ten_video_on_21_9_monitor() {
        let src = Size::new(2560, 1600);
        let uw = Size::new(3440, 1440);
        // Cover: scale 1.34375 -> 3440 x 2150, 355 px hidden above and below.
        let crop = 355.0 / 2150.0;
        check(
            place(src, uw, Fit::Cover),
            uv(0.0, crop, 1.0, 1.0 - crop),
            full(uw),
        );
        // Contain: scale 0.9 -> 2304 x 1440, 568 px bars either side.
        check(
            place(src, uw, Fit::Contain),
            UvRect::FULL,
            Rect::new(568, 0, 2304, 1440),
        );
        check(place(src, uw, Fit::Stretch), UvRect::FULL, full(uw));
        // Center: 80 px of the 1600 px height spill over top and bottom.
        check(
            place(src, uw, Fit::Center),
            uv(0.0, 0.05, 1.0, 0.95),
            Rect::new(440, 0, 2560, 1440),
        );
    }

    #[test]
    fn hd_video_on_32_9_monitor() {
        let sw = Size::new(5120, 1440);
        check(
            place(HD, sw, Fit::Cover),
            uv(0.0, 0.25, 1.0, 0.75),
            full(sw),
        );
        check(
            place(HD, sw, Fit::Contain),
            UvRect::FULL,
            Rect::new(1280, 0, 2560, 1440),
        );
        check(
            place(HD, sw, Fit::Center),
            UvRect::FULL,
            Rect::new(1600, 180, 1920, 1080),
        );
    }

    #[test]
    fn ultrawide_video_on_16_9_monitor() {
        let src = Size::new(3440, 1440);
        // Cover: scale 0.75 -> 2580 x 1080, 330 px hidden each side.
        let crop = 330.0 / 2580.0;
        check(
            place(src, HD, Fit::Cover),
            uv(crop, 0.0, 1.0 - crop, 1.0),
            full(HD),
        );
        // Contain: 1920 x 803.7 at y = 138.1; edges round to 138 and 942.
        check(
            place(src, HD, Fit::Contain),
            UvRect::FULL,
            Rect::new(0, 138, 1920, 804),
        );
    }

    #[test]
    fn hd_video_on_portrait_monitor() {
        let portrait = Size::new(1080, 1920);
        check(
            place(HD, portrait, Fit::Cover),
            uv(0.341_796_875, 0.0, 0.658_203_125, 1.0),
            full(portrait),
        );
        check(
            place(HD, portrait, Fit::Contain),
            UvRect::FULL,
            Rect::new(0, 656, 1080, 608),
        );
        check(
            place(HD, portrait, Fit::Stretch),
            UvRect::FULL,
            full(portrait),
        );
    }

    // ---- center ----

    #[test]
    fn center_smaller_than_screen_is_not_scaled() {
        let p = place(Size::new(800, 600), HD, Fit::Center);
        check(p, UvRect::FULL, Rect::new(560, 240, 800, 600));
    }

    #[test]
    fn center_larger_than_screen_shows_the_middle() {
        let p = place(Size::new(3840, 2160), HD, Fit::Center);
        check(p, uv(0.25, 0.25, 0.75, 0.75), full(HD));
    }

    #[test]
    fn center_with_odd_margin_keeps_native_width() {
        // 459.5 px margin: edges round to 460 and 1461, still 1001 wide.
        let p = place(Size::new(1001, 1080), HD, Fit::Center);
        check(p, UvRect::FULL, Rect::new(460, 0, 1001, 1080));
    }

    // ---- degenerate sizes ----

    #[test]
    fn empty_or_negative_sizes_give_nothing() {
        let cases = [
            (Size::new(0, 1080), HD),
            (Size::new(1920, -5), HD),
            (HD, Size::new(0, 0)),
            (HD, Size::new(-1920, 1080)),
            (Size::default(), Size::default()),
        ];
        for fit in [Fit::Cover, Fit::Contain, Fit::Stretch, Fit::Center] {
            for (src, screen) in cases {
                assert_eq!(
                    place(src, screen, fit),
                    Placement::default(),
                    "{src:?} on {screen:?}"
                );
            }
        }
    }

    #[test]
    fn extreme_sizes_do_not_panic() {
        let huge = Size::new(i32::MAX, i32::MAX);
        let tiny = Size::new(1, 1);
        for fit in [Fit::Cover, Fit::Contain, Fit::Stretch, Fit::Center] {
            place(huge, tiny, fit);
            place(tiny, huge, fit);
            place(Size::new(1, i32::MAX), Size::new(i32::MAX, 1), fit);
        }
        let monitors = [
            Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
            Rect::new(i32::MAX, i32::MAX, i32::MAX, 1),
        ];
        for layout in [Layout::PerMonitor, Layout::Clone, Layout::Span] {
            arrange(layout, Fit::Cover, &monitors, &[huge]);
        }
    }

    #[test]
    fn arrange_with_no_monitors_or_sources() {
        assert!(arrange(Layout::Span, Fit::Cover, &[], &[HD]).is_empty());
        let m = [Rect::new(0, 0, 1920, 1080)];
        for layout in [Layout::PerMonitor, Layout::Clone, Layout::Span] {
            assert_eq!(
                arrange(layout, Fit::Cover, &m, &[]),
                vec![Placement::default()]
            );
        }
    }

    #[test]
    fn empty_monitor_in_span_is_ignored() {
        let m = [Rect::new(0, 0, 1920, 1080), Rect::new(-5000, -5000, 0, 0)];
        let p = arrange(Layout::Span, Fit::Stretch, &m, &[HD]);
        check(p[0], UvRect::FULL, full(HD));
        assert_eq!(p[1], Placement::default());
    }

    // ---- span ----

    #[test]
    fn span_two_side_by_side_monitors_split_the_picture() {
        let m = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)];
        for fit in [Fit::Cover, Fit::Contain, Fit::Stretch] {
            let p = arrange(Layout::Span, fit, &m, &[Size::new(3840, 1080)]);
            check(p[0], uv(0.0, 0.0, 0.5, 1.0), full(HD));
            check(p[1], uv(0.5, 0.0, 1.0, 1.0), full(HD));
        }
    }

    #[test]
    fn span_with_monitor_left_of_primary_and_different_heights() {
        let m = [Rect::new(-1920, 0, 1920, 1080), Rect::new(0, 0, 2560, 1440)];
        let p = arrange(Layout::Span, Fit::Stretch, &m, &[Size::new(4480, 1440)]);
        let split = 1920.0 / 4480.0;
        // dest is monitor-local even though the left monitor sits at negative x.
        check(p[0], uv(0.0, 0.0, split, 0.75), full(HD));
        check(p[1], uv(split, 0.0, 1.0, 1.0), Rect::new(0, 0, 2560, 1440));
    }

    #[test]
    fn span_three_monitors_stretch() {
        let m = [
            Rect::new(-1280, 0, 1280, 1024),
            Rect::new(0, 0, 1920, 1080),
            Rect::new(1920, 0, 1920, 1080),
        ];
        let p = arrange(Layout::Span, Fit::Stretch, &m, &[Size::new(5120, 1080)]);
        check(
            p[0],
            uv(0.0, 0.0, 0.25, 1024.0 / 1080.0),
            Rect::new(0, 0, 1280, 1024),
        );
        check(p[1], uv(0.25, 0.0, 0.625, 1.0), full(HD));
        check(p[2], uv(0.625, 0.0, 1.0, 1.0), full(HD));
    }

    #[test]
    fn span_three_monitors_cover_lines_up() {
        let m = [
            Rect::new(-1280, 0, 1280, 1024),
            Rect::new(0, 0, 1920, 1080),
            Rect::new(1920, 0, 1920, 1080),
        ];
        // Bounding box 5120 x 1080; HD scaled to 5120 x 2880, 900 px hidden above.
        let p = arrange(Layout::Span, Fit::Cover, &m, &[HD]);
        let (top, bottom) = (900.0 / 2880.0, 1980.0 / 2880.0);
        check(
            p[0],
            uv(0.0, top, 0.25, 1924.0 / 2880.0),
            Rect::new(0, 0, 1280, 1024),
        );
        check(p[1], uv(0.25, top, 0.625, bottom), full(HD));
        check(p[2], uv(0.625, top, 1.0, bottom), full(HD));
        for pair in p.windows(2) {
            assert!((pair[0].source.right - pair[1].source.left).abs() < EPS);
        }
    }

    #[test]
    fn span_respects_gaps_between_monitors() {
        let m = [Rect::new(0, 0, 1000, 1000), Rect::new(1500, 0, 1000, 1000)];
        let p = arrange(Layout::Span, Fit::Stretch, &m, &[Size::new(2500, 1000)]);
        check(p[0], uv(0.0, 0.0, 0.4, 1.0), Rect::new(0, 0, 1000, 1000));
        check(p[1], uv(0.6, 0.0, 1.0, 1.0), Rect::new(0, 0, 1000, 1000));
    }

    #[test]
    fn span_contain_can_leave_monitors_blank() {
        let m = [
            Rect::new(0, 0, 1920, 1080),
            Rect::new(1920, 0, 1920, 1080),
            Rect::new(3840, 0, 1920, 1080),
        ];
        // A square picture lands at x 2340..3420, entirely on the middle monitor.
        let p = arrange(Layout::Span, Fit::Contain, &m, &[Size::new(1080, 1080)]);
        assert_eq!(p[0], Placement::default());
        check(p[1], UvRect::FULL, Rect::new(420, 0, 1080, 1080));
        assert_eq!(p[2], Placement::default());
    }

    #[test]
    fn span_contain_straddling_two_monitors() {
        let m = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)];
        let p = arrange(Layout::Span, Fit::Contain, &m, &[HD]);
        check(p[0], uv(0.0, 0.0, 0.5, 1.0), Rect::new(960, 0, 960, 1080));
        check(p[1], uv(0.5, 0.0, 1.0, 1.0), Rect::new(0, 0, 960, 1080));
    }

    #[test]
    fn span_vertically_stacked_monitors() {
        let m = [Rect::new(0, -1080, 1920, 1080), Rect::new(0, 0, 1920, 1080)];
        let p = arrange(Layout::Span, Fit::Stretch, &m, &[Size::new(1920, 2160)]);
        check(p[0], uv(0.0, 0.0, 1.0, 0.5), full(HD));
        check(p[1], uv(0.0, 0.5, 1.0, 1.0), full(HD));
    }

    // ---- clone and per-monitor ----

    #[test]
    fn clone_fits_the_first_source_to_each_monitor() {
        let m = [
            Rect::new(-2560, -360, 2560, 1440),
            Rect::new(0, 0, 1920, 1080),
            Rect::new(1920, -420, 1200, 1920),
        ];
        for fit in [Fit::Cover, Fit::Contain, Fit::Stretch, Fit::Center] {
            let p = arrange(Layout::Clone, fit, &m, &[HD, Size::new(10, 10)]);
            for (pl, mon) in p.iter().zip(&m) {
                assert_eq!(*pl, place(HD, mon.size(), fit));
            }
        }
    }

    #[test]
    fn per_monitor_uses_each_monitors_own_source() {
        let m = [
            Rect::new(-2560, -360, 2560, 1440),
            Rect::new(0, 0, 5120, 1440),
            Rect::new(5120, 200, 1920, 1080),
        ];
        // 4:3 on 16:9 and 16:9 on 32:9: both pillarboxed, offsets relative to each monitor.
        let sources = [Size::new(1600, 1200), Size::new(2560, 1440)];
        let p = arrange(Layout::PerMonitor, Fit::Contain, &m, &sources);
        check(p[0], UvRect::FULL, Rect::new(320, 0, 1920, 1440));
        check(p[1], UvRect::FULL, Rect::new(1280, 0, 2560, 1440));
        assert_eq!(p[2], Placement::default());
    }
}
