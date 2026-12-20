//! Opens a real page in WebView2 through our private origin. Skips when the runtime is missing.

use std::time::Duration;

use serde_json::json;
use wf_web::{MediaEvent, Playback, WebOptions, WebWallpaper, runtime_version};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
};
use windows_core::w;

#[test]
fn loads_a_page_from_the_wallpaper_folder_and_closes() {
    let Some(version) = runtime_version() else {
        println!("note: WebView2 Runtime not installed, skipping");
        return;
    };
    println!("WebView2 Runtime {version}");

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let base = std::env::temp_dir().join(format!("wf-web-it-{}-{nanos}", std::process::id()));
    let folder = base.join("wallpaper");
    std::fs::create_dir_all(folder.join("js dir")).unwrap();
    std::fs::write(
        folder.join("index.html"),
        "<!doctype html><html><body style='background:#123'>\
         <script src='js%20dir/app.js'></script></body></html>",
    )
    .unwrap();
    std::fs::write(
        folder.join("js dir").join("app.js"),
        "window.wallpaperPropertyListener = { applyUserProperties(p) { window.got = p; } };\
         requestAnimationFrame(() => {});",
    )
    .unwrap();

    // SAFETY: a hidden, ownerless top-level window used only as the parent; destroyed below.
    let parent: HWND = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("wf-web test"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            320,
            240,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    };

    let mut props = serde_json::Map::new();
    props.insert("speed".into(), json!({ "value": 2 }));
    let options = WebOptions {
        fps: 30,
        properties: props.clone(),
        data_dir: Some(base.join("profile")),
        ..WebOptions::default()
    };
    let bounds = RECT {
        left: 0,
        top: 0,
        right: 320,
        bottom: 240,
    };
    let wallpaper = WebWallpaper::create(parent, bounds, &folder, "index.html", &options)
        .expect("create web wallpaper");
    assert!(
        wallpaper
            .wait_loaded(Duration::from_secs(20))
            .expect("navigation finished"),
        "page failed to load"
    );

    wallpaper
        .resize(RECT {
            left: 10,
            top: 10,
            right: 200,
            bottom: 150,
        })
        .unwrap();
    wallpaper.send_properties(&props).unwrap();
    wallpaper.send_audio(&[0.5; 128]).unwrap();
    wallpaper
        .send_media(&MediaEvent::Playback {
            state: Playback::Playing,
        })
        .unwrap();
    wallpaper.set_fps(15).unwrap();
    wallpaper.set_paused(true).unwrap();
    wallpaper.set_paused(false).unwrap();
    wallpaper.set_muted(true).unwrap();
    wallpaper.close();

    // SAFETY: our own window from above.
    unsafe { DestroyWindow(parent).unwrap() };
    // The browser process may still hold profile files for a moment; cleanup is best effort.
    std::thread::sleep(Duration::from_millis(500));
    let _ = std::fs::remove_dir_all(&base);
}
