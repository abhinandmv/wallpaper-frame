//! Moving and resizing with the mouse, snapping to the monitor and to other widgets.

use crate::{Area, Rect, Widget, WidgetKind};
use wf_settings::FONT_RANGE;

/// How close, in screen pixels, an edge must be to be pulled onto a line.
pub const SNAP_PX: i32 = 8;
/// Distance from the monitor's edges that widgets snap to, in 96-dpi units.
pub const MARGIN: f32 = 32.0;

/// A line that was snapped to, in pixels on the monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guide {
    /// Vertical line at this x.
    X(i32),
    /// Horizontal line at this y.
    Y(i32),
}

/// Result of [`drag_move`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapped {
    pub rect: Rect,
    /// Lines to draw; empty when nothing pulled.
    pub guides: Vec<Guide>,
}

/// Result of [`drag_corner`].
#[derive(Debug, Clone, PartialEq)]
pub struct Resized {
    pub rect: Rect,
    /// Lines to draw; empty when nothing pulled.
    pub guides: Vec<Guide>,
    /// The widget's new font size, in 96-dpi units.
    pub font_size: f32,
}

/// The corner being dragged; the opposite one stays put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Moves a widget to `to` (where the mouse wants it), kept on the monitor. `others` are the
/// other widgets on this monitor; `snap` is false while Alt is held.
pub fn drag_move(to: Rect, others: &[Rect], area: &Area, snap: bool) -> Snapped {
    let mut rect = area.clamp(to);
    let mut guides = Vec::new();
    if snap {
        let max = area.usable();
        let (x, lines) = snap_pos(rect.x, rect.width, max.width, area.size.width, margin(area), &spans_x(others));
        rect.x = x;
        guides.extend(lines.into_iter().map(Guide::X));
        let (y, lines) = snap_pos(rect.y, rect.height, max.height, area.size.height, margin(area), &spans_y(others));
        rect.y = y;
        guides.extend(lines.into_iter().map(Guide::Y));
    }
    Snapped { rect, guides }
}

/// Resizes a widget by dragging `corner` to `to`. `start` is its rect when the drag began and `w`
/// the widget as it was then. Text widgets keep their shape and scale their font with the box;
/// the visualizer resizes freely. `others` and `snap` as in [`drag_move`].
pub fn drag_corner(
    w: &Widget,
    start: Rect,
    corner: Corner,
    to: (i32, i32),
    others: &[Rect],
    area: &Area,
    snap: bool,
) -> Resized {
    let start = area.clamp(start);
    let max = area.usable();
    let left = matches!(corner, Corner::TopLeft | Corner::BottomLeft);
    let top = matches!(corner, Corner::TopLeft | Corner::TopRight);
    let x = Side::new(left, start.x, start.width, max.width);
    let y = Side::new(top, start.y, start.height, max.height);
    let (lines_x, lines_y) = if snap {
        let m = margin(area);
        (lines(max.width, area.size.width, m, &spans_x(others)), lines(max.height, area.size.height, m, &spans_y(others)))
    } else {
        (Vec::new(), Vec::new())
    };
    let want = (x.len_to(to.0), y.len_to(to.1));
    let min = w.kind.min_size(w.font_size);
    let min = (f64::from(min.0) * area.scale(), f64::from(min.1) * area.scale());

    let (width, height, font_size) = if w.kind == WidgetKind::Visualizer {
        let free = |side: &Side, want: f64, min: f64, lines: &[i32]| {
            let room = f64::from(side.room);
            let len = want.max(min).min(room);
            let pulled = side.pull(len, lines).filter(|l| (min..=room).contains(l));
            pulled.unwrap_or(len)
        };
        (free(&x, want.0, min.0, &lines_x), free(&y, want.1, min.1, &lines_y), w.font_size)
    } else {
        // A box that is the minimum give or take pixel rounding scales from the exact minimum,
        // so its shape does not drift over many drags.
        let exact = |px: i32, min: f64| if (f64::from(px) - min).abs() <= 1.0 { min } else { px.into() };
        let (bw, bh) = (exact(start.width, min.0), exact(start.height, min.1));
        let font = f64::from(w.font_size);
        let smallest = f64::from(FONT_RANGE.0) / font;
        // Staying on the monitor wins over the smallest font.
        let largest = (f64::from(FONT_RANGE.1) / font).min(f64::from(x.room) / bw).min(f64::from(y.room) / bh);
        // The size whose corner is nearest to the mouse.
        let by = ((want.0 * bw + want.1 * bh) / (bw * bw + bh * bh)).max(smallest).min(largest);
        let pulled = [(&x, bw, &lines_x), (&y, bh, &lines_y)]
            .into_iter()
            .filter_map(|(side, base, lines)| {
                let len = side.pull(base * by, lines)?;
                Some((len / base, (len - base * by).abs()))
            })
            .filter(|(by, _)| (smallest..=largest).contains(by))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let by = pulled.map_or(by, |p| p.0);
        let font = ((font * by) as f32).clamp(FONT_RANGE.0, FONT_RANGE.1);
        (bw * by, bh * by, font)
    };

    let (rx, width) = x.place(width);
    let (ry, height) = y.place(height);
    let mut guides = Vec::new();
    let edge = if left { rx } else { rx + width };
    guides.extend(lines_x.contains(&edge).then_some(Guide::X(edge)));
    let edge = if top { ry } else { ry + height };
    guides.extend(lines_y.contains(&edge).then_some(Guide::Y(edge)));
    Resized { rect: Rect::new(rx, ry, width, height), guides, font_size }
}

/// One axis of a corner drag: the edge that stays and the space in front of it.
struct Side {
    fixed: i32,
    /// The dragged edge is the left or top one.
    backwards: bool,
    room: i32,
}

impl Side {
    fn new(backwards: bool, pos: i32, len: i32, usable: i32) -> Self {
        if backwards {
            Self { fixed: pos + len, backwards, room: pos + len }
        } else {
            Self { fixed: pos, backwards, room: usable - pos }
        }
    }

    /// Length of the box when its dragged edge is at `edge`; negative on the wrong side.
    fn len_to(&self, edge: i32) -> f64 {
        let d = f64::from(edge) - f64::from(self.fixed);
        if self.backwards { -d } else { d }
    }

    /// Length that puts the dragged edge on the nearest line within reach.
    fn pull(&self, len: f64, lines: &[i32]) -> Option<f64> {
        let near = |l: &f64| (l - len).abs();
        lines
            .iter()
            .map(|&line| self.len_to(line))
            .filter(|l| near(l) <= f64::from(SNAP_PX))
            .min_by(|a, b| near(a).total_cmp(&near(b)))
    }

    /// Position and length in whole pixels.
    fn place(&self, len: f64) -> (i32, i32) {
        let len = (len.round() as i32).clamp(1, self.room);
        (if self.backwards { self.fixed - len } else { self.fixed }, len)
    }
}

fn margin(area: &Area) -> i32 {
    (f64::from(MARGIN) * area.scale()).round() as i32
}

/// Start and end of each rect along x.
fn spans_x(rects: &[Rect]) -> Vec<(i32, i32)> {
    rects.iter().map(|r| (r.x, r.x + r.width)).collect()
}

/// Start and end of each rect along y.
fn spans_y(rects: &[Rect]) -> Vec<(i32, i32)> {
    rects.iter().map(|r| (r.y, r.y + r.height)).collect()
}

/// Every line a dragged edge snaps to along one axis.
fn lines(usable: i32, total: i32, margin: i32, others: &[(i32, i32)]) -> Vec<i32> {
    let mut all = vec![0, margin, usable - margin, usable, total / 2];
    all.extend(others.iter().flat_map(|&(start, end)| [start, end]));
    all
}

/// Snapped position of a moving box along one axis, and the lines it then touches.
fn snap_pos(pos: i32, len: i32, usable: i32, total: i32, margin: i32, others: &[(i32, i32)]) -> (i32, Vec<i32>) {
    // (position, line touched there)
    let mut spots = vec![
        (0, 0),
        (margin, margin),
        (usable - len, usable),
        (usable - margin - len, usable - margin),
        ((total - len) / 2, total / 2),
    ];
    for &(start, end) in others {
        spots.extend([start, end].into_iter().flat_map(|line| [(line, line), (line - len, line)]));
    }
    spots.retain(|&(p, _)| (p - pos).abs() <= SNAP_PX && (0..=usable - len).contains(&p));
    let Some(&(best, _)) = spots.iter().min_by_key(|(p, _)| (p - pos).abs()) else {
        return (pos, Vec::new());
    };
    let mut touched: Vec<i32> = spots.into_iter().filter(|s| s.0 == best).map(|s| s.1).collect();
    touched.sort_unstable();
    touched.dedup();
    (best, touched)
}
