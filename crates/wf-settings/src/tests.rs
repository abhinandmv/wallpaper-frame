use super::*;

/// Unique temp folder, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("wf-settings-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn save_then_load_round_trips_and_leaves_no_temp_file() {
    let tmp = TempDir::new("roundtrip");
    let path = tmp.0.join("nested").join("settings.json");

    let mut s = Settings {
        pause: PauseWhen {
            fullscreen: false,
            fullscreen_scope: FullscreenScope::AllMonitors,
            on_battery: true,
            battery_saver: false,
        },
        sound: Sound {
            muted: true,
            volume: 33,
        },
        speed: 1.5,
        fit: FitMode::Contain,
        layout: MonitorLayout::Span,
        start_with_windows: true,
        hotkeys: false,
        fps_cap: 144,
        quality: Quality::Ultra,
        check_updates: false,
        ..Settings::default()
    };
    s.playlists.push(Playlist {
        name: "Evening".into(),
        items: vec!["a.mp4".into(), "b.png".into()],
        interval_secs: 90,
        shuffle: true,
    });
    *s.screen_mut(r"\\.\DISPLAY1") = Screen {
        wallpaper: Some(r"C:\Walls\sea.mp4".into()),
        fit: Some(FitMode::Center),
        playlist: Some("Evening".into()),
    };
    s.app_rules.push(AppRule {
        exe: "game.exe".into(),
        action: AppAction::Mute,
    });
    s.set_sound_tweak(
        "sea.mp4",
        SoundTweak {
            muted: Some(false),
            volume: Some(70),
        },
    );

    save(&s, &path).unwrap();
    // Saving again must replace the existing file.
    save(&s, &path).unwrap();
    let loaded = load(&path);
    assert!(loaded.problem.is_none());
    assert_eq!(loaded.settings, s);
    assert_eq!(
        fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1,
        "temp file left behind"
    );
}

#[test]
fn out_of_range_values_are_clamped_on_load_and_save() {
    let tmp = TempDir::new("clamp");
    let path = tmp.0.join("settings.json");
    fs::write(
        &path,
        r#"{ "sound": { "volume": 250 }, "speed": 9.0, "fps_cap": 5000,
             "playlists": [{ "name": "x", "items": ["a"], "interval_secs": 0 }],
             "sound_tweaks": { "w": { "volume": -20 } } }"#,
    )
    .unwrap();
    let s = load(&path).settings;
    assert_eq!(s.sound.volume, 100);
    assert_eq!(s.speed, SPEED_RANGE.1);
    assert_eq!(s.fps_cap, FPS_RANGE.1);
    assert_eq!(s.playlists[0].interval_secs, MIN_INTERVAL_SECS);
    assert_eq!(s.sound_tweaks["w"].volume, Some(0));

    let wild = Settings {
        speed: 0.01,
        fps_cap: 1,
        ..Settings::default()
    };
    save(&wild, &path).unwrap();
    let s = load(&path).settings;
    assert_eq!(s.speed, SPEED_RANGE.0);
    assert_eq!(s.fps_cap, FPS_RANGE.0);

    let mut nan = Settings {
        speed: f32::NAN,
        fps_cap: 0,
        ..Settings::default()
    };
    nan.tidy();
    assert_eq!(nan.speed, 1.0);
    assert_eq!(nan.fps_cap, 0, "0 means uncapped and must survive");
}

#[test]
fn missing_file_gives_defaults_without_problem() {
    let tmp = TempDir::new("missing");
    let loaded = load(&tmp.0.join("nope.json"));
    assert!(loaded.problem.is_none());
    assert_eq!(loaded.settings, Settings::default());
}

#[test]
fn corrupt_file_gives_defaults_and_reports() {
    let tmp = TempDir::new("corrupt");
    let path = tmp.0.join("settings.json");
    for junk in ["{ not json", "[1,2,3]", r#"{"fit":7,"speed":"fast"}"#, ""] {
        fs::write(&path, junk).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.settings, Settings::default(), "input: {junk:?}");
        assert!(loaded.problem.is_some(), "input: {junk:?}");
    }
}

#[test]
fn unknown_enum_values_fall_back_to_the_field_default() {
    let tmp = TempDir::new("enum");
    let path = tmp.0.join("settings.json");
    let text = r#"{ "fit": "sideways", "layout": "diagonal", "quality": 3, "hotkeys": false,
        "pause": { "fullscreen_scope": "galaxy", "on_battery": true },
        "screens": { "DISPLAY1": { "fit": "wobble", "wallpaper": "a.mp4" } } }"#;
    fs::write(&path, text).unwrap();
    let loaded = load(&path);
    assert!(loaded.problem.is_none(), "{:?}", loaded.problem);
    let s = loaded.settings;
    assert_eq!((s.fit, s.layout, s.quality), (FitMode::Cover, MonitorLayout::PerMonitor, Quality::High));
    assert_eq!(s.pause.fullscreen_scope, FullscreenScope::SameMonitor);
    assert!(s.pause.on_battery && !s.hotkeys, "valid neighbours are kept");
    let screen = &s.screens["DISPLAY1"];
    assert_eq!((screen.fit, screen.wallpaper.as_deref()), (None, Some("a.mp4")));
}

#[test]
fn unknown_fields_ignored_and_missing_fields_default() {
    let tmp = TempDir::new("partial");
    let path = tmp.0.join("settings.json");
    fs::write(&path, "\u{feff}{ \"from_the_future\": 1, \"hotkeys\": false, \"pause\": { \"on_battery\": true } }").unwrap();
    let loaded = load(&path);
    assert!(loaded.problem.is_none(), "{:?}", loaded.problem);
    let want = Settings {
        hotkeys: false,
        pause: PauseWhen {
            on_battery: true,
            ..PauseWhen::default()
        },
        ..Settings::default()
    };
    assert_eq!(loaded.settings, want);
}

#[test]
fn default_path_is_under_appdata() {
    let Some(p) = default_path() else {
        assert!(std::env::var_os("APPDATA").is_none_or(|v| v.is_empty()));
        return;
    };
    assert!(p.starts_with(std::env::var_os("APPDATA").unwrap()));
    assert!(p.ends_with(Path::new("wallpaper-frame").join("settings.json")));
}

#[test]
fn app_rules_are_normalised_and_deduplicated() {
    let mut s = Settings {
        app_rules: vec![
            AppRule {
                exe: r"C:\Program Files\Steam\Steam.EXE".into(),
                action: AppAction::KeepRunning,
            },
            AppRule {
                exe: "steam".into(),
                action: AppAction::Pause,
            },
            AppRule {
                exe: "  ".into(),
                action: AppAction::Pause,
            },
            AppRule {
                exe: r"C:\dir\".into(),
                action: AppAction::Pause,
            },
            AppRule {
                exe: "obs64".into(),
                action: AppAction::Mute,
            },
            AppRule {
                exe: "d:/tools/Blender.exe".into(),
                action: AppAction::Pause,
            },
        ],
        ..Settings::default()
    };
    s.tidy();
    let got: Vec<_> = s
        .app_rules
        .iter()
        .map(|r| (r.exe.as_str(), r.action))
        .collect();
    assert_eq!(
        got,
        [
            ("steam.exe", AppAction::KeepRunning),
            ("obs64.exe", AppAction::Mute),
            ("blender.exe", AppAction::Pause)
        ]
    );
    assert_eq!(s.app_action(r"E:\Games\OBS64.exe"), Some(AppAction::Mute));
    assert_eq!(s.app_action("notepad"), None);
    assert_eq!(normalize_exe(".exe"), None);
}

#[test]
fn playlists_and_screens_are_sanitised() {
    let mut s = Settings {
        playlists: vec![
            Playlist {
                name: " Rainy ".into(),
                items: vec![
                    r"C:\W\A".into(),
                    "c:/w/a/".into(),
                    "".into(),
                    "c:/w/b".into(),
                ],
                ..Playlist::default()
            },
            Playlist {
                name: "rainy".into(),
                ..Playlist::default()
            },
            Playlist {
                name: "   ".into(),
                ..Playlist::default()
            },
        ],
        ..Settings::default()
    };
    s.screen_mut("MON-A").playlist = Some("RAINY".into());
    s.screen_mut("MON-B").playlist = Some("gone".into());
    s.screen_mut("").wallpaper = Some("x".into());
    s.tidy();

    assert_eq!(s.playlists.len(), 1);
    assert_eq!(s.playlists[0].name, "Rainy");
    assert_eq!(s.playlists[0].items, [r"C:\W\A", "c:/w/b"]);
    assert_eq!(s.screens["MON-A"].playlist.as_deref(), Some("RAINY"));
    assert!(s.playlist("RAINY").is_some());
    assert_eq!(s.screens["MON-B"].playlist, None);
    assert!(!s.screens.contains_key(""));
}

#[test]
fn per_monitor_fit_overrides_global() {
    let mut s = Settings {
        fit: FitMode::Stretch,
        ..Settings::default()
    };
    s.screen_mut("left").fit = Some(FitMode::Contain);
    s.screen_mut("right").wallpaper = Some("a.png".into());
    assert_eq!(s.fit_for("left"), FitMode::Contain);
    assert_eq!(s.fit_for("right"), FitMode::Stretch);
    assert_eq!(s.fit_for("unknown"), FitMode::Stretch);
}

#[test]
fn sound_tweak_overrides_only_the_fields_it_sets() {
    let mut s = Settings {
        sound: Sound {
            muted: false,
            volume: 80,
        },
        ..Settings::default()
    };
    let wp = r"C:\Walls\drums.mp4";
    assert_eq!(
        s.sound_for(wp),
        Sound {
            muted: false,
            volume: 80
        }
    );

    s.set_sound_tweak(
        wp,
        SoundTweak {
            muted: Some(true),
            volume: Some(35),
        },
    );
    assert_eq!(
        s.sound_for(wp),
        Sound {
            muted: true,
            volume: 35
        }
    );

    // Volume only: mute follows the global flag.
    s.set_sound_tweak(
        wp,
        SoundTweak {
            muted: None,
            volume: Some(35),
        },
    );
    assert_eq!(
        s.sound_for(wp),
        Sound {
            muted: false,
            volume: 35
        }
    );
    s.sound.muted = true;
    assert_eq!(
        s.sound_for(wp),
        Sound {
            muted: true,
            volume: 35
        }
    );

    // Explicit unmute beats global mute; volume follows global.
    s.set_sound_tweak(
        wp,
        SoundTweak {
            muted: Some(false),
            volume: None,
        },
    );
    assert_eq!(
        s.sound_for(wp),
        Sound {
            muted: false,
            volume: 80
        }
    );

    // Other wallpapers are unaffected; an empty tweak removes the entry.
    assert_eq!(
        s.sound_for("other"),
        Sound {
            muted: true,
            volume: 80
        }
    );
    s.set_sound_tweak(wp, SoundTweak::default());
    assert!(s.sound_tweaks.is_empty());

    s.set_sound_tweak(
        wp,
        SoundTweak {
            muted: None,
            volume: Some(200),
        },
    );
    assert_eq!(s.sound_for(wp).volume, 100);
}

#[test]
fn manager_fields_round_trip_tidy_and_tolerate_bad_values() {
    let tmp = TempDir::new("manager");
    let path = tmp.0.join("settings.json");
    let mut s = Settings {
        pause_maximized: true,
        library_folders: vec![r" D:\Walls ".into(), "".into(), r"d:/walls/".into(), r"E:\More".into()],
        favourites: vec!["wf-1".into(), "wf-1".into(), " ".into(), "123".into()],
        ..Settings::default()
    };
    s.property_values.insert("wf-1".into(), serde_json::json!({ "speed": 3, "tint": "1 0 0" }).as_object().unwrap().clone());
    s.property_values.insert("wf-2".into(), serde_json::Map::new());
    save(&s, &path).unwrap();
    let got = load(&path).settings;
    assert!(got.pause_maximized);
    assert_eq!(got.library_folders, [r"D:\Walls", r"E:\More"]);
    assert_eq!(got.favourites, ["wf-1", "123"]);
    assert_eq!(got.property_values.len(), 1, "empty value maps are dropped");
    assert_eq!(got.property_values["wf-1"]["speed"], 3);

    // Wrong shapes fall back to defaults for that field only.
    fs::write(
        &path,
        r#"{ "speed": 1.5, "pause_maximized": "yes", "library_folders": 7, "favourites": {"a":1}, "property_values": [1] }"#,
    )
    .unwrap();
    let loaded = load(&path);
    assert!(loaded.problem.is_none(), "{:?}", loaded.problem);
    assert_eq!(loaded.settings.speed, 1.5);
    assert!(!loaded.settings.pause_maximized);
    assert!(loaded.settings.library_folders.is_empty());
    assert!(loaded.settings.favourites.is_empty());
    assert!(loaded.settings.property_values.is_empty());
}

#[test]
fn wallpaper_folder_defaults_round_trips_and_ignores_old_library_folders() {
    let tmp = TempDir::new("libfolder");
    let path = tmp.0.join("settings.json");
    // A file from before the wallpaper folder existed: its extra folders still load, unused.
    fs::write(&path, r#"{ "speed": 1.25, "library_folders": ["D:\\Walls", "E:\\More"] }"#).unwrap();
    let loaded = load(&path);
    assert!(loaded.problem.is_none(), "{:?}", loaded.problem);
    let s = loaded.settings;
    assert_eq!(s.speed, 1.25);
    assert_eq!(s.library_folder, None);
    assert_eq!(s.library_dir(), default_library_dir());
    let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    assert_eq!(default_library_dir(), exe_dir.join("wallpapers"), "next to the app");
    assert!(old_default_library_dir().ends_with(r"Pictures\wallpaper frame"));

    let s = Settings { library_folder: Some(r"  D:\My Walls ".into()), ..Settings::default() };
    save(&s, &path).unwrap();
    let got = load(&path).settings;
    assert_eq!(got.library_folder.as_deref(), Some(r"D:\My Walls"));
    assert_eq!(got.library_dir(), PathBuf::from(r"D:\My Walls"));

    for blank in [r#"{ "library_folder": "   " }"#, r#"{ "library_folder": 7 }"#] {
        fs::write(&path, blank).unwrap();
        let got = load(&path).settings;
        assert_eq!((got.library_dir(), got.library_folder), (default_library_dir(), None), "{blank}");
    }
    assert!(!serde_json::to_string(&Settings::default()).unwrap().contains("library_folder\""), "unset is not written");
}

#[test]
fn starter_wallpapers_flag_is_off_in_old_files_and_round_trips() {
    let tmp = TempDir::new("starter");
    let path = tmp.0.join("settings.json");
    fs::write(&path, r#"{ "speed": 1.25 }"#).unwrap();
    let mut s = load(&path).settings;
    assert!(!s.starter_wallpapers_added);
    s.starter_wallpapers_added = true;
    save(&s, &path).unwrap();
    assert!(load(&path).settings.starter_wallpapers_added);
}

#[test]
fn quality_mode_and_gpu_policy_default_round_trip_and_tolerate_bad_values() {
    let tmp = TempDir::new("quality");
    let path = tmp.0.join("settings.json");
    // A file from before these settings existed.
    fs::write(&path, r#"{ "quality": "low" }"#).unwrap();
    let s = load(&path).settings;
    assert_eq!((s.quality, s.quality_mode, s.gpu_policy), (Quality::Low, QualityMode::Auto, GpuPolicy::Auto));

    for policy in [GpuPolicy::PowerSaving, GpuPolicy::HighPerformance, GpuPolicy::Adapter(0x1_0000_d3a2)] {
        let s = Settings { quality_mode: QualityMode::Fixed, gpu_policy: policy, ..Settings::default() };
        save(&s, &path).unwrap();
        assert_eq!(load(&path).settings, s);
    }
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains(r#""adapter": 4295021474"#) && text.contains(r#""quality_mode": "fixed""#), "{text}");

    fs::write(&path, r#"{ "quality_mode": "turbo", "gpu_policy": { "adapter": "x" }, "hotkeys": false }"#).unwrap();
    let loaded = load(&path);
    assert!(loaded.problem.is_none(), "{:?}", loaded.problem);
    let s = loaded.settings;
    assert_eq!((s.quality_mode, s.gpu_policy, s.hotkeys), (QualityMode::Auto, GpuPolicy::Auto, false));
    fs::write(&path, r#"{ "gpu_policy": "high_performance" }"#).unwrap();
    assert_eq!(load(&path).settings.gpu_policy, GpuPolicy::HighPerformance);
}

#[test]
fn per_wallpaper_speed_overrides_the_global_one_and_is_clamped() {
    let tmp = TempDir::new("speed");
    let path = tmp.0.join("settings.json");
    assert_eq!(SPEED_RANGE, (0.1, 2.0));
    let mut s = Settings { speed: 0.5, ..Settings::default() };
    s.set_speed_tweak(r"C:\w\rain.mp4", Some(0.1));
    s.set_speed_tweak(r"C:\w\fast.mp4", Some(9.0));
    s.set_speed_tweak(r"C:\w\nan.mp4", Some(f32::NAN));
    assert_eq!(s.speed_for(r"C:\w\rain.mp4"), 0.1);
    assert_eq!(s.speed_for(r"C:\w\fast.mp4"), 2.0);
    assert_eq!(s.speed_for(r"C:\w\nan.mp4"), 0.5, "NaN is not stored");
    assert_eq!(s.speed_for(r"C:\w\other.mp4"), 0.5, "global speed otherwise");
    save(&s, &path).unwrap();
    assert_eq!(load(&path).settings.speed_tweaks, s.speed_tweaks);
    s.set_speed_tweak(r"C:\w\rain.mp4", None);
    assert_eq!(s.speed_for(r"C:\w\rain.mp4"), 0.5);

    fs::write(&path, r#"{ "speed": 0.05, "speed_tweaks": { "a.mp4": 0.01, "": 1.0, "b.mp4": 1.5 } }"#).unwrap();
    let got = load(&path).settings;
    assert_eq!(got.speed, 0.1);
    assert_eq!(got.speed_tweaks.len(), 2, "blank key dropped");
    assert_eq!((got.speed_for("a.mp4"), got.speed_for("b.mp4")), (0.1, 1.5));
    fs::write(&path, r#"{ "speed_tweaks": "fast" }"#).unwrap();
    assert!(load(&path).settings.speed_tweaks.is_empty());
}

fn widgets_from(json: &str) -> Vec<Widget> {
    let tmp = TempDir::new("widgets");
    let path = tmp.0.join("settings.json");
    fs::write(&path, format!(r#"{{ "speed": 1.5, "widgets": {json} }}"#)).unwrap();
    let loaded = load(&path);
    assert!(loaded.problem.is_none(), "{:?}", loaded.problem);
    assert_eq!(loaded.settings.speed, 1.5, "the rest of the file is kept");
    loaded.settings.widgets
}

#[test]
fn widgets_round_trip_with_the_agreed_json_names() {
    let tmp = TempDir::new("widgets-rt");
    let path = tmp.0.join("settings.json");
    let kinds = [
        (WidgetKind::Clock, "clock"),
        (WidgetKind::Date, "date"),
        (WidgetKind::System, "system"),
        (WidgetKind::Network, "network"),
        (WidgetKind::Battery, "battery"),
        (WidgetKind::NowPlaying, "now_playing"),
        (WidgetKind::Visualizer, "visualizer"),
    ];
    let widgets = kinds
        .iter()
        .map(|&(kind, name)| Widget {
            id: name.into(),
            kind,
            monitor: "MON-A".into(),
            enabled: false,
            anchor_x: AnchorX::Right,
            anchor_y: AnchorY::Center,
            x: 48.5,
            y: -20.25,
            width: 3000.0,
            height: 1500.0,
            font_size: 33.3,
            font_family: "Bahnschrift".into(),
            font_weight: 700,
            hour_format: HourFormat::H12,
            color: "#12abef".into(),
            opacity: 0.7,
        })
        .collect();
    let s = Settings { widgets, ..Settings::default() };
    save(&s, &path).unwrap();
    assert_eq!(load(&path).settings, s);

    let json = serde_json::to_value(&s).unwrap();
    for (w, (_, name)) in json["widgets"].as_array().unwrap().iter().zip(kinds) {
        assert_eq!(w["kind"], name);
        assert_eq!((&w["anchor_x"], &w["anchor_y"]), (&"right".into(), &"center".into()));
        assert_eq!(w.as_object().unwrap().len(), 16);
        assert_eq!(w["hour_format"], "12");
    }
}

#[test]
fn files_without_widgets_or_with_a_wrong_shape_have_none() {
    assert!(serde_json::from_str::<Settings>("{}").unwrap().widgets.is_empty());
    for bad in ["7", "null", r#"{"a":1}"#, r#""clock""#] {
        assert!(widgets_from(bad).is_empty(), "{bad}");
    }
}

#[test]
fn a_bad_widget_is_dropped_and_its_neighbours_kept() {
    let got = widgets_from(
        r##"[ { "id": "a", "kind": "clock" }, { "id": "b", "kind": "weather" }, { "id": "c" }, 7, null, [], "x",
            { "id": "d", "kind": "date", "width": "wide" }, { "id": 5, "kind": "date" },
            { "id": "e", "kind": "date", "enabled": "no" }, { "id": "z", "kind": "battery", "from_the_future": 1 } ]"##,
    );
    let ids: Vec<_> = got.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["a", "z"]);
}

#[test]
fn missing_and_out_of_range_widget_values_are_corrected() {
    let got = widgets_from(
        r##"[ { "kind": "clock" },
            { "kind": "date", "x": 1e40, "y": -1e9, "width": null, "height": 1, "font_size": 9000, "color": "red", "opacity": 0 },
            { "kind": "visualizer", "x": -5, "width": 1e30, "height": -4, "font_size": 1, "color": " #ABCDEF ", "opacity": 7,
              "anchor_x": "middle", "anchor_y": "bottom" } ]"##,
    );
    let clock = &got[0];
    assert_eq!((clock.width, clock.height), WidgetKind::Clock.default_size());
    assert_eq!((clock.x, clock.y, clock.font_size, clock.opacity), (0.0, 0.0, 150.0, 1.0));
    assert!(clock.enabled && clock.monitor.is_empty());
    assert_eq!(clock.color, "#ffffff");

    let date = &got[1];
    assert_eq!((date.x, date.y, date.font_size, date.opacity), (0.0, -16384.0, 240.0, 0.2));
    assert_eq!((date.width, date.height), WidgetKind::Date.min_size(240.0), "the box holds the text");
    assert_eq!(date.color, "#ffffff");

    let bars = &got[2];
    assert_eq!((bars.x, bars.width, bars.height, bars.font_size, bars.opacity), (-5.0, 16384.0, 30.0, 12.0, 1.0));
    assert_eq!((bars.anchor_x, bars.anchor_y), (AnchorX::Left, AnchorY::Bottom));
    assert_eq!(bars.color, "#abcdef");

    // NaN set in memory is fixed too, and never reaches the file.
    let mut s = Settings { widgets: got, ..Settings::default() };
    for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let w = &mut s.widgets[2];
        (w.x, w.y, w.width, w.height, w.font_size, w.opacity) = (v, v, v, v, v, v);
        s.tidy();
        let w = &s.widgets[2];
        assert_eq!((w.x, w.y, w.width, w.height, w.font_size, w.opacity), (0.0, 0.0, 620.0, 150.0, 26.0, 1.0));
    }
    for bad in ["", "#fff", "#12345g", "123456", "#1234567", "#ééé"] {
        s.widgets[0].color = bad.into();
        s.tidy();
        assert_eq!(s.widgets[0].color, "#ffffff", "{bad}");
    }
}

#[test]
fn widgets_without_a_font_keep_their_own_and_bad_ones_are_corrected() {
    let got = widgets_from(
        r##"[ { "kind": "clock" },
            { "kind": "date", "font_family": "  Comic Sans MS\t\u0000 ", "font_weight": 700 },
            { "kind": "date", "font_family": 7, "font_weight": "bold" },
            { "kind": "date", "font_family": "No Such Font", "font_weight": 449.9 },
            { "kind": "date", "font_weight": 451 },
            { "kind": "date", "font_weight": 20 },
            { "kind": "date", "font_weight": 1e9 },
            { "kind": "date", "font_weight": -300 },
            { "kind": "date", "font_weight": null } ]"##,
    );
    let fonts: Vec<(&str, u16)> = got.iter().map(|w| (w.font_family.as_str(), w.font_weight)).collect();
    let expected =
        [("", 0), ("Comic Sans MS", 700), ("", 0), ("No Such Font", 400), ("", 500), ("", 100), ("", 900), ("", 0), ("", 0)];
    assert_eq!(fonts, expected, "an old file, and one widget per mistake");
    assert_eq!((WidgetKind::Clock.default_font_weight(), WidgetKind::NowPlaying.default_font_weight()), (300, 400));

    let mut s = Settings { widgets: got, ..Settings::default() };
    (s.widgets[0].font_family, s.widgets[0].font_weight) = (format!(" {}\n", "é ".repeat(40)), 1234);
    s.tidy();
    assert_eq!((s.widgets[0].font_family.as_str(), s.widgets[0].font_weight), ("é ".repeat(32).trim_end(), 900));
}

#[test]
fn widget_ids_become_unique_and_the_list_is_capped() {
    let got = widgets_from(
        r#"[ { "kind": "clock" }, { "id": "a", "kind": "clock" }, { "id": " a ", "kind": "date" },
            { "id": "w1", "kind": "date" }, { "id": "  ", "kind": "date" } ]"#,
    );
    let ids: Vec<_> = got.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["w2", "a", "w3", "w1", "w4"], "existing ids are not taken over");

    let many = format!("[{}]", vec![r#"{ "kind": "date" }"#; 500].join(","));
    let got = widgets_from(&many);
    let ids: HashSet<_> = got.iter().map(|w| &w.id).collect();
    assert_eq!((got.len(), ids.len()), (MAX_WIDGETS, MAX_WIDGETS));
}

#[test]
fn a_clock_keeps_its_hour_format_and_a_bad_one_follows_windows() {
    let got = widgets_from(
        r##"[ { "kind": "clock" }, { "kind": "clock", "hour_format": "12" }, { "kind": "clock", "hour_format": "24" },
            { "kind": "clock", "hour_format": 24 }, { "kind": "clock", "hour_format": "13" }, { "kind": "clock", "hour_format": null } ]"##,
    );
    let formats: Vec<HourFormat> = got.iter().map(|w| w.hour_format).collect();
    assert_eq!(formats, [HourFormat::System, HourFormat::H12, HourFormat::H24, HourFormat::System, HourFormat::System, HourFormat::System]);
    assert_eq!([HourFormat::System, HourFormat::H12, HourFormat::H24].map(HourFormat::hour24), [None, Some(false), Some(true)]);
    assert!(serde_json::to_string(&got[1]).unwrap().contains(r#""hour_format":"12""#));
}
