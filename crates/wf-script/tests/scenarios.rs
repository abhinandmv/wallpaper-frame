//! End-to-end checks of the script host, grouped by the API area a wallpaper script touches.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{Map, json};
use wf_script::*;

type Captured = Rc<RefCell<Vec<(LogLevel, String)>>>;

fn new_host() -> ScriptHost {
    ScriptHost::new(HostOptions::default()).expect("script host should start")
}

fn logged_host(opts: HostOptions) -> (ScriptHost, Captured) {
    let captured: Captured = Rc::default();
    let sink = captured.clone();
    let log: LogFn = Rc::new(move |level, msg| sink.borrow_mut().push((level, msg.to_owned())));
    (ScriptHost::new(HostOptions { log, ..opts }).expect("script host should start"), captured)
}

fn tick(dt: f64, at: f64) -> FrameInput<'static> {
    FrameInput { frametime: dt, runtime: at, ..Default::default() }
}

fn named(name: &str) -> LayerState {
    LayerState { name: name.to_owned(), ..Default::default() }
}

fn number_of(host: &ScriptHost, id: ScriptId) -> f64 {
    match host.value(id) {
        Some(Value::Number(n)) => *n,
        other => panic!("expected a number, found {other:?}"),
    }
}

fn string_of(host: &ScriptHost, id: ScriptId) -> String {
    match host.value(id) {
        Some(Value::Text(s)) => s.clone(),
        other => panic!("expected text, found {other:?}"),
    }
}

fn logged(captured: &Captured, level: LogLevel, needle: &str) -> bool {
    captured.borrow().iter().any(|(l, m)| *l == level && m.contains(needle))
}

// ---------------------------------------------------------------------------
// Script properties and user-property bindings
// ---------------------------------------------------------------------------

#[test]
fn date_stamp_reads_bound_properties_and_follows_user_changes() {
    let src = r#"
'use strict';
export var scriptProperties = createScriptProperties()
    .addCheckbox({ name: 'withYear', value: true })
    .addCheckbox({ name: 'zeroPad', value: false })
    .addText({ name: 'joiner', value: '-' })
    .finish();
function part(n) { return scriptProperties.zeroPad ? String(n).padStart(2, '0') : String(n); }
export function update() {
    const d = new Date();
    const bits = [part(d.getDate()), part(d.getMonth() + 1)];
    if (scriptProperties.withYear) bits.push(String(d.getFullYear()));
    return bits.join(scriptProperties.joiner);
}
"#;
    // The wallpaper's own setting wins over the default written in the binding.
    let mut wallpaper = Map::new();
    wallpaper.insert("stamp_pad".into(), json!({ "type": "bool", "value": true }));
    let mut h = ScriptHost::new(HostOptions { user_properties: wallpaper, ..Default::default() }).unwrap();
    let bindings = json!({
        "joiner": "/",
        "withYear": { "user": "stamp_year", "value": true },
        "zeroPad": { "user": "stamp_pad", "value": false },
    });
    let id = h.add_script("Stamp", "text", src, Value::Text("?".into()), Some(&bindings)).unwrap();
    h.update(&tick(0.02, 0.02));

    let shown = string_of(&h, id);
    let pieces: Vec<&str> = shown.split('/').collect();
    let [day, month, year] = pieces[..] else { panic!("day/month/year wanted, got {shown:?}") };
    assert!(day.len() == 2 && month.len() == 2, "zero padding comes from the user setting: {shown:?}");
    assert!((1..=31).contains(&day.parse::<u32>().unwrap()));
    assert!((1..=12).contains(&month.parse::<u32>().unwrap()));
    assert!(year.parse::<u32>().unwrap() >= 2024);
    assert!(!h.needs().audio, "no audio buffers were registered");

    let mut toggled = Map::new();
    toggled.insert("stamp_year".into(), json!(false));
    h.set_user_properties(&toggled);
    h.update(&tick(0.02, 0.04));
    assert_eq!(string_of(&h, id).matches('/').count(), 1, "year dropped once the user turns it off");
}

#[test]
fn two_scripts_with_the_same_globals_keep_separate_state() {
    let adder = r#"
export var scriptProperties = createScriptProperties().addSlider({ name: 'gain', value: 3 }).finish();
let total = 0;
export function update() { total += scriptProperties.gain; return total; }
"#;
    let shouter = r#"
export var scriptProperties = createScriptProperties().addText({ name: 'gain', value: 'loud' }).finish();
let total = 'x';
export function update() { total += '!'; return scriptProperties.gain + total; }
"#;
    let mut h = new_host();
    let a = h.add_script("Meter", "alpha", adder, Value::Number(0.0), Some(&json!({ "gain": 2 }))).unwrap();
    let b = h.add_script("Banner", "text", shouter, Value::Text(String::new()), None).unwrap();
    for step in 1..=3 {
        h.update(&tick(0.05, step as f64 * 0.05));
    }
    assert_eq!((number_of(&h, a), string_of(&h, b)), (6.0, "loudx!!!".to_owned()));
}

#[test]
fn sliders_shape_a_frame_driven_wobble() {
    let src = r#"
'use strict';
export var scriptProperties = createScriptProperties()
    .addSlider({ name: 'speed', value: 1 })
    .addSlider({ name: 'floor', value: 0 })
    .addSlider({ name: 'ceiling', value: 1 })
    .finish();
let start = 0, phase = 0;
export function init(v) { start = v; }
export function update() {
    phase += engine.frametime * scriptProperties.speed;
    const w = 0.5 + 0.5 * Math.sin(phase * Math.PI * 2);
    return start * (scriptProperties.floor + w * (scriptProperties.ceiling - scriptProperties.floor));
}
"#;
    let mut h = new_host();
    let id = h.add_script("Halo", "alpha", src, Value::Number(2.0), Some(&json!({ "speed": 0.75, "floor": 0.25 }))).unwrap();
    let samples: Vec<f64> = (1..=90)
        .map(|i| {
            h.update(&tick(1.0 / 30.0, i as f64 / 30.0));
            number_of(&h, id)
        })
        .collect();
    let lowest = samples.iter().copied().fold(f64::INFINITY, f64::min);
    let highest = samples.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!(samples.iter().all(|v| (0.5 - 1e-9..=2.0 + 1e-9).contains(v)), "out of slider range: {samples:?}");
    assert!(lowest < 0.6 && highest > 1.9, "wobble should sweep the range, saw {lowest}..{highest}");
}

// ---------------------------------------------------------------------------
// Audio buffers, timers and WEMath helpers
// ---------------------------------------------------------------------------

#[test]
fn audio_peak_arms_a_delayed_fade_and_silence_undoes_it() {
    let src = r#"
'use strict';
import { mix, saturate } from 'WEMath';
const spectrum = engine.registerAudioBuffers(engine.AUDIO_RESOLUTION_32);
let lit = false, goal = 0, rate = 0, pending = null;
function peak() {
    let m = 0;
    for (let i = 0; i < spectrum.resolution; i++) m = Math.max(m, spectrum.left[i], spectrum.right[i]);
    return m;
}
export function init() { lit = peak() > 0.25; goal = lit ? 1 : 0; return goal; }
export function update(current) {
    const hot = peak() > 0.25;
    if (hot !== lit) {
        lit = hot;
        if (pending !== null) engine.clearTimeout(pending);
        pending = engine.setTimeout(() => { goal = lit ? 1 : 0; rate = 4; pending = null; }, 120);
    }
    return saturate(mix(current, goal, Math.min(1, rate * engine.frametime)));
}
"#;
    let mut h = new_host();
    let id = h.add_script("Beacon", "alpha", src, Value::Number(0.9), None).unwrap();
    assert!(h.needs().audio);
    assert_eq!(h.value(id), Some(&Value::Number(0.0)), "init runs before any audio arrives");

    let (left, right) = ([0.4f32; 128], [0.1f32; 128]);
    for i in 1..=45 {
        h.update(&FrameInput { audio_left: &left, audio_right: &right, ..tick(1.0 / 60.0, i as f64 / 60.0) });
    }
    let bright = number_of(&h, id);
    assert!(bright > 0.8, "loud input should fade the beacon in, got {bright}");

    for i in 46..=165 {
        h.update(&tick(1.0 / 60.0, i as f64 / 60.0));
    }
    let dim = number_of(&h, id);
    assert!(dim < 0.05, "two quiet seconds should fade it out, got {dim}");

    h.remove_script(id);
    assert!(!h.needs().audio, "removing the only listener releases its buffers");
}

// ---------------------------------------------------------------------------
// Runtime guards: time budget, exceptions, memory cap
// ---------------------------------------------------------------------------

#[test]
fn endless_update_is_cut_off_and_neighbours_continue() {
    let (mut h, captured) = logged_host(HostOptions::default());
    let stuck = h.add_script("Freezer", "alpha", "export function update(v) { let i = 0; while (true) { i++; } }", Value::Number(0.3), None).unwrap();
    let ticker = h.add_script("Ticker", "alpha", "let n = 0; export function update() { n += 2; return n; }", Value::Number(0.0), None).unwrap();

    let started = Instant::now();
    h.update(&tick(0.02, 0.02));
    assert!(started.elapsed() < Duration::from_secs(1), "budget not enforced: {:?}", started.elapsed());
    assert!(!h.is_enabled(stuck));
    assert_eq!(h.value(stuck), Some(&Value::Number(0.3)), "a cut-off script keeps what it had");
    assert!(h.error(stuck).is_some_and(|e| e.contains("interrupted")), "{:?}", h.error(stuck));
    assert!(logged(&captured, LogLevel::Error, "Freezer.alpha"));

    let started = Instant::now();
    h.update(&tick(0.02, 0.04));
    assert!(started.elapsed() < Duration::from_millis(100), "the disabled script ran again");
    assert_eq!(number_of(&h, ticker), 4.0);

    let rejected = h.add_script("Freezer2", "alpha", "for (;;) {}\nexport function update(v) { return v; }", Value::Number(0.0), None);
    assert!(rejected.is_err(), "a top level that never returns must fail to load");
}

#[test]
fn thrown_errors_and_bad_syntax_name_the_layer_and_property() {
    let (mut h, captured) = logged_host(HostOptions::default());
    let id = h
        .add_script("Caption", "text", "export function update(v) { throw new Error('boom ' + v); }", Value::Text("hi".into()), None)
        .unwrap();
    h.update(&tick(0.02, 0.02));
    assert!(!h.is_enabled(id));
    assert!(h.error(id).is_some_and(|e| e.contains("boom hi")), "{:?}", h.error(id));
    assert!(logged(&captured, LogLevel::Error, "Caption.text"));

    let message = h.add_script("Glitch", "alpha", "export function update(v) { return v +; }", Value::Number(1.0), None).unwrap_err();
    assert!(message.contains("Glitch.alpha"), "{message}");
}

#[test]
fn runaway_allocation_hits_the_heap_cap_and_the_host_survives() {
    // A long time budget, so the heap cap is the guard that trips.
    let opts = HostOptions { memory_limit: 24 << 20, call_budget: Duration::from_secs(20), log: Rc::new(|_, _| {}), ..Default::default() };
    let mut h = ScriptHost::new(opts).unwrap();
    let src = "const keep = []; export function update(v) { while (true) keep.push(new Float64Array(1 << 16)); }";
    let greedy = h.add_script("Greedy", "alpha", src, Value::Number(1.0), None).unwrap();
    h.update(&tick(0.02, 0.02));
    assert!(!h.is_enabled(greedy));
    assert!(h.error(greedy).is_some_and(|e| e.contains("memory")), "{:?}", h.error(greedy));

    let survivor = h.add_script("Survivor", "alpha", "export function update() { return 0.25; }", Value::Number(1.0), None).unwrap();
    h.update(&tick(0.02, 0.5));
    assert_eq!(number_of(&h, survivor), 0.25);
}

// ---------------------------------------------------------------------------
// Cursor events, cross-layer access and localStorage
// ---------------------------------------------------------------------------

#[test]
fn clicks_toggle_another_layer_and_persist_a_counter() {
    let src = r#"
'use strict';
let lamp, self, clicks = 0;
export function init() {
    self = thisLayer;
    lamp = thisScene.getLayer('lamp');
    const saved = localStorage.get('clicks');
    clicks = saved ? saved.count : 0;
}
export function cursorDown(e) {
    if (e.worldPosition.y < 50) return;
    clicks++;
    lamp.visible = !lamp.visible;
    const o = self.origin;
    o.x -= 25;
    self.origin = o;
    localStorage.set('clicks', { count: clicks, where: new Vec2(e.worldPosition.x, e.worldPosition.y) });
}
export function update() { lamp.alpha = lamp.visible ? 1 : 0.2; }
"#;
    let saved = json!({ "global": { "clicks": { "count": 4 }, "theme": "dark" } });
    let mut h = ScriptHost::new(HostOptions { storage: saved, ..Default::default() }).unwrap();
    h.register_layer(&LayerState { origin: [200.0, 10.0, 0.0], ..named("switch") });
    h.register_layer(&named("lamp"));
    let id = h.add_script("switch", "visible", src, Value::Bool(true), None).unwrap();
    let needs = h.needs();
    assert!(needs.cursor && !needs.media);

    let press = |x: f64, y: f64, layer: Option<&str>| CursorEvent {
        kind: CursorKind::Down,
        world: [x, y, 0.0],
        screen: [x, y],
        layer: layer.map(str::to_owned),
    };

    h.dispatch_cursor(&press(300.0, 10.0, None));
    assert_eq!(h.drain_layer_changes().len(), 0, "presses below the line are ignored");

    h.dispatch_cursor(&press(300.0, 80.0, None));
    let changed = h.drain_layer_changes();
    assert!(!changed["lamp"].visible);
    assert_eq!(changed["switch"].origin, [175.0, 10.0, 0.0]);

    h.update(&tick(0.05, 0.05));
    assert_eq!(h.drain_layer_changes()["lamp"].alpha, 0.2);
    assert_eq!(h.value(id), Some(&Value::Bool(true)), "an update without a return value leaves the property alone");

    // Aimed at a layer this script is not attached to: nothing happens.
    h.dispatch_cursor(&press(300.0, 80.0, Some("lamp")));
    assert!(h.drain_layer_changes().is_empty());

    let store = h.storage();
    assert_eq!(store["global"]["clicks"]["count"], json!(5));
    assert_eq!(store["global"]["clicks"]["where"]["y"].as_f64(), Some(80.0));
    assert_eq!(store["global"]["theme"], json!("dark"), "unrelated saved keys survive");
}

// ---------------------------------------------------------------------------
// Media integration listeners
// ---------------------------------------------------------------------------

#[test]
fn media_listeners_build_track_and_progress_lines() {
    let track = r#"
let who = '?', what = '?', state = 'stopped';
export function mediaPropertiesChanged(e) { who = e.albumArtist || e.artist; what = e.title; }
export function mediaPlaybackChanged(e) {
    state = e.state === MediaPlaybackEvent.PLAYBACK_PLAYING ? 'playing'
        : e.state === MediaPlaybackEvent.PLAYBACK_STOPPED ? 'stopped' : 'paused';
}
export function update() { return `${what} by ${who} [${state}]`; }
"#;
    let progress = r#"
let out = 'off';
export function mediaStatusChanged(e) { out = e.enabled ? 'ready' : 'off'; }
export function mediaTimelineChanged(e) { out = Math.floor(100 * e.position / e.duration) + '%'; }
export function mediaThumbnailChanged(e) { if (e.hasThumbnail) out += ' g' + Math.round(e.secondaryColor.y * 10); }
export function update() { return out; }
"#;
    let probe = "export function update() { const t = thisScene.getLayer('Track'), m = thisScene.getLayer('Missing'); return m ? -1 : t.alpha * 2; }";

    let mut h = new_host();
    h.register_layer(&LayerState { alpha: 0.3, ..named("Track") });
    let t = h.add_script("Track", "text", track, Value::Text(String::new()), None).unwrap();
    let p = h.add_script("Progress", "text", progress, Value::Text(String::new()), None).unwrap();
    let r = h.add_script("Probe", "alpha", probe, Value::Number(0.0), None).unwrap();
    let needs = h.needs();
    assert!(needs.media && !needs.cursor);

    h.dispatch_media(&MediaEvent::Status { enabled: true });
    h.update(&tick(0.02, 0.02));
    assert_eq!(string_of(&h, p), "ready");
    assert_eq!(string_of(&h, t), "? by ? [stopped]");

    let props = MediaProperties { title: "Low Tide".into(), artist: "Harbor Lights".into(), album_artist: "Various".into(), ..Default::default() };
    h.dispatch_media(&MediaEvent::Properties(props));
    h.dispatch_media(&MediaEvent::Playback(PlaybackState::Playing));
    h.dispatch_media(&MediaEvent::Timeline { position: 45.0, duration: 180.0 });
    h.dispatch_media(&MediaEvent::Thumbnail { has_thumbnail: true, primary: [0.0; 3], secondary: [0.0, 0.5, 0.0], tertiary: [0.0; 3], text: [0.0; 3], high_contrast: [0.0; 3], image: None });
    h.update(&tick(0.02, 0.04));

    assert_eq!(string_of(&h, t), "Low Tide by Various [playing]");
    assert_eq!(string_of(&h, p), "25% g5");
    assert!((number_of(&h, r) - 0.6).abs() < 1e-9, "probe read {}", number_of(&h, r));
}

// ---------------------------------------------------------------------------
// Sprite-sheet (texture) animation control
// ---------------------------------------------------------------------------

#[test]
fn texture_animation_seek_stop_and_timed_restart() {
    let src = r#"
let anim, phase = 0;
export function init() { anim = thisLayer.getTextureAnimation(); anim.setFrame(7); }
export function update(v) {
    phase++;
    if (phase === 1) {
        anim.stop();
        engine.setTimeout(() => { anim.rate = 2; anim.play(); }, 250);
    }
    return anim.frameCount === 10 && anim.duration === 2 ? v : false;
}
"#;
    let mut h = new_host();
    h.register_layer(&LayerState { texture_frame_count: 10, texture_duration: 2.0, ..named("coin") });
    let id = h.add_script("coin", "visible", src, Value::Bool(true), None).unwrap();
    let frame_now = |h: &mut ScriptHost| h.drain_layer_changes().get("coin").map(|l| l.texture_frame);

    assert_eq!(frame_now(&mut h), Some(7), "setFrame in init is reported");

    h.update(&tick(0.1, 0.1));
    assert_eq!(h.value(id), Some(&Value::Bool(true)), "frame count and duration come from the layer");
    assert_eq!(frame_now(&mut h), Some(0), "stop rewinds to the first frame");

    h.update(&tick(0.15, 0.25));
    assert_eq!(frame_now(&mut h), None, "nothing moves while stopped");

    h.update(&tick(0.15, 0.4)); // the 250 ms timer restarts it at double speed
    frame_now(&mut h);
    h.update(&tick(0.5, 0.9)); // 0.5 s x2 = 1 s into a 2 s, 10-frame sheet
    assert_eq!(frame_now(&mut h), Some(5));
}

// ---------------------------------------------------------------------------
// Engine, scene, math, vector and colour helpers
// ---------------------------------------------------------------------------

#[test]
fn helper_modules_and_engine_queries_answer_correctly() {
    let src = r#"
'use strict';
import * as M from 'WEMath';
import { Vec2 as P2, angleVector3, vectorAngle2 } from 'WEVector';
import { rgb2hsv } from 'WEColor';
export function init(value) {
    shared.greeting = 'hey';
    const probes = [
        ['timeOfDay', engine.timeOfDay >= 0 && engine.timeOfDay < 1],
        ['effect', thisLayer.getEffect('glow').visible === true],
        ['puppet', thisLayer.getAnimationLayer('idle').isPlaying() && thisLayer.getAnimationLayerCount() === 0],
        ['initial', thisScene.getInitialLayer('Ground').scale.y === 3],
        ['listing', thisScene.getLayerCount() === 1 && thisScene.enumerateLayers().map((l) => l.name).join() === 'Ground'],
        ['device', !engine.isMobileDevice() && engine.isWallpaper() && engine.isPortrait() && !engine.isLandscape()],
        ['screen', engine.screenResolution.y === 2560 && engine.canvasSize.x === 1440],
        ['fract', M.fract(-0.25) === 0.75],
        ['radians', Math.abs(M.deg2rad(90) - Math.PI / 2) < 1e-12 && Math.abs(M.PI * M.rad2deg - 180) < 1e-9],
        ['smoothStep', M.smoothStep(0, 4, 1) === 0.15625],
        ['remap', M.remap(5, 0, 10, 100, 200) === 150],
        ['saturate', M.saturate(new Vec3(-2, 0.5, 9)).equals(new Vec3(0, 0.5, 1))],
        ['pitchUp', angleVector3(new Vec3(90, 0, 0)).y > 0.999],
        ['heading', Math.abs(vectorAngle2(new P2(0, -3)) + 90) < 1e-9],
        ['vectors', new Vec3(3, 4, 0).length() === 5
            && new P2(1, 1).multiply(3).add(new P2(1)).x === 4
            && new Vec3(0, 1, 0).cross(new Vec3(0, 0, 1)).x === 1
            && new Vec4(2, 3, 4, 5).z === 4
            && new Vec3('1 2 3').y === 2],
        ['colour', rgb2hsv(new Vec3(1, 0, 0)).equals(new Vec3(0, 1, 1))
            && WEColor.normalizeColor(new Vec3(0, 51, 255)).z === 1
            && WEColor.hsv2rgb(new Vec3(0, 0, 0.5)).x === 0.5],
        ['input', input.cursorLeftDown === false],
        ['value', value.y === 3 && value.length() > 0],
    ];
    const bad = probes.filter(([, ok]) => !ok).map(([name]) => name);
    if (bad.length) throw new Error('probe failed: ' + bad.join(', '));
    console.info('probes ok');
    return new Vec3(7, 7, 7);
}
"#;
    let opts = HostOptions { screen_resolution: [1440.0, 2560.0], canvas_size: [1440.0, 2560.0], ..Default::default() };
    let (mut h, captured) = logged_host(opts);
    h.register_layer(&LayerState { scale: [1.0, 3.0, 1.0], ..named("Ground") });
    let id = h.add_script("Ground", "scale", src, Value::Vec3([1.0, 3.0, 1.0]), None).unwrap();
    assert_eq!(h.value(id), Some(&Value::Vec3([7.0; 3])), "error: {:?}", h.error(id));
    assert!(logged(&captured, LogLevel::Info, "probes ok"));

    let echo = h.add_script("Ground", "text", "export function update() { return shared.greeting + '!'; }", Value::Text(String::new()), None).unwrap();
    h.update(&tick(0.02, 0.02));
    assert_eq!(string_of(&h, echo), "hey!");
}

// ---------------------------------------------------------------------------
// Scene graph, camera and video playback
// ---------------------------------------------------------------------------

#[test]
fn scene_graph_playback_and_camera_apis() {
    let src = r#"
export function init() {
    const spark = thisScene.createLayer('models/spark.json');
    spark.origin = new Vec3(5, 6, 0);
    thisScene.destroyLayer('Old');
    thisScene.sortLayer(thisLayer, 0);
    thisScene.getLayer('Music').stop();
    thisLayer.getVideoTexture().setCurrentTime(12.5);
    thisLayer.horizontalalign = 'left';
    const world = thisLayer.getTransformMatrix();
    const cam = thisScene.getCameraTransforms();
    cam.eye = cam.eye.add(new Vec3(0, 0, 10));
    thisScene.setCameraTransforms(cam);
    return thisLayer.getParent().name + ' ' + world.m[12] + ',' + world.m[13] + ' ' + thisScene.getLayer('Old');
}
"#;
    let mut h = new_host();
    h.register_layer(&LayerState { origin: [100.0, 50.0, 0.0], scale: [2.0, 2.0, 1.0], ..named("Root") });
    h.register_layer(&named("Old"));
    h.register_layer(&named("Music"));
    h.register_layer(&LayerState { origin: [10.0, 0.0, 0.0], parent: Some("Root".into()), ..named("Label") });
    h.set_camera(&CameraTransforms { eye: [0.0, 0.0, 5.0], center: [0.0; 3], up: [0.0, 1.0, 0.0] });
    let id = h.add_script("Label", "text", src, Value::Text(String::new()), None).unwrap();
    assert_eq!(string_of(&h, id), "Root 120,50 null", "parent scale/offset should apply");

    let ch = h.drain_layer_changes();
    let spawned = ch.values().find(|l| l.created_from.as_deref() == Some("models/spark.json")).expect("spawned layer");
    assert_eq!(spawned.origin, [5.0, 6.0, 0.0]);
    assert!(ch["Old"].destroyed && !ch["Old"].visible);
    assert_eq!(ch["Label"].sort_index, Some(0));
    assert_eq!(ch["Label"].video_time, Some(12.5));
    assert_eq!(ch["Label"].horizontal_align, "left");
    assert!(!ch["Music"].playing);
    assert_eq!(h.take_camera_change().map(|c| c.eye), Some([0.0, 0.0, 15.0]));
    assert_eq!(h.take_camera_change(), None);
}

#[test]
fn video_ended_callbacks_run_on_next_update() {
    let src = r#"
let loops = 0;
export function init() { thisLayer.getVideoTexture().addEndedCallback(() => { loops++; }); }
export function update() { return loops; }
"#;
    let mut h = new_host();
    let id = h.add_script("Clip", "alpha", src, Value::Number(0.0), None).unwrap();
    h.notify_video_ended("Clip");
    h.update(&tick(0.016, 0.016));
    h.notify_video_ended("Clip");
    h.update(&tick(0.016, 0.032));
    assert_eq!(number_of(&h, id), 2.0);
}

#[test]
fn intervals_repeat_and_removed_scripts_stop() {
    let src = r#"
let n = 0, stop;
export function init() { stop = engine.setInterval(() => n++, 100); }
export function update() { if (n >= 5) stop(); return n; }
export function destroy() { console.log('bye'); }
"#;
    let (mut h, captured) = logged_host(HostOptions::default());
    let id = h.add_script("Tick", "alpha", src, Value::Number(0.0), None).unwrap();
    for i in 1..=20 {
        h.update(&tick(0.05, i as f64 * 0.05));
    }
    assert_eq!(number_of(&h, id), 5.0, "interval should fire every 100 ms and stop at 5");
    h.remove_script(id);
    assert!(h.value(id).is_none());
    assert!(logged(&captured, LogLevel::Info, "bye"));
    h.update(&tick(0.05, 2.0));
}

#[test]
fn video_rate_loop_and_progress_reach_the_host_and_scripts() {
    let src = r#"
let video;
export function init() {
    video = thisLayer.getVideoTexture();
    video.loop = false;
    video.rate = 1.5;
}
export function update() {
    if (engine.runtime > 1) video.rate = -3;
    return `${video.getCurrentTime().toFixed(2)}/${video.duration} x${video.rate} loop=${video.loop}`;
}
"#;
    let mut h = new_host();
    h.register_layer(&named("Clip"));
    let id = h.add_script("Clip", "text", src, Value::Text(String::new()), None).unwrap();
    let ch = h.drain_layer_changes();
    assert_eq!((ch["Clip"].video_rate, ch["Clip"].video_loop), (1.5, false));
    h.set_video_progress("Clip", 2.25, 9.5, true);
    h.update(&tick(0.1, 0.5));
    assert_eq!(string_of(&h, id), "2.25/9.5 x1.5 loop=false");
    assert!(h.drain_layer_changes().is_empty(), "progress reports do not mark the layer changed");
    h.update(&tick(0.1, 1.5));
    assert_eq!(h.drain_layer_changes()["Clip"].video_rate, 0.0, "negative rates clamp to a stop");
}

#[test]
fn play_after_a_clip_finished_is_reported_as_a_change() {
    let src = r#"
export function update() {
    const v = thisLayer.getVideoTexture();
    if (!v.isPlaying()) v.play();
}
"#;
    let mut h = new_host();
    h.register_layer(&named("Clip"));
    h.add_script("Clip", "angles", src, Value::Null, None).unwrap();
    h.drain_layer_changes();
    // the host says the clip ended and stopped
    h.set_video_progress("Clip", 4.0, 4.0, false);
    h.update(&tick(0.1, 0.1));
    let ch = h.drain_layer_changes();
    assert!(ch["Clip"].playing, "the script restarted it");
}

#[test]
fn layers_with_the_same_name_stay_separate_when_keyed() {
    let mut h = new_host();
    // three layers named "Clock" (two keyed by node id) and a parent shared by name
    h.register_layer(&LayerState { key: "322".into(), origin: [10.0, 0.0, 0.0], ..named("Clock") });
    h.register_layer(&LayerState { key: "1480".into(), origin: [20.0, 0.0, 0.0], scale: [0.25; 3], parent: Some("1434".into()), ..named("Clock") });
    h.register_layer(&LayerState { key: "1434".into(), origin: [300.0, 0.0, 0.0], ..named("D a y") });
    let shrink = "export function update(v) { thisLayer.scale = new Vec3(0.5, 0.5, 0.5); return v; }";
    h.add_script("1480", "angles", shrink, Value::Null, None).unwrap();
    // by name, scripts find the first "Clock"; its parent resolves through the key
    let probe = r#"export function update() {
        const c = thisScene.getLayer('Clock');
        const p = thisScene.getLayer('1480').getParent();
        return `${c.origin.x} ${p ? p.name : 'none'} ${thisScene.getLayerCount()}`;
    }"#;
    let id = h.add_script("1434", "text", probe, Value::Text(String::new()), None).unwrap();
    h.update(&tick(0.1, 0.1));
    assert_eq!(string_of(&h, id), "10 D a y 3");
    let ch = h.drain_layer_changes();
    assert_eq!(ch.keys().collect::<Vec<_>>(), ["1480"], "only the scripted Clock changed");
    assert_eq!((ch["1480"].name.as_str(), ch["1480"].scale), ("Clock", [0.5; 3]));
    assert_eq!(ch["1480"].origin, [20.0, 0.0, 0.0], "its own origin, not the other Clock's");
}

#[test]
fn scene_clock_moves_date_with_scene_time() {
    // a fade keyed to Date.now(), as real wallpapers write them
    let src = r#"
let t0 = null;
export function update() {
    const now = Date.now();
    if (t0 === null) t0 = now;
    return (now - t0) / 1000 + (new Date().getTime() - now) / 1000;
}
"#;
    let mut h = ScriptHost::new(HostOptions { scene_clock: true, ..HostOptions::default() }).unwrap();
    let id = h.add_script("Clock", "alpha", src, Value::Number(0.0), None).unwrap();
    h.update(&tick(0.1, 0.1));
    h.update(&tick(9.9, 10.0));
    assert!((number_of(&h, id) - 9.9).abs() < 1e-6, "Date should advance 9.9 s of scene time, got {}", number_of(&h, id));
}

#[test]
fn a_host_built_on_one_thread_runs_scripts_on_another() {
    // the app builds scenes on a loader thread and runs them on its render thread
    struct Moved(ScriptHost, ScriptId);
    unsafe impl Send for Moved {}
    let built = std::thread::spawn(|| {
        let mut h = new_host();
        let id = h.add_script("Clock", "text", "export function update() { return 'ran'; }", Value::Text("12:34".into()), None).unwrap();
        Moved(h, id)
    })
    .join()
    .unwrap();
    let Moved(mut h, id) = built;
    h.update(&tick(0.016, 0.016));
    assert_eq!(string_of(&h, id), "ran");
}
