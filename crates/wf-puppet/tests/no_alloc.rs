//! Steady-state evaluation must not touch the heap. Own test binary so the counting
//! allocator sees no other test's work.

use std::alloc::{GlobalAlloc, Layout as AllocLayout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use wf_pkg::mdl::{Bone, Clip, Key, MorphTrack, PlayMode, Skeleton};
use wf_pkg::Model;
use wf_puppet::{Layer, Layout, Pose, Rig};

struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: AllocLayout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: AllocLayout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: AllocLayout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn steady_state_evaluation_does_not_allocate() {
    let mut id = [0.0f32; 16];
    id[0] = 1.0;
    id[5] = 1.0;
    id[10] = 1.0;
    id[15] = 1.0;
    let bones = (0usize..8)
        .map(|i| Bone { name: format!("b{i}"), flags: 0, parent: i.checked_sub(1), local: id, constraints: String::new() })
        .collect();
    let keys = (0..31).map(|f| Key { position: [f as f32, 0.0, 0.0], rotation: [0.0, 0.0, f as f32 * 0.1], scale: [1.0; 3] }).collect::<Vec<_>>();
    let clip = |cid, mode| Clip {
        id: cid,
        name: String::new(),
        mode,
        fps: 30.0,
        frames: 30,
        bone_keys: vec![keys.clone(); 8],
        extra_tracks: vec![vec![0.0, 1.0]; 3],
        bone_alpha: vec![vec![1.0, 0.0]; 8],
        morph_tracks: vec![MorphTrack { id: 0, reserved: 0, values: vec![0.0, 1.0] }],
        extra_block: None,
    };
    let model = Model {
        version: 23,
        flags: 0,
        meshes: vec![],
        skeleton: Some(Skeleton { version: 4, bones, rest_pose: None }),
        animation_version: Some(6),
        clips: vec![clip(1, PlayMode::Loop), clip(2, PlayMode::Mirror)],
        other_sections: vec![],
    };
    let rig = Rig::new(&model);
    let mut pose = Pose::new(&rig);
    let layers = [Layer::new(1), Layer { weight: 0.4, additive: true, ..Layer::new(2) }];
    let mut upload = vec![0.0f32; 16 * rig.bone_count()];

    let before = ALLOCS.load(Ordering::Relaxed);
    for frame in 0..600 {
        rig.evaluate(&layers, frame as f32 / 60.0, &mut pose);
        pose.write_palette(Layout::RowMajor, &mut upload);
    }
    let after = ALLOCS.load(Ordering::Relaxed);
    assert_eq!(after - before, 0, "evaluation allocated");
    assert!(upload.iter().all(|v| v.is_finite()));
}
