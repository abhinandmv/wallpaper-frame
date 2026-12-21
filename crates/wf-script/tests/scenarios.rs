use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{Map, json};
use wf_script::*;

fn host() -> ScriptHost {
    ScriptHost::new(HostOptions::default()).expect("host")
}

type Lines = Rc<RefCell<Vec<(LogLevel, String)>>>;

fn host_with_log() -> (ScriptHost, Lines) {
    let lines: Lines = Rc::default();
    let sink = lines.clone();
    let opts = HostOptions { log: Rc::new(move |l, m| sink.borrow_mut().push((l, m.to_string()))), ..Default::default() };
    (ScriptHost::new(opts).expect("host"), lines)
}

fn frame(dt: f64, t: f64) -> FrameInput<'static> {
    FrameInput { frametime: dt, runtime: t, ..Default::default() }
}

fn layer(name: &str) -> LayerState {
    LayerState { name: name.into(), ..Default::default() }
}

fn num(h: &ScriptHost, id: ScriptId) -> f64 {
    h.value(id).and_then(Value::as_f64).expect("number value")
}

fn text(h: &ScriptHost, id: ScriptId) -> String {
    h.value(id).and_then(Value::as_str).expect("text value").to_string()
}

#[test]
fn clock_text_follows_local_time_and_user_bound_options() {
    let src = r#"
'use strict';
export var scriptProperties = createScriptProperties()
    .addCheckbox({ name: 'twentyFour', value: false })
    .addCheckbox({ name: 'seconds', value: false })
    .addText({ name: 'sep', value: '.' })
    .finish();
const pad = (n) => String(n).padStart(2, '0');
export function update() {
    const now = new Date();
    let h = now.getHours();
    if (!scriptProperties.twentyFour) h = h % 12 || 12;
    let s = pad(h) + scriptProperties.sep + pad(now.getMinutes());
    if (scriptProperties.seconds) s += scriptProperties.sep + pad(now.getSeconds());
    return s;
}
"#;
    let mut user = Map::new();
    user.insert("clock_24h".into(), json!({ "type": "bool", "value": true }));
    let mut h = ScriptHost::new(HostOptions { user_properties: user, ..Default::default() }).unwrap();
    let bindings = json!({ "sep": ":", "seconds": { "user": "clock_seconds", "value": true }, "twentyFour": { "user": "clock_24h", "value": false } });
    let id = h.add_script("Clock", "text", src, Value::Text("--".into()), Some(&bindings)).unwrap();
    h.update(&frame(1.0 / 60.0, 0.0));
    let t = text(&h, id);
    assert_eq!(t.len(), 8, "HH:MM:SS expected, got {t}");
    assert_eq!((&t[2..3], &t[5..6]), (":", ":"));
    assert!(t[0..2].parse::<u32>().unwrap() < 24);
    assert!(t[3..5].parse::<u32>().unwrap() < 60);
    assert!(!h.needs().audio);

    // A user-property change re-binds the linked script property.
    let mut change = Map::new();
    change.insert("clock_seconds".into(), json!(false));
    h.set_user_properties(&change);
    h.update(&frame(1.0 / 60.0, 1.0 / 60.0));
    assert_eq!(text(&h, id).len(), 5, "HH:MM expected after turning seconds off");
}

#[test]
fn top_level_scopes_are_isolated_and_flicker_varies() {
    let flicker = r#"
'use strict';
export var scriptProperties = createScriptProperties()
    .addSlider({ name: 'rate', value: 1 })
    .addSlider({ name: 'low', value: 0 })
    .addSlider({ name: 'high', value: 1 })
    .finish();
let base, step = 0, timer = 0, from = 0, to = 0;
export function init(v) { base = v; }
export function update() {
    timer -= engine.frametime * scriptProperties.rate;
    if (timer <= 0) {
        step++;
        from = to;
        to = Math.abs(Math.sin(step * 91.345) * 4375.85) % 1;
        timer = 0.1;
    }
    const k = from + (to - from) * (1 - timer / 0.1);
    return base + scriptProperties.low + k * (scriptProperties.high - scriptProperties.low);
}
"#;
    // Same top-level names, different meaning: must not clobber the first script.
    let other = r#"
export var scriptProperties = createScriptProperties().addText({ name: 'rate', value: 'text!' }).finish();
let base = 'mine';
export function update() { return scriptProperties.rate + base; }
"#;
    let mut h = host();
    let a = h.add_script("Glow", "alpha", flicker, Value::Number(1.0), Some(&json!({ "rate": 0.5, "high": 0.5 }))).unwrap();
    let b = h.add_script("Label", "text", other, Value::Text(String::new()), None).unwrap();
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for i in 0..120 {
        h.update(&frame(1.0 / 60.0, i as f64 / 60.0));
        let v = num(&h, a);
        assert!(v.is_finite());
        lo = lo.min(v);
        hi = hi.max(v);
    }
    assert!(hi > lo + 0.01, "flicker should move: {lo}..{hi}");
    assert!(lo >= 1.0 && hi <= 1.5);
    assert_eq!(text(&h, b), "text!mine");
}

#[test]
fn audio_reactive_alpha_fades_in_after_timeout() {
    let src = r#"
'use strict';
import * as WEMath from 'WEMath';
const bands = engine.registerAudioBuffers(engine.AUDIO_RESOLUTION_16);
let loud = false, target = 0, speed = 0, cancel;
const level = () => bands.average.reduce((a, b) => a + b, 0) / bands.resolution;
export function init() { loud = level() > 0.1; target = loud ? 1 : 0; return target; }
export function update(value) {
    const now = level() > 0.1;
    if (now !== loud) {
        loud = now;
        if (cancel) cancel();
        cancel = engine.setTimeout(() => { target = loud ? 1 : 0; speed = 6; }, 50);
    }
    return WEMath.clamp(WEMath.mix(value, target, Math.min(1, speed * engine.frametime)), 0, 1);
}
"#;
    let mut h = host();
    let id = h.add_script("Pulse", "alpha", src, Value::Number(1.0), None).unwrap();
    assert!(h.needs().audio);
    assert!(num(&h, id) < 0.01, "silent init should be 0");
    let spectrum = [0.6f32; 64];
    for i in 1..=60 {
        h.update(&FrameInput { audio_left: &spectrum, audio_right: &spectrum, ..frame(1.0 / 60.0, i as f64 / 60.0) });
    }
    assert!(num(&h, id) > 0.5, "alpha should rise with audio, got {}", num(&h, id));
    // Silence again: after the timer, it fades back down.
    for i in 61..=180 {
        h.update(&frame(1.0 / 60.0, i as f64 / 60.0));
    }
    assert!(num(&h, id) < 0.2, "alpha should fall in silence, got {}", num(&h, id));
}

#[test]
fn runaway_loop_is_aborted_and_only_that_script_is_disabled() {
    let (mut h, log) = host_with_log();
    let bad = h.add_script("Spin", "alpha", "export function update(v) { for (;;) {} }", Value::Number(0.75), None).unwrap();
    let good = h.add_script("Count", "alpha", "let n = 0; export function update() { return ++n; }", Value::Number(0.0), None).unwrap();

    let t = Instant::now();
    h.update(&frame(0.016, 0.016));
    assert!(t.elapsed() < Duration::from_millis(1000), "interrupt took {:?}", t.elapsed());
    assert_eq!(num(&h, bad), 0.75, "faulted script keeps its last value");
    assert!(!h.is_enabled(bad));
    assert!(h.error(bad).unwrap().contains("interrupted"), "{:?}", h.error(bad));
    assert!(log.borrow().iter().any(|(l, m)| *l == LogLevel::Error && m.contains("Spin.alpha")));

    let t = Instant::now();
    h.update(&frame(0.016, 0.032));
    assert!(t.elapsed() < Duration::from_millis(50), "disabled script must be skipped");
    assert_eq!(num(&h, good), 2.0, "other scripts keep running");

    // A runaway top level is rejected at load time.
    let err = h.add_script("Spin2", "alpha", "while (true) {}\nexport function update(v) { return v; }", Value::Number(0.0), None);
    assert!(err.is_err());
}

#[test]
fn exceptions_are_reported_with_layer_and_property() {
    let (mut h, log) = host_with_log();
    let id = h
        .add_script("Title", "text", "export function update(v) { return undefinedThing.x; }", Value::Text("t".into()), None)
        .unwrap();
    h.update(&frame(0.016, 0.016));
    assert!(!h.is_enabled(id));
    assert!(h.error(id).unwrap().contains("undefinedThing"));
    assert!(log.borrow().iter().any(|(_, m)| m.contains("Title.text")));
    let syntax = h.add_script("Broken", "alpha", "export function update( {", Value::Number(1.0), None);
    assert!(syntax.unwrap_err().contains("Broken.alpha"));
}

#[test]
fn memory_hog_is_stopped_without_killing_the_host() {
    // Generous time budget so the memory cap is what stops it.
    let opts = HostOptions { memory_limit: 16 << 20, call_budget: Duration::from_secs(20), log: Rc::new(|_, _| {}), ..Default::default() };
    let mut h = ScriptHost::new(opts).unwrap();
    let hog = h
        .add_script("Hog", "alpha", "const a = []; export function update(v) { for (;;) a.push(new Array(1e5).fill(1)); }", Value::Number(1.0), None)
        .unwrap();
    h.update(&frame(0.016, 0.016));
    assert!(!h.is_enabled(hog));
    assert!(h.error(hog).unwrap().contains("memory"), "{:?}", h.error(hog));
    let ok = h.add_script("Fine", "alpha", "export function update() { return 0.5; }", Value::Number(1.0), None).unwrap();
    h.update(&frame(0.016, 1.0));
    assert_eq!(num(&h, ok), 0.5);
}

#[test]
fn cursor_down_drives_cross_layer_changes_and_storage() {
    let src = r#"
'use strict';
let vy = 0, pos, runner, jumper;
export function init() {
    runner = thisLayer;
    jumper = thisScene.getLayer('jumper');
    pos = thisLayer.origin;
    localStorage.set('best', { score: 7, at: new Vec2(1, 2) });
}
export function cursorDown(e) {
    if (runner.visible && e.worldPosition.x > 100) {
        vy = 600;
        runner.visible = false;
        jumper.visible = true;
    }
}
export function update() {
    if (vy > 1) { pos.y += vy * engine.frametime; vy *= 0.5; }
    jumper.origin = pos;
    runner.origin = pos;
}
"#;
    let mut h = ScriptHost::new(HostOptions { storage: json!({ "global": { "old": 1 } }), ..Default::default() }).unwrap();
    h.register_layer(&LayerState { origin: [100.0, 20.0, 0.0], ..layer("runner") });
    h.register_layer(&LayerState { origin: [60.0, 60.0, 0.0], visible: false, ..layer("jumper") });
    let id = h.add_script("runner", "visible", src, Value::Bool(true), None).unwrap();
    assert!(h.needs().cursor);
    assert!(!h.needs().media);

    // A click outside the hot zone does nothing.
    h.dispatch_cursor(&CursorEvent { kind: CursorKind::Down, world: [10.0, 0.0, 0.0], screen: [10.0, 10.0], layer: None });
    assert!(h.drain_layer_changes().is_empty());

    h.dispatch_cursor(&CursorEvent { kind: CursorKind::Down, world: [150.0, 90.0, 0.0], screen: [150.0, 90.0], layer: None });
    let changes = h.drain_layer_changes();
    assert!(!changes["runner"].visible);
    assert!(changes["jumper"].visible);

    h.update(&frame(1.0 / 30.0, 1.0 / 30.0));
    let changes = h.drain_layer_changes();
    assert!(changes["jumper"].origin[1] > 30.0, "jumper should rise: {:?}", changes["jumper"].origin);
    assert_eq!(changes["jumper"].origin, changes["runner"].origin);
    assert_eq!(h.value(id), Some(&Value::Bool(true)), "update returning nothing keeps the value");

    // Layer-targeted events only reach scripts on that layer.
    h.dispatch_cursor(&CursorEvent { kind: CursorKind::Down, world: [150.0, 90.0, 0.0], screen: [0.0, 0.0], layer: Some("elsewhere".into()) });

    let stored = h.storage();
    assert_eq!(stored["global"]["best"]["score"], json!(7));
    assert_eq!(stored["global"]["best"]["at"]["y"].as_f64(), Some(2.0));
    assert_eq!(stored["global"]["old"], json!(1));
}

#[test]
fn media_events_reach_listeners_and_layers_cross_reference() {
    let now_playing = r#"
'use strict';
let line = '';
export function update() { return line; }
export function mediaPropertiesChanged(e) { line = e.artist + ' - ' + e.title; }
export function mediaPlaybackChanged(e) { if (e.state === MediaPlaybackEvent.PLAYBACK_PAUSED) line += ' (paused)'; }
"#;
    let timeline = r#"
let s = 'idle';
export function mediaStatusChanged(e) { if (e.enabled) s = 'on'; }
export function mediaTimelineChanged(e) { s = Math.round(e.position) + '/' + Math.round(e.duration); }
export function mediaThumbnailChanged(e) { if (e.hasThumbnail) s += ' #' + Math.round(e.primaryColor.multiply(255).x); }
export function update() { return s; }
"#;
    let reader = "export function update() { const o = thisScene.getLayer('Now Playing'); return o ? o.alpha : -1; }";
    let mut h = host();
    h.register_layer(&LayerState { alpha: 0.42, ..layer("Now Playing") });
    let np = h.add_script("Now Playing", "text", now_playing, Value::Text("x".into()), None).unwrap();
    let tl = h.add_script("Timeline", "text", timeline, Value::Text(String::new()), None).unwrap();
    let rd = h.add_script("Reader", "alpha", reader, Value::Number(1.0), None).unwrap();
    assert!(h.needs().media);

    h.dispatch_media(&MediaEvent::Status { enabled: true });
    h.update(&frame(0.016, 0.016));
    assert_eq!(text(&h, tl), "on");

    h.dispatch_media(&MediaEvent::Properties(MediaProperties { artist: "Band".into(), title: "Song".into(), ..Default::default() }));
    h.dispatch_media(&MediaEvent::Playback(PlaybackState::Paused));
    h.dispatch_media(&MediaEvent::Timeline { position: 42.2, duration: 210.0 });
    h.dispatch_media(&MediaEvent::Thumbnail { has_thumbnail: true, primary: [1.0, 0.0, 0.0], secondary: [0.0; 3], tertiary: [0.0; 3], text: [1.0; 3], high_contrast: [1.0; 3] });
    h.update(&frame(0.016, 0.032));
    assert_eq!(text(&h, np), "Band - Song (paused)");
    assert_eq!(text(&h, tl), "42/210 #255");
    assert!((num(&h, rd) - 0.42).abs() < 1e-9);
}

#[test]
fn texture_animation_set_frame_is_reported() {
    let mut h = host();
    h.register_layer(&LayerState { texture_frame_count: 4, texture_duration: 1.0, ..layer("digit") });
    h.add_script("digit", "visible", "export function update(v) { thisLayer.getTextureAnimation().setFrame(2); return v; }", Value::Bool(true), None)
        .unwrap();
    assert!(!h.needs().cursor);
    h.update(&frame(0.016, 0.016));
    assert_eq!(h.drain_layer_changes()["digit"].texture_frame, 2);
}

#[test]
fn texture_animation_stop_then_play_from_timer() {
    let src = r#"
let armed = false;
export function update(v) {
    const anim = thisLayer.getTextureAnimation();
    if (!armed) {
        armed = true;
        anim.stop();
        if (anim.frameCount !== 8 || anim.duration !== 4) return false;
        engine.setTimeout(() => anim.play(), 500);
    }
    return v;
}
"#;
    let mut h = host();
    h.register_layer(&LayerState { texture_frame_count: 8, texture_duration: 4.0, ..layer("spark") });
    let id = h.add_script("spark", "visible", src, Value::Bool(true), None).unwrap();

    h.update(&frame(0.1, 0.1));
    assert_eq!(h.value(id), Some(&Value::Bool(true)));
    assert_eq!(h.drain_layer_changes()["spark"].texture_frame, 0);

    h.update(&frame(0.2, 0.3));
    assert!(h.drain_layer_changes().is_empty(), "still stopped before the timer");

    h.update(&frame(0.3, 0.6)); // timer fires -> play
    h.drain_layer_changes();
    h.update(&frame(1.5, 2.1)); // 1.5 s at 2 frames/s -> frame 3
    assert_eq!(h.drain_layer_changes()["spark"].texture_frame, 3);
}

#[test]
fn extended_api_surface_works() {
    let src = r#"
'use strict';
import * as WEMath from 'WEMath';
import { Vec3 as V3, angleVector3, angleVector2 } from 'WEVector';
import { rgb2hsv, hsv2rgb } from 'WEColor';
export function init(value) {
    shared.hello = 'world';
    const checks = {
        tod: engine.timeOfDay >= 0 && engine.timeOfDay < 1,
        effect: thisLayer.getEffect('blur').visible === true,
        anim: thisLayer.getAnimationLayer(0).isPlaying(),
        initial: thisScene.getInitialLayer('Sky').origin.x === 5,
        count: thisScene.getLayerCount() === 1 && thisScene.enumerateLayers()[0].name === 'Sky',
        device: engine.isDesktopDevice() && engine.isLandscape() && !engine.isPortrait(),
        res: engine.screenResolution.x === 1920 && engine.canvasSize.y === 1080,
        fract: WEMath.fract(1.75) === 0.75,
        deg: Math.abs(180 * WEMath.deg2rad - Math.PI) < 1e-12 && Math.abs(WEMath.rad2deg(Math.PI) - 180) < 1e-9,
        smooth: WEMath.smoothStep(0, 1, 0.5) === 0.5,
        clampVec: WEMath.clamp(new Vec2(-1, 3), 0, 1).equals(new Vec2(0, 1)),
        angle3: angleVector3(new V3(0, 90, 0)).z > 0.99,
        angle2: Math.abs(angleVector2(90).y - 1) < 1e-9,
        vec: new Vec3(1, 2, 3).add(1).multiply(new Vec3(2)).dot(new Vec3(1, 0, 0)) === 4
            && new Vec3(1, 0, 0).cross(new Vec3(0, 1, 0)).z === 1
            && Math.abs(new Vec2('3 4').normalize().length() - 1) < 1e-12
            && new Vec4(1).w === 1,
        color: hsv2rgb(rgb2hsv(new Vec3(0.2, 0.4, 0.6))).distance(new Vec3(0.2, 0.4, 0.6)) < 1e-9
            && WEColor.expandColor(WEColor.normalizeColor(new Vec3(255, 0, 0))).x === 255,
        input: input.cursorWorldPosition.x === 0,
        value: value.x === 5 && value.length() > 0,
    };
    const failed = Object.keys(checks).filter((k) => !checks[k]);
    if (failed.length) { console.error('failed', failed); return -1; }
    console.log('all good');
    return new Vec3(42, 0, 0);
}
"#;
    let reader = "export function update() { return shared.hello; }";
    let (mut h, log) = host_with_log();
    h.register_layer(&LayerState { origin: [5.0, 0.0, 0.0], ..layer("Sky") });
    let id = h.add_script("Sky", "origin", src, Value::Vec3([5.0, 0.0, 0.0]), None).unwrap();
    assert_eq!(h.value(id), Some(&Value::Vec3([42.0, 0.0, 0.0])), "log: {:?}", log.borrow());
    assert!(log.borrow().iter().any(|(l, m)| *l == LogLevel::Info && m == "all good"));
    let r = h.add_script("Sky", "text", reader, Value::Text(String::new()), None).unwrap();
    h.update(&frame(0.016, 0.016));
    assert_eq!(text(&h, r), "world");
}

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
    let mut h = host();
    h.register_layer(&LayerState { origin: [100.0, 50.0, 0.0], scale: [2.0, 2.0, 1.0], ..layer("Root") });
    h.register_layer(&layer("Old"));
    h.register_layer(&layer("Music"));
    h.register_layer(&LayerState { origin: [10.0, 0.0, 0.0], parent: Some("Root".into()), ..layer("Label") });
    h.set_camera(&CameraTransforms { eye: [0.0, 0.0, 5.0], center: [0.0; 3], up: [0.0, 1.0, 0.0] });
    let id = h.add_script("Label", "text", src, Value::Text(String::new()), None).unwrap();
    assert_eq!(text(&h, id), "Root 120,50 null", "parent scale/offset should apply");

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
    let mut h = host();
    let id = h.add_script("Clip", "alpha", src, Value::Number(0.0), None).unwrap();
    h.notify_video_ended("Clip");
    h.update(&frame(0.016, 0.016));
    h.notify_video_ended("Clip");
    h.update(&frame(0.016, 0.032));
    assert_eq!(num(&h, id), 2.0);
}

#[test]
fn intervals_repeat_and_removed_scripts_stop() {
    let src = r#"
let n = 0, stop;
export function init() { stop = engine.setInterval(() => n++, 100); }
export function update() { if (n >= 5) stop(); return n; }
export function destroy() { console.log('bye'); }
"#;
    let (mut h, log) = host_with_log();
    let id = h.add_script("Tick", "alpha", src, Value::Number(0.0), None).unwrap();
    for i in 1..=20 {
        h.update(&frame(0.05, i as f64 * 0.05));
    }
    assert_eq!(num(&h, id), 5.0, "interval should fire every 100 ms and stop at 5");
    h.remove_script(id);
    assert!(h.value(id).is_none());
    assert!(log.borrow().iter().any(|(_, m)| m == "bye"));
    h.update(&frame(0.05, 2.0));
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
    let mut h = host();
    h.register_layer(&layer("Clip"));
    let id = h.add_script("Clip", "text", src, Value::Text(String::new()), None).unwrap();
    let ch = h.drain_layer_changes();
    assert_eq!((ch["Clip"].video_rate, ch["Clip"].video_loop), (1.5, false));
    h.set_video_progress("Clip", 2.25, 9.5, true);
    h.update(&frame(0.1, 0.5));
    assert_eq!(text(&h, id), "2.25/9.5 x1.5 loop=false");
    assert!(h.drain_layer_changes().is_empty(), "progress reports do not mark the layer changed");
    h.update(&frame(0.1, 1.5));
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
    let mut h = host();
    h.register_layer(&layer("Clip"));
    h.add_script("Clip", "angles", src, Value::Null, None).unwrap();
    h.drain_layer_changes();
    // the host says the clip ended and stopped
    h.set_video_progress("Clip", 4.0, 4.0, false);
    h.update(&frame(0.1, 0.1));
    let ch = h.drain_layer_changes();
    assert!(ch["Clip"].playing, "the script restarted it");
}
