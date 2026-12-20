//! Simulates every particle preset found in the locally installed wallpapers
//! (read-only) for 5 seconds at 60 fps. Skips quietly when the data is absent.

use std::collections::BTreeMap;
use std::path::Path;
use wf_particles::{Simulation, neutral_tuning};
use wf_pkg::Archive;
use wf_scene::ParticleSystem;

const WORKSHOP: &str = r"B:\Games\Steam\steamapps\workshop\content\431960";
const STOCK: &str = r"B:\Games\Steam\steamapps\common\wallpaper_engine\assets";

fn all_finite(s: &Simulation) -> bool {
    s.instances().iter().all(|i| {
        i.position
            .iter()
            .chain(&i.color)
            .chain(&i.rotation)
            .chain(&i.velocity)
            .all(|v| v.is_finite())
            && i.size.is_finite()
            && i.frame.is_finite()
            && i.age.is_finite()
    }) && s.trail_points().iter().flatten().all(|v| v.is_finite())
        && s.children().iter().all(|c| all_finite(&c.sim))
}

fn live_total(s: &Simulation) -> usize {
    s.live()
        + s.children()
            .iter()
            .map(|c| live_total(&c.sim))
            .sum::<usize>()
}

fn parse(bytes: &[u8]) -> Option<ParticleSystem> {
    ParticleSystem::parse(&String::from_utf8_lossy(bytes)).ok()
}

#[test]
fn every_local_particle_preset_simulates_cleanly() {
    if !Path::new(WORKSHOP).is_dir() {
        println!("no local wallpapers, skipped");
        return;
    }
    let mut archives: Vec<Archive> = Vec::new();
    let mut sources: Vec<(String, Option<usize>, Vec<u8>)> = Vec::new();
    for dir in std::fs::read_dir(WORKSHOP).unwrap().flatten() {
        let Ok(archive) = Archive::open(dir.path().join("scene.pkg")) else {
            continue;
        };
        let names: Vec<String> = archive
            .names()
            .filter(|n| n.starts_with("particles/") && n.ends_with(".json"))
            .map(String::from)
            .collect();
        for n in names {
            let bytes = archive.get(&n).unwrap().to_vec();
            sources.push((
                format!("{}:{n}", dir.file_name().to_string_lossy()),
                Some(archives.len()),
                bytes,
            ));
        }
        archives.push(archive);
    }
    if let Ok(stock) = std::fs::read_dir(Path::new(STOCK).join("particles")) {
        for f in stock.flatten() {
            if let Ok(bytes) = std::fs::read(f.path()) {
                sources.push((
                    format!("stock:{}", f.file_name().to_string_lossy()),
                    None,
                    bytes,
                ));
            }
        }
    }

    let (mut loaded, mut simulated, mut bad_json, mut peak) = (0, 0, 0, 0usize);
    let mut unknown: BTreeMap<String, usize> = BTreeMap::new();
    let mut missing_children: BTreeMap<String, usize> = BTreeMap::new();
    for (name, archive, bytes) in &sources {
        let Some(system) = parse(bytes) else {
            bad_json += 1;
            continue;
        };
        if system.emitters.is_empty() && system.initializers.is_empty() {
            continue; // not a particle preset
        }
        loaded += 1;
        let mut load = |path: &str| {
            archive
                .and_then(|a| archives[a].get(path))
                .map(<[u8]>::to_vec)
                .or_else(|| std::fs::read(Path::new(STOCK).join(path)).ok())
                .and_then(|b| parse(&b))
        };
        let mut sim = Simulation::new(&system, &neutral_tuning(), 1, 1.0, &mut load);
        for u in sim.unknown_modules() {
            let bucket = if u.starts_with("child-") {
                &mut missing_children
            } else {
                &mut unknown
            };
            *bucket.entry(u.clone()).or_default() += 1;
        }
        let reserved = sim.buffer_capacity();
        for frame in 0..300 {
            let a = frame as f32 * 0.02;
            sim.set_cursor(Some([300.0 * a.cos(), 200.0 * a.sin(), 0.0]));
            sim.step(1.0 / 60.0);
            peak = peak.max(live_total(&sim));
        }
        assert!(all_finite(&sim), "non-finite output in {name}");
        assert_eq!(
            sim.buffer_capacity(),
            reserved,
            "{name} allocated while running"
        );
        simulated += 1;
    }
    println!(
        "particle presets: {} files, {loaded} loaded, {simulated} simulated, {bad_json} unparsable",
        sources.len()
    );
    println!("peak live particles in one system (with children): {peak}");
    println!("unknown modules: {unknown:?}");
    println!("unresolved children: {missing_children:?}");
    assert!(loaded > 0 && simulated == loaded);
}
