use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::json;
use wf_library::{Catalog, Manifest};
use wf_settings::Settings;

fn bmp(w: u32, h: u32) -> Vec<u8> {
    crate::demo::sample_bmp(w, h, 128)
}

use crate::guard::{Refusal, check_deletable, check_deletable_with, thumb_key, thumb_key_for};
use crate::ipc::*;
use crate::palette::{Rgb, Theme, contrast, derive_palette, system_accent};
use crate::serve::{Route, route, serve, thumb_url};
use crate::thumbs::{ThumbSource, source_for};

/// A unique scratch folder, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "wf-manager-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn put(&self, rel: &str, body: &[u8]) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn every_request() -> Vec<Request> {
    let mut settings = Settings { speed: 1.5, ..Settings::default() };
    settings.playlists.push(wf_settings::Playlist { name: "Calm".into(), items: vec!["a".into()], interval_secs: 60, shuffle: true });
    vec![
        Request::Ready,
        Request::GetState,
        Request::ScanLibrary,
        Request::SetWallpaper { id: "wf-1".into(), monitor: None },
        Request::SetWallpaper { id: "wf-1".into(), monitor: Some(r"\\.\DISPLAY2".into()) },
        Request::NextWallpaper { monitor: None },
        Request::NextWallpaper { monitor: Some(r"\\.\DISPLAY2".into()) },
        Request::SetFavourite { id: "wf-1".into(), on: true },
        Request::DeleteItem { id: "wf-1".into() },
        Request::SetProperty { id: "wf-1".into(), key: "rain".into(), value: json!(0.5) },
        Request::SetProperty { id: "wf-1".into(), key: "tint".into(), value: json!("#40c0a0") },
        Request::ResetProperties { id: "wf-1".into() },
        Request::SetSpeed { id: "wf-1".into(), speed: Some(0.25) },
        Request::SetSpeed { id: "wf-1".into(), speed: None },
        Request::SaveSettings { settings },
        Request::SetPaused { paused: true },
        Request::SetPauseMaximized { on: true },
        Request::SetLibraryFolder { path: r"D:\Walls".into() },
        Request::OpenLibraryFolder,
        Request::OpenSteamStore,
        Request::AddWallpapers { paths: vec![r"C:\a.mp4".into()] },
        Request::AddWallpapers { paths: Vec::new() },
        Request::OpenFolder { id: "wf-1".into() },
        Request::PickPath { pick: PickKind::Folder },
        Request::PickPath { pick: PickKind::Exe },
        Request::PickPath { pick: PickKind::File },
        Request::CheckUpdates,
        Request::WorkshopSearch { query: RemoteQuery { text: "rain".into(), sort: "top".into(), tags: vec!["Anime".into()], page: 2, ..RemoteQuery::default() } },
        Request::WorkshopSubscribe { id: "123".into() },
        Request::WorkshopUnsubscribe { id: "123".into() },
        Request::OnlineSearch { query: RemoteQuery { source: "nasa".into(), ..RemoteQuery::default() } },
        Request::OnlineDownload { source: "wallhaven".into(), id: "abc".into() },
        Request::CancelDownload { key: "wallhaven:abc".into() },
        Request::WorkshopCopy { ids: vec!["123".into()] },
        Request::WidgetLayout { widgets: vec![wf_widgets::new_widget(wf_settings::WidgetKind::Clock, "A", [])], change: None },
        Request::WidgetLayout { widgets: Vec::new(), change: Some(WidgetChange::Add { kind: wf_settings::WidgetKind::NowPlaying, monitor: "A".into(), at: Some((5, 6)) }) },
        Request::WidgetLayout { widgets: Vec::new(), change: Some(WidgetChange::Family { id: "w1".into(), family: "Bahnschrift".into() }) },
        Request::ArrangeWidgets { monitor: r"\\.\DISPLAY1".into() },
        Request::Fonts,
        Request::Clock,
    ]
}

fn sample_state() -> State {
    State {
        items: vec![WallpaperInfo {
            id: "wf-1".into(),
            title: "Rain".into(),
            kind: "video".into(),
            folder: r"C:\w".into(),
            entry: Some(r"C:\w\r.mp4".into()),
            size_bytes: 42,
            tags: vec!["Nature".into()],
            properties: vec![Property {
                key: "c".into(),
                control: "combo".into(),
                label: "Mode".into(),
                value: json!(1),
                options: vec![Choice { label: "One".into(), value: json!(1) }],
                ..Property::default()
            }],
            ..WallpaperInfo::default()
        }],
        monitors: vec![MonitorInfo { id: r"\\.\DISPLAY1".into(), name: "Display 1".into(), width: 1920, height: 1080, primary: true, ..MonitorInfo::default() }],
        shown: [(r"\\.\DISPLAY1".to_string(), "wf-1".to_string())].into(),
        favourites: vec!["wf-1".into()],
        hotkeys: vec![HotkeyInfo { action: "Pause".into(), keys: "Ctrl+Alt+P".into() }],
        ..State::default()
    }
}

#[test]
fn every_request_round_trips_through_json() {
    for req in every_request() {
        let msg = Incoming { seq: 9, req: req.clone() };
        let text = serde_json::to_string(&msg).unwrap();
        assert_eq!(parse_incoming(&text).unwrap(), msg, "{text}");
    }
}

#[test]
fn page_shaped_requests_parse() {
    let cases = [
        (r#"{"seq":1,"req":{"op":"ready"}}"#, Request::Ready),
        (r#"{"seq":1,"req":{"op":"set_wallpaper","id":"x"}}"#, Request::SetWallpaper { id: "x".into(), monitor: None }),
        (r#"{"seq":1,"req":{"op":"set_wallpaper","id":"x","monitor":null}}"#, Request::SetWallpaper { id: "x".into(), monitor: None }),
        (r#"{"seq":1,"req":{"op":"pick_path","pick":"exe"}}"#, Request::PickPath { pick: PickKind::Exe }),
        (r#"{"seq":1,"req":{"op":"workshop_search","query":{"text":"cyberpunk"}}}"#, Request::WorkshopSearch { query: RemoteQuery { text: "cyberpunk".into(), ..RemoteQuery::default() } }),
        (r#"{"seq":1,"req":{"op":"widget_layout","widgets":[],"change":{"do":"resize","id":"w1","left":true,"top":false,"to":[3,-4],"snap":true}}}"#,
            Request::WidgetLayout { widgets: Vec::new(), change: Some(WidgetChange::Resize { id: "w1".into(), left: true, top: false, to: (3, -4), snap: true }) }),
        (r#"{"seq":1,"req":{"op":"widget_layout","widgets":[],"change":{"do":"place","id":"w1","x":12.5}}}"#,
            Request::WidgetLayout { widgets: Vec::new(), change: Some(WidgetChange::Place { id: "w1".into(), x: Some(12.5), y: None, width: None, height: None }) }),
        (r#"{"seq":1,"req":{"op":"widget_layout","widgets":[],"change":{"do":"weight","id":"w1","weight":700}}}"#,
            Request::WidgetLayout { widgets: Vec::new(), change: Some(WidgetChange::Weight { id: "w1".into(), weight: 700 }) }),
        (r#"{"seq":1,"req":{"op":"arrange_widgets","monitor":"A"}}"#, Request::ArrangeWidgets { monitor: "A".into() }),
        (r#"{"seq":1,"req":{"op":"fonts"}}"#, Request::Fonts),
        (r#"{"seq":1,"req":{"op":"clock"}}"#, Request::Clock),
    ];
    for (text, want) in cases {
        assert_eq!(parse_incoming(text).unwrap().req, want, "{text}");
    }
    // Partial settings fill in defaults (the page may be older than the app).
    let partial = parse_incoming(r#"{"seq":3,"req":{"op":"save_settings","settings":{"speed":0.5}}}"#).unwrap();
    let Request::SaveSettings { settings } = partial.req else { panic!() };
    assert_eq!(settings.speed, 0.5);
    assert_eq!(settings.fps_cap, Settings::default().fps_cap);
}

#[test]
fn bad_requests_keep_their_seq_for_the_error_reply() {
    assert_eq!(parse_incoming(r#"{"seq":5,"req":{"op":"launch_missiles"}}"#).unwrap_err().0, Some(5));
    assert_eq!(parse_incoming(r#"{"seq":6,"req":{"op":"set_favourite","id":"x"}}"#).unwrap_err().0, Some(6));
    assert_eq!(parse_incoming("not json").unwrap_err().0, None);
}

#[test]
fn every_response_and_event_round_trips_through_json() {
    let theme = Theme::derive(Rgb(0, 120, 212), true);
    let page = RemotePage {
        query: RemoteQuery::default(),
        items: vec![RemoteItem { source: "workshop".into(), id: "1".into(), title: "T".into(), size_bytes: Some(3), installed: true, ..RemoteItem::default() }],
        more: true,
    };
    let responses = [
        Response::Ok,
        Response::Welcome { version: "1.2.3".into(), theme: Box::new(theme.clone()) },
        Response::State { state: Box::new(sample_state()) },
        Response::Path { path: Some(r"C:\a.exe".into()) },
        Response::Path { path: None },
        Response::WidgetLayout {
            widget: Some(wf_widgets::new_widget(wf_settings::WidgetKind::Date, "A", [])),
            placed: vec![PlacedWidget { id: "w1".into(), monitor: "A".into(), x: 1, y: 2, width: 3, height: 4, font_px: 5.5, weight: 300, title_weight: 500 }],
            guides: Guides { x: vec![32], y: Vec::new() },
        },
        Response::Fonts { families: vec!["Arial".into(), "Segoe UI".into()] },
        Response::error("nope"),
    ];
    for res in responses {
        let r = Reply { seq: 4, res };
        let text = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<Reply>(&text).unwrap(), r, "{text}");
    }
    let events = [
        Event::StateChanged { state: Box::new(sample_state()) },
        Event::ScanProgress { done: 3, total: 9 },
        Event::ScanFinished { found: 9, warnings: vec!["x".into()] },
        Event::Theme { theme: Box::new(theme) },
        Event::Notice { level: NoticeLevel::Warning, text: "hm".into() },
        Event::UpdateAvailable { version: "2.0.0".into(), notes: String::new() },
        Event::WorkshopResults { page: page.clone() },
        Event::OnlineResults { page },
        Event::DownloadProgress { key: "k".into(), done: 1, total: 2 },
        Event::DownloadFinished { key: "k".into(), id: Some("wf-2".into()), error: None },
        Event::WorkshopCopyProgress { done: 1, total: 3, copied: Some("123".into()) },
    ];
    for event in events {
        let p = Push { event };
        let text = serde_json::to_string(&p).unwrap();
        assert!(text.starts_with(r#"{"event":{"event":""#), "{text}");
        assert_eq!(serde_json::from_str::<Push>(&text).unwrap(), p);
    }
}

#[test]
fn item_ids_stay_stable_as_the_library_grows() {
    let s = Scratch::new("keys");
    s.put("b/project.json", br#"{"title":"B","file":"b.mp4"}"#);
    s.put("loose.png", &bmp(4, 4));
    let managed = s.0.join("managed");
    let ids = |cat: &Catalog| -> HashMap<String, String> {
        cat.items.iter().map(|i| (i.title.clone(), WallpaperInfo::from_item(i, &managed).id)).collect()
    };
    let before = ids(&Catalog::scan(&[&s.0]));
    s.put("a/project.json", br#"{"title":"A","file":"a.mp4"}"#);
    s.put("0.mp4", b"x");
    let after = ids(&Catalog::scan(&[&s.0]));
    assert_eq!(after.len(), 4);
    for (title, id) in &before {
        assert_eq!(&after[title], id, "{title} moved");
    }
    assert_eq!(thumb_url("wf-00ff"), "https://manager.wallpaper-frame.localhost/thumb/wf-00ff");
}

#[test]
fn delete_guard_blocks_system_paths_traversal_and_outside() {
    let managed = Path::new(r"C:\Users\me\AppData\Local\wallpaper-frame\downloads");
    let protected = vec![PathBuf::from(r"C:\Windows"), PathBuf::from(r"C:\Program Files"), PathBuf::from(r"C:\Program Files (x86)")];
    let check = |p: &str| check_deletable_with(Path::new(p), managed, &protected);

    assert_eq!(check(r"C:\Users\me\AppData\Local\wallpaper-frame\downloads\123"), Ok(()));
    assert_eq!(check(r"c:\users\ME\appdata\local\WALLPAPER-FRAME\downloads\x\y.mp4"), Ok(()));
    assert_eq!(check(r"C:\Windows"), Err(Refusal::OutsideManaged));
    assert_eq!(check(r"C:\Windows\System32"), Err(Refusal::OutsideManaged));
    assert_eq!(check(r"C:\Program Files (x86)\Steam\steamapps\workshop\content\431960"), Err(Refusal::OutsideManaged));
    assert_eq!(check(r"C:\Users\me\AppData\Local\wallpaper-frame\downloads"), Err(Refusal::OutsideManaged));
    assert_eq!(check(r"C:\Users\me\AppData\Local\wallpaper-frame\downloads-old\1"), Err(Refusal::OutsideManaged));
    assert_eq!(check(r"C:\Users\me\AppData\Local\wallpaper-frame\downloads\..\..\x"), Err(Refusal::Suspicious));
    assert_eq!(check(r"C:\Users\me\AppData\Local\wallpaper-frame\downloads\a\...\b"), Err(Refusal::Suspicious));
    assert_eq!(check(r"C:\Users\me\AppData\Local\wallpaper-frame\downloads\a:stream"), Err(Refusal::Suspicious));
    assert_eq!(check(r"\\?\C:\Users\me\AppData\Local\wallpaper-frame\downloads\1"), Err(Refusal::Suspicious));
    assert_eq!(check(r"downloads\1"), Err(Refusal::NotAbsolute));
    assert_eq!(check(r"D:\Users\me\AppData\Local\wallpaper-frame\downloads\1"), Err(Refusal::OutsideManaged));

    // A managed root that is (inside) a system folder, or too shallow, is refused outright.
    for root in [r"C:\Windows\Temp\dl", r"C:\Program Files\wf", r"C:\", r"C:\dl"] {
        assert_eq!(
            check_deletable_with(&Path::new(root).join("x").join("y"), Path::new(root), &protected),
            Err(Refusal::ProtectedRoot),
            "{root}"
        );
    }
    // Real environment, with the default wallpaper folder as the root.
    let folder = Path::new(r"C:\Users\me\Pictures\wallpaper frame");
    assert!(check_deletable(Path::new(r"C:\Windows"), folder).is_err());
    assert!(check_deletable(folder, folder).is_err(), "never the folder itself");
    assert!(check_deletable(&folder.join("Downloads").join("peak.jpg"), folder).is_ok());
    assert!(check_deletable(Path::new(r"C:\Users\me\Pictures\holiday.jpg"), folder).is_err(), "personal photos next to it");
}

#[test]
fn thumbnail_pruning_keeps_current_items_and_removes_the_rest() {
    let s = Scratch::new("prune");
    let cache = s.0.join("thumbs");
    let kept_src = s.put("walls/sea.bmp", &bmp(8, 8));
    let gone_src = s.put("photos/me.bmp", &bmp(8, 8));
    let info = |p: &Path| WallpaperInfo { entry: Some(p.to_string_lossy().into_owned()), ..WallpaperInfo::default() };
    let (kept, gone) = (info(&kept_src), info(&gone_src));
    for i in [&kept, &gone] {
        crate::thumbs::cached_thumbnail(&source_for(i).unwrap(), &cache).expect("thumbnail made");
    }
    let partial = s.put("thumbs/0000000000000000.1234.tmp", b"half");
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 3);

    assert_eq!(crate::thumbs::prune_cache(&cache, [&kept]), 1);
    let left: Vec<_> = std::fs::read_dir(&cache).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
    let kept_key = thumb_key_for(&kept_src).unwrap();
    assert!(left.contains(&kept_key), "{left:?}");
    assert!(!left.contains(&thumb_key_for(&gone_src).unwrap()), "{left:?}");
    assert!(partial.is_file(), "an unfinished thumbnail is left alone");
    assert_eq!(crate::thumbs::prune_cache(&s.0.join("missing"), [&kept]), 0);
}

#[test]
fn delete_guard_follows_junctions_out_of_the_managed_folder() {
    let s = Scratch::new("junction");
    let managed = s.0.join("a").join("downloads");
    std::fs::create_dir_all(&managed).unwrap();
    let outside = s.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let link = managed.join("sneaky");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .output()
        .is_ok_and(|o| o.status.success());
    if !made {
        eprintln!("skipped: could not create a junction");
        return;
    }
    assert!(check_deletable(&managed.join("fine"), &managed).is_ok());
    assert!(check_deletable(&link, &managed).is_err());
    let _ = std::fs::remove_dir(&link);
}

#[test]
fn palettes_keep_text_readable_for_any_accent_in_both_modes() {
    let mut accents = vec![Rgb(0, 120, 212), Rgb(255, 255, 255), Rgb(0, 0, 0), Rgb(255, 185, 0), Rgb(16, 124, 16), Rgb(232, 17, 35), Rgb(128, 128, 128)];
    for r in (0..=255).step_by(51) {
        for g in (0..=255).step_by(51) {
            for b in (0..=255).step_by(51) {
                accents.push(Rgb(r as u8, g as u8, b as u8));
            }
        }
    }
    let hex = |s: &str| Rgb::from_hex(s).unwrap_or_else(|| panic!("bad colour {s}"));
    for accent in accents {
        for dark in [false, true] {
            let p = derive_palette(accent, dark);
            for bg in [&p.bg, &p.surface, &p.raised] {
                for (name, fg) in [("text", &p.text), ("muted", &p.muted), ("accent", &p.accent)] {
                    let c = contrast(hex(fg), hex(bg));
                    assert!(c >= 4.5, "{name} {fg} on {bg} = {c:.2} (accent {}, dark {dark})", accent.hex());
                }
            }
            for fill in [&p.accent, &p.accent_hover] {
                let c = contrast(hex(&p.on_accent), hex(fill));
                assert!(c >= 4.5, "on_accent on {fill} = {c:.2} (accent {}, dark {dark})", accent.hex());
            }
            assert!(p.accent_soft.starts_with("rgba(") && p.accent_soft.ends_with(')'));
            assert_eq!(hex(&p.border).hex(), p.border);
        }
    }
    // Reading the system accent never panics; when present it's a real colour.
    if let Some(a) = system_accent() {
        assert_eq!(Rgb::from_hex(&a.hex()), Some(a));
    }
    let t = Theme::current();
    assert!(t.accent.starts_with('#') && t.accent.len() == 7);
}

#[test]
fn hex_colours_round_trip() {
    for c in [Rgb(0, 0, 0), Rgb(255, 255, 255), Rgb(0x6e, 0x1f, 0xb4), Rgb(1, 2, 3)] {
        assert_eq!(Rgb::from_hex(&c.hex()), Some(c));
    }
    assert_eq!(Rgb::from_hex("#FFF"), None);
    assert_eq!(Rgb::from_hex("12345g"), None);
    // Wallpaper Engine colour strings ↔ hex (shared with web wallpapers).
    assert_eq!(wf_web::color_to_hex("0.2 0.6 0.4").as_deref(), Some("#339966"));
    assert_eq!(wf_web::color_to_hex("1,1,1").as_deref(), Some("#ffffff"));
    assert_eq!(wf_web::hex_to_color("#40c0a0").as_deref(), Some("0.25098 0.75294 0.62745"));
    assert_eq!(wf_web::color_to_hex(&wf_web::hex_to_color("#6e1fb4").unwrap()).as_deref(), Some("#6e1fb4"));
}

#[test]
fn properties_become_editor_rows_with_plain_labels() {
    let m = Manifest::parse(
        r##"{"title":"P","type":"web","file":"index.html","general":{"properties":{
            "head":{"type":"text","text":"<h3>Night<br/>Sky</h3>","order":0},
            "bars":{"type":"bool","text":"<u>Twinkle</u>   stars","value":true,"order":1},
            "rain":{"type":"slider","text":"Rain","value":"0.25","min":0,"max":1,"order":2},
            "count":{"type":"slider","text":"Count","value":5,"min":1,"max":10,"fraction":false,"order":3},
            "tint":{"type":"color","text":"Tint","value":"0.2 0.6 0.4","order":4},
            "mode":{"type":"combo","text":"Mode","value":"b","order":5,"options":[{"label":"<i>A</i>","value":"a"},{"label":"B","value":"b"}]},
            "name":{"type":"textinput","text":"Name","value":"hi","order":6}
        }}}"##,
    )
    .unwrap();
    let rows: Vec<Property> = m.settings.iter().map(Property::from_setting).collect();
    let by = |k: &str| rows.iter().find(|p| p.key == k).unwrap();
    assert_eq!(by("head").label, "Night Sky");
    assert_eq!(by("bars").label, "Twinkle stars");
    assert_eq!(by("bars").value, json!(true));
    assert_eq!(by("rain").value, json!(0.25));
    assert_eq!((by("rain").min, by("rain").max), (Some(0.0), Some(1.0)));
    assert_eq!(by("count").step, Some(1.0));
    assert_eq!(by("tint").value, json!("#339966"));
    assert_eq!(by("mode").options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), ["A", "B"]);
    assert_eq!(by("name").control, "textinput");
}

#[test]
fn serves_ui_assets_with_mime_types_and_blocks_traversal() {
    let base = "https://manager.wallpaper-frame.localhost";
    let empty = HashMap::new();
    let tmp = std::env::temp_dir();
    for (path, mime) in [
        ("/", "text/html; charset=utf-8"),
        ("/index.html", "text/html; charset=utf-8"),
        ("/app.js?v=2", "text/javascript; charset=utf-8"),
        ("/app.css", "text/css; charset=utf-8"),
        ("/icon.svg", "image/svg+xml"),
    ] {
        let r = serve(&format!("{base}{path}"), &empty, &tmp);
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(r.header("Content-Type"), Some(mime), "{path}");
        assert!(!r.body.is_empty());
    }
    // Every script and style the page asks for is embedded.
    let page = include_str!("../ui/index.html");
    let files: Vec<&str> = page.split(['"']).filter(|s| s.ends_with(".js") || s.ends_with(".css")).collect();
    assert!(files.len() >= 2, "{files:?}");
    for file in files {
        assert_eq!(serve(&format!("{base}/{file}"), &empty, &tmp).status, 200, "{file}");
    }
    assert_eq!(route(base), route(&format!("{base}/index.html")));
    for bad in ["/..%2f..%2fCargo.toml", "/thumb/..%2fsecret", "/thumb/a%5cb", "/%2e%2e/x", "/thumb/c:x", "/thumb/.hidden", "/thumb/"] {
        assert_eq!(serve(&format!("{base}{bad}"), &empty, &tmp).status, 400, "{bad}");
    }
    for missing in ["/nope.js", "/src/lib.rs", "/thumb/unknown-id"] {
        assert_eq!(serve(&format!("{base}{missing}"), &empty, &tmp).status, 404, "{missing}");
    }
    for foreign in ["https://example.com/", "https://manager.wallpaper-frame.localhost.evil.com/", "about:blank"] {
        assert_eq!(route(foreign), Route::Foreign, "{foreign}");
    }
}

#[test]
fn thumbnail_route_passes_gifs_shrinks_images_and_refuses_unreadable_files() {
    let dir = Scratch::new("thumbroute");
    let cache = dir.0.join("thumb-cache");
    let anim_bytes = b"GIF87a\x02\x00\x02\x00stub".to_vec();
    let anim = dir.put("lagoon/anim.gif", &anim_bytes);
    let still = dir.put("lagoon/still.bmp", &bmp(900, 1500));
    let junk_video = dir.put("lagoon/surf.webm", &[0x1a_u8; 777]);
    let junk_image = dir.put("lagoon/broken.png", b"\x89PNG but cut short");
    let sources = HashMap::from([
        ("anim".to_string(), ThumbSource::Passthrough(anim)),
        ("still".to_string(), ThumbSource::Image(still)),
        ("surf".to_string(), ThumbSource::Video(junk_video)),
        ("broken".to_string(), ThumbSource::Image(junk_image)),
        ("gone".to_string(), ThumbSource::Video(dir.0.join("lagoon/missing.mkv"))),
    ]);
    let get = |id: &str| serve(&format!("https://manager.wallpaper-frame.localhost/thumb/{id}"), &sources, &cache);

    let gif = get("anim");
    assert_eq!(gif.status, 200);
    assert_eq!(gif.header("Content-Type"), Some("image/gif"));
    assert_eq!(gif.body, anim_bytes);

    let jpeg = get("still");
    assert_eq!(jpeg.status, 200);
    assert_eq!(jpeg.header("Content-Type"), Some("image/jpeg"));
    assert_eq!(&jpeg.body[..2], &[0xff, 0xd8]);
    assert!(jpeg.body.len() * 10 < bmp(900, 1500).len(), "a thumbnail is far smaller than its source");
    let cached: Vec<_> = std::fs::read_dir(&cache).unwrap().collect();
    assert_eq!(cached.len(), 1, "one cache file per made thumbnail");
    assert_eq!(get("still").body, jpeg.body, "second request comes from the cache");

    // Files that cannot be decoded (or are gone) answer 404 and never leak their bytes.
    for id in ["surf", "broken", "gone"] {
        let r = get(id);
        assert_eq!(r.status, 404, "{id}");
        assert_eq!(r.body, b"not found", "{id}");
    }
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1, "failures leave nothing cached");
}

#[test]
fn thumbnail_source_prefers_the_preview_then_media_entries() {
    let dir = Scratch::new("thumbsource");
    let small_gif = dir.put("dunes/preview.gif", b"GIF89a..");
    let cover = dir.put("dunes/cover.webp", b"RIFF....WEBP");
    let info = |preview: Option<&Path>, entry: &str| WallpaperInfo {
        preview: preview.map(|p| p.to_string_lossy().into_owned()),
        entry: Some(entry.into()),
        ..WallpaperInfo::default()
    };
    assert_eq!(
        source_for(&info(Some(&small_gif), r"D:\dunes\scene.pkg")),
        Some(ThumbSource::Passthrough(small_gif))
    );
    assert_eq!(
        source_for(&info(Some(&cover), r"D:\dunes\index.html")),
        Some(ThumbSource::Image(cover))
    );
    assert_eq!(
        source_for(&info(None, r"D:\dunes\loop.Mov")),
        Some(ThumbSource::Video(r"D:\dunes\loop.Mov".into()))
    );
    assert_eq!(
        source_for(&info(None, r"D:\dunes\poster.JPEG")),
        Some(ThumbSource::Image(r"D:\dunes\poster.JPEG".into()))
    );
    assert_eq!(source_for(&info(None, r"D:\dunes\index.html")), None);
}

#[test]
fn thumbnail_cache_keys_are_stable_and_change_with_the_file() {
    let k = thumb_key(Path::new(r"C:\W\a.mp4"), 10, 100);
    assert_eq!(k, thumb_key(Path::new("c:/w/A.MP4"), 10, 100));
    assert_ne!(k, thumb_key(Path::new(r"C:\W\a.mp4"), 11, 100));
    assert_ne!(k, thumb_key(Path::new(r"C:\W\a.mp4"), 10, 101));
    assert_ne!(k, thumb_key(Path::new(r"C:\W\b.mp4"), 10, 100));
    assert!(k.ends_with(".jpg") && k.len() == 20 && k[..16].bytes().all(|b| b.is_ascii_hexdigit()));
}

#[test]
fn extracts_a_jpeg_frame_from_a_local_video() {
    let Some(video) = std::env::var_os("WF_TEST_VIDEO").map(PathBuf::from) else {
        eprintln!("skipped: set WF_TEST_VIDEO to a video file");
        return;
    };
    assert!(video.is_file(), "WF_TEST_VIDEO does not exist: {}", video.display());
    let s = Scratch::new("video");
    let out = s.0.join("frame.jpg");
    crate::thumbs::video_thumbnail(&video, &out, 480).expect("video frame");
    let jpeg = std::fs::read(&out).unwrap();
    assert!(jpeg.starts_with(&[0xff, 0xd8, 0xff]));
    assert!(jpeg.len() > 2048, "frame too small: {} bytes", jpeg.len());
}

#[test]
fn only_music_and_time_properties_are_shown() {
    use crate::ipc::is_music_or_time as keep;
    for (key, label) in [
        ("clock", "• Clock [Часы]"),
        ("clockcolor", "时钟颜色 Color"),
        ("showseconds", "Show Seconds"),
        ("use24hsystem", "Use 24h system"),
        ("_12hmode", "12h mode"),
        ("_1", "显示星期"),
        ("date", "日期 Date"),
        ("daycolor", "星期颜色 Color"),
        ("showtime", "Show time"),
        ("datelanguage", "Language"),
        ("musicplayer", "Music Player"),
        ("musicvolume", "Music Volume"),
        ("mediainfo", "Media Info"),
        ("audioresponse", "音频响应 Audio Response"),
        ("visualizer", "• Visualizer [Визуализатор]"),
        ("bbr", "-🔻时间设置🔻-"),
        ("x", "ui_browse_properties_volume"),
        ("speed", "Drift speed"),
        ("newproperty", "Speed"),
    ] {
        assert!(keep(key, label), "{key} / {label}");
    }
    for (key, label) in [
        ("rtxlightrequiresademandinggraphicscard", "• RTX LIGHT + LIGHT BACKGROUND [REQUIRES A DEMANDING GRAPHICS CARD]"),
        ("rainforsounds", "• Rain for sounds [Дождь под звуки]"),
        ("colorsmoke1", "• Color smoke 1 [Цвет дыма]"),
        ("fireflies", "• Fireflies [Светлячки]"),
        ("schemecolor", "ui_browse_properties_scheme_color"),
        ("timespeed", "时间倍速 time speed"),
        ("newproperty22", "运行时间 Opacity"),
        ("t2", "Lifetime 不透明度 Opacity"),
        ("camerashakespeed", "Camera shake speed"),
        ("showfps", "Show FPS"),
        ("updatecheck", "Candidate updates"),
        ("cnen2", "语言 Language: EN ☑ / 中文 ☐"),
        ("t", "T诞生时间Birth Time (dt*Kt*n )"),
        ("_12", "制作：SYKM Music: Melodysheep - Ether关注：有问题可以B站留言"),
        ("_2", "如果你想玩转此壁纸，请务必仔细阅读下面的文字：1.壁纸是实时解算模拟三个恒星和一个行星的天体运动的，不是固定视频；"),
    ] {
        assert!(!keep(key, label), "{key} / {label}");
    }
}

#[test]
fn property_labels_are_readable() {
    use crate::ipc::friendly_label;
    let l = |key: &str, control: &str, raw: &str| friendly_label(key, control, raw);
    assert_eq!(l("schemecolor", "color", "ui_browse_properties_scheme_color").0, "Scheme colour");
    assert_eq!(l("ui_browse_properties_scheme_color", "color", "").0, "Scheme colour");
    // Only an image or a link: the key in words instead (headings disappear).
    let img = r#"<img src="http://i0.hdslb.com/bfs/archive/c8fd97aa.png">"#;
    assert_eq!(l("rain_amount", "slider", img).0, "Rain amount");
    assert_eq!(l("promo", "text", "imgsrchttpi0hdslbcombfsarchivec8fd97").0, "");
    assert_eq!(l("showClock", "bool", "").0, "Show clock");
    // Long text is cut, with the full text kept for a tooltip.
    let long = "Follow me for more wallpapers like this one and leave a like if you enjoyed it please";
    let (short, full) = l("info", "text", long);
    assert!(short.ends_with('…') && short.chars().count() <= 60, "{short}");
    assert_eq!(full, long);
    assert_eq!(l("speed", "slider", "<b>Drift</b> speed"), ("Drift speed".to_string(), String::new()));
}
