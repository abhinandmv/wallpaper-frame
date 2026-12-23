//! Opens the real manager window (hidden) over the demo backend and drives it through the page.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};
use wf_manager::demo::{DemoBackend, sample_library};
use wf_manager::{Manager, ManagerOptions};
use wf_web::WebError;

fn pump() {
    // SAFETY: draining this thread's queue with a local MSG.
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Runs `script` (which must set `window.__probe`) and waits for the value.
fn probe(m: &Manager, script: &str) -> Value {
    m.run_script(&format!("window.__probe = undefined; {script}; 0"), Duration::from_secs(10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let raw = m.run_script("window.__probe === undefined ? null : window.__probe", Duration::from_secs(10)).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        if !v.is_null() {
            return v;
        }
        assert!(Instant::now() < deadline, "page never answered: {script}");
        std::thread::sleep(Duration::from_millis(30));
        pump();
    }
}

/// Process ids whose parent is `pid`.
fn children(pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    // SAFETY: ToolHelp snapshot walk with a correctly sized entry; handle closed after.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            if e.th32ParentProcessID == pid {
                out.push(e.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Waits (pumping messages) until the process exits. True if it did.
fn wait_exit(pid: u32, timeout: Duration) -> bool {
    // SAFETY: opening a process for SYNCHRONIZE only; handle closed below.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return true; // already gone
    };
    let deadline = Instant::now() + timeout;
    let mut gone = false;
    while Instant::now() < deadline {
        // SAFETY: waiting on our own process handle.
        if unsafe { WaitForSingleObject(handle, 50) } == WAIT_OBJECT_0 {
            gone = true;
            break;
        }
        pump();
    }
    // SAFETY: closing the handle opened above.
    unsafe {
        let _ = CloseHandle(HANDLE(handle.0));
    }
    gone
}

#[test]
fn manager_window_answers_the_page_and_frees_webview2_on_close() {
    let dir = std::env::temp_dir().join(format!("wf-manager-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (lib, managed) = sample_library(&dir).unwrap();
    let options = ManagerOptions {
        data_dir: dir.join("webview"),
        thumbs_dir: dir.join("thumbs"),
        visible: false,
        timeout: Duration::from_secs(30),
    };
    let backend = DemoBackend::new(vec![lib, managed.clone()], managed.clone());
    let m = match Manager::open_with(None, Box::new(backend), options) {
        Ok(m) => m,
        Err(WebError::RuntimeMissing) => {
            eprintln!("skipped: the WebView2 runtime is not installed");
            return;
        }
        Err(e) => panic!("open failed: {e}"),
    };
    m.wait_ready(Duration::from_secs(30)).expect("page reported ready");
    assert!(m.is_open() && m.is_ready());

    // A request sent from JS reaches the backend and comes back typed.
    let res = probe(&m, "wf.call({op:'get_state'}).then(r => window.__probe = r)");
    assert_eq!(res["kind"], "state", "{res}");
    let items = res["state"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 4, "{res}");
    let aurora = items.iter().find(|i| i["title"] == "Aurora Drift").unwrap();
    assert_eq!(aurora["kind"], "web");
    assert_eq!(aurora["properties"].as_array().unwrap().len(), 2, "only speed and music are shown");
    let id = aurora["id"].as_str().unwrap().to_string();
    let peak = items.iter().find(|i| i["title"] == "Downloaded Peak").unwrap();
    assert_eq!(peak["deletable"], true);
    assert!(items.iter().filter(|i| i["deletable"] == true).count() == 1);

    // Mutations round-trip; the page sees the new state.
    let res = probe(&m, &format!("wf.call({{op:'set_wallpaper', id:'{id}', monitor:'TEST'}}).then(r => window.__probe = r)"));
    assert_eq!(res["state"]["settings"]["screens"]["TEST"]["wallpaper"], id.as_str(), "{res}");
    // The Desktop page previews it, and Next moves on from it.
    let res = probe(&m, "ui.monitor = ui.state.monitors[0].id; const m0 = ui.monitor; wf.call({op:'next_wallpaper', monitor: m0}).then(r => { ui.state = r.state; go('desktop'); window.__probe = [r.state.shown[m0], document.querySelector('.insp h2').textContent, !!document.getElementById('widget-tray'), !!document.getElementById('widget-list'), !!document.getElementById('widget-layer')] })");
    assert_eq!(res[0], items[0]["id"], "{res}");
    assert_eq!(res[1], items[0]["title"], "{res}");
    assert_eq!((&res[2], &res[3], &res[4]), (&Value::Bool(true), &Value::Bool(true), &Value::Bool(true)));
    // A widget added from the tray and nudged with the keyboard is laid out by the app and saved.
    let res = probe(&m, "(async () => { document.querySelector('[data-key=add-visualizer]').click(); await changes; const id = ui.widget, a = {...placeOf(id)}; widgetEl(id).dispatchEvent(new KeyboardEvent('keydown', {key: 'ArrowRight', shiftKey: true, bubbles: true})); await changes; await save(); const b = placeOf(id), unit = unitPx(currentMonitor()); window.__probe = [ui.state.settings.widgets.map(w => w.kind), b.x - a.x === Math.round(10 * unit), b.y === a.y && b.width === a.width, document.querySelector('.insp h2').textContent, document.querySelectorAll('.w.sel .hd').length]; })()");
    assert_eq!(res, serde_json::json!([["visualizer"], true, true, "Visualizer", 4]));
    let res = probe(&m, "wf.call({op:'widget_layout', widgets: ui.state.settings.widgets, change: {do: 'move', id: ui.widget, to: [3, 300], snap: true}}).then(r => window.__probe = r)");
    assert_eq!((&res["placed"][0]["x"], &res["guides"]["x"]), (&Value::from(0), &serde_json::json!([0])), "{res}");
    // A text widget's settings list this PC's fonts; a font and a boldness picked there reach the preview and the settings.
    let res = probe(&m, "(async () => { document.querySelector('[data-key=add-now_playing]').click(); await changes; const id = ui.widget, got = await wf.call({op: 'fonts'}); const listed = document.querySelector('select[aria-label=Font]').options.length; const pick = (label, v) => { const s = document.querySelector(`select[aria-label=${label}]`); s.value = v; s.dispatchEvent(new Event('change', {bubbles: true})); s.dispatchEvent(new Event('blur')); return changes; }; await pick('Font', 'Arial'); await pick('Boldness', '800'); const el = widgetEl(id), w = widgetById(id), look = getComputedStyle(el); window.__probe = [got.kind, got.families.includes('Segoe UI'), listed - got.families.length, w.font_family, w.font_weight, look.fontFamily.split(',')[0], look.fontWeight, getComputedStyle(el.querySelector('.song')).fontWeight]; })()");
    assert_eq!(res, serde_json::json!(["fonts", true, 1, "Arial", 800, "Arial", "800", "900"]));
    // The preview's clock and date are the app's own text in Windows' format, as on the desktop.
    let before = (wf_system::clock::time_text(None), wf_system::clock::date_text());
    let res = probe(&m, "(async () => { for (const k of ['clock', 'date']) { document.querySelector(`[data-key=add-${k}]`).click(); await changes; } const t0 = Date.now(); while (!clock && Date.now() - t0 < 5000) await new Promise(r => setTimeout(r, 50)); await new Promise(r => setTimeout(r, 150)); window.__probe = ['clock', 'date'].map(k => document.querySelector(`[data-now=${k}]`).textContent); })()");
    let after = (wf_system::clock::time_text(None), wf_system::clock::date_text());
    let shown = (res[0].as_str().unwrap_or_default().to_string(), res[1].as_str().unwrap_or_default().to_string());
    assert!(shown == before || shown == after, "{res} is neither {before:?} nor {after:?}"); // the minute may turn meanwhile
    // A clock set to 12-hour or 24-hour time shows that, whatever Windows uses.
    for (pick, hour24) in [("12", false), ("24", true)] {
        let before = wf_system::clock::time_text(Some(hour24));
        let res = probe(&m, &format!("(async () => {{ const id = ui.state.settings.widgets.find(w => w.kind === 'clock').id; selectWidget(id); [...document.querySelectorAll('[aria-label=\"Time format\"] button')].find(b => b.textContent === '{pick}-hour').click(); await changes; await new Promise(r => setTimeout(r, 2300)); window.__probe = [widgetById(id).hour_format, document.querySelector('[data-now=clock]').textContent]; }})()"));
        let after = wf_system::clock::time_text(Some(hour24));
        assert_eq!(res[0], pick, "{res}");
        assert!(res[1] == before.as_str() || res[1] == after.as_str(), "{res} is neither {before} nor {after}");
    }
    // The window takes its colours from that wallpaper's picture.
    let res = probe(&m, "const t0 = Date.now(), wait = setInterval(() => { const h = hues.get(ui.state.shown[m0]); if (h !== undefined || Date.now() - t0 > 8000) { clearInterval(wait); window.__probe = [h ?? 'none', document.documentElement.style.getPropertyValue('--h'), document.documentElement.style.getPropertyValue('--bg')]; } }, 50)");
    assert!(res[0].is_number() && res[1].as_str() == Some(&*res[0].to_string()) && res[2] == "", "{res}");
    // Every page builds without an error and names all of its controls.
    let res = probe(&m, "window.__probe = Object.keys(PAGES).flatMap(p => { go(p); return [...document.querySelectorAll('button, input, select')].filter(e => !(e.getAttribute('aria-label') || e.textContent.trim())).map(e => p + ': ' + e.outerHTML) })");
    assert_eq!(res, serde_json::json!([]));
    // Taking something away can be undone.
    let res = probe(&m, "go('playlists'); edit(st => { st.playlists = [{name:'Calm', items:[], interval_secs:60, shuffle:false}]; }); document.querySelector('[aria-label=\"Delete Calm\"]').click(); const gone = ui.state.settings.playlists.length; document.querySelector('.toast button').click(); save().then(() => window.__probe = [gone, ui.state.settings.playlists.map(p => p.name)])");
    assert_eq!(res, serde_json::json!([0, ["Calm"]]));
    let res = probe(&m, "wf.call({op:'launch_missiles'}).then(r => window.__probe = r)");
    assert_eq!(res["kind"], "error", "{res}");
    // Paths to add come only from real dropped files, never from the page's own text.
    let res = probe(&m, r"wf.call({op:'add_wallpapers', paths:['C:\\Windows\\win.ini']}).then(r => window.__probe = r)");
    assert!(res["message"].as_str().unwrap().contains("(0 files given)"), "{res}");
    // Settings shows the wallpaper folder.
    let res = probe(&m, "ui.page = 'settings'; render(); window.__probe = document.getElementById('main').textContent");
    assert!(res.as_str().unwrap().contains("Wallpaper folder") && res.as_str().unwrap().contains(&*managed.to_string_lossy()), "{res}");
    let res = probe(&m, "ui.page = 'library'; render(); window.__probe = !!document.querySelector('[data-key=add-wallpapers]')");
    assert_eq!(res, true);
    // Discover says why it's empty, in both views.
    for (steam, view, want) in [
        ("no_steam", "installed", "Steam isn't installed"),
        ("no_wallpaper_engine", "browse", "Wallpaper Engine isn't installed"),
        ("no_items", "installed", "No Workshop wallpapers yet"),
    ] {
        let script = format!("ui.state.steam = '{steam}'; ui.page = 'discover'; ui.discover = '{view}'; render(); window.__probe = document.getElementById('main').textContent");
        let res = probe(&m, &script);
        assert!(res.as_str().unwrap().contains(want), "{steam}: {res}");
    }
    let res = probe(&m, "ui.state.steam = 'no_wallpaper_engine'; subscribe('123'); setTimeout(() => window.__probe = document.getElementById('toasts').textContent, 50)");
    assert!(res.as_str().unwrap().contains("Wallpaper Engine isn't installed"), "{res}");
    let res = probe(&m, "ui.state.steam = 'ready'; ui.page = 'library'; render(); window.__probe = 1");
    assert_eq!(res, 1);
    // The Library has no rescan button; Wallpaper Engine's wallpapers are copied only on request.
    let res = probe(&m, "window.__probe = document.getElementById('main').textContent");
    assert!(!res.as_str().unwrap().contains("Rescan") && !res.as_str().unwrap().contains("not in your library"), "{res}");
    let ws = "[['1','Rain',true,false],['2','Sun',false,false],['3','Old',false,true]].map(([id,title,copied,copy_deleted]) => ({id,title,kind:'video',size_bytes:1,tags:[],properties:[],copied,copy_deleted}))";
    // the WebView profile is the real one: set aside a saved dismissal and put it back below
    probe(&m, "window.__saved = localStorage.getItem('wf.copyBannerHidden'); localStorage.removeItem('wf.copyBannerHidden'); window.__probe = 1");
    let res = probe(&m, &format!("ui.state.workshop = {ws}; render(); window.__probe = document.querySelector('[data-key=copy-banner]').textContent"));
    assert!(res.as_str().unwrap().contains("Wallpaper Engine has 1 wallpaper not in your library"), "deleted copies aren't nagged about: {res}");
    // × hides the banner until something new turns up
    let res = probe(&m, "document.querySelector('[data-key=copy-banner] .close').click(); window.__probe = !!document.querySelector('[data-key=copy-banner]')");
    assert_eq!(res, false, "dismissed");
    let res = probe(&m, &format!("ui.state.workshop = {ws}.concat([{{id:'4',title:'New',kind:'video',size_bytes:1,tags:[],properties:[],copied:false,copy_deleted:false}}]); render(); window.__probe = document.querySelector('[data-key=copy-banner]')?.textContent ?? ''"));
    assert!(res.as_str().unwrap().contains("2 wallpapers"), "a new uncopied wallpaper brings it back: {res}");
    probe(&m, &format!("if (window.__saved === null) localStorage.removeItem('wf.copyBannerHidden'); else localStorage.setItem('wf.copyBannerHidden', window.__saved); ui.state.workshop = {ws}; render(); window.__probe = 1"));
    // Choose… opens Installed filtered to what isn't copied; every installed item is listed.
    let res = probe(&m, "[...document.querySelectorAll('[data-key=copy-banner] button')].find(b => b.textContent === 'Choose…').click(); window.__probe = [ui.page + '/' + ui.discover, ui.workshop.filter, [...document.querySelectorAll('.wall .card .title')].map(t => t.textContent), document.getElementById('main').textContent]");
    assert_eq!(res[0], "discover/installed");
    assert_eq!(res[1], "not");
    assert_eq!(res[2], serde_json::json!(["Old", "Sun"]));
    let text = res[3].as_str().unwrap();
    assert!(text.contains("All (3)") && text.contains("Copied (1)") && text.contains("Not copied (2)") && text.contains("Copy all (1)"), "{text}");
    let res = probe(&m, "ui.workshop.filter = 'copied'; render(); window.__probe = [...document.querySelectorAll('.wall .card')].map(c => c.textContent)");
    assert!(res.as_array().unwrap().len() == 1 && res[0].as_str().unwrap().contains("Rain") && res[0].as_str().unwrap().contains("Copied"), "{res}");
    // Choosing cards fills "Copy selected"; the demo refuses the copy and the page recovers.
    let res = probe(&m, "ui.workshop.filter = 'all'; render(); document.querySelector('.card .pick input').click(); window.__probe = document.querySelector('[data-key=copy-selected]').textContent");
    assert_eq!(res, "Copy selected (1)");
    let res = probe(&m, "document.querySelector('[data-key=copy-selected]').click(); setTimeout(() => window.__probe = [ui.copy, document.getElementById('toasts').textContent], 300)");
    assert!(res[0].is_null() && res[1].as_str().unwrap().contains("not available in the demo"), "{res}");
    // Progress from the app marks cards copied as each one finishes.
    m.push(wf_manager::Event::WorkshopCopyProgress { done: 1, total: 2, copied: Some("2".into()) });
    let res = probe(&m, "setTimeout(() => window.__probe = [ui.state.workshop.find(i => i.id === '2').copied, document.querySelector('[data-key=copy-progress]').textContent], 100)");
    assert_eq!(res[0], true);
    assert!(res[1].as_str().unwrap().contains("Copying 2 of 2"), "{res}");
    m.push(wf_manager::Event::WorkshopCopyProgress { done: 2, total: 2, copied: None });
    let res = probe(&m, "setTimeout(() => window.__probe = [ui.copy === null, !document.querySelector('[data-key=copy-progress]')], 100)");
    assert_eq!(res, serde_json::json!([true, true]));
    let res = probe(&m, "ui.state.workshop = []; ui.page = 'library'; render(); window.__probe = 1");
    assert_eq!(res, 1);
    // Each animated wallpaper has its own speed, on top of the global one.
    let res = probe(&m, &format!("wf.call({{op:'set_speed', id:'{id}', speed: 0.1}}).then(r => {{ ui.state = r.state; ui.selected = '{id}'; render(); window.__probe = [r.state.items.find(i => i.id === '{id}').speed, document.querySelector('[data-key=speed-editor]').textContent] }})"));
    assert!((res[0].as_f64().unwrap() - 0.1).abs() < 1e-6, "{res}");
    assert!(res[1].as_str().unwrap().contains("0.10×") && res[1].as_str().unwrap().contains("Use global speed"), "{res}");

    // Thumbnails are served by id through the private origin (answered off the UI thread).
    let res = probe(&m, &format!("fetch('/thumb/{id}').then(r => r.arrayBuffer().then(b => window.__probe = [r.status, r.headers.get('content-type'), new Uint8Array(b)[0]]))"));
    assert_eq!(res, serde_json::json!([200, "image/jpeg", 0xff]), "{res}");
    let res = probe(&m, "fetch('/thumb/nope').then(r => window.__probe = r.status)");
    assert_eq!(res, 404);
    let res = probe(&m, "fetch('/thumb/..%2f..%2fapp.js').then(r => window.__probe = r.status)");
    assert_eq!(res, 400);

    // Pushes reach the page.
    m.push(wf_manager::Event::Notice { level: wf_manager::ipc::NoticeLevel::Info, text: "hello from rust".into() });
    let res = probe(&m, "setTimeout(() => window.__probe = document.getElementById('toasts').textContent, 100)");
    assert!(res.as_str().unwrap().contains("hello from rust"), "{res}");

    // Closing frees WebView2 completely: the browser process and its children exit.
    let pid = m.browser_pid().expect("browser pid");
    let kids = children(pid);
    m.close();
    assert!(!m.is_open());
    assert!(wait_exit(pid, Duration::from_secs(20)), "WebView2 browser process {pid} still running");
    for kid in kids {
        assert!(wait_exit(kid, Duration::from_secs(10)), "WebView2 child {kid} still running");
    }
    drop(m);
    let _ = std::fs::remove_dir_all(PathBuf::from(&dir));
}
