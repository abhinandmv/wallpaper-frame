//! Loads every locally installed workshop scene and renders three frames offscreen.
//! Prints counts and the first error per failure; set `WF_RENDER_DUMP=1` to write PNGs to
//! `%TEMP%\wf-render-corpus`. Skips quietly when no workshop folder exists.

use std::path::PathBuf;
use std::time::Instant;
use wf_render::{FrameInputs, LoadOptions, SceneRenderer};

fn scene_folders() -> Vec<PathBuf> {
    let mut roots = wf_library::installed_workshop_dirs();
    let fixed = PathBuf::from(r"B:\Games\Steam\steamapps\workshop\content\431960");
    if fixed.is_dir() && !roots.contains(&fixed) {
        roots.push(fixed);
    }
    let mut out = Vec::new();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if wf_library::Manifest::load(&p).is_ok_and(|m| m.kind == wf_library::Kind::Scene) {
                out.push(p);
            }
        }
    }
    out.sort();
    // several library entries can point at the same folder
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.file_name().map(|n| n.to_os_string())));
    out
}

#[test]
fn corpus_scenes_load_and_render() {
    let folders = scene_folders();
    if folders.is_empty() {
        eprintln!("no workshop scenes installed; skipping");
        return;
    }
    let dump = std::env::var_os("WF_RENDER_DUMP").map(|_| std::env::temp_dir().join("wf-render-corpus"));
    if let Some(d) = &dump {
        std::fs::create_dir_all(d).unwrap();
    }
    let (device, _) = wf_render::create_device().unwrap();
    let (mut loaded, mut rendered, mut failed) = (0, 0, 0);
    let (mut fallbacks, mut skipped_items, mut frame_ms) = (0, 0, Vec::new());
    let mut causes: std::collections::BTreeMap<String, usize> = Default::default();
    let mut warn_kinds: std::collections::BTreeMap<String, usize> = Default::default();
    let mut warnings = 0;
    // WF_CORPUS_PAUSE_MS spaces scenes out to keep the GPU load light (e.g. while gaming)
    let pause = std::env::var("WF_CORPUS_PAUSE_MS").ok().and_then(|v| v.parse().ok()).map(std::time::Duration::from_millis);
    for f in &folders {
        if let Some(p) = pause {
            std::thread::sleep(p);
        }
        let id = f.file_name().unwrap().to_string_lossy().into_owned();
        let opts = LoadOptions { width: 1280, height: 720, ..Default::default() };
        let t0 = Instant::now();
        let mut r = match SceneRenderer::load(&device, f, opts) {
            Ok(r) => r,
            Err(e) => {
                failed += 1;
                eprintln!("[load fail] {id}: {e}");
                *causes.entry(e.to_string().chars().take(60).collect()).or_default() += 1;
                continue;
            }
        };
        let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
        loaded += 1;
        let rep = r.report().clone();
        fallbacks += rep.fallback_materials;
        warnings += rep.warnings.len();
        for w in &rep.warnings {
            *warn_kinds.entry(w.split(": ").last().unwrap_or("").chars().take(50).collect()).or_default() += 1;
        }
        skipped_items += rep.skipped.len();
        for s in &rep.skipped {
            let why = s.split(": ").skip(1).collect::<Vec<_>>().join(": ");
            *causes.entry(why.chars().take(70).collect()).or_default() += 1;
        }
        let mut ok = true;
        for i in 0..3 {
            r.update(1.0 / 30.0, &FrameInputs { cursor: Some([0.5, 0.5]), ..Default::default() });
            let t = Instant::now();
            match r.capture() {
                Ok(img) => {
                    if i > 0 {
                        frame_ms.push(t.elapsed().as_secs_f64() * 1000.0);
                    }
                    if let Some(d) = &dump {
                        img.save_png(d.join(format!("{id}-{i}.png"))).unwrap();
                    }
                }
                Err(e) => {
                    eprintln!("[render fail] {id}: {e}");
                    *causes.entry(format!("render: {}", e.to_string().chars().take(60).collect::<String>())).or_default() += 1;
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            rendered += 1;
        } else {
            failed += 1;
        }
        eprintln!(
            "{id}: load {load_ms:.0} ms, {} images, {} text, {} fx ({} passes), {} programs, {} scripts, {} fallbacks, {} skipped{}",
            rep.image_layers,
            rep.text_layers,
            rep.effects_loaded,
            rep.effect_passes,
            rep.programs_compiled,
            rep.scripts_loaded,
            rep.fallback_materials,
            rep.skipped.len(),
            rep.skipped.first().map(|s| format!(" — first: {}", s.chars().take(160).collect::<String>())).unwrap_or_default()
        );
    }
    frame_ms.sort_by(f64::total_cmp);
    let median = frame_ms.get(frame_ms.len() / 2).copied().unwrap_or(0.0);
    eprintln!("\n=== corpus: {} scenes, {loaded} loaded, {rendered} rendered, {failed} failed; {fallbacks} fallback materials, {skipped_items} skipped items; median frame {median:.1} ms", folders.len());
    let mut causes: Vec<_> = causes.into_iter().collect();
    causes.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (c, n) in causes.iter().take(15) {
        eprintln!("  {n:>4} × {c}");
    }
    eprintln!("{warnings} warnings, most common:");
    let mut wk: Vec<_> = warn_kinds.into_iter().collect();
    wk.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (c, n) in wk.iter().take(15) {
        eprintln!("  {n:>4} × {c}");
    }
    assert!(rendered * 2 >= folders.len(), "fewer than half the scenes rendered");
}
