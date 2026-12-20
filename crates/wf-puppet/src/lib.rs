//! Skeletal (puppet) animation for Wallpaper Engine models, on the CPU.
//!
//! * [`Rig::new`] reads a [`wf_pkg::Model`] once: parent order, rest pose, inverse bind
//!   matrices and clips with their Euler keys already turned into quaternions.
//! * [`Rig::evaluate`] samples every [`Layer`] at a time (loop / ping-pong / hold), blends the
//!   layers in order (override layers move towards their clip by `weight`, additive layers add
//!   the clip's offset from the rest pose), walks the parent chain and fills a [`Pose`]:
//!   local and world transforms, a skinning palette (`world × inverse bind`), bone alpha,
//!   extra-track and morph weights. It never allocates; one [`Pose`] per playing instance.
//! * [`Pose::write_palette`] copies the palette as column- or row-major floats for upload.
//! * [`bind_positions`], [`apply_morphs`] and [`skin_positions`] deform a mesh on the CPU,
//!   for tests and as a fallback when no GPU skinning is available.
//!
//! Matrices are column-major, `.mdl` style (translation in elements 12..15).

pub mod math;
mod rig;

pub use math::{Mat4, Quat, Transform, Vec3};
pub use rig::{Layer, Layout, Pose, Rig, Wrap};

use wf_pkg::mdl::Vertex;

/// Bind-space positions of `vertices` into `out`.
pub fn bind_positions(vertices: &[Vertex], out: &mut [Vec3]) {
    for (o, v) in out.iter_mut().zip(vertices) {
        *o = Vec3::new(v.position[0], v.position[1], v.position[2]);
    }
}

/// Adds `Σ weights[t] · targets[t][v]` to each position (blend shapes, in bind space).
pub fn apply_morphs(targets: &[Vec<[f32; 3]>], weights: &[f32], positions: &mut [Vec3]) {
    for (target, &w) in targets.iter().zip(weights) {
        if w == 0.0 {
            continue;
        }
        for (p, d) in positions.iter_mut().zip(target) {
            *p = *p + Vec3::from_array(*d) * w;
        }
    }
}

/// Skins bind-space `positions` in place with each vertex's four bone weights.
/// Weights are normalised; bones outside the palette are ignored, and a vertex with no usable
/// weight keeps its position.
pub fn skin_positions(vertices: &[Vertex], palette: &[Mat4], positions: &mut [Vec3]) {
    for (p, v) in positions.iter_mut().zip(vertices) {
        let mut acc = Vec3::ZERO;
        let mut total = 0.0;
        for (&b, &w) in v.bones.iter().zip(&v.weights) {
            if w > 0.0
                && let Some(m) = palette.get(b as usize)
            {
                acc = acc + m.transform_point(*p) * w;
                total += w;
            }
        }
        if total > 1e-6 {
            *p = acc * (1.0 / total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;
    use wf_pkg::mdl::{Bone, Clip, Key, MorphTrack, PlayMode, Skeleton};
    use wf_pkg::Model;

    fn translate(x: f32, y: f32) -> [f32; 16] {
        let mut m = Mat4::IDENTITY.0;
        m[12] = x;
        m[13] = y;
        m
    }

    fn key(x: f32, y: f32, rz: f32) -> Key {
        Key { position: [x, y, 0.0], rotation: [0.0, 0.0, rz], scale: [1.0; 3] }
    }

    fn bone(name: &str, parent: Option<usize>, local: [f32; 16]) -> Bone {
        Bone { name: name.into(), flags: 0, parent, local, constraints: String::new() }
    }

    fn clip(id: u32, mode: PlayMode, frames: u32, bone_keys: Vec<Vec<Key>>) -> Clip {
        Clip {
            id,
            name: format!("c{id}"),
            mode,
            fps: 10.0,
            frames,
            bone_keys,
            extra_tracks: vec![],
            bone_alpha: vec![],
            morph_tracks: vec![],
            extra_block: None,
        }
    }

    /// Shoulder at the origin, elbow 10 along x, wrist 10 further.
    fn arm(clips: Vec<Clip>) -> Model {
        Model {
            version: 23,
            flags: 0,
            meshes: vec![],
            skeleton: Some(Skeleton {
                version: 4,
                bones: vec![
                    bone("shoulder", None, translate(0.0, 0.0)),
                    bone("elbow", Some(0), translate(10.0, 0.0)),
                    bone("wrist", Some(1), translate(10.0, 0.0)),
                ],
                rest_pose: None,
            }),
            animation_version: Some(6),
            clips,
            other_sections: vec![],
        }
    }

    fn near(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    #[test]
    fn wrap_modes_loop_ping_pong_and_hold() {
        assert_eq!(Wrap::Loop.frame(12.5, 10), 2.5);
        assert_eq!(Wrap::Loop.frame(-1.0, 10), 9.0);
        assert_eq!(Wrap::PingPong.frame(7.0, 10), 7.0);
        assert_eq!(Wrap::PingPong.frame(13.0, 10), 7.0);
        assert_eq!(Wrap::PingPong.frame(21.0, 10), 1.0);
        assert_eq!(Wrap::Hold.frame(99.0, 10), 10.0);
        assert_eq!(Wrap::Hold.frame(-3.0, 10), 0.0);
        assert_eq!(Wrap::Loop.frame(f32::NAN, 10), 0.0);
        assert_eq!(Wrap::Loop.frame(5.0, 0), 0.0);
        assert_eq!(Wrap::from_mode(&PlayMode::Other("x".into())), Wrap::Loop);
    }

    #[test]
    fn clip_sampling_interpolates_and_honours_play_modes() {
        // Two intervals at 10 fps: x goes 0 → 10 → 30.
        let keys = vec![key(0.0, 0.0, 0.0), key(10.0, 0.0, 0.0), key(30.0, 0.0, 0.0)];
        let mut m = arm(vec![clip(1, PlayMode::Loop, 2, vec![keys.clone()])]);
        m.clips.push(clip(2, PlayMode::Mirror, 2, vec![keys.clone()]));
        m.clips.push(clip(3, PlayMode::Single, 2, vec![keys]));
        let rig = Rig::new(&m);
        let mut pose = Pose::new(&rig);
        let x = |rig: &Rig, pose: &mut Pose, id, t| {
            rig.evaluate(&[Layer::new(id)], t, pose);
            pose.locals()[0].translation.x
        };
        assert!((x(&rig, &mut pose, 1, 0.05) - 5.0).abs() < 1e-4);
        assert!((x(&rig, &mut pose, 1, 0.15) - 20.0).abs() < 1e-4);
        assert!((x(&rig, &mut pose, 1, 0.25) - 5.0).abs() < 1e-4, "loop wraps");
        assert!((x(&rig, &mut pose, 2, 0.25) - 20.0).abs() < 1e-4, "mirror comes back");
        assert!((x(&rig, &mut pose, 3, 5.0) - 30.0).abs() < 1e-4, "single holds the last frame");
        // Rate and a wrap override on the layer.
        let fast = Layer { rate: 2.0, ..Layer::new(1) };
        rig.evaluate(&[fast], 0.025, &mut pose);
        assert!((pose.locals()[0].translation.x - 5.0).abs() < 1e-4);
        let held = Layer { wrap: Some(Wrap::Hold), ..Layer::new(1) };
        rig.evaluate(&[held], 1.0, &mut pose);
        assert!((pose.locals()[0].translation.x - 30.0).abs() < 1e-4);
        // Missing clips and hidden layers leave the rest pose.
        rig.evaluate(&[Layer::new(99), Layer { visible: false, ..Layer::new(1) }], 0.1, &mut pose);
        assert_eq!(pose.locals()[0], rig.rest_pose()[0]);
    }

    #[test]
    fn rotation_keys_slerp_between_frames() {
        let keys = vec![key(0.0, 0.0, 0.0), key(0.0, 0.0, FRAC_PI_2)];
        let rig = Rig::new(&arm(vec![clip(1, PlayMode::Loop, 1, vec![keys])]));
        let mut pose = Pose::new(&rig);
        rig.evaluate(&[Layer::new(1)], 0.05, &mut pose);
        let expect = Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), FRAC_PI_2 / 2.0);
        assert!(pose.locals()[0].rotation.dot(expect).abs() > 0.99999);
    }

    #[test]
    fn three_bone_arm_world_transforms_and_palette() {
        // Rest pose stays the bind pose for elbow and wrist; the shoulder turns 90° about z.
        let still = |x| vec![key(x, 0.0, 0.0)];
        let shoulder = vec![key(0.0, 0.0, FRAC_PI_2)];
        let rig = Rig::new(&arm(vec![clip(1, PlayMode::Loop, 0, vec![shoulder, still(10.0), still(10.0)])]));
        assert_eq!((rig.bone_count(), rig.parent(2), rig.parent(0)), (3, Some(1), None));
        let mut pose = Pose::new(&rig);
        // At rest every skinning matrix is identity.
        assert!(pose.palette().iter().all(|m| m.0.iter().zip(Mat4::IDENTITY.0).all(|(a, b)| (a - b).abs() < 1e-5)));
        rig.evaluate(&[Layer::new(1)], 0.0, &mut pose);
        assert!(near(pose.world()[1].translation(), Vec3::new(0.0, 10.0, 0.0)));
        assert!(near(pose.world()[2].translation(), Vec3::new(0.0, 20.0, 0.0)));
        // A vertex at the wrist's bind position follows the wrist.
        assert!(near(pose.palette()[2].transform_point(Vec3::new(20.0, 0.0, 0.0)), Vec3::new(0.0, 20.0, 0.0)));
        // Upload layouts are transposes of each other.
        let (mut col, mut row) = ([0.0; 48], [0.0; 48]);
        pose.write_palette(Layout::ColumnMajor, &mut col);
        pose.write_palette(Layout::RowMajor, &mut row);
        assert_eq!(&col[32..48], &pose.palette()[2].0);
        assert_eq!(row[32 + 3], col[32 + 12], "row-major keeps translation at the end of each row");
    }

    #[test]
    fn two_layers_override_and_additive_blending() {
        let a = clip(1, PlayMode::Loop, 0, vec![vec![key(10.0, 0.0, 0.0)]]);
        let b = clip(2, PlayMode::Loop, 0, vec![vec![key(20.0, 4.0, FRAC_PI_2)]]);
        let rig = Rig::new(&arm(vec![a, b]));
        let mut pose = Pose::new(&rig);
        // Override: second layer at half weight moves halfway from the first layer's result.
        let half = Layer { weight: 0.5, ..Layer::new(2) };
        rig.evaluate(&[Layer::new(1), half], 0.0, &mut pose);
        let l = pose.locals()[0];
        assert!(near(l.translation, Vec3::new(15.0, 2.0, 0.0)));
        assert!(l.rotation.dot(Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), FRAC_PI_2 / 2.0)).abs() > 0.99999);
        // Additive: the second clip's offset from rest (20, 4, 90°) is added at half strength.
        let add = Layer { additive: true, ..half };
        rig.evaluate(&[Layer::new(1), add], 0.0, &mut pose);
        assert!(near(pose.locals()[0].translation, Vec3::new(20.0, 2.0, 0.0)));
        // Weights clamp to 0..=1.
        rig.evaluate(&[Layer { weight: 7.0, ..Layer::new(1) }], 0.0, &mut pose);
        assert!(near(pose.locals()[0].translation, Vec3::new(10.0, 0.0, 0.0)));
    }

    #[test]
    fn scene_puppet_layer_converts() {
        let s = wf_scene::PuppetLayer {
            id: Some(7),
            name: "Idle".into(),
            animation: 281,
            rate: 1.5,
            blend: 0.25,
            additive: true,
            visible: false,
        };
        let l = Layer::from(&s);
        assert_eq!((l.animation, l.rate, l.weight, l.additive, l.visible, l.wrap), (281, 1.5, 0.25, true, false, None));
        assert_eq!(Layer::from(&wf_scene::PuppetLayer { animation: -1, ..s }).animation, u32::MAX);
    }

    #[test]
    fn skinning_a_vertex_split_across_two_bones() {
        let rig = Rig::new(&arm(vec![clip(1, PlayMode::Loop, 0, vec![vec![key(0.0, 0.0, 0.0)], vec![key(10.0, 5.0, 0.0)]])]));
        let mut pose = Pose::new(&rig);
        rig.evaluate(&[Layer::new(1)], 0.0, &mut pose);
        let v = Vertex { position: [10.0, 0.0, 0.0, 1.0], bones: [0, 1, 0, 0], weights: [0.5, 0.5, 0.0, 0.0], ..Vertex::default() };
        // Unnormalised weights and a bone outside the palette.
        let w = Vertex { bones: [1, 9, 0, 0], weights: [2.0, 1.0, 0.0, 0.0], ..v };
        let mut out = [Vec3::ZERO; 2];
        bind_positions(&[v, w], &mut out);
        skin_positions(&[v, w], pose.palette(), &mut out);
        assert!(near(out[0], Vec3::new(10.0, 2.5, 0.0)), "{:?}", out[0]);
        assert!(near(out[1], Vec3::new(10.0, 5.0, 0.0)), "{:?}", out[1]);
    }

    #[test]
    fn morph_bone_alpha_and_extra_tracks_interpolate() {
        let mut c = clip(1, PlayMode::Loop, 2, vec![]);
        c.bone_alpha = vec![vec![1.0, 0.5, 0.0], vec![], vec![0.2, 0.2, 0.2]];
        c.extra_tracks = vec![vec![0.0, 1.0, 0.0], vec![0.25]];
        c.morph_tracks = vec![MorphTrack { id: 0x1234_5678, reserved: 0, values: vec![0.0, 1.0, 0.5] }];
        let rig = Rig::new(&arm(vec![c]));
        assert_eq!((rig.extra_channels(), rig.morph_channels()), (2, 1));
        let mut pose = Pose::new(&rig);
        assert_eq!(pose.bone_alpha(), [1.0; 3]);
        rig.evaluate(&[Layer::new(1)], 0.05, &mut pose);
        assert!((pose.bone_alpha()[0] - 0.75).abs() < 1e-5);
        assert_eq!(pose.bone_alpha()[1], 1.0, "empty track keeps opaque");
        assert!((pose.bone_alpha()[2] - 0.2).abs() < 1e-5);
        assert!((pose.extra_weights()[0] - 0.5).abs() < 1e-5);
        assert_eq!(pose.extra_weights()[1], 0.25, "single-sample track is constant");
        assert!((pose.morph_weights()[0] - 0.5).abs() < 1e-5);
        rig.evaluate(&[Layer::new(1)], 0.15, &mut pose);
        assert!((pose.morph_weights()[0] - 0.75).abs() < 1e-5);
        // Half-weight layers: override blends from the neutral values (alpha 1, weights 0).
        rig.evaluate(&[Layer { weight: 0.5, ..Layer::new(1) }], 0.1, &mut pose);
        assert!((pose.bone_alpha()[0] - 0.75).abs() < 1e-5);
        assert!((pose.morph_weights()[0] - 0.5).abs() < 1e-5);
        // Additive alpha only pulls by the offset from opaque.
        rig.evaluate(&[Layer { weight: 0.5, additive: true, ..Layer::new(1) }], 0.1, &mut pose);
        assert!((pose.bone_alpha()[0] - 0.75).abs() < 1e-5);
        assert!((pose.extra_weights()[1] - 0.125).abs() < 1e-5);

        // Morph weights move vertices by the weighted target deltas.
        let targets = vec![vec![[0.0, 2.0, 0.0], [4.0, 0.0, 0.0]], vec![[1.0, 1.0, 1.0], [1.0, 1.0, 1.0]]];
        let mut p = [Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0)];
        apply_morphs(&targets, &[0.5, 0.0], &mut p);
        assert!(near(p[0], Vec3::new(0.0, 1.0, 0.0)) && near(p[1], Vec3::new(3.0, 0.0, 0.0)));
    }

    #[test]
    fn rest_pose_overrides_bind_and_cycles_do_not_hang() {
        let mut m = arm(vec![]);
        let s = m.skeleton.as_mut().unwrap();
        s.rest_pose = Some(vec![translate(1.0, 0.0), translate(10.0, 0.0), translate(10.0, 0.0)]);
        let rig = Rig::new(&m);
        let pose = Pose::new(&rig);
        assert!(near(pose.palette()[2].translation(), Vec3::new(1.0, 0.0, 0.0)));
        // A parent cycle (only reachable by hand-built models) still evaluates.
        let s = m.skeleton.as_mut().unwrap();
        s.bones[0].parent = Some(2);
        let rig = Rig::new(&m);
        let pose = Pose::new(&rig);
        assert!(pose.palette().iter().all(Mat4::is_finite));
        // No skeleton: no bones, nothing to do.
        let bare = Model { skeleton: None, ..m };
        assert_eq!(Rig::new(&bare).bone_count(), 0);
    }
}
