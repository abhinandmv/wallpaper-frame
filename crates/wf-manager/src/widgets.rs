//! Widget layout for the page: `wf-widgets` applied to the monitors the page knows. Nothing here
//! keeps or saves anything; the page stores the result with its other settings.

use wf_settings::{MAX_WIDGETS, Settings, Widget};
use wf_widgets::{
    Area, Corner, Guide, Line, Rect, Size, anchor, drag_corner, drag_move, font_px, font_weight, monitor_for, new_widget, resolve, set_font_size,
};

use crate::ipc::{Guides, MonitorInfo, PlacedWidget, Response, WidgetChange};

/// Where every widget is drawn. Widgets of a missing monitor are on the main one.
pub fn place(widgets: &[Widget], monitors: &[MonitorInfo]) -> Vec<PlacedWidget> {
    widgets
        .iter()
        .filter_map(|w| {
            let m = shown_on(w, monitors)?;
            let area = area(m);
            let r = resolve(w, &area);
            Some(PlacedWidget {
                id: w.id.clone(),
                monitor: m.id.clone(),
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
                font_px: font_px(w, r, &area),
                weight: font_weight(w, Line::Body),
                title_weight: font_weight(w, Line::Title),
            })
        })
        .collect()
}

/// Answers [`Request::WidgetLayout`](crate::Request::WidgetLayout).
pub fn layout(widgets: Vec<Widget>, change: Option<WidgetChange>, monitors: &[MonitorInfo]) -> Response {
    let mut widgets = tidy(widgets);
    let mut guides = Guides::default();
    let mut changed = None;
    if let Some(change) = change {
        match apply(&mut widgets, change, monitors) {
            Ok((id, lines)) => {
                // What a save would make of it, so the page never shows anything else.
                widgets = tidy(widgets);
                changed = widgets.iter().find(|w| w.id == id).cloned();
                for line in lines {
                    match line {
                        Guide::X(x) => guides.x.push(x),
                        Guide::Y(y) => guides.y.push(y),
                    }
                }
            }
            Err(message) => return Response::error(message),
        }
    }
    Response::WidgetLayout { widget: changed, placed: place(&widgets, monitors), guides }
}

/// Changes one widget; returns its id and the lines it snapped to.
fn apply(widgets: &mut Vec<Widget>, change: WidgetChange, monitors: &[MonitorInfo]) -> Result<(String, Vec<Guide>), &'static str> {
    const GONE: &str = "That widget is gone.";
    const NO_MONITOR: &str = "Connect a monitor first.";
    if let WidgetChange::Add { kind, monitor, at } = change {
        if widgets.len() >= MAX_WIDGETS {
            return Err("That is as many widgets as there can be. Remove one first.");
        }
        let mut w = new_widget(kind, &monitor, widgets.iter().map(|w| w.id.as_str()));
        if let Some((x, y)) = at {
            let area = area(shown_on(&w, monitors).ok_or(NO_MONITOR)?);
            let r = resolve(&w, &area);
            let to = Rect::new(x.saturating_sub(r.width / 2), y.saturating_sub(r.height / 2), r.width, r.height);
            move_to(&mut w, drag_move(to, &[], &area, false).rect, &area);
        }
        let id = w.id.clone();
        widgets.push(w);
        return Ok((id, Vec::new()));
    }
    let id = change.id().to_string();
    let at = widgets.iter().position(|w| w.id == id).ok_or(GONE)?;
    let monitor = shown_on(&widgets[at], monitors).ok_or(NO_MONITOR)?;
    let area = area(monitor);
    let others: Vec<Rect> = widgets
        .iter()
        .filter(|w| w.id != id && w.enabled && shown_on(w, monitors).is_some_and(|m| m.id == monitor.id))
        .map(|w| resolve(w, &area))
        .collect();
    let w = &mut widgets[at];
    let start = resolve(w, &area);
    let mut guides = Vec::new();
    match change {
        WidgetChange::Add { .. } => unreachable!("handled above"),
        WidgetChange::Move { to: (x, y), snap, .. } => {
            let to = drag_move(Rect { x, y, ..start }, &others, &area, snap);
            guides = to.guides;
            move_to(w, to.rect, &area);
        }
        WidgetChange::Resize { left, top, to, snap, .. } => {
            let corner = match (left, top) {
                (true, true) => Corner::TopLeft,
                (false, true) => Corner::TopRight,
                (true, false) => Corner::BottomLeft,
                (false, false) => Corner::BottomRight,
            };
            // Start from the text as drawn, which is smaller when the box had to shrink to fit.
            w.font_size = font_px(w, start, &area) / scale(monitor);
            let to = drag_corner(w, start, corner, to, &others, &area, snap);
            guides = to.guides;
            w.font_size = to.font_size;
            resize_to(w, to.rect, &area);
        }
        WidgetChange::Font { size, .. } => set_font_size(w, size),
        WidgetChange::Family { family, .. } => w.font_family = family,
        WidgetChange::Weight { weight, .. } => w.font_weight = weight,
        WidgetChange::Place { x, y, width, height, .. } => {
            let min = w.kind.min_size(w.font_size);
            let px = |units: Option<f32>, now: i32| units.map_or(now, |u| (u * scale(monitor)).round() as i32);
            let to = Rect::new(
                px(x, start.x),
                px(y, start.y),
                px(width.map(|v| v.max(min.0)), start.width),
                px(height.map(|v| v.max(min.1)), start.height),
            );
            let to = drag_move(to, &[], &area, false).rect;
            if width.is_some() || height.is_some() {
                resize_to(w, to, &area);
            } else {
                move_to(w, to, &area);
            }
        }
        WidgetChange::Monitor { monitor, .. } => w.monitor = monitor,
    }
    Ok((id, guides))
}

/// Stores the place of `r` and leaves the size alone, so moving never changes it by rounding.
fn move_to(w: &mut Widget, r: Rect, area: &Area) {
    (w.anchor_x, w.anchor_y, w.x, w.y, _, _) = anchor(r, area);
}

fn resize_to(w: &mut Widget, r: Rect, area: &Area) {
    (w.anchor_x, w.anchor_y, w.x, w.y, w.width, w.height) = anchor(r, area);
}

/// The monitor `w` is drawn on; `None` without any monitors.
fn shown_on<'a>(w: &Widget, monitors: &'a [MonitorInfo]) -> Option<&'a MonitorInfo> {
    let main = monitors.iter().find(|m| m.primary).or(monitors.first())?;
    let ids: Vec<&str> = monitors.iter().map(|m| m.id.as_str()).collect();
    let id = monitor_for(w, &ids, &main.id);
    monitors.iter().find(|m| m.id == id)
}

fn scale(m: &MonitorInfo) -> f32 {
    if m.dpi == 0 { 1.0 } else { m.dpi as f32 / 96.0 }
}

fn area(m: &MonitorInfo) -> Area {
    Area { size: Size::new(m.width, m.height), scale: scale(m), reserved_bottom: m.reserved_bottom }
}

/// The same checks as on load and save.
fn tidy(widgets: Vec<Widget>) -> Vec<Widget> {
    let mut s = Settings { widgets, ..Settings::default() };
    s.tidy();
    s.widgets
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_settings::WidgetKind;

    fn monitors() -> Vec<MonitorInfo> {
        vec![
            MonitorInfo { id: "A".into(), width: 1920, height: 1080, dpi: 96, reserved_bottom: 48, primary: true, ..Default::default() },
            MonitorInfo { id: "B".into(), x: 1920, width: 3840, height: 2160, dpi: 144, reserved_bottom: 72, ..Default::default() },
        ]
    }

    fn run(widgets: &[Widget], change: WidgetChange) -> (Widget, PlacedWidget, Guides) {
        match layout(widgets.to_vec(), Some(change), &monitors()) {
            Response::WidgetLayout { widget: Some(w), placed, guides } => {
                let p = placed.into_iter().find(|p| p.id == w.id).unwrap();
                (w, p, guides)
            }
            other => panic!("{other:?}"),
        }
    }

    fn add(widgets: &[Widget], kind: WidgetKind, monitor: &str, at: Option<(i32, i32)>) -> (Widget, PlacedWidget) {
        let (w, p, _) = run(widgets, WidgetChange::Add { kind, monitor: monitor.into(), at });
        (w, p)
    }

    #[test]
    fn adds_in_the_centre_or_where_dropped() {
        let (clock, p) = add(&[], WidgetKind::Clock, "B", None);
        assert_eq!((p.x + p.width / 2, p.y + p.height / 2, p.monitor.as_str()), (1920, 1080, "B"));
        assert_eq!(p.font_px, 225.0, "150 units at 150%");
        let (date, p) = add(std::slice::from_ref(&clock), WidgetKind::Date, "A", Some((600, 300)));
        assert_ne!(date.id, clock.id);
        assert!((p.x + p.width / 2 - 600).abs() <= 1 && (p.y + p.height / 2 - 300).abs() <= 1, "{p:?}");
        let (_, p) = add(&[], WidgetKind::Date, "A", Some((i32::MAX, i32::MIN)));
        assert_eq!((p.x + p.width, p.y), (1920, 0), "kept on the monitor");
        let full: Vec<Widget> = (0..MAX_WIDGETS).map(|i| Widget { id: format!("n{i}"), ..clock.clone() }).collect();
        let one_more = WidgetChange::Add { kind: WidgetKind::Date, monitor: "A".into(), at: None };
        assert!(matches!(layout(full, Some(one_more.clone()), &monitors()), Response::Error { .. }));
        assert_eq!(layout(Vec::new(), None, &[]), Response::WidgetLayout { widget: None, placed: Vec::new(), guides: Guides::default() });
    }

    #[test]
    fn moving_snaps_and_what_is_stored_resolves_to_the_same_rect() {
        for m in ["A", "B"] {
            let (w, start) = add(&[], WidgetKind::System, m, None);
            for to in [(37, 5), (101, 777), (900, 400), (1500, 900), (-50, 9999)] {
                let change = WidgetChange::Move { id: w.id.clone(), to, snap: false };
                let (moved, p, guides) = run(std::slice::from_ref(&w), change);
                if to.0 >= 0 {
                    assert_eq!((p.x, p.y), to, "{m}");
                }
                assert_eq!((p.width, p.height, moved.width), (start.width, start.height, w.width));
                assert_eq!(guides, Guides::default());
                // Saved and loaded again.
                let stored: Vec<Widget> = serde_json::from_str(&serde_json::to_string(&[moved]).unwrap()).unwrap();
                assert_eq!(place(&stored, &monitors()), [p]);
            }
        }
        let (w, _) = add(&[], WidgetKind::System, "A", None);
        let near = |snap| WidgetChange::Move { id: w.id.clone(), to: (35, 300), snap };
        let (_, p, guides) = run(std::slice::from_ref(&w), near(true));
        assert_eq!((p.x, p.y, guides.x), (32, 300, vec![32]), "pulled to the margin");
        assert_eq!(run(std::slice::from_ref(&w), near(false)).1.x, 35, "Alt");
    }

    #[test]
    fn only_visible_neighbours_on_the_same_monitor_pull() {
        let (w, _) = add(&[], WidgetKind::System, "A", None);
        let (other, op) = add(std::slice::from_ref(&w), WidgetKind::Network, "A", Some((500, 200)));
        let to = WidgetChange::Move { id: w.id.clone(), to: (op.x + 4, 700), snap: true };
        assert_eq!(run(&[w.clone(), other.clone()], to.clone()).1.x, op.x);
        let hidden = Widget { enabled: false, ..other.clone() };
        assert_eq!(run(&[w.clone(), hidden], to.clone()).1.x, op.x + 4);
        let elsewhere = Widget { monitor: "B".into(), ..other };
        assert_eq!(run(&[w, elsewhere], to).1.x, op.x + 4);
    }

    #[test]
    fn corners_scale_text_and_round_trip() {
        for m in ["A", "B"] {
            let (w, p) = add(&[], WidgetKind::Clock, m, None);
            let to = (p.x + p.width + 150, p.y + p.height + 60);
            let change = WidgetChange::Resize { id: w.id.clone(), left: false, top: false, to, snap: false };
            let (bigger, q, _) = run(std::slice::from_ref(&w), change);
            assert!(bigger.font_size > w.font_size && q.width > p.width, "{q:?}");
            assert_eq!((q.x, q.y), (p.x, p.y), "the other corner stays");
            let stored: Vec<Widget> = serde_json::from_str(&serde_json::to_string(&[bigger]).unwrap()).unwrap();
            assert_eq!(place(&stored, &monitors()), [q]);
        }
        let (bars, p) = add(&[], WidgetKind::Visualizer, "A", None);
        let change = WidgetChange::Resize { id: bars.id.clone(), left: true, top: true, to: (p.x - 100, p.y + 20), snap: false };
        let (_, q, _) = run(&[bars], change);
        assert_eq!((q.x, q.y, q.width, q.height), (p.x - 100, p.y + 20, p.width + 100, p.height - 20));
    }

    #[test]
    fn a_text_shrunk_to_fit_resizes_from_what_is_shown() {
        let (w, _) = add(&[], WidgetKind::Date, "A", None);
        let (huge, p, _) = run(&[w], WidgetChange::Font { id: "w1".into(), size: 240.0 });
        assert_eq!((huge.font_size, p.width), (240.0, 1920));
        let change = WidgetChange::Resize { id: "w1".into(), left: false, top: false, to: (960, p.y), snap: false };
        let (_, q, _) = run(&[huge], change);
        assert!(q.width < p.width && q.font_px < p.font_px, "{q:?}");
    }

    #[test]
    fn a_font_and_weight_change_the_text_and_nothing_else() {
        let (w, p) = add(&[], WidgetKind::NowPlaying, "A", None);
        assert_eq!((w.font_family.as_str(), w.font_weight, p.weight, p.title_weight), ("", 0, 400, 600), "as before fonts could be chosen");
        assert_eq!(add(&[], WidgetKind::Clock, "A", None).1.weight, 300);
        let (named, q, _) = run(&[w], WidgetChange::Family { id: "w1".into(), family: "  Not\u{7} Installed ".into() });
        assert_eq!((named.font_family.as_str(), &q), ("Not Installed", &p), "kept as typed, tidied");
        let (bold, q, _) = run(&[named], WidgetChange::Weight { id: "w1".into(), weight: 760 });
        assert_eq!((bold.font_family.as_str(), bold.font_weight, q.weight, q.title_weight), ("Not Installed", 800, 800, 900));
        assert_eq!(PlacedWidget { weight: 400, title_weight: 600, ..q }, p, "the box stays");
        let (plain, q, _) = run(&[bold], WidgetChange::Weight { id: "w1".into(), weight: 0 });
        assert_eq!((plain.font_weight, q), (0, p));
    }

    #[test]
    fn number_fields_change_only_what_they_name() {
        let (w, p) = add(&[], WidgetKind::Visualizer, "B", None);
        let place = |x, y, width, height| WidgetChange::Place { id: w.id.clone(), x, y, width, height };
        let (_, q, _) = run(std::slice::from_ref(&w), place(Some(100.0), None, None, None));
        assert_eq!((q.x, q.y, q.width, q.height), (150, p.y, p.width, p.height), "units are 96 dpi");
        let (_, q, _) = run(std::slice::from_ref(&w), place(None, None, Some(1.0), None));
        assert_eq!((q.x, q.width, q.height), (p.x, 90, p.height), "never below the smallest box");
        let (_, q, _) = run(std::slice::from_ref(&w), place(None, Some(1e9), None, Some(1e9)));
        assert_eq!((q.y, q.height), (0, 2160 - 72));
    }

    #[test]
    fn widgets_of_a_missing_monitor_are_drawn_on_the_main_one_and_stay_its() {
        let (w, _) = add(&[], WidgetKind::Clock, "gone", None);
        let (moved, p, _) = run(&[w], WidgetChange::Move { id: "w1".into(), to: (0, 0), snap: true });
        assert_eq!((p.monitor.as_str(), moved.monitor.as_str()), ("A", "gone"));
        let (picked, p, _) = run(&[moved], WidgetChange::Monitor { id: "w1".into(), monitor: "B".into() });
        assert_eq!((p.monitor.as_str(), picked.monitor.as_str(), p.x, p.y), ("B", "B", 0, 0));
        let gone = WidgetChange::Font { id: "w9".into(), size: 20.0 };
        assert!(matches!(layout(vec![picked], Some(gone), &monitors()), Response::Error { .. }));
    }
}
