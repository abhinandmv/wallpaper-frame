//! Evaluates every clip of every puppet model in the local Wallpaper Engine workshop folder
//! (read-only; skipped when the folder is missing).

use wf_puppet::{Layer, Pose, Rig, Vec3, apply_morphs, bind_positions, skin_positions};
#[path = "../../../tests-common/steam.rs"]
mod steam;
use steam::WORKSHOP;

/// Wallpaper units are pixels; nothing sane gets near this.
const BOUND: f32 = 1.0e6;

#[test]
fn every_local_model_clip_evaluates_finite_for_five_seconds() {
    let Ok(dirs) = std::fs::read_dir(WORKSHOP.as_str()) else {
        eprintln!("corpus: {} not found, skipping", WORKSHOP.as_str());
        return;
    };
    let (mut models, mut skinned, mut clips, mut frames, mut verts) = (0, 0, 0, 0usize, 0usize);
    let mut failures = Vec::new();
    for dir in dirs.flatten() {
        let pkg = dir.path().join("scene.pkg");
        let Ok(archive) = wf_pkg::Archive::open(&pkg) else { continue };
        for entry in archive.entries().iter().filter(|e| e.name.ends_with(".mdl")) {
            let model = match wf_pkg::Model::parse(archive.bytes_of(entry)) {
                Ok(m) => m,
                Err(e) => {
                    failures.push(format!("{}: parse {e}", entry.name));
                    continue;
                }
            };
            models += 1;
            let rig = Rig::new(&model);
            let mut pose = Pose::new(&rig);
            if rig.bone_count() > 0 {
                skinned += 1;
            }
            let ids: Vec<u32> = rig.clips().map(|(id, ..)| id).collect();
            // Each clip alone, then all of them blended together at half weight.
            let mut runs: Vec<Vec<Layer>> = ids.iter().map(|&id| vec![Layer::new(id)]).collect();
            if ids.len() > 1 {
                runs.push(ids.iter().map(|&id| Layer { weight: 0.5, ..Layer::new(id) }).collect());
            }
            clips += ids.len();
            for layers in &runs {
                for f in 0..300 {
                    rig.evaluate(layers, f as f32 / 60.0, &mut pose);
                    frames += 1;
                    let bad = pose.palette().iter().chain(pose.world()).any(|m| m.0.iter().any(|v| !v.is_finite() || v.abs() > BOUND))
                        || pose.bone_alpha().iter().chain(pose.extra_weights()).chain(pose.morph_weights()).any(|v| !v.is_finite());
                    if bad {
                        failures.push(format!("{} layers {:?} frame {f}", entry.name, layers.iter().map(|l| l.animation).collect::<Vec<_>>()));
                        break;
                    }
                }
            }
            // Deform every mesh with the last pose.
            for mesh in &model.meshes {
                let mut p = vec![Vec3::ZERO; mesh.vertices.len()];
                bind_positions(&mesh.vertices, &mut p);
                apply_morphs(&mesh.morph_targets, pose.morph_weights(), &mut p);
                if mesh.is_skinned() {
                    skin_positions(&mesh.vertices, pose.palette(), &mut p);
                }
                verts += p.len();
                if p.iter().any(|v| !(v.x.is_finite() && v.y.is_finite() && v.z.is_finite())) {
                    failures.push(format!("{}: non-finite skinned vertex", entry.name));
                }
            }
        }
    }
    eprintln!("corpus: {models} models ({skinned} with bones), {clips} clips, {frames} frames evaluated, {verts} vertices skinned");
    assert!(failures.is_empty(), "{failures:#?}");
}
