//! Parses every scene wallpaper installed on this machine, plus the stock assets.
//! Skips (passes) when Wallpaper Engine content is not installed. Nothing is copied.

use std::path::{Path, PathBuf};
use wf_scene::{Effect, Material, ModelDesc, NodeKind, ParticleSystem, Prop, Scene, UserValues};

/// Minimal reader for `.pkg` archives: version string, entry table, then data.
fn read_pkg(bytes: &[u8]) -> Option<Vec<(String, &[u8])>> {
    let mut pos = 0usize;
    let u32_at = |pos: &mut usize| -> Option<usize> {
        let b = bytes.get(*pos..*pos + 4)?;
        *pos += 4;
        Some(u32::from_le_bytes(b.try_into().ok()?) as usize)
    };
    let vlen = u32_at(&mut pos)?;
    pos += vlen;
    let count = u32_at(&mut pos)?;
    let mut table = Vec::new();
    for _ in 0..count.min(100_000) {
        let n = u32_at(&mut pos)?;
        let name = String::from_utf8_lossy(bytes.get(pos..pos + n)?).into_owned();
        pos += n;
        let off = u32_at(&mut pos)?;
        let len = u32_at(&mut pos)?;
        table.push((name, off, len));
    }
    let data = pos;
    table
        .into_iter()
        .map(|(name, off, len)| Some((name, bytes.get(data + off..data + off + len)?)))
        .collect()
}

fn workshop_dirs() -> Vec<PathBuf> {
    let mut dirs = wf_library::installed_workshop_dirs();
    let fallback = PathBuf::from(r"B:\Games\Steam\steamapps\workshop\content\431960");
    if dirs.is_empty() && fallback.is_dir() {
        dirs.push(fallback);
    }
    dirs
}

#[derive(Default, Debug)]
struct Tally {
    ok: usize,
    failed: Vec<String>,
}

impl Tally {
    fn add<T, E: std::fmt::Display>(&mut self, what: &str, r: Result<T, E>) -> Option<T> {
        match r {
            Ok(v) => {
                self.ok += 1;
                Some(v)
            }
            Err(e) => {
                self.failed.push(format!("{what}: {e}"));
                None
            }
        }
    }
}

/// Parses a supporting JSON file by where it lives in the package.
fn parse_asset(name: &str, text: &str, t: &mut Tally) {
    let n = name.replace('\\', "/");
    if !n.ends_with(".json") || n.contains("/preview/") {
        return;
    }
    if n.starts_with("materials/") || n.contains("/materials/") {
        t.add(&n, Material::parse(text));
    } else if n.starts_with("effects/") && n.ends_with("effect.json") {
        t.add(&n, Effect::parse(text));
    } else if n.starts_with("particles/") {
        t.add(&n, ParticleSystem::parse(text));
    } else if n.starts_with("models/") {
        t.add(&n, ModelDesc::parse(text));
    }
}

/// Reads every property of the scene against the user settings, sampling timelines.
fn exercise(scene: &Scene, user: &UserValues) -> usize {
    let mut seen = 0;
    let mut touch = |p: &Prop| {
        seen += 1;
        let _ = (p.f32(user), p.flag(user), p.text(user), p.color(user));
        if let Some(a) = &p.animation {
            for t in [0.0, 0.7, 3.3, 100.0] {
                assert!(a.sample(t, [0.0; 4]).iter().all(|x| x.is_finite()));
            }
        }
    };
    let g = &scene.general;
    for p in [&g.clear_color, &g.bloom, &g.bloom_strength, &g.zoom, &g.fov, &g.shake] {
        touch(p);
    }
    for n in &scene.nodes {
        for p in [&n.origin, &n.scale, &n.angles, &n.visible] {
            touch(p);
        }
        match &n.kind {
            NodeKind::Image(l) => {
                touch(&l.alpha);
                touch(&l.color);
            }
            NodeKind::Text(tx) => touch(&tx.text),
            NodeKind::Particles(p) => assert!(p.tuning(user).rate.is_finite()),
            _ => {}
        }
        for e in &n.effects {
            touch(&e.visible);
            e.passes.iter().flat_map(|p| p.constants.values()).for_each(&mut touch);
        }
    }
    seen
}

#[test]
fn parses_all_installed_scene_wallpapers() {
    let dirs = workshop_dirs();
    if dirs.is_empty() {
        eprintln!("no Wallpaper Engine workshop folder found; skipping");
        return;
    }
    let (mut scenes, mut assets) = (Tally::default(), Tally::default());
    let (mut nodes, mut warnings, mut props, mut unknown) = (0, 0, 0, 0);
    let mut unknown_keys = std::collections::BTreeMap::<String, usize>::new();
    for dir in &dirs {
        let mut items: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        items.sort();
        for item in items {
            let manifest = wf_library::Manifest::load(&item).ok();
            let user = manifest.as_ref().map(UserValues::from_manifest).unwrap_or_default();
            let mut files: Vec<(String, String)> = Vec::new();
            if let Ok(bytes) = std::fs::read(item.join("scene.pkg")) {
                match read_pkg(&bytes) {
                    Some(entries) => files.extend(entries.into_iter().filter(|(n, _)| n.ends_with(".json")).map(
                        |(n, b)| (n, String::from_utf8_lossy(b).into_owned()),
                    )),
                    None => scenes.failed.push(format!("{}: unreadable pkg", item.display())),
                }
            } else if let Ok(text) = std::fs::read_to_string(item.join("scene.json")) {
                files.push(("scene.json".into(), text));
            } else {
                continue;
            }
            for (name, text) in &files {
                if name == "scene.json" {
                    let what = item.file_name().unwrap().to_string_lossy().into_owned();
                    if let Some(s) = scenes.add(&what, Scene::parse(text)) {
                        nodes += s.nodes.len();
                        warnings += s.warnings.len();
                        for k in s.unknown_fields() {
                            unknown += 1;
                            let field = k.rsplit('.').next().unwrap_or(&k).to_owned();
                            *unknown_keys.entry(field).or_default() += 1;
                        }
                        props += exercise(&s, &user);
                    }
                } else {
                    parse_asset(name, text, &mut assets);
                }
            }
        }
    }
    // Stock assets that scenes reference by path.
    let stock: Vec<PathBuf> = dirs
        .iter()
        .filter_map(|d| Some(d.parent()?.parent()?.parent()?.join("common/wallpaper_engine/assets")))
        .filter(|p| p.is_dir())
        .collect();
    let mut stock_tally = Tally::default();
    for root in &stock {
        walk(root, &mut |p| {
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if let Ok(text) = std::fs::read_to_string(p) {
                parse_asset(&rel, &text, &mut stock_tally);
            }
        });
    }
    println!(
        "scenes: {} parsed, {} failed; {nodes} nodes, {warnings} warnings, {unknown} unknown fields, {props} props resolved",
        scenes.ok,
        scenes.failed.len()
    );
    let mut top: Vec<_> = unknown_keys.into_iter().collect();
    top.sort_by_key(|e| std::cmp::Reverse(e.1));
    println!("most common unmodeled fields: {:?}", &top[..top.len().min(10)]);
    println!("package assets: {} parsed, {} failed", assets.ok, assets.failed.len());
    println!("stock assets: {} parsed, {} failed", stock_tally.ok, stock_tally.failed.len());
    for f in scenes.failed.iter().chain(&assets.failed).chain(&stock_tally.failed).take(20) {
        println!("  FAILED {f}");
    }
    let rate = |t: &Tally| t.ok as f64 / (t.ok + t.failed.len()).max(1) as f64;
    assert!(rate(&scenes) >= 0.95, "scene success rate {:.3}", rate(&scenes));
    assert!(rate(&assets) >= 0.95 && rate(&stock_tally) >= 0.95);
}

fn walk(dir: &Path, f: &mut dyn FnMut(&Path)) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, f);
        } else {
            f(&p);
        }
    }
}
