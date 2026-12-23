//! Desktop widget logic: sizes, layout, snapping, what each widget shows and when it runs.
//!
//! Everything here is pure. The worker draws with it and the manager previews with it, so
//! both agree. Per-kind sizes are methods on [`WidgetKind`].

mod content;
mod layout;
mod rules;
mod snap;

pub use content::{BAR_STEPS, Content, bars, next_clock_wake, percent, progress, speed};
pub use layout::{Area, Line, anchor, font_px, font_weight, resolve, set_font_size};
pub use rules::{Conditions, Needs, monitor_for, needs, runs};
pub use snap::{Corner, Guide, MARGIN, Resized, SNAP_PX, Snapped, drag_corner, drag_move};
pub use wf_fit::{Rect, Size};
pub use wf_settings::{AnchorX, AnchorY, HourFormat, Widget, WidgetKind};

/// A default `kind` widget in the middle of `monitor`, with an id not in `existing_ids`.
pub fn new_widget<'a>(
    kind: WidgetKind,
    monitor: &str,
    existing_ids: impl IntoIterator<Item = &'a str>,
) -> Widget {
    let (width, height) = kind.default_size();
    Widget {
        id: wf_settings::fresh_widget_id(existing_ids),
        kind,
        monitor: monitor.into(),
        enabled: true,
        anchor_x: AnchorX::Center,
        anchor_y: AnchorY::Center,
        x: 0.0,
        y: 0.0,
        width,
        height,
        font_size: kind.default_font_size(),
        font_family: String::new(),
        font_weight: 0,
        hour_format: HourFormat::System,
        color: "#ffffff".into(),
        opacity: 1.0,
    }
}

#[cfg(test)]
mod tests;
