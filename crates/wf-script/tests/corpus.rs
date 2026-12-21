//! Runs every SceneScript found in locally installed scene wallpapers (read-only, nothing copied).
//! Skips silently when the Workshop folder is missing.

use std::path::Path;

use serde_json::Value as Json;
use wf_script::*;
#[path = "../../../tests-common/steam.rs"]
mod steam;
use steam::WORKSHOP;


fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Pulls one named file out of a scene.pkg archive.
fn pkg_file(pkg: &[u8], wanted: &str) -> Option<Vec<u8>> {
    let mut at = 4 + u32_at(pkg, 0)? as usize; // skip version string
    let count = u32_at(pkg, at)?;
    at += 4;
    let mut entries = Vec::new();
    for _ in 0..count {
        let len = u32_at(pkg, at)? as usize;
        let name = std::str::from_utf8(pkg.get(at + 4..at + 4 + len)?).ok()?.to_string();
        at += 4 + len;
        entries.push((name, u32_at(pkg, at)? as usize, u32_at(pkg, at + 4)? as usize));
        at += 8;
    }
    let (_, off, len) = entries.into_iter().find(|(n, _, _)| n == wanted)?;
    pkg.get(at + off..at + off + len).map(<[u8]>::to_vec)
}

struct Found {
    layer: String,
    property: String,
    source: String,
    value: Value,
    props: Option<Json>,
}

fn initial_value(v: Option<&Json>) -> Value {
    match v {
        Some(Json::Bool(b)) => Value::Bool(*b),
        Some(Json::Number(n)) => Value::Number(n.as_f64().unwrap_or(0.0)),
        Some(Json::String(s)) => {
            let nums: Vec<f64> = s.split_whitespace().filter_map(|p| p.parse().ok()).collect();
            match nums[..] {
                [x, y] if s.split_whitespace().count() == 2 => Value::Vec2([x, y]),
                [x, y, z] if s.split_whitespace().count() == 3 => Value::Vec3([x, y, z]),
                [x, y, z, w] if s.split_whitespace().count() == 4 => Value::Vec4([x, y, z, w]),
                _ => Value::Text(s.clone()),
            }
        }
        _ => Value::Null,
    }
}

fn collect(node: &Json, layer: &str, out: &mut Vec<Found>) {
    match node {
        Json::Object(o) => {
            let layer = o.get("name").and_then(Json::as_str).unwrap_or(layer);
            for (key, v) in o {
                if let Some(src) = v.get("script").and_then(Json::as_str) {
                    out.push(Found {
                        layer: layer.to_string(),
                        property: key.clone(),
                        source: src.to_string(),
                        value: initial_value(v.get("value")),
                        props: v.get("scriptproperties").cloned(),
                    });
                }
                collect(v, layer, out);
            }
        }
        Json::Array(a) => a.iter().for_each(|v| collect(v, layer, out)),
        _ => {}
    }
}

/// First error line plus the script line the innermost stack frame points at.
fn culprit(err: &str, src: &str) -> String {
    let first = err.lines().next().unwrap_or("");
    let line = err
        .lines()
        .nth(1)
        .and_then(|f| f.rsplit_once(')')?.0.rsplit(':').nth(1)?.parse::<usize>().ok())
        .and_then(|n| src.lines().nth(n.checked_sub(1)?))
        .map(str::trim)
        .unwrap_or("");
    format!("{first} -> {line}")
}

#[test]
fn local_workshop_scripts_compile_and_run() {
    let Ok(dirs) = std::fs::read_dir(WORKSHOP.as_str()) else {
        eprintln!("corpus: {} not found, skipping", WORKSHOP.as_str());
        return;
    };
    let (mut wallpapers, mut total, mut loaded, mut ran_clean) = (0, 0, 0, 0);
    let mut failures = Vec::new();
    for dir in dirs.flatten() {
        let path = dir.path();
        let scene = std::fs::read(path.join("scene.pkg"))
            .ok()
            .and_then(|pkg| pkg_file(&pkg, "scene.json"))
            .or_else(|| std::fs::read(path.join("scene.json")).ok());
        let Some(json) = scene.and_then(|b| serde_json::from_slice::<Json>(&b).ok()) else { continue };
        let mut found = Vec::new();
        collect(&json, "", &mut found);
        if found.is_empty() {
            continue;
        }
        wallpapers += 1;
        let mut host = ScriptHost::new(HostOptions { log: std::rc::Rc::new(|_, _| {}), ..Default::default() }).unwrap();
        let objects = json.get("objects").and_then(Json::as_array).cloned().unwrap_or_default();
        let name_of_id = |id: &Json| {
            objects.iter().find(|o| o.get("id") == Some(id)).and_then(|o| o.get("name")?.as_str()).map(String::from)
        };
        for obj in &objects {
            if let Some(name) = obj.get("name").and_then(Json::as_str) {
                let parent = obj.get("parent").and_then(name_of_id);
                host.register_layer(&LayerState { name: name.into(), parent, ..Default::default() });
            }
        }
        let id_of = |p: &Path| p.file_name().unwrap().to_string_lossy().into_owned();
        let mut ids = Vec::new();
        for f in &found {
            total += 1;
            match host.add_script(&f.layer, &f.property, &f.source, f.value.clone(), f.props.as_ref()) {
                Ok(id) => {
                    loaded += 1;
                    ids.push((id, &f.source));
                }
                Err(e) => failures.push(format!("{} load {}", id_of(&path), culprit(&e, &f.source))),
            }
        }
        let spectrum = [0.3f32; 64];
        for i in 1..=5 {
            host.update(&FrameInput { frametime: 1.0 / 30.0, runtime: i as f64 / 30.0, audio_left: &spectrum, audio_right: &spectrum, ..Default::default() });
        }
        host.dispatch_cursor(&CursorEvent { kind: CursorKind::Click, world: [10.0, 10.0, 0.0], screen: [10.0, 10.0], layer: None });
        host.dispatch_media(&MediaEvent::Timeline { position: 1.0, duration: 2.0 });
        host.update(&FrameInput { frametime: 1.0 / 30.0, runtime: 0.2, ..Default::default() });
        host.drain_layer_changes();
        for (id, src) in ids {
            match host.error(id) {
                None => ran_clean += 1,
                Some(e) => failures.push(format!("{} run {}", id_of(&path), culprit(e, src))),
            }
        }
    }
    eprintln!("corpus: {wallpapers} wallpapers with scripts, {total} scripts, {loaded} loaded, {ran_clean} ran clean");
    for f in &failures {
        eprintln!("  {f}");
    }
    if total > 0 {
        assert!(ran_clean * 10 >= total * 9, "fewer than 90% of real scripts ran cleanly");
    }
}
