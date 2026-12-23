//! From stored widgets to pixels on a monitor and back.

use crate::{AnchorX, AnchorY, Rect, Size, Widget, WidgetKind};
use wf_settings::FONT_RANGE;

/// The monitor a widget is laid out on. Rects on it are in pixels from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    /// Whole monitor, in pixels.
    pub size: Size,
    /// dpi / 96.
    pub scale: f32,
    /// Pixels at the bottom to stay clear of (the taskbar); may be 0.
    pub reserved_bottom: i32,
}

impl Area {
    /// The part widgets may use: the monitor above the reserved strip.
    pub(crate) fn usable(&self) -> Size {
        let height = self.size.height.saturating_sub(self.reserved_bottom.max(0));
        Size::new(self.size.width.max(1), height.max(1))
    }

    pub(crate) fn scale(&self) -> f64 {
        if self.scale.is_finite() && self.scale > 0.0 { self.scale.into() } else { 1.0 }
    }

    /// `r` shrunk and moved until it is inside the usable part.
    pub(crate) fn clamp(&self, r: Rect) -> Rect {
        let max = self.usable();
        let (width, height) = (r.width.clamp(1, max.width), r.height.clamp(1, max.height));
        Rect::new(r.x.clamp(0, max.width - width), r.y.clamp(0, max.height - height), width, height)
    }
}

/// Where along one axis a distance is measured from.
#[derive(Clone, Copy)]
enum From {
    Start,
    Center,
    End,
}

/// Where the widget is drawn: always fully on the monitor and above the reserved strip.
pub fn resolve(w: &Widget, area: &Area) -> Rect {
    let from_x = match w.anchor_x {
        AnchorX::Left => From::Start,
        AnchorX::Center => From::Center,
        AnchorX::Right => From::End,
    };
    let from_y = match w.anchor_y {
        AnchorY::Top => From::Start,
        AnchorY::Center => From::Center,
        AnchorY::Bottom => From::End,
    };
    let max = area.usable();
    let axis = |from, offset: f32, len: f32, total: i32, usable: i32| {
        let len = ((f64::from(len) * area.scale()).round() as i32).clamp(1, usable);
        let (offset, total) = (f64::from(offset) * area.scale(), f64::from(total));
        let pos = match from {
            From::Start => offset,
            From::Center => (total - f64::from(len)) / 2.0 + offset,
            From::End => total - f64::from(len) - offset,
        };
        ((pos.round() as i32).clamp(0, usable - len), len)
    };
    let (x, width) = axis(from_x, w.x, w.width, area.size.width, max.width);
    let (y, height) = axis(from_y, w.y, w.height, area.size.height, max.height);
    Rect::new(x, y, width, height)
}

/// How to store a dragged rect: `(anchor_x, anchor_y, x, y, width, height)`, measured per axis
/// from whichever of the two edges and the centre is nearest, so it survives resolution and
/// DPI changes. Undoes [`resolve`].
pub fn anchor(r: Rect, area: &Area) -> (AnchorX, AnchorY, f32, f32, f32, f32) {
    let units = |px: f64| (px / area.scale()) as f32;
    let axis = |pos: i32, len: i32, total: i32| {
        let (start, end) = (f64::from(pos), f64::from(total) - f64::from(pos) - f64::from(len));
        let center = (start - end) / 2.0;
        if center.abs() <= start.min(end) {
            (From::Center, units(center))
        } else if start <= end {
            (From::Start, units(start))
        } else {
            (From::End, units(end))
        }
    };
    let (from_x, x) = axis(r.x, r.width, area.size.width);
    let (from_y, y) = axis(r.y, r.height, area.size.height);
    let anchor_x = match from_x {
        From::Start => AnchorX::Left,
        From::Center => AnchorX::Center,
        From::End => AnchorX::Right,
    };
    let anchor_y = match from_y {
        From::Start => AnchorY::Top,
        From::Center => AnchorY::Center,
        From::End => AnchorY::Bottom,
    };
    (anchor_x, anchor_y, x, y, units(r.width.into()), units(r.height.into()))
}

/// Font size in pixels for a widget drawn at `r` (from [`resolve`]); smaller than asked for
/// when the box had to shrink to fit the monitor.
pub fn font_px(w: &Widget, r: Rect, area: &Area) -> f32 {
    let fit = (r.width as f32 / w.width).min(r.height as f32 / w.height);
    w.font_size * fit.min(area.scale() as f32)
}

/// A line of text in a widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// Everything but a title.
    Body,
    /// The song title of a now-playing widget.
    Title,
}

/// Font weight (100 to 900) `w` draws `line` with: its own, else its kind's. A title is 200
/// heavier than the rest, as far as weights go.
pub fn font_weight(w: &Widget, line: Line) -> u16 {
    let body = if w.font_weight == 0 { w.kind.default_font_weight() } else { w.font_weight.clamp(100, 900) };
    match line {
        Line::Body => body,
        Line::Title => (body + 200).min(900),
    }
}

/// Changes the font size and scales the box with it. The box grows from the side the widget is
/// anchored to, since only its size changes. Does nothing to the visualizer, which has no text.
pub fn set_font_size(w: &mut Widget, size: f32) {
    if w.kind == WidgetKind::Visualizer || !size.is_finite() {
        return;
    }
    let size = size.clamp(FONT_RANGE.0, FONT_RANGE.1);
    let (min, by) = (w.kind.min_size(size), size / w.font_size);
    w.width = (w.width * by).max(min.0);
    w.height = (w.height * by).max(min.1);
    w.font_size = size;
}
