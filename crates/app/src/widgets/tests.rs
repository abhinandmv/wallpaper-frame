use super::*;
use wf_pause::Why;
use wf_system::stats::{Memory, Network};
use wf_widgets::AnchorX;
use windows::Win32::Foundation::RECT;

fn monitor(dpi: u32, taskbar: i32) -> Monitor {
    let rect = RECT { left: -1920, top: 100, right: 0, bottom: 1180 };
    let work = RECT { bottom: rect.bottom - taskbar, ..rect };
    Monitor { id: "A".into(), rect, handle: 1, work, primary: true, dpi }
}

fn at(x: f32) -> Widget {
    Widget { x, ..wf_widgets::new_widget(WidgetKind::Battery, "A", []) } // centred, 208 x 52
}

#[test]
fn text_is_aligned_to_the_side_the_widget_is_anchored_to() {
    for side in [AnchorX::Left, AnchorX::Center, AnchorX::Right] {
        assert_eq!(layout(&Widget { anchor_x: side, ..at(700.0) }, &monitor(96, 0)).1.align, side);
    }
}

#[test]
fn layout_follows_dpi_and_stays_above_the_taskbar() {
    let w = Widget { y: 5000.0, color: "#102030".into(), opacity: 0.5, ..at(0.0) };
    let (r, look) = layout(&w, &monitor(144, 60));
    assert_eq!((r.width, r.height, r.y + r.height), (312, 78, 1080 - 60), "relative to the monitor");
    let plain = Look { px: 39.0, scale: 1.5, align: AnchorX::Center, family: String::new(), weight: 400, title_weight: 600, rgb: 0x10_2030, opacity: 0.5 };
    assert_eq!(look, plain);
    // A font or weight is part of the look, so choosing one redraws the widget, and only it.
    let chosen = Widget { font_family: "Bahnschrift".into(), font_weight: 800, ..w.clone() };
    assert_eq!(layout(&chosen, &monitor(144, 60)), (r, Look { family: "Bahnschrift".into(), weight: 800, title_weight: 900, ..plain }));
    assert_eq!(layout(&Widget { kind: WidgetKind::Clock, ..w }, &monitor(144, 60)).1.weight, 300);
}

#[test]
fn only_hidden_monitors_stop_widgets_and_a_paused_wallpaper_the_visualizer() {
    let runs = |verdict, hidden| [WidgetKind::Clock, WidgetKind::Visualizer].map(|k| wf_widgets::runs(k, conditions(verdict, hidden)));
    assert_eq!(runs(Verdict::Play, false), [true, true]);
    assert_eq!(runs(Verdict::PlayMuted, false), [true, true]);
    assert_eq!(runs(Verdict::Pause(Why::Manual), false), [true, false]);
    assert_eq!(runs(Verdict::Pause(Why::Manual), true), [false, false]);
    assert_eq!(runs(Verdict::Play, true), [false, false], "covered, though nothing else pauses for it");
}

#[test]
fn values_show_only_once_known_and_survive_a_missing_reading() {
    let mut v = Values::default();
    assert_eq!([WidgetKind::System, WidgetKind::Network, WidgetKind::Battery].map(|k| v.content(k)), [None, None, None]);
    assert_eq!(v.content(WidgetKind::Visualizer), Some(Content::Visualizer { bars: vec![0; BARS] }));

    let memory = Some(Memory { percent: 46, used_bytes: 1, total_bytes: 2 });
    v.readings = newer(Readings { memory, ..Readings::default() }, v.readings);
    assert_eq!(v.content(WidgetKind::System), None, "no CPU reading yet");
    v.readings = newer(Readings { cpu: Some(13.6), memory, ..Readings::default() }, v.readings);
    v.readings = newer(Readings { memory, ..Readings::default() }, v.readings);
    assert_eq!(v.content(WidgetKind::System), Some(Content::System { cpu_pct: 14, mem_pct: 46 }));

    v.readings.network = Some(Network { download: 13_002_342.0, upload: 838_861.0 });
    assert_eq!(v.content(WidgetKind::Network), Some(Content::Network { down: "12.4 MB/s".into(), up: "820 KB/s".into() }));
    v.readings.battery = Some(Battery::Absent);
    assert_eq!(v.content(WidgetKind::Battery), Some(Content::NoBattery));
    v.readings.battery = Some(Battery::Present { percent: 82, charging: true, plugged_in: true });
    assert_eq!(v.content(WidgetKind::Battery), Some(Content::Battery { pct: 82, charging: true }));
}

#[test]
fn sampling_reads_only_what_is_needed() {
    assert_eq!(want(Needs { audio: true, now_playing: true, ..Needs::default() }), Want::default());
    assert_eq!(want(Needs { system: true, ..Needs::default() }), Want { cpu: true, memory: true, ..Want::default() });
    assert_eq!(want(Needs { network: true, battery: true, ..Needs::default() }), Want { network: true, battery: true, ..Want::default() });
}

#[test]
fn songs_show_while_playing_or_paused() {
    let playing = NowPlaying {
        source_app: "p".into(),
        title: "Song".into(),
        artist: "Band".into(),
        album: String::new(),
        album_artist: String::new(),
        track_number: 0,
        genres: Vec::new(),
        status: Playback::Paused,
        position: 50.0,
        start: 0.0,
        end: 200.0,
        reported_at: None,
        art: None,
    };
    let want = Content::NowPlaying { title: "Song".into(), artist: "Band".into(), progress: 25 };
    assert_eq!(song(Some(&playing), true), Some(want));
    assert_eq!(song(None, true), None, "the watcher hasn't looked yet: keep what is shown");
    assert_eq!(song(None, false), Some(Content::NothingPlaying));
    for ended in [NowPlaying { status: Playback::Stopped, ..playing.clone() }, NowPlaying { title: String::new(), ..playing }] {
        assert_eq!(song(Some(&ended), false), Some(Content::NothingPlaying));
    }
}

#[test]
fn bars_cover_every_band_of_both_sides() {
    assert_eq!(spectrum_bars(&[0.0; 128]), [0.0; BARS]);
    for band in 0..128 {
        let mut levels = [0.0; 128];
        levels[band] = 0.7;
        let bars = spectrum_bars(&levels);
        let lit: Vec<usize> = (0..BARS).filter(|&i| bars[i] == 0.7).collect();
        assert!((1..=2).contains(&lit.len()), "band {band}: {lit:?}");
        assert!(lit.contains(&(band % 64 * BARS / 64)), "band {band}: {lit:?}");
    }
}

#[test]
fn clocks_wake_right_at_the_minute() {
    let at = |ms| until_next_minute(UNIX_EPOCH + Duration::from_millis(ms));
    assert_eq!([0, 250, 59_990].map(at), [60_000, 59_750, 10].map(Duration::from_millis));
}

#[test]
fn the_date_is_weekday_day_and_month_without_a_year() {
    let part = |pattern| formatted(|buf| unsafe {
        GetDateFormatEx(PCWSTR::null(), ENUM_DATE_FORMATS_FLAGS(0), None, pattern, Some(buf), PCWSTR::null())
    });
    let text = date_text();
    assert!(text.starts_with(&part(w!("dddd"))) && text.contains(&part(w!("d"))), "{text}");
    assert!(!text.contains(&part(w!("yyyy"))), "{text}");
    assert!(!time_text().is_empty() && !time_text().contains(' '));
}

#[test]
fn every_kind_draws_on_a_real_device_only_inside_its_surface() {
    let Ok(gpu) = Gpu::new(wf_quality::GpuPolicy::Auto) else { return eprintln!("no graphics device; skipped") };
    let pen = draw::Pen::new().unwrap();
    let px = 26.0;
    let contents = [
        Content::Clock { text: "10:41".into() },
        Content::Date { text: "Wednesday 23 December".into() },
        Content::System { cpu_pct: 0, mem_pct: 100 },
        Content::Network { down: "0 KB/s".into(), up: "12.4 MB/s".into() },
        Content::Battery { pct: 82, charging: false },
        Content::NoBattery,
        Content::NowPlaying { title: "A title much too long for the box it is in".repeat(3), artist: String::new(), progress: 38 },
        Content::NothingPlaying,
        Content::Visualizer { bars: vec![32; BARS] },
    ];
    // The app's own font, wide and narrow ones, one with only one weight, and one that isn't there.
    for family in ["", "Verdana", "Impact", "Courier New", "Segoe Script", "No Such Font"] {
        for (weight, align) in [(100, AnchorX::Left), (400, AnchorX::Center), (900, AnchorX::Right)] {
            let look = Look { px, scale: 1.0, align, family: family.into(), weight, title_weight: 900, rgb: 0xff_ffff, opacity: 0.8 };
            for content in &contents {
                // The smallest box of the narrowest kind: every line has to shrink or be cut off.
                let (width, height) = WidgetKind::Clock.min_size(px);
                let drawn = pen.record(&gpu, (width, height), &look, content).unwrap_or_else(|e| panic!("{family} {content:?}: {e}"));
                // SAFETY: asks our own context how far a finished recording reaches.
                let ink = unsafe { gpu.d2d().GetImageLocalBounds(&drawn) }.unwrap();
                // Letters may lean over the edge a little; the surface has `draw::pad` around the box for that.
                let lean = 0.3 * px;
                assert!(ink.left >= -lean && ink.right <= width + lean, "{family} {weight} {content:?}: {} to {} of {width}", ink.left, ink.right);
            }
        }
    }
}

#[test]
fn an_unknown_font_draws_like_no_font_and_weights_change_the_text() {
    let Ok(gpu) = Gpu::new(wf_quality::GpuPolicy::Auto) else { return eprintln!("no graphics device; skipped") };
    let pen = draw::Pen::new().unwrap();
    let reach = |family: &str, weight| {
        let look = Look { px: 40.0, scale: 1.0, align: AnchorX::Left, family: family.into(), weight, title_weight: weight, rgb: 0, opacity: 1.0 };
        let drawn = pen.record(&gpu, (2000.0, 60.0), &look, &Content::Date { text: "Wednesday 23 December".into() }).unwrap();
        // SAFETY: asks our own context how far a finished recording reaches.
        unsafe { gpu.d2d().GetImageLocalBounds(&drawn) }.unwrap().right
    };
    assert_eq!(reach("No Such Font", 400), reach("", 400));
    assert_ne!(reach("Courier New", 400), reach("", 400));
    assert!(reach("", 700) > reach("", 400) && reach("", 400) > reach("", 300), "bolder text is wider");
}

#[test]
fn silence_asks_for_no_redraw() {
    let mut w = Widgets::default();
    assert!(w.hear(&[0.001; 128]), "too quiet to see");
    w.look_again = false;
    assert!(w.hear(&[0.0; 128]) && !w.look_again);
    assert!(!w.hear(&[0.5; 128]) && w.look_again);
}
