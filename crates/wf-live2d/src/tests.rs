//! All tests use synthetic data written here: no real Live2D model is
//! available, so a tiny moc3 writer and PNG encoder build fixtures.

use std::path::PathBuf;

use crate::layers::{breath, Blinker, ExprBlend, Expression, Gaze, Pose, BLINK_CLOSE, BLINK_HOLD, BLINK_INTERVAL, BLINK_OPEN};
use crate::moc::{self, BlendMode, Binding, Axis, MocVersion};
use crate::motion::{Motion, MotionPlayer, Priority};
use crate::physics::Physics;
use crate::rig::{evaluate, keyform_weights, point_in_mesh};
use crate::view::{fit, mask_slots, parse_color, unproject, Bounds};
use crate::{Behaviour, Input, Model, ModelState};

// ------------------------------------------------------------ moc3 writer

/// Knobs for the synthetic model.
struct Synth {
    version: u8,
    big_endian: bool,
    deformer_parents: [i32; 2],
    pixels_per_unit: f32,
}

impl Default for Synth {
    fn default() -> Self {
        Synth { version: 4, big_endian: false, deformer_parents: [-1, 0], pixels_per_unit: 100.0 }
    }
}

struct Writer {
    be: bool,
    sections: Vec<Vec<u8>>,
}

impl Writer {
    fn raw(&mut self, b: Vec<u8>) {
        self.sections.push(b);
    }
    fn skip(&mut self, n: usize) {
        for _ in 0..n {
            self.sections.push(Vec::new());
        }
    }
    fn word(&self, w: [u8; 4]) -> [u8; 4] {
        let mut w = w;
        if self.be {
            w.reverse();
        }
        w
    }
    fn f(&mut self, v: &[f32]) {
        let b = v.iter().flat_map(|x| self.word(x.to_le_bytes())).collect();
        self.raw(b);
    }
    fn i(&mut self, v: &[i32]) {
        let b = v.iter().flat_map(|x| self.word(x.to_le_bytes())).collect();
        self.raw(b);
    }
    fn h(&mut self, v: &[u16]) {
        let b = v.iter().flat_map(|x| if self.be { x.to_be_bytes() } else { x.to_le_bytes() }).collect();
        self.raw(b);
    }
    fn ids(&mut self, v: &[&str]) {
        let mut b = Vec::new();
        for s in v {
            let mut id = [0u8; 64];
            id[..s.len()].copy_from_slice(s.as_bytes());
            b.extend_from_slice(&id);
        }
        self.raw(b);
    }

    fn finish(self, version: u8) -> Vec<u8> {
        let mut out = vec![0u8; 64];
        out[..4].copy_from_slice(b"MOC3");
        out[4] = version;
        out[5] = self.be as u8;
        let table_at = out.len();
        out.resize(table_at + self.sections.len() * 4, 0);
        for (k, s) in self.sections.iter().enumerate() {
            if s.is_empty() {
                continue;
            }
            while !out.len().is_multiple_of(64) {
                out.push(0);
            }
            let at = (out.len() as u32).to_le_bytes();
            let at = if self.be { (out.len() as u32).to_be_bytes() } else { at };
            out[table_at + k * 4..table_at + k * 4 + 4].copy_from_slice(&at);
            out.extend_from_slice(s);
        }
        out
    }
}

/// Model: canvas 200×200 px (origin centre, 100 px/unit), parameters
/// AngleX/EyeLOpen/HairFront/Breath/AngleY, a warp deformer (moved by AngleX)
/// with a rotation deformer child (turned by AngleX), mesh "ArtBody" under
/// the warp and mesh "ArtFace" under the rotation, masked by ArtBody.
fn synth_moc(s: &Synth) -> Vec<u8> {
    let mut w = Writer { be: s.big_endian, sections: Vec::new() };
    let v42 = s.version >= 4;
    let mut counts = vec![3, 2, 1, 1, 2, 5, 3, 3, 2, 3, 48, 3, 4, 3, 7, 16, 12, 1, 1, 2, 0, 0, 0];
    if v42 {
        counts.extend([1, 1]);
    }
    w.i(&counts);
    w.f(&[s.pixels_per_unit, 100.0, 100.0, 200.0, 200.0]);
    // parts
    w.skip(1);
    w.ids(&["PartCore", "PartArmA", "PartArmB"]);
    w.i(&[0, 0, 0]);
    w.i(&[0, 1, 2]);
    w.i(&[1, 1, 1]);
    w.i(&[1, 1, 1]);
    w.i(&[1, 1, 1]);
    w.i(&[-1, 0, 0]);
    // deformers
    w.skip(1);
    w.ids(&["WarpBody", "RotHead"]);
    w.i(&[1, 2]);
    w.i(&[1, 1]);
    w.i(&[1, 1]);
    w.i(&[0, 0]);
    w.i(&s.deformer_parents);
    w.i(&[0, 1]);
    w.i(&[0, 0]);
    // warp
    w.i(&[1]);
    w.i(&[0]);
    w.i(&[3]);
    w.i(&[4]);
    w.i(&[1]);
    w.i(&[1]);
    // rotation
    w.i(&[2]);
    w.i(&[0]);
    w.i(&[2]);
    w.f(&[0.0]);
    // art meshes
    w.skip(4);
    w.ids(&["ArtBody", "ArtFace"]);
    w.i(&[0, 3]);
    w.i(&[0, 1]);
    w.i(&[1, 2]);
    w.i(&[1, 1]);
    w.i(&[1, 1]);
    w.i(&[0, 0]);
    w.i(&[0, 1]);
    w.i(&[0, 1]);
    w.raw(vec![0, 0]); // flags
    w.i(&[4, 4]);
    w.i(&[0, 8]);
    w.i(&[0, 6]);
    w.i(&[6, 6]);
    w.i(&[0, 0]);
    w.i(&[0, 1]);
    // parameters
    w.skip(1);
    w.ids(&["ParamAngleX", "ParamEyeLOpen", "ParamHairFront", "ParamBreath", "ParamAngleY"]);
    w.f(&[30.0, 1.0, 1.0, 1.0, 30.0]);
    w.f(&[-30.0, 0.0, -1.0, 0.0, -30.0]);
    w.f(&[0.0, 1.0, 0.0, 0.0, 0.0]);
    w.i(&[0; 5]);
    w.i(&[1; 5]);
    w.i(&[0, 2, 3, 3, 3]);
    w.i(&[2, 1, 0, 0, 0]);
    // part keyforms
    w.f(&[500.0, 500.0, 500.0]);
    // warp keyforms
    w.f(&[1.0, 1.0, 1.0]);
    w.i(&[0, 8, 16]);
    // rotation keyforms
    w.f(&[1.0, 1.0]);
    w.f(&[-10.0, 10.0]);
    w.f(&[0.5, 0.5]);
    w.f(&[0.5, 0.5]);
    w.f(&[1.0, 1.0]);
    w.i(&[0, 0]);
    w.i(&[0, 0]);
    // art mesh keyforms: body, face closed, face open
    w.f(&[1.0, 1.0, 1.0]);
    w.f(&[500.0, 600.0, 600.0]);
    w.i(&[24, 32, 40]);
    // keyform positions
    let mut pos = Vec::new();
    for shift in [-40.0, 0.0, 40.0] {
        pos.extend([20.0 + shift, 20.0, 180.0 + shift, 20.0, 20.0 + shift, 180.0, 180.0 + shift, 180.0]);
    }
    pos.extend([0.25, 0.25, 0.75, 0.25, 0.25, 0.75, 0.75, 0.75]);
    pos.extend([-60.0, -5.0, 60.0, -5.0, -60.0, 5.0, 60.0, 5.0]);
    pos.extend([-60.0, -20.0, 60.0, -20.0, -60.0, 20.0, 60.0, 20.0]);
    w.f(&pos);
    w.i(&[0, 1, 2]); // keyform binding -> parameter binding indices
    w.i(&[0, 0, 1, 2]);
    w.i(&[0, 1, 1, 1]);
    w.i(&[0, 3, 5]); // parameter binding -> keys
    w.i(&[3, 2, 2]);
    w.f(&[-30.0, 0.0, 30.0, -30.0, 30.0, 0.0, 1.0]);
    let uv = [0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0];
    w.f(&[uv, uv].concat());
    w.h(&[0, 1, 2, 1, 3, 2, 0, 1, 2, 1, 3, 2]);
    w.i(&[0]); // masks
    w.i(&[0]); // draw group
    w.i(&[2]);
    w.skip(3);
    w.i(&[0, 0]); // group objects: face listed first, sorted by draw order
    w.i(&[1, 0]);
    w.i(&[-1, -1]);
    w.skip(12);
    if s.version >= 2 {
        w.i(&[1]); // bilinear warp
    }
    if v42 {
        w.skip(2);
        w.i(&[0, 0, 0]);
        for v in [1.0, 1.0, 1.0, 0.0, 0.0, 0.0] {
            w.f(&[v]);
        }
    }
    w.finish(s.version)
}

fn synth() -> moc::Moc {
    moc::parse(&synth_moc(&Synth::default())).expect("synthetic moc parses")
}

fn close(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

// ------------------------------------------------------------- moc3 tests

#[test]
fn moc_parses_every_version_and_endianness() {
    for version in 1..=5u8 {
        for big_endian in [false, true] {
            let m = moc::parse(&synth_moc(&Synth { version, big_endian, ..Default::default() }))
                .unwrap_or_else(|e| panic!("v{version} be={big_endian}: {e}"));
            assert_eq!(m.version as u8, version);
            assert_eq!(m.parameters.len(), 5);
            assert_eq!(m.parameters[1].id, "ParamEyeLOpen");
            assert_eq!(m.parameters[1].default, 1.0);
            assert_eq!(m.parts[1].parent, Some(0));
            assert_eq!(m.meshes[1].masks, vec![0]);
            assert_eq!(m.meshes[1].indices.len(), 6);
            assert_eq!(m.meshes[0].blend, BlendMode::Normal);
            assert_eq!(m.bindings[1].axes[0].keys, vec![-30.0, 0.0, 30.0]);
            assert_eq!(m.deformer_order, vec![0, 1]);
            match &m.deformers[0].kind {
                moc::DeformerKind::Warp { rows, cols, quad, keys } => {
                    assert_eq!((*rows, *cols, keys.len()), (1, 1, 3));
                    assert_eq!(*quad, version >= 2);
                }
                k => panic!("expected warp, got {k:?}"),
            }
        }
    }
    assert_eq!(synth().version, MocVersion::V4_2);
}

#[test]
fn moc_rejects_corrupt_data_without_panicking() {
    let good = synth_moc(&Synth::default());
    assert!(moc::parse(&good[..0]).is_err());
    let mut bad_magic = good.clone();
    bad_magic[0] = b'X';
    assert!(moc::parse(&bad_magic).is_err());
    let mut bad_version = good.clone();
    bad_version[4] = 9;
    assert!(moc::parse(&bad_version).is_err());
    // Every truncation fails cleanly (the last sections are needed).
    for cut in (0..good.len()).step_by(7) {
        assert!(moc::parse(&good[..cut]).is_err(), "truncated at {cut} parsed");
    }
    // Deformer parent cycle.
    let cyc = synth_moc(&Synth { deformer_parents: [1, 0], ..Default::default() });
    assert!(moc::parse(&cyc).unwrap_err().0.contains("cycle"));
    // Out-of-range parent.
    let oob = synth_moc(&Synth { deformer_parents: [-1, 7], ..Default::default() });
    assert!(moc::parse(&oob).is_err());
    assert!(moc::parse(&synth_moc(&Synth { pixels_per_unit: 0.0, ..Default::default() })).is_err());
    // Random byte corruption must never panic or hang.
    let mut rng = 0x1234_5678u32;
    for _ in 0..3000 {
        let mut b = good.clone();
        for _ in 0..4 {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            let at = rng as usize % b.len();
            b[at] = (rng >> 24) as u8;
        }
        let _ = moc::parse(&b);
    }
    // Huge counts are refused before allocating.
    let mut huge = good.clone();
    let counts_at = u32::from_le_bytes(huge[64..68].try_into().unwrap()) as usize;
    huge[counts_at + 40..counts_at + 44].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(moc::parse(&huge).is_err());
}

// ----------------------------------------------------------- deformation

#[test]
fn keyform_weights_are_multilinear() {
    let b = Binding {
        axes: vec![
            Axis { parameter: 0, keys: vec![0.0, 1.0, 2.0] },
            Axis { parameter: 1, keys: vec![-1.0, 1.0] },
        ],
    };
    let mut w = keyform_weights(&b, &[1.5, 0.0]);
    w.sort_by_key(|x| x.0);
    // index = i0 + 3 * i1
    let expect = [(1, 0.25), (2, 0.25), (4, 0.25), (5, 0.25)];
    assert_eq!(w.len(), 4);
    for (got, want) in w.iter().zip(expect) {
        assert_eq!(got.0, want.0);
        assert!(close(got.1, want.1, 1e-6));
    }
    // Clamped outside the key range, exact on keys.
    assert_eq!(keyform_weights(&b, &[-5.0, 9.0]), vec![(3, 1.0)]);
    assert_eq!(keyform_weights(&b, &[2.0, -1.0]), vec![(2, 1.0)]);
    assert_eq!(keyform_weights(&Binding::default(), &[]), vec![(0, 1.0)]);
}

fn default_params(m: &moc::Moc) -> Vec<f32> {
    m.parameters.iter().map(|p| p.default).collect()
}

#[test]
fn warp_and_rotation_deformers_place_vertices() {
    let m = synth();
    let mut p = default_params(&m);
    let s = evaluate(&m, &p, &[]);
    let body = &s.positions[0];
    assert!(close(body[0][0], -0.4, 1e-5) && close(body[0][1], 0.4, 1e-5), "{body:?}");
    assert!(close(body[3][0], 0.4, 1e-5) && close(body[3][1], -0.4, 1e-5));
    let face = &s.positions[1];
    assert!(close(face[0][0], -0.6, 1e-4) && close(face[0][1], 0.2, 1e-4), "{face:?}");

    // AngleX = 15: warp moves 20 px right, rotation turns 5 degrees.
    p[0] = 15.0;
    let s = evaluate(&m, &p, &[]);
    assert!(close(s.positions[0][0][0], -0.2, 1e-5));
    let centre = [0.2, 0.0];
    for v in &s.positions[1] {
        let r = ((v[0] - centre[0]).powi(2) + (v[1] - centre[1]).powi(2)).sqrt();
        assert!(close(r, (0.6f32.powi(2) + 0.2f32.powi(2)).sqrt(), 1e-4), "rigid motion keeps radius");
    }
    let edge = [s.positions[1][1][0] - s.positions[1][0][0], s.positions[1][1][1] - s.positions[1][0][1]];
    let angle = (-edge[1]).atan2(edge[0]).to_degrees(); // canvas is y-down, model y-up
    assert!(close(angle, 5.0, 1e-3), "angle {angle}");

    // Face keyforms follow EyeLOpen.
    p[0] = 0.0;
    p[1] = 0.5;
    let s = evaluate(&m, &p, &[]);
    let h = s.positions[1][2][1] - s.positions[1][0][1];
    assert!(close(h, -0.25, 1e-4), "half-open face height {h}");
}

#[test]
fn draw_order_and_opacity_follow_parts() {
    let m = synth();
    let p = default_params(&m);
    let s = evaluate(&m, &p, &[1.0, 1.0, 1.0]);
    assert_eq!(s.order, vec![0, 1]);
    assert_eq!(s.opacity, vec![1.0, 1.0]);
    assert_eq!(s.multiply[0], [1.0; 3]);
    let hidden = evaluate(&m, &p, &[0.0, 1.0, 1.0]);
    assert_eq!(hidden.opacity, vec![0.0, 0.0], "parent part hides deformers and meshes");
    let half = evaluate(&m, &p, &[0.5, 1.0, 1.0]);
    assert!(half.opacity.iter().all(|&a| a > 0.0 && a <= 0.5));
}

#[test]
fn hit_testing_uses_triangles() {
    let m = synth();
    let s = evaluate(&m, &default_params(&m), &[]);
    let idx = &m.meshes[0].indices;
    assert!(point_in_mesh(&s.positions[0], idx, [0.0, 0.0]));
    assert!(point_in_mesh(&s.positions[0], idx, [0.39, -0.39]));
    assert!(!point_in_mesh(&s.positions[0], idx, [0.5, 0.0]));
    let tri = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    assert!(!point_in_mesh(&tri, &[0, 1, 2], [0.8, 0.8]), "outside the hypotenuse");
}

// --------------------------------------------------------------- motions

fn motion(json: &str) -> Motion {
    Motion::from_json(json, None, None).unwrap()
}

#[test]
fn motion_curves_evaluate_every_segment_type() {
    let m = motion(
        r#"{"Meta":{"Duration":4,"Loop":false},"Curves":[
        {"Target":"Parameter","Id":"A","Segments":[0,0, 0,1,10, 2,2,20, 3,3,30, 1,3.25,30,3.75,40,4,40]},
        {"Target":"Parameter","Id":"B","Segments":[0,0, 1,0.5,0,0.5,1,1,1]}]}"#,
    );
    let a = &m.curves[0];
    assert_eq!(a.sample(-1.0, false), 0.0);
    assert!(close(a.sample(0.5, false), 5.0, 1e-5), "linear");
    assert_eq!(a.sample(1.5, false), 10.0, "stepped holds start");
    assert_eq!(a.sample(2.5, false), 30.0, "inverse stepped jumps to end");
    assert_eq!(a.sample(9.0, false), 40.0, "after last point");
    let b = &m.curves[1];
    assert!(close(b.sample(0.5, false), 0.5, 1e-3), "symmetric ease");
    assert!(b.sample(0.1, false) < 0.1 && b.sample(0.9, false) > 0.9, "ease in/out");
    assert!(b.sample(0.1, true) < 0.1, "restricted beziers");
    for bad in [
        r#"{"Curves":[{"Id":"A","Segments":[0]}]}"#,
        r#"{"Curves":[{"Id":"A","Segments":[0,0,1,0.5,0]}]}"#,
        r#"{"Curves":[{"Id":"A","Segments":[0,0,7,1,1]}]}"#,
        "not json",
    ] {
        assert!(Motion::from_json(bad, None, None).is_err(), "{bad}");
    }
}

#[test]
fn motion_player_fades_loops_and_respects_priority() {
    let flat = motion(
        r#"{"Meta":{"Duration":2,"Loop":true,"FadeInTime":0.5,"FadeOutTime":0.5},
        "Curves":[{"Target":"Parameter","Id":"P","Segments":[0,10,0,2,10]},
                  {"Target":"PartOpacity","Id":"PartArmB","Segments":[0,1,0,2,1]},
                  {"Target":"Model","Id":"EyeBlink","Segments":[0,0.5,0,2,0.5]}]}"#,
    );
    let once = motion(
        r#"{"Meta":{"Duration":1,"Loop":false,"FadeInTime":0,"FadeOutTime":0.2},
        "Curves":[{"Target":"Parameter","Id":"P","Segments":[0,-10,0,1,-10]}]}"#,
    );
    let motions = [flat, once];
    let idx = |id: &str| (id == "P").then_some(0);
    let mut player = MotionPlayer::default();
    assert!(player.start(0, Priority::Idle));
    let mut p = [0.0f32];
    let ch = player.update(0.25, &motions, idx, &mut p);
    assert!(close(p[0], 5.0, 1e-4), "half way through the sine fade-in: {}", p[0]);
    assert_eq!(ch.part_switches, vec![("PartArmB".to_string(), 1.0)]);
    assert_eq!(ch.eye_blink, Some(0.5));
    for _ in 0..40 {
        p = [0.0];
        player.update(0.25, &motions, idx, &mut p);
    }
    assert!(close(p[0], 10.0, 1e-4), "looping motion keeps playing");
    assert!(!player.is_idle());

    // Equal priority replaces, lower priority is refused, Force always wins.
    assert!(player.start(1, Priority::Normal));
    assert!(!player.start(0, Priority::Idle));
    let mut p = [10.0f32];
    player.update(0.1, &motions, idx, &mut p);
    assert!(p[0] < 10.0, "new motion takes over while old fades out");
    for _ in 0..20 {
        player.update(0.1, &motions, idx, &mut p);
    }
    assert!(player.is_idle(), "non-looping motion ends after its duration");
    assert!(player.start(0, Priority::Normal));
    assert!(player.start(1, Priority::Force));
}

// ------------------------------------------------------- procedural layers

#[test]
fn expressions_add_multiply_and_overwrite() {
    let e = Expression::from_json(
        "Smile",
        r#"{"Type":"Live2D Expression","FadeInTime":0.5,"Parameters":[
            {"Id":"A","Value":2},{"Id":"B","Value":3,"Blend":"Multiply"},{"Id":"C","Value":7,"Blend":"Overwrite"}]}"#,
    )
    .unwrap();
    assert_eq!(e.entries[0].blend, ExprBlend::Add);
    let idx = |id: &str| ["A", "B", "C"].iter().position(|x| *x == id);
    let mut p = [1.0, 2.0, 1.0];
    e.apply(1.0, idx, &mut p);
    assert_eq!(p, [3.0, 6.0, 7.0]);
    let mut p = [1.0, 2.0, 1.0];
    e.apply(0.5, idx, &mut p);
    assert_eq!(p, [2.0, 4.0, 4.0]);
}

#[test]
fn pose_cross_fades_part_groups() {
    let ids = ["PartCore", "PartArmA", "PartArmB", "PartArmBLink"];
    let pose = Pose::from_json(
        r#"{"Type":"Live2D Pose","FadeInTime":0.5,"Groups":[[{"Id":"PartArmA","Link":[]},{"Id":"PartArmB","Link":["PartArmBLink"]},{"Id":"Nope"}]]}"#,
        |id| ids.iter().position(|x| *x == id),
    )
    .unwrap();
    assert_eq!(pose.groups[0].len(), 2, "unknown ids are dropped");
    let mut switches = pose.initial_switches(4);
    assert_eq!(switches, vec![1.0, 1.0, 0.0, 1.0]);
    let mut op = vec![1.0, 1.0, 0.0, 0.0];
    switches[1] = 0.0;
    switches[2] = 1.0;
    let mut prev_b = 0.0;
    for _ in 0..10 {
        pose.update(0.1, &switches, &mut op);
        assert!(op[1] + op[2] <= 1.0 + 1e-6, "no double exposure");
        assert!(op[2] >= prev_b);
        assert_eq!(op[3], op[2], "linked part follows");
        prev_b = op[2];
    }
    assert_eq!((op[1], op[2]), (0.0, 1.0));
}

#[test]
fn eye_blink_timing() {
    let dt = 1.0 / 240.0;
    let mut b = Blinker::new(42);
    let (mut t, mut closes, mut shut_time) = (0.0f32, Vec::new(), 0.0f32);
    let mut was_open = true;
    while t < 60.0 {
        let v = b.update(dt);
        t += dt;
        assert!((0.0..=1.0).contains(&v));
        if was_open && v < 1.0 {
            closes.push(t);
        }
        if v == 0.0 {
            shut_time += dt;
        }
        was_open = v >= 1.0;
    }
    assert!(closes.len() >= 8, "blinks in a minute: {}", closes.len());
    assert!(closes[0] >= BLINK_INTERVAL.0 && closes[0] <= BLINK_INTERVAL.1 + dt);
    let cycle = BLINK_CLOSE + BLINK_HOLD + BLINK_OPEN;
    for w in closes.windows(2) {
        let gap = w[1] - w[0];
        assert!(gap >= BLINK_INTERVAL.0 + cycle - 2.0 * dt && gap <= BLINK_INTERVAL.1 + cycle + 2.0 * dt, "gap {gap}");
    }
    let per_blink = shut_time / closes.len() as f32;
    assert!(close(per_blink, BLINK_HOLD, 3.0 * dt), "closed for {per_blink}s per blink");
}

#[test]
fn gaze_tracking_is_smooth_and_converges() {
    let mut g = Gaze::default();
    let mut prev = 0.0;
    for i in 0..120 {
        let [x, y] = g.update([1.0, 0.0], 1.0 / 60.0);
        assert!(x > prev && x <= 1.0, "monotone without overshoot");
        assert_eq!(y, 0.0);
        prev = x;
        if i == 59 {
            assert!(x > 0.99, "close after one second: {x}");
        }
    }
    // Large dt jumps stay bounded; targets are clamped.
    let [x, _] = g.update([5.0, 0.0], 100.0);
    assert!(close(x, 1.0, 1e-6));
    let off = g.offsets();
    assert_eq!(off[0], ("ParamAngleX", 30.0));
    assert_eq!(off[4], ("ParamEyeBallX", 1.0));
}

#[test]
fn breathing_stays_in_range() {
    for i in 0..1000 {
        let (sway, b) = breath(i as f32 * 0.037);
        assert!((0.0..=1.0).contains(&b));
        assert!(sway.iter().all(|(_, v)| v.abs() <= 4.0));
    }
}

const PHYSICS: &str = r#"{"Version":3,"Meta":{"Fps":60,"EffectiveForces":{"Gravity":{"X":0,"Y":-1},"Wind":{"X":0,"Y":0}}},
 "PhysicsSettings":[{"Id":"S1",
  "Input":[{"Source":{"Target":"Parameter","Id":"ParamAngleX"},"Weight":60,"Type":"X","Reflect":false},
           {"Source":{"Target":"Parameter","Id":"ParamAngleX"},"Weight":40,"Type":"Angle","Reflect":false},
           {"Source":{"Target":"Parameter","Id":"Missing"},"Weight":40,"Type":"Angle","Reflect":false}],
  "Output":[{"Destination":{"Target":"Parameter","Id":"ParamHairFront"},"VertexIndex":2,"Scale":0.05,"Weight":100,"Type":"Angle","Reflect":false}],
  "Vertices":[{"Position":{"X":0,"Y":0},"Mobility":1,"Delay":1,"Acceleration":1,"Radius":0},
              {"Position":{"X":0,"Y":3},"Mobility":0.95,"Delay":0.9,"Acceleration":1.5,"Radius":3},
              {"Position":{"X":0,"Y":6},"Mobility":0.9,"Delay":0.8,"Acceleration":1.5,"Radius":3}],
  "Normalization":{"Position":{"Minimum":-10,"Default":0,"Maximum":10},"Angle":{"Minimum":-10,"Default":0,"Maximum":10}}}]}"#;

#[test]
fn physics_is_stable_over_10000_steps() {
    let m = synth();
    let idx = |id: &str| m.parameters.iter().position(|p| p.id == id);
    let mut ph = Physics::from_json(PHYSICS, idx).unwrap();
    let mut p = default_params(&m);
    let (mut peak, mut rng) = (0.0f32, 7u32);
    for step in 0..10_000 {
        // Smooth swings plus occasional violent jumps and odd frame times.
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        p[0] = if rng % 97 == 0 { if rng % 2 == 0 { 30.0 } else { -30.0 } } else { 30.0 * (step as f32 * 0.05).sin() };
        let dt = if rng % 211 == 0 { 0.4 } else { 1.0 / 60.0 };
        ph.update(dt, &m.parameters, &mut p);
        let hair = p[2];
        assert!(hair.is_finite() && (-1.0..=1.0).contains(&hair), "step {step}: {hair}");
        peak = peak.max(hair.abs());
    }
    assert!(peak > 0.05, "hair reacts to head movement (peak {peak})");
    // At rest it settles.
    p[0] = 0.0;
    for _ in 0..600 {
        ph.update(1.0 / 60.0, &m.parameters, &mut p);
    }
    assert!(p[2].abs() < 0.05, "settled at {}", p[2]);
    assert!(Physics::from_json("{", idx).is_err());
}

// ------------------------------------------------------------- view maths

#[test]
fn fit_centres_and_contains_bounds() {
    let b = Bounds { min: [-0.5, -1.0], max: [0.5, 0.0] };
    let m = fit(b, 1920, 1080);
    assert!(close(m[5], 2.0, 1e-5), "height fills the target");
    assert!(close(m[0], 2.0 * 1080.0 / 1920.0, 1e-5), "aspect kept");
    assert!(close(m[13], 1.0, 1e-5) && close(m[12], 0.0, 1e-6), "centre moved to origin");
    // A wide model is limited by width instead.
    let wide = fit(Bounds { min: [0.0, 0.0], max: [4.0, 1.0] }, 100, 100);
    assert!(close(wide[0], 0.5, 1e-6) && close(wide[5], 0.5, 1e-6));
    for corner in [b.min, b.max] {
        let x = corner[0] * m[0] + m[12];
        let y = corner[1] * m[5] + m[13];
        assert!(x.abs() <= 1.0 + 1e-5 && y.abs() <= 1.0 + 1e-5);
        let back = unproject(&m, [x, y]);
        assert!(close(back[0], corner[0], 1e-5) && close(back[1], corner[1], 1e-5));
    }
    assert_eq!(Bounds::canvas(&synth()), Some(Bounds { min: [-1.0, -1.0], max: [1.0, 1.0] }));
}

#[test]
fn background_colours_parse_or_fall_back() {
    assert_eq!(parse_color("#FF8000"), Some([1.0, 128.0 / 255.0, 0.0]));
    assert_eq!(parse_color("0.1 0.2 0.3"), Some([0.1, 0.2, 0.3]));
    assert_eq!(parse_color(" 0.5, 1, 0 "), Some([0.5, 1.0, 0.0]));
    assert_eq!(parse_color("255 0 51"), Some([1.0, 0.0, 0.2]));
    assert_eq!(parse_color("2 -1 0.5"), Some([2.0 / 255.0, 0.0, 0.5 / 255.0]), "0..255 scale once any > 1");
    for bad in ["", "invalid", "0.1 0.2", "1 2 3 4", "#12345", "#GGGGGG", "nan 0 0", "#ééé"] {
        assert_eq!(parse_color(bad), None, "{bad}");
    }
    let default = [0.0; 3];
    assert_eq!(parse_color("oops").unwrap_or(default), default);
}

#[test]
fn blend_mode_slots_are_distinct() {
    let modes = [BlendMode::Normal, BlendMode::Additive, BlendMode::Multiplicative];
    let idx: Vec<usize> = modes.iter().map(|m| m.index()).collect();
    assert_eq!(idx, vec![0, 1, 2]);
}

#[test]
fn mask_slots_fit_64_and_256_masks_without_overlap() {
    for n in [0usize, 1, 4, 5, 36, 64, 65, 144, 256, 300] {
        let slots = mask_slots(n);
        assert_eq!(slots.len(), n);
        for (i, a) in slots.iter().enumerate() {
            let [x, y, w, h] = a.rect;
            assert!(a.channel < 4);
            assert!(x >= 0.0 && y >= 0.0 && x + w <= 1.0 + 1e-6 && y + h <= 1.0 + 1e-6);
            for b in &slots[i + 1..] {
                if a.channel != b.channel {
                    continue;
                }
                let [bx, by, bw, bh] = b.rect;
                let overlap = x + 1e-6 < bx + bw && bx + 1e-6 < x + w && y + 1e-6 < by + bh && by + 1e-6 < y + h;
                assert!(!overlap, "n={n}: {:?} vs {:?}", a.rect, b.rect);
            }
        }
    }
    assert!(mask_slots(64)[0].rect[2] >= 0.25, "64 masks keep 1/4-atlas tiles");
}

// -------------------------------------------------------------- PNG writer

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// Uncompressed (stored-deflate) RGBA PNG.
fn png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    for row in rgba.chunks(w as usize * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push((i + 1 == chunks.len()) as u8);
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

fn solid(r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
    png(2, 2, &[r, g, b, a].repeat(4))
}

// ------------------------------------------------------ whole-model tests

fn fixture_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wf-live2d-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let files: [(&str, Vec<u8>); 9] = [
        ("m.moc3", synth_moc(&Synth::default())),
        ("body.png", solid(255, 0, 0, 255)),
        ("face.png", solid(0, 0, 255, 255)),
        ("m.physics3.json", PHYSICS.into()),
        (
            "m.pose3.json",
            br#"{"Type":"Live2D Pose","Groups":[[{"Id":"PartArmA","Link":[]},{"Id":"PartArmB","Link":[]}]]}"#.to_vec(),
        ),
        (
            "smile.exp3.json",
            br#"{"Type":"Live2D Expression","Parameters":[{"Id":"ParamAngleY","Value":10,"Blend":"Add"}]}"#.to_vec(),
        ),
        (
            "idle.motion3.json",
            br#"{"Version":3,"Meta":{"Duration":2,"Loop":true},"Curves":[{"Target":"Parameter","Id":"ParamAngleX","Segments":[0,0,0,1,10,0,2,0]}]}"#.to_vec(),
        ),
        (
            "tap.motion3.json",
            br#"{"Version":3,"Meta":{"Duration":1,"Loop":false},"Curves":[{"Target":"PartOpacity","Id":"PartArmA","Segments":[0,0,0,1,0]},{"Target":"PartOpacity","Id":"PartArmB","Segments":[0,1,0,1,1]}]}"#.to_vec(),
        ),
        (
            "m.model3.json",
            "\u{feff}{\"Version\":3,\"FileReferences\":{\"Moc\":\"m.moc3\",\"Textures\":[\"body.png\",\"face.png\"],\
             \"Physics\":\"m.physics3.json\",\"Pose\":\"m.pose3.json\",\"UserData\":\"missing.userdata3.json\",\
             \"Expressions\":[{\"Name\":\"Smile\",\"File\":\"smile.exp3.json\"}],\
             \"Motions\":{\"Idle\":[{\"File\":\"idle.motion3.json\"}],\"TapBody\":[{\"File\":\"tap.motion3.json\",\"FadeInTime\":0.1}]}},\
             \"Groups\":[{\"Target\":\"Parameter\",\"Name\":\"EyeBlink\",\"Ids\":[\"ParamEyeLOpen\",\"NotThere\"]}],\
             \"HitAreas\":[{\"Id\":\"ArtBody\",\"Name\":\"Body\"},{\"Id\":\"NoSuchMesh\",\"Name\":\"Ghost\"}]}"
                .into(),
        ),
    ];
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    dir
}

#[test]
fn model_loads_and_animates_with_optional_parts() {
    let dir = fixture_dir("anim");
    let model = Model::load(dir.join("m.model3.json")).unwrap();
    assert_eq!(model.textures.len(), 2);
    assert_eq!(model.motions.len(), 2);
    assert_eq!(model.group("idle").map(|g| g.len()), Some(1));
    assert!(model.physics.is_some() && model.pose.is_some());
    assert_eq!(model.eye_blink, vec![1]);
    assert_eq!(model.hit_areas.len(), 1);
    assert_eq!(model.warnings.len(), 1, "{:?}", model.warnings);
    assert!(model.warnings[0].contains("missing.userdata3.json"));

    let mut st = ModelState::new(&model);
    st.behaviour = Behaviour { breath: false, tracking: false, ..Default::default() };
    assert!(st.set_expression(Some("smile")));
    assert!(!st.set_expression(Some("frown")));
    let mut min_eye = 1.0f32;
    let mut max_angle = 0.0f32;
    for _ in 0..600 {
        assert_eq!(st.update(1.0 / 60.0, &Input::default()), None);
        min_eye = min_eye.min(st.params[1]);
        max_angle = max_angle.max(st.params[0]);
        assert!(st.params.iter().all(|v| v.is_finite()));
    }
    assert!(min_eye < 0.1, "blinked");
    assert!(max_angle > 5.0, "idle motion plays");
    assert!(close(st.params[4], 10.0, 1e-3), "expression applied: {}", st.params[4]);
    assert_eq!(st.part_opacity[1], 1.0);

    // Click the body (above the face) → hit area + TapBody, which switches the pose.
    st.behaviour.idle_motions = false;
    assert_eq!(st.update(0.0, &Input { look_at: None, click: Some([0.0, 0.3]) }), Some("Body"));
    assert_eq!(st.update(0.0, &Input { look_at: None, click: Some([0.95, 0.95]) }), None);
    for _ in 0..60 {
        st.update(1.0 / 60.0, &Input::default());
    }
    assert_eq!((st.part_opacity[1], st.part_opacity[2]), (0.0, 1.0), "tap motion switched the arm");

    // Required files must exist; garbage model3.json fails cleanly.
    std::fs::write(dir.join("broken.model3.json"), "{").unwrap();
    assert!(matches!(Model::load(dir.join("broken.model3.json")), Err(crate::Error::Json { .. })));
    std::fs::write(dir.join("nomoc.model3.json"), r#"{"FileReferences":{"Moc":"gone.moc3"}}"#).unwrap();
    assert!(matches!(Model::load(dir.join("nomoc.model3.json")), Err(crate::Error::Io { .. })));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn textures_are_premultiplied_without_edge_colour() {
    let dir = std::env::temp_dir().join(format!("wf-live2d-test-premul-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("edge.png");
    std::fs::write(&p, png(3, 1, &[255, 128, 64, 0, 200, 100, 50, 128, 10, 20, 30, 255])).unwrap();
    let img = wf_images::load(&p).unwrap();
    let px = &img.frames[0].pixels; // BGRA
    assert_eq!(&px[0..4], &[0, 0, 0, 0], "transparent texel carries no colour");
    for (got, want) in px[4..8].iter().zip([25u8, 50, 100, 128]) {
        assert!((*got as i32 - want as i32).abs() <= 1, "{:?}", &px[4..8]);
    }
    assert_eq!(&px[8..12], &[30, 20, 10, 255]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn d3d11_renders_masked_model_headless() {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    let dir = fixture_dir("render");
    let model = Model::load(dir.join("m.model3.json")).unwrap();
    let state = ModelState::new(&model); // default pose, no animation
    let (mut device, mut ctx) = (None, None);
    // SAFETY: out-params are valid; WARP needs no adapter.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .unwrap()
    };
    let (device, ctx) = (device.unwrap(), ctx.unwrap());
    let mut renderer = crate::Renderer::new(&device, &model).unwrap();
    const N: u32 = 64;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: N,
        Height: N,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..desc
    };
    let (mut tex, mut staging, mut rtv) = (None, None, None);
    // SAFETY: descriptors are initialised; resources live until the end of the test.
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut tex)).unwrap();
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).unwrap();
        device.CreateRenderTargetView(tex.as_ref().unwrap(), None, Some(&mut rtv)).unwrap();
    }
    let (tex, staging, rtv) = (tex.unwrap(), staging.unwrap(), rtv.unwrap());
    renderer.render(&ctx, &state, &rtv, N, N, Some([0.0, 0.0, 0.0])).unwrap();
    let mut pixels = vec![0u8; (N * N * 4) as usize];
    // SAFETY: staging texture is CPU-readable and matches the target size; rows
    // are copied using the driver's pitch.
    unsafe {
        ctx.CopyResource(&staging, &tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
        for y in 0..N as usize {
            let src = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), N as usize * 4);
            pixels[y * N as usize * 4..][..N as usize * 4].copy_from_slice(src);
        }
        ctx.Unmap(&staging, 0);
    }
    // Model (x, y) → pixel; canvas [-1,1]² fills the square target.
    let at = |x: f32, y: f32| {
        let (c, r) = (((x + 1.0) * 0.5 * N as f32) as usize, ((1.0 - y) * 0.5 * N as f32) as usize);
        let i = (r * N as usize + c) * 4;
        [pixels[i + 2], pixels[i + 1], pixels[i]] // RGB
    };
    assert_eq!(at(0.0, 0.0), [0, 0, 255], "face (blue) drawn over body");
    assert_eq!(at(0.0, 0.3), [255, 0, 0], "body (red) where the face is absent");
    assert_eq!(at(0.5, 0.0), [0, 0, 0], "face clipped by the body mask");
    assert_eq!(at(0.9, 0.9), [0, 0, 0], "background");
    let _ = std::fs::remove_dir_all(dir);
}
