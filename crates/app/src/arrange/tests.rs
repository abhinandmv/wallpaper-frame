use super::*;
use wf_widgets::{AnchorX, AnchorY, WidgetKind, new_widget};

fn monitors() -> Vec<MonitorInfo> {
    let a = MonitorInfo { id: "A".into(), name: "Display 1".into(), width: 1920, height: 1080, dpi: 96, reserved_bottom: 48, primary: true, ..Default::default() };
    let b = MonitorInfo { id: "B".into(), name: "Display 2".into(), x: 1920, width: 3840, height: 2160, dpi: 144, primary: false, ..a.clone() };
    vec![a, b]
}

fn widget(kind: WidgetKind, id: &str, monitor: &str, x: f32, y: f32) -> Widget {
    Widget { id: id.into(), anchor_x: AnchorX::Left, anchor_y: AnchorY::Top, x, y, ..new_widget(kind, monitor, []) }
}

/// A battery at 100, 200, a visualizer at 700, 500, a hidden clock, and a date on monitor B.
fn board() -> Board {
    let widgets = vec![
        widget(WidgetKind::Battery, "bat", "A", 100.0, 200.0),
        widget(WidgetKind::Visualizer, "viz", "A", 700.0, 500.0),
        Widget { enabled: false, ..widget(WidgetKind::Clock, "off", "A", 100.0, 200.0) },
        widget(WidgetKind::Date, "date", "B", 50.0, 400.0),
    ];
    Board::new(widgets, monitors(), "A").unwrap()
}

fn key(b: &mut Board, key: Key) -> Act {
    b.apply(Input::Key { key, shift: false })
}

fn drag(b: &mut Board, from: (i32, i32), to: (i32, i32)) {
    b.apply(Input::Press(from.0, from.1));
    b.apply(Input::Move(to.0, to.1));
    b.apply(Input::Release(to.0, to.1));
}

fn middle(r: Rect) -> (i32, i32) {
    (r.x + r.width / 2, r.y + r.height / 2)
}

fn button(b: &Board, which: Button) -> (i32, i32) {
    middle(b.bar().buttons.iter().find(|(x, _)| *x == which).unwrap().1)
}

fn click(b: &mut Board, at: (i32, i32)) -> Act {
    b.apply(Input::Press(at.0, at.1));
    b.apply(Input::Release(at.0, at.1))
}

fn select(b: &mut Board, id: &str) -> Rect {
    b.focus = Focus::Widget(id.into());
    b.selected().unwrap()
}

#[test]
fn starts_on_the_asked_monitor_else_the_main_one() {
    assert_eq!(Board::new(Vec::new(), monitors(), "B").unwrap().monitor().id, "B");
    assert_eq!(Board::new(Vec::new(), monitors(), "gone").unwrap().monitor().id, "A");
    assert!(Board::new(Vec::new(), Vec::new(), "A").is_none());
}

#[test]
fn hits_widgets_handles_and_the_bar() {
    let mut b = board();
    assert_eq!(b.hit((110, 210)), Hit::Widget("bat".into()), "the hidden clock there takes no clicks");
    assert_eq!(b.hit((20, 1000)), Hit::Desktop);
    let bar = b.bar();
    assert_eq!(b.hit((bar.tip.x, bar.tip.y)), Hit::Bar);
    assert_eq!(b.hit(button(&b, Button::Done)), Hit::Button(Button::Done));

    assert_eq!(b.hit((96, 196)), Hit::Desktop, "no handles until it is selected");
    let r = select(&mut b, "bat");
    let corners = [(true, true), (false, true), (true, false), (false, false)];
    for ((x, y), corner) in handles(r, 1.0).into_iter().zip(corners) {
        assert_eq!(b.hit((x as i32, y as i32)), Hit::Corner("bat".into(), corner));
    }
    assert_eq!([(96, 196), (r.x + r.width + 4, 196), middle(r), (20, 1000), button(&b, Button::Done)].map(|(x, y)| b.pointer(x, y)),
        [Pointer::Nwse, Pointer::Nesw, Pointer::Move, Pointer::Arrow, Pointer::Hand]);
}

#[test]
fn a_click_selects_and_only_a_drag_moves() {
    let mut b = board();
    click(&mut b, (110, 210));
    assert_eq!((b.focus(), b.result()), (&Focus::Widget("bat".into()), (Vec::new(), Vec::new())));
    b.apply(Input::Press(110, 210));
    assert_eq!(b.apply(Input::Move(112, 211)), Act::Nothing, "a shaky click");
    b.apply(Input::Release(112, 211));
    assert_eq!(b.result().0, []);
    click(&mut b, (20, 1000));
    assert_eq!(b.focus(), &Focus::Nothing);
    assert_eq!(b.apply(Input::Move(500, 500)), Act::Nothing, "no button down");
}

#[test]
fn dragging_snaps_with_guides_and_alt_turns_that_off() {
    let mut b = board();
    b.apply(Input::Press(110, 210));
    b.apply(Input::Move(45, 210)); // left edge to 35, near the 32 margin
    assert_eq!((b.selected().unwrap().x, b.guides().x.as_slice()), (32, &[32][..]));
    b.apply(Input::Snap(false));
    assert_eq!((b.selected().unwrap().x, b.guides()), (35, &Guides::default()));
    b.apply(Input::Snap(true));
    assert_eq!(b.selected().unwrap().x, 32);
    b.apply(Input::Release(45, 210));
    assert_eq!((b.selected().unwrap().x, b.guides()), (32, &Guides::default()), "guides go with the drag");
    assert_eq!(b.apply(Input::Move(900, 900)), Act::Nothing);
}

#[test]
fn nothing_leaves_the_screen_or_goes_under_the_taskbar() {
    let mut b = board();
    for to in [(-4000, -4000), (9000, 9000)] {
        let from = middle(select(&mut b, "bat"));
        drag(&mut b, from, to);
        let r = b.selected().unwrap();
        assert!(r.x >= 0 && r.y >= 0 && r.x + r.width <= 1920 && r.y + r.height <= 1080 - 48, "{r:?}");
    }
}

#[test]
fn corners_resize_and_text_scales_along() {
    let mut b = board();
    b.snap = false;
    let r = select(&mut b, "bat");
    // Grabbed a little beside the corner: it must not jump there.
    let grab = (r.x + r.width + 6, r.y + r.height + 6);
    b.apply(Input::Press(grab.0, grab.1));
    b.apply(Input::Move(grab.0 + r.width, grab.1 + r.height));
    b.apply(Input::MouseLost);
    let big = b.selected().unwrap();
    assert_eq!((big.x, big.y, big.width, big.height), (r.x, r.y, 2 * r.width, 2 * r.height));
    let (changed, _) = b.result();
    assert_eq!((changed.len(), changed[0].font_size), (1, 2.0 * WidgetKind::Battery.default_font_size()));

    let r = select(&mut b, "viz");
    drag(&mut b, (r.x - 4, r.y - 4), (r.x - 104, r.y + 16));
    let freely = b.selected().unwrap();
    assert_eq!((freely.x, freely.y, freely.width, freely.height), (r.x - 100, r.y + 20, r.width + 100, r.height - 20));
}

#[test]
fn a_drag_out_and_back_ends_where_it_began() {
    let mut b = board();
    b.snap = false;
    let r = select(&mut b, "viz");
    b.apply(Input::Press(r.x + 5, r.y + 5));
    for step in [(3000, 3000), (-500, 7), (r.x + 5, r.y + 5)] {
        b.apply(Input::Move(step.0, step.1));
    }
    assert_eq!(b.selected(), Some(r));
}

#[test]
fn keys_move_cycle_and_remove() {
    let mut b = board();
    let tabs: Vec<Focus> = (0..6).map(|_| {
        key(&mut b, Key::Tab);
        b.focus().clone()
    }).collect();
    let on = |id: &str| Focus::Widget(id.into());
    assert_eq!(tabs, [on("bat"), on("viz"), Focus::Button(Button::Next), Focus::Button(Button::Cancel), Focus::Button(Button::Done), on("bat")]);
    b.apply(Input::Key { key: Key::Tab, shift: true });
    assert_eq!(b.focus(), &Focus::Button(Button::Done));

    let r = select(&mut b, "bat");
    key(&mut b, Key::Arrow(1, 0));
    b.apply(Input::Key { key: Key::Arrow(0, -1), shift: true });
    let moved = b.selected().unwrap();
    assert_eq!((moved.x, moved.y), (r.x + 1, r.y - 10));
    key(&mut b, Key::Delete);
    assert_eq!((b.focus(), b.selected()), (&Focus::Nothing, None));
    assert_eq!(b.hit((moved.x + 5, moved.y + 5)), Hit::Desktop);
    assert_eq!(key(&mut b, Key::Delete), Act::Nothing);
    assert_eq!(b.result(), (Vec::new(), vec!["bat".to_string()]));
}

#[test]
fn arrow_steps_follow_the_scaling() {
    let mut b = board();
    b.show("B");
    let r = select(&mut b, "date");
    b.apply(Input::Key { key: Key::Arrow(1, 0), shift: true });
    assert_eq!(b.selected().unwrap().x, r.x + 15);
}

#[test]
fn ways_to_finish() {
    let mut b = board();
    assert_eq!(key(&mut b, Key::Enter), Act::Done);
    assert_eq!(key(&mut b, Key::Space), Act::Nothing);
    assert_eq!((key(&mut b, Key::Escape), b.apply(Input::Close)), (Act::Cancel, Act::Cancel));
    b.focus = Focus::Button(Button::Cancel);
    assert_eq!((key(&mut b, Key::Enter), key(&mut b, Key::Space)), (Act::Cancel, Act::Cancel));
    let (done, cancel) = (button(&b, Button::Done), button(&b, Button::Cancel));
    assert_eq!((click(&mut b, done), click(&mut b, cancel)), (Act::Done, Act::Cancel));
    // Let go somewhere else: changed their mind.
    b.apply(Input::Press(done.0, done.1));
    assert_eq!(b.apply(Input::Release(20, 1000)), Act::Redraw);
    b.apply(Input::Press(110, 210));
    assert_eq!((key(&mut b, Key::Enter), key(&mut b, Key::Escape)), (Act::Nothing, Act::Cancel), "mid-drag");
}

#[test]
fn what_is_saved_is_anchored_and_resolves_to_where_it_was_left() {
    let mut b = board();
    b.snap = false;
    drag(&mut b, (110, 210), (1700, 990));
    let left_at = b.selected().unwrap();
    let (changed, removed) = b.result();
    assert_eq!((changed.len(), changed[0].id.as_str(), removed.len()), (1, "bat", 0));
    assert_eq!((changed[0].anchor_x, changed[0].anchor_y), (AnchorX::Right, AnchorY::Bottom));

    let mut s = wf_settings::Settings { widgets: board().widgets, ..Default::default() };
    s.widgets[0].color = "#102030".into(); // edited in the window meanwhile
    let sent = [serde_json::to_value(&changed[0]).unwrap(), serde_json::json!("junk"), serde_json::json!({"id": "bat", "kind": 5})];
    assert!(crate::manage::arranged(&mut s, &sent, &["viz".into()]));
    assert_eq!(s.widgets.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["bat", "off", "date"]);
    assert_eq!(s.widgets[0].color, "#102030");
    assert_eq!(rect_of(&place(&s.widgets, &monitors())[0]), left_at);
    let gone = Widget { id: "deleted".into(), ..changed[0].clone() };
    assert!(!crate::manage::arranged(&mut s, &[serde_json::to_value(gone).unwrap()], &[]), "never brings one back");
}

#[test]
fn other_monitors_keep_their_changes() {
    let mut b = board();
    b.snap = false;
    drag(&mut b, (110, 210), (310, 410));
    let next = button(&b, Button::Next);
    assert_eq!(b.label(Button::Next), "Show Display 2");
    assert_eq!(click(&mut b, next), Act::Switch);
    assert_eq!((b.monitor().id.as_str(), b.focus()), ("B", &Focus::Nothing));
    assert_eq!([b.hit((310, 410)), b.hit((310, 620))], [Hit::Desktop, Hit::Widget("date".into())], "only this monitor's widgets are here");
    b.focus = Focus::Button(Button::Next);
    assert_eq!(key(&mut b, Key::Space), Act::Switch);
    assert_eq!((b.monitor().id.as_str(), b.focus()), ("A", &Focus::Button(Button::Next)));
    assert_eq!(b.result().0.len(), 1);
    assert!(!b.show("A") && !b.show("gone") && b.show("B"));
    let one = Board::new(Vec::new(), monitors()[..1].to_vec(), "A").unwrap();
    assert!(one.bar().buttons.iter().all(|(x, _)| *x != Button::Next));
}

#[test]
fn the_bar_fits_and_makes_room_for_widgets() {
    let tall = MonitorInfo { width: 1080, height: 1920, dpi: 144, ..monitors()[0].clone() };
    for m in [monitors()[0].clone(), monitors()[1].clone(), tall.clone(), MonitorInfo { width: 800, height: 600, ..tall }] {
        let b = Board::new(Vec::new(), vec![m.clone(), monitors()[1].clone()], &m.id).unwrap();
        let bar = b.bar();
        let within = |r: Rect, o: Rect| r.x >= o.x && r.y >= o.y && r.x + r.width <= o.x + o.width && r.y + r.height <= o.y + o.height;
        assert!(within(bar.rect, Rect::new(0, 0, m.width, m.height)), "{m:?} {bar:?}");
        assert!(bar.buttons.iter().all(|(_, r)| within(*r, bar.rect) && !overlap(*r, bar.tip)) && within(bar.tip, bar.rect), "{m:?} {bar:?}");
    }
    let mut b = board();
    b.snap = false;
    let top = b.bar().rect;
    drag(&mut b, (110, 210), (960, 40));
    let low = b.bar().rect;
    assert!(low.y > top.y && low.y + low.height <= 1080 - 48, "{low:?}");
    let viz = middle(select(&mut b, "viz"));
    drag(&mut b, viz, (960, 1000));
    assert_eq!(b.bar().rect, low, "covered both ways: it stays");
}
