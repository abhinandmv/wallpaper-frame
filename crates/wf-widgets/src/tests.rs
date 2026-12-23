use super::*;

const KINDS: [WidgetKind; 7] = [
    WidgetKind::Clock,
    WidgetKind::Date,
    WidgetKind::System,
    WidgetKind::Network,
    WidgetKind::Battery,
    WidgetKind::NowPlaying,
    WidgetKind::Visualizer,
];
const SCALES: [f32; 6] = [1.0, 1.25, 1.5, 1.75, 2.25, 3.0];

fn area(width: i32, height: i32, scale: f32, reserved_bottom: i32) -> Area {
    Area { size: Size::new(width, height), scale, reserved_bottom }
}

fn widget(kind: WidgetKind) -> Widget {
    new_widget(kind, "", [])
}

fn store(w: &mut Widget, r: Rect, a: &Area) {
    (w.anchor_x, w.anchor_y, w.x, w.y, w.width, w.height) = anchor(r, a);
}

fn inside(r: Rect, a: &Area) -> bool {
    r.x >= 0
        && r.y >= 0
        && r.width >= 1
        && r.height >= 1
        && r.x + r.width <= a.size.width
        && r.y + r.height <= a.size.height - a.reserved_bottom
}

// ---- sizes ----

#[test]
fn weights_are_the_old_ones_until_one_is_chosen() {
    for kind in KINDS {
        let mut w = widget(kind);
        let body = if kind == WidgetKind::Clock { 300 } else { 400 };
        assert_eq!((font_weight(&w, Line::Body), font_weight(&w, Line::Title)), (body, body + 200), "{kind:?}");
        for (chosen, title) in [(100, 300), (500, 700), (700, 900), (800, 900), (900, 900)] {
            w.font_weight = chosen;
            assert_eq!((font_weight(&w, Line::Body), font_weight(&w, Line::Title)), (chosen, title), "{kind:?}");
        }
        w.font_weight = 5000; // never tidied
        assert_eq!(font_weight(&w, Line::Title), 900);
    }
}

#[test]
fn default_and_minimum_sizes_match_the_prototype() {
    use WidgetKind::*;
    for (kind, font, w, h) in [
        (Clock, 150.0, 2.75, 1.15),
        (Date, 40.0, 12.5, 1.3),
        (System, 26.0, 10.0, 4.2),
        (Network, 26.0, 8.5, 2.6),
        (Battery, 26.0, 8.0, 2.0),
        (NowPlaying, 28.0, 14.0, 3.4),
    ] {
        assert_eq!(kind.default_font_size(), font);
        assert_eq!(kind.default_size(), (w * font, h * font));
        assert_eq!(kind.min_size(100.0), (w * 100.0, h * 100.0));
    }
    assert_eq!(Visualizer.default_size(), (620.0, 150.0));
    assert_eq!(Visualizer.min_size(240.0), (60.0, 30.0));
}

#[test]
fn a_new_widget_is_valid_centred_and_has_its_own_id() {
    let a = area(1920, 1080, 1.0, 48);
    for kind in KINDS {
        let w = new_widget(kind, "MON-A", ["w1", "x", "w2"]);
        assert_eq!((w.id.as_str(), w.monitor.as_str(), w.enabled), ("w3", "MON-A", true));
        let r = resolve(&w, &a);
        assert!((2 * r.x + r.width - 1920).abs() <= 1 && (2 * r.y + r.height - 1080).abs() <= 1, "{r:?}");
        let mut s = wf_settings::Settings { widgets: vec![w.clone()], ..Default::default() };
        s.tidy();
        assert_eq!(s.widgets[0], w, "already within the allowed ranges");
    }
}

// ---- layout ----

#[test]
fn storing_a_rect_and_resolving_it_gives_the_same_rect() {
    for scale in SCALES {
        let a = area(2561, 1439, scale, 40);
        for (width, height) in [(413, 173), (60, 31), (2561, 1399), (1000, 700)] {
            for x in (0..=2561 - width).step_by(37).chain([2561 - width]) {
                for y in (0..=1399 - height).step_by(41).chain([1399 - height]) {
                    let r = Rect::new(x, y, width, height);
                    let mut w = widget(WidgetKind::Visualizer);
                    store(&mut w, r, &a);
                    assert_eq!(resolve(&w, &a), r, "scale {scale}");
                }
            }
        }
    }
}

#[test]
fn a_rect_is_stored_from_its_nearest_edge_or_centre() {
    let a = area(1920, 1080, 2.0, 0);
    let at = |x, y| {
        let (ax, ay, x, y, ..) = anchor(Rect::new(x, y, 200, 100), &a);
        (ax, ay, x, y)
    };
    assert_eq!(at(40, 20), (AnchorX::Left, AnchorY::Top, 20.0, 10.0));
    assert_eq!(at(1920 - 240, 1080 - 120), (AnchorX::Right, AnchorY::Bottom, 20.0, 10.0));
    assert_eq!(at(860, 490), (AnchorX::Center, AnchorY::Center, 0.0, 0.0));
    assert_eq!(at(840, 530), (AnchorX::Center, AnchorY::Center, -10.0, 20.0));
    // As wide as the monitor: centred, not stuck to one side.
    assert_eq!(anchor(Rect::new(0, 0, 1920, 100), &a).0, AnchorX::Center);
}

#[test]
fn alignment_survives_a_new_resolution_and_dpi() {
    let from = area(1920, 1080, 1.0, 0);
    let mut right = widget(WidgetKind::Date);
    store(&mut right, Rect::new(1920 - 500 - 32, 32, 500, 52), &from);
    let mut mid = widget(WidgetKind::Date);
    store(&mut mid, Rect::new(710, 1080 - 52 - 40, 500, 52), &from);
    for (width, height, scale) in [(3840, 2160, 1.0), (3840, 2160, 2.0), (1280, 720, 1.0), (1080, 1920, 1.5)] {
        let to = area(width, height, scale, 0);
        let px = |units: f32| (units * scale).round() as i32;
        let r = resolve(&right, &to);
        assert_eq!((width - r.x - r.width, r.y, r.width), (px(32.0), px(32.0), px(500.0)));
        let r = resolve(&mid, &to);
        assert_eq!((2 * r.x + r.width, height - r.y - r.height), (width, px(40.0)));
    }
}

#[test]
fn nothing_ends_up_off_screen() {
    let areas = [area(1920, 1080, 1.0, 48), area(800, 600, 3.0, 144), area(320, 200, 1.5, 0), area(1080, 1920, 1.25, 60)];
    let far = [-16384.0, -100.0, 0.0, 500.0, 16384.0, f32::NAN, f32::INFINITY];
    for a in &areas {
        for kind in KINDS {
            for ax in [AnchorX::Left, AnchorX::Center, AnchorX::Right] {
                for ay in [AnchorY::Top, AnchorY::Center, AnchorY::Bottom] {
                    for (x, y) in far.iter().flat_map(|&x| far.map(|y| (x, y))) {
                        let w = Widget { anchor_x: ax, anchor_y: ay, x, y, ..widget(kind) };
                        let r = resolve(&w, a);
                        assert!(inside(r, a), "{r:?} on {a:?}");
                    }
                }
            }
        }
    }
    // Nonsense monitors must not panic.
    resolve(&widget(WidgetKind::Clock), &area(0, 0, 0.0, 50));
    resolve(&widget(WidgetKind::Clock), &area(100, 100, f32::NAN, i32::MAX));
}

#[test]
fn text_shrinks_with_a_box_that_did_not_fit() {
    let w = widget(WidgetKind::Clock);
    let big = area(1920, 1080, 2.0, 0);
    assert!((font_px(&w, resolve(&w, &big), &big) - 300.0).abs() < 0.5);
    let small = area(206, 600, 1.0, 0);
    let font = font_px(&w, resolve(&w, &small), &small);
    assert!(2.75 * font <= 206.1, "{font}");
}

#[test]
fn font_size_grows_the_box_from_the_aligned_side() {
    let a = area(1920, 1080, 1.0, 0);
    // Which part stays put, in halves of the width.
    for (x, halves) in [(100, 0), (860, 1), (1920 - 208 - 100, 2)] {
        let side = |r: Rect| 2 * r.x + halves * r.width;
        let mut w = widget(WidgetKind::Battery);
        store(&mut w, Rect::new(x, 200, 208, 52), &a);
        let before = resolve(&w, &a);
        set_font_size(&mut w, 52.0);
        let after = resolve(&w, &a);
        assert_eq!((after.width, after.height, w.font_size), (416, 104, 52.0));
        assert_eq!(side(before), side(after));
        assert_eq!(before.y, after.y);
    }
    let mut w = widget(WidgetKind::Clock);
    set_font_size(&mut w, 1000.0);
    assert_eq!((w.font_size, w.width), (240.0, 660.0));
    set_font_size(&mut w, f32::NAN);
    assert_eq!(w.font_size, 240.0);
    let mut bars = widget(WidgetKind::Visualizer);
    set_font_size(&mut bars, 100.0);
    assert_eq!(bars, widget(WidgetKind::Visualizer));
}

// ---- snapping ----

#[test]
fn moving_snaps_to_edges_margin_and_centre() {
    let a = area(1920, 1080, 1.5, 60);
    let go = |x, y| drag_move(Rect::new(x, y, 300, 100), &[], &a, true);
    // Left edge, 48 px margin, centre, right margin, right edge.
    for (x, to, line) in [(7, 0, 0), (55, 48, 48), (803, 810, 960), (1575, 1572, 1872), (1614, 1620, 1920)] {
        let s = go(x, 300);
        assert_eq!((s.rect.x, s.guides), (to, vec![Guide::X(line)]), "from {x}");
    }
    // The bottom lines sit above the taskbar; the centre is the monitor's.
    for (y, to, line) in [(-50, 0, 0), (485, 490, 540), (868, 872, 972), (915, 920, 1020), (5000, 920, 1020)] {
        let s = go(300, y);
        assert_eq!((s.rect.y, s.guides), (to, vec![Guide::Y(line)]), "from {y}");
    }
    // Just out of reach: 9 px.
    let s = go(48 + 9, 48 + 9);
    assert_eq!((s.rect.x, s.rect.y, s.guides.len()), (57, 57, 0));
}

#[test]
fn moving_snaps_to_other_widgets_and_picks_the_nearest_line() {
    let a = area(1920, 1080, 1.0, 0);
    let other = Rect::new(400, 300, 200, 100);
    let go = |x, y| drag_move(Rect::new(x, y, 150, 80), &[other], &a, true);
    assert_eq!(go(405, 700).rect.x, 400, "left to left");
    assert_eq!(go(596, 700).rect.x, 600, "left to right");
    assert_eq!(go(246, 700).rect.x, 250, "right to left");
    assert_eq!(go(455, 700).rect.x, 450, "right to right");
    let s = go(403, 402);
    assert_eq!((s.rect.x, s.rect.y), (400, 400));
    assert_eq!(s.guides, [Guide::X(400), Guide::Y(400)]);

    // Same width: both edges line up, both guides are shown.
    let s = drag_move(Rect::new(402, 700, 200, 80), &[other], &a, true);
    assert_eq!(s.guides, [Guide::X(400), Guide::X(600)]);
    // The margin (32) is 5 px away, this widget's edge 2.
    let near = Rect::new(39, 0, 10, 10);
    assert_eq!(drag_move(Rect::new(37, 500, 150, 80), &[near], &a, true).rect.x, 39);
}

#[test]
fn alt_turns_snapping_off_but_not_the_screen_limits() {
    let a = area(1920, 1080, 1.0, 48);
    let s = drag_move(Rect::new(5, 5, 300, 100), &[Rect::new(7, 7, 50, 50)], &a, false);
    assert_eq!(s, Snapped { rect: Rect::new(5, 5, 300, 100), guides: vec![] });
    let s = drag_move(Rect::new(-90, 9000, 300, 100), &[], &a, false);
    assert_eq!((s.rect.x, s.rect.y, s.guides.len()), (0, 1080 - 48 - 100, 0));

    let bars = widget(WidgetKind::Visualizer);
    let start = Rect::new(100, 100, 620, 150);
    let s = drag_corner(&bars, start, Corner::BottomRight, (1885, 1029), &[], &a, false);
    assert_eq!((s.rect, s.guides.len()), (Rect::new(100, 100, 1785, 929), 0));
}

#[test]
fn the_visualizer_resizes_freely_and_snaps_each_edge() {
    let a = area(1920, 1080, 1.0, 0);
    let bars = widget(WidgetKind::Visualizer);
    let start = Rect::new(400, 400, 620, 150);
    let go = |corner, to| drag_corner(&bars, start, corner, to, &[Rect::new(1200, 700, 90, 90)], &a, true);

    let s = go(Corner::BottomRight, (1500, 600));
    assert_eq!((s.rect, s.guides.len(), s.font_size), (Rect::new(400, 400, 1100, 200), 0, bars.font_size));
    let s = go(Corner::BottomRight, (1196, 795));
    assert_eq!((s.rect, s.guides), (Rect::new(400, 400, 800, 390), vec![Guide::X(1200), Guide::Y(790)]));
    let s = go(Corner::TopLeft, (36, -20));
    assert_eq!((s.rect, s.guides), (Rect::new(32, 0, 988, 550), vec![Guide::X(32), Guide::Y(0)]));
    let s = go(Corner::TopRight, (964, 200));
    assert_eq!((s.rect, s.guides), (Rect::new(400, 200, 560, 350), vec![Guide::X(960)]), "centre line");
    // Dragged past the fixed corner: stops at the minimum.
    assert_eq!(go(Corner::BottomLeft, (5000, -5000)).rect, Rect::new(960, 400, 60, 30));
}

#[test]
fn text_resizes_in_shape_with_its_font() {
    let a = area(1920, 1080, 1.0, 0);
    let w = widget(WidgetKind::Battery); // 208 x 52 at font 26
    let start = Rect::new(600, 500, 208, 52);
    let s = drag_corner(&w, start, Corner::BottomRight, (1016, 604), &[], &a, true);
    assert_eq!((s.rect, s.font_size), (Rect::new(600, 500, 416, 104), 52.0));
    let s = drag_corner(&w, start, Corner::TopLeft, (392, 448), &[], &a, true);
    assert_eq!((s.rect, s.font_size), (Rect::new(392, 448, 416, 104), 52.0));

    // Right edge pulled onto another widget; the font follows.
    let s = drag_corner(&w, start, Corner::BottomRight, (1016, 604), &[Rect::new(1020, 0, 50, 50)], &a, true);
    assert_eq!((s.rect, s.guides), (Rect::new(600, 500, 420, 105), vec![Guide::X(1020)]));
    assert_eq!(s.font_size, 52.5);

    // Font limits.
    let s = drag_corner(&w, start, Corner::BottomRight, (0, 0), &[], &a, true);
    assert_eq!((s.rect.width, s.rect.height, s.font_size), (96, 24, 12.0));
    let origin = Rect::new(0, 0, 208, 52);
    let s = drag_corner(&w, origin, Corner::BottomRight, (9000, 9000), &[], &area(3840, 2160, 1.0, 0), true);
    assert_eq!((s.rect.width, s.rect.height, s.font_size), (1920, 480, 240.0));
}

#[test]
fn any_resize_stays_on_screen_and_can_be_stored() {
    for a in [area(1920, 1080, 1.25, 60), area(2560, 1440, 1.0, 0), area(300, 200, 2.0, 40)] {
        for kind in KINDS {
            let mut w = widget(kind);
            let start = resolve(&w, &a);
            for corner in [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight] {
                for to in [(-500, -500), (100, 90), (700, 333), (1500, 800), (i32::MAX, i32::MIN)] {
                    for snap in [true, false] {
                        let s = drag_corner(&w, start, corner, to, &[Rect::new(90, 90, 80, 40)], &a, snap);
                        assert!(inside(s.rect, &a), "{kind:?} {corner:?} {to:?}: {s:?}");
                        assert!((12.0..=240.0).contains(&s.font_size));
                    }
                }
            }
            let s = drag_corner(&w, start, Corner::BottomRight, (900, 700), &[], &a, true);
            w.font_size = s.font_size;
            store(&mut w, s.rect, &a);
            assert_eq!(resolve(&w, &a), s.rect);
        }
    }
}

#[test]
fn repeated_resizes_do_not_change_the_shape_of_text() {
    let a = area(3840, 2160, 1.0, 0);
    let mut w = widget(WidgetKind::Clock);
    let mut r = Rect::new(100, 100, 413, 173);
    for i in 0..50 {
        let to = if i % 2 == 0 { (0, 0) } else { (760, 376) };
        let s = drag_corner(&w, r, Corner::BottomRight, to, &[], &a, false);
        (r, w.font_size) = (s.rect, s.font_size);
    }
    assert_eq!((r.width, r.height, w.font_size), (660, 276, 240.0));
}

// ---- content ----

#[test]
fn speeds_read_well_and_ignore_tiny_changes() {
    let (kb, mb) = (1024.0, 1024.0 * 1024.0);
    for (rate, text) in [
        (0.0, "0 KB/s"),
        (-5.0, "0 KB/s"),
        (f64::NAN, "0 KB/s"),
        (300.0, "0 KB/s"),
        (42.4 * kb, "42 KB/s"),
        (99.8 * kb, "100 KB/s"),
        (800.0 * kb, "800 KB/s"),
        (803.0 * kb, "800 KB/s"),
        (1023.9 * kb, "1020 KB/s"),
        (mb, "1.0 MB/s"),
        (12.4 * mb, "12.4 MB/s"),
        (12.41 * mb, "12.4 MB/s"),
        (1023.96 * mb, "1.0 GB/s"),
        (2.5 * kb * mb, "2.5 GB/s"),
    ] {
        assert_eq!(speed(rate), text, "{rate}");
    }
}

#[test]
fn values_are_bucketed_so_content_only_changes_when_visible() {
    assert_eq!([-3.0, 0.4, 41.6, 250.0, f32::NAN].map(percent), [0, 0, 42, 100, 0]);
    assert_eq!(progress(50.0, Some(200.0)), 25);
    assert_eq!(progress(50.9, Some(200.0)), 25);
    assert_eq!((progress(500.0, Some(200.0)), progress(9.0, None), progress(9.0, Some(0.0))), (100, 0, 0));
    assert_eq!(bars(&[0.0, 0.001, 0.5, 1.0, 9.0, -1.0, f32::NAN]), [0, 0, 32, 64, 64, 0, 0]);

    let system = |cpu, mem| Content::System { cpu_pct: percent(cpu), mem_pct: percent(mem) };
    assert_eq!(system(12.1, 60.2), system(12.4, 59.8));
    assert_ne!(system(12.1, 60.2), system(13.0, 60.2));
    let song = |secs| Content::NowPlaying { title: "T".into(), artist: "A".into(), progress: progress(secs, Some(200.0)) };
    assert_eq!(song(50.0), song(51.0));
    assert_ne!(song(50.0), song(52.0));
    assert_ne!(Content::NoBattery, Content::Battery { pct: 0, charging: false });
}

#[test]
fn clocks_wake_at_the_next_minute() {
    assert_eq!([0, 1, 59, 60, 1_700_000_039].map(next_clock_wake), [60, 59, 1, 60, 1]);
}

// ---- rules ----

#[test]
fn widgets_stop_when_hidden_and_only_the_visualizer_follows_the_wallpaper() {
    let on = Conditions::default();
    for kind in KINDS {
        assert!(runs(kind, on));
        for hidden in [
            Conditions { session_away: true, ..on },
            Conditions { display_off: true, ..on },
            Conditions { locked: true, ..on },
            Conditions { fullscreen_on_its_monitor: true, ..on },
        ] {
            assert!(!runs(kind, hidden), "{kind:?} {hidden:?}");
        }
        assert_eq!(runs(kind, Conditions { wallpaper_paused: true, ..on }), kind != WidgetKind::Visualizer);
    }
}

#[test]
fn only_what_running_widgets_use_is_needed() {
    assert_eq!(needs([]), Needs::default());
    let all = KINDS.map(widget);
    assert_eq!(needs(&all), Needs { audio: true, now_playing: true, system: true, network: true, battery: true });
    assert_eq!(needs(&all[..2]), Needs::default(), "clock and date need nothing");
    assert_eq!(needs(&all[2..3]), Needs { system: true, ..Needs::default() });
    assert_eq!(needs(&all[3..4]), Needs { network: true, ..Needs::default() });
    assert_eq!(needs(&all[4..5]), Needs { battery: true, ..Needs::default() });
    assert_eq!(needs(&all[5..6]), Needs { now_playing: true, ..Needs::default() });
    assert_eq!(needs(&all[6..]), Needs { audio: true, ..Needs::default() });
    let off = Widget { enabled: false, ..widget(WidgetKind::Visualizer) };
    assert_eq!(needs([&off]), Needs::default());
}

#[test]
fn a_widget_falls_back_to_the_main_monitor() {
    let w = new_widget(WidgetKind::Clock, "B", []);
    assert_eq!(monitor_for(&w, &["A", "B"], "A"), "B");
    assert_eq!(monitor_for(&w, &["A"], "A"), "A");
    assert_eq!(monitor_for(&widget(WidgetKind::Clock), &["", "A"], "A"), "A");
}
