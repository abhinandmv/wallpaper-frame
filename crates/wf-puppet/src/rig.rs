//! Rig (immutable, built once per model) and Pose (per-instance output buffers).

use crate::math::{Mat4, Quat, Transform};
use wf_pkg::mdl::PlayMode;
use wf_pkg::Model;

/// How time outside a clip's length maps back into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrap {
    /// Start over at frame 0.
    Loop,
    /// Play forwards, then backwards (`mirror`).
    PingPong,
    /// Play once and stay on the last frame (`single`).
    Hold,
}

impl Wrap {
    /// Unknown modes loop.
    pub fn from_mode(mode: &PlayMode) -> Wrap {
        match mode {
            PlayMode::Mirror => Wrap::PingPong,
            PlayMode::Single => Wrap::Hold,
            PlayMode::Loop | PlayMode::Other(_) => Wrap::Loop,
        }
    }

    /// Maps an unbounded fractional frame into `0..=frames`.
    pub fn frame(self, frame: f32, frames: u32) -> f32 {
        let len = frames as f32;
        if frames == 0 || !frame.is_finite() {
            return 0.0;
        }
        match self {
            Wrap::Loop => frame.rem_euclid(len),
            Wrap::PingPong => {
                let f = frame.rem_euclid(2.0 * len);
                if f <= len { f } else { 2.0 * len - f }
            }
            Wrap::Hold => frame.clamp(0.0, len),
        }
    }
}

/// One animation playing on a puppet: which clip, how fast, how strongly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layer {
    /// Clip id inside the model.
    pub animation: u32,
    /// Playback speed multiplier.
    pub rate: f32,
    /// Blend weight, clamped to `0..=1` at evaluation.
    pub weight: f32,
    /// Add the clip's offset from the rest pose instead of blending towards the clip.
    pub additive: bool,
    pub visible: bool,
    /// Replaces the clip's own play mode.
    pub wrap: Option<Wrap>,
}

impl Layer {
    pub fn new(animation: u32) -> Layer {
        Layer { animation, rate: 1.0, weight: 1.0, additive: false, visible: true, wrap: None }
    }
}

impl From<&wf_scene::PuppetLayer> for Layer {
    fn from(l: &wf_scene::PuppetLayer) -> Layer {
        Layer {
            // An id that does not fit can never match a clip.
            animation: u32::try_from(l.animation).unwrap_or(u32::MAX),
            rate: l.rate,
            weight: l.blend,
            additive: l.additive,
            visible: l.visible,
            wrap: None,
        }
    }
}

#[derive(Debug, Clone)]
struct ClipData {
    id: u32,
    wrap: Wrap,
    fps: f32,
    frames: u32,
    /// `keys[bone][sample]`, Euler keys already turned into quaternions.
    keys: Vec<Vec<Transform>>,
    alpha: Vec<Vec<f32>>,
    extras: Vec<Vec<f32>>,
    morphs: Vec<Vec<f32>>,
}

/// Everything about a model's skeleton and clips that never changes while it plays.
#[derive(Debug, Clone)]
pub struct Rig {
    parents: Vec<Option<usize>>,
    /// Bone indices with every parent before its children.
    order: Vec<usize>,
    rest: Vec<Transform>,
    inverse_bind: Vec<Mat4>,
    clips: Vec<ClipData>,
    extra_channels: usize,
    morph_channels: usize,
}

impl Rig {
    /// Models without a skeleton give a rig with no bones (clips may still drive extra and
    /// morph tracks).
    pub fn new(model: &Model) -> Rig {
        let bones = model.skeleton.as_ref().map_or(&[][..], |s| &s.bones[..]);
        let n = bones.len();
        let mut parents: Vec<Option<usize>> = bones.iter().map(|b| b.parent).collect();

        // Parents first; bones caught in a parent cycle are treated as roots.
        let mut placed = vec![false; n];
        let mut order = Vec::with_capacity(n);
        while order.len() < n {
            let before = order.len();
            for i in 0..n {
                if !placed[i] && parents[i].is_none_or(|p| placed[p]) {
                    placed[i] = true;
                    order.push(i);
                }
            }
            if order.len() == before {
                let stuck = (0..n).find(|&i| !placed[i]).unwrap_or(0);
                parents[stuck] = None;
            }
        }

        let bind_local: Vec<Mat4> = bones.iter().map(|b| Mat4(b.local)).collect();
        let mut bind_world = bind_local.clone();
        for &i in &order {
            if let Some(p) = parents[i] {
                bind_world[i] = bind_world[p] * bind_local[i];
            }
        }
        let inverse_bind = bind_world.iter().map(|m| m.inverse().unwrap_or(Mat4::IDENTITY)).collect();

        let rest_mats = model
            .skeleton
            .as_ref()
            .and_then(|s| s.rest_pose.as_ref())
            .filter(|r| r.len() == n)
            .map(|r| r.iter().map(|m| Mat4(*m)).collect())
            .unwrap_or(bind_local);
        let rest = rest_mats.iter().map(Mat4::decompose).collect();

        let clips: Vec<ClipData> = model
            .clips
            .iter()
            .map(|c| ClipData {
                id: c.id,
                wrap: Wrap::from_mode(&c.mode),
                fps: if c.fps.is_finite() { c.fps.max(0.0) } else { 0.0 },
                frames: c.frames,
                keys: c.bone_keys.iter().take(n).map(|t| t.iter().map(Transform::from_key).collect()).collect(),
                alpha: c.bone_alpha.iter().take(n).cloned().collect(),
                extras: c.extra_tracks.clone(),
                // shortcut: morph track i drives morph target i (no local model carries morph tracks to
                // confirm what the track id means); upgrade once a sample shows the id mapping.
                morphs: c.morph_tracks.iter().map(|t| t.values.clone()).collect(),
            })
            .collect();
        let extra_channels = clips.iter().map(|c| c.extras.len()).max().unwrap_or(0);
        let morph_channels = clips.iter().map(|c| c.morphs.len()).max().unwrap_or(0);
        Rig { parents, order, rest, inverse_bind, clips, extra_channels, morph_channels }
    }

    pub fn bone_count(&self) -> usize {
        self.parents.len()
    }

    pub fn parent(&self, bone: usize) -> Option<usize> {
        self.parents.get(bone).copied().flatten()
    }

    /// Local rest pose the clips animate from.
    pub fn rest_pose(&self) -> &[Transform] {
        &self.rest
    }

    /// `(id, length in seconds, own play mode)` for every clip.
    pub fn clips(&self) -> impl Iterator<Item = (u32, f32, Wrap)> + '_ {
        self.clips.iter().map(|c| (c.id, if c.fps > 0.0 { c.frames as f32 / c.fps } else { 0.0 }, c.wrap))
    }

    pub fn extra_channels(&self) -> usize {
        self.extra_channels
    }

    pub fn morph_channels(&self) -> usize {
        self.morph_channels
    }

    /// Evaluates `layers` (in order, each blended over the result of the previous ones) at
    /// `seconds` into `pose`. Does not allocate once `pose` was made by [`Pose::new`] for this rig.
    pub fn evaluate(&self, layers: &[Layer], seconds: f32, pose: &mut Pose) {
        assert_eq!(pose.locals.len(), self.rest.len(), "pose was made for another rig");
        pose.locals.copy_from_slice(&self.rest);
        pose.alpha.fill(1.0);
        pose.extras.fill(0.0);
        pose.morphs.fill(0.0);

        for layer in layers {
            let w = if layer.weight.is_finite() { layer.weight.clamp(0.0, 1.0) } else { 0.0 };
            if !layer.visible || w <= 1e-6 {
                continue;
            }
            let Some(clip) = self.clips.iter().find(|c| c.id == layer.animation) else { continue };
            let raw = seconds * layer.rate * clip.fps;
            let frame = layer.wrap.unwrap_or(clip.wrap).frame(raw, clip.frames);
            let add = layer.additive;

            for (b, keys) in clip.keys.iter().enumerate() {
                let Some((i0, i1, t)) = span(frame, keys.len()) else { continue };
                let s = keys[i0].interpolate(&keys[i1], t);
                let (dst, rest) = (&mut pose.locals[b], &self.rest[b]);
                if add {
                    dst.translation = dst.translation + (s.translation - rest.translation) * w;
                    let delta = rest.rotation.conjugate() * s.rotation;
                    dst.rotation = (dst.rotation * Quat::IDENTITY.slerp(delta, w)).normalized();
                    dst.scale = dst.scale + (s.scale - rest.scale) * w;
                } else {
                    *dst = dst.interpolate(&s, w);
                }
            }
            for (dst, track) in pose.alpha.iter_mut().zip(&clip.alpha) {
                if let Some(v) = sample(track, frame) {
                    *dst = mix(*dst, v.clamp(0.0, 1.0), 1.0, w, add).clamp(0.0, 1.0);
                }
            }
            for (dst, track) in pose.extras.iter_mut().zip(&clip.extras) {
                if let Some(v) = sample(track, frame) {
                    *dst = mix(*dst, v, 0.0, w, add);
                }
            }
            for (dst, track) in pose.morphs.iter_mut().zip(&clip.morphs) {
                if let Some(v) = sample(track, frame) {
                    *dst = mix(*dst, v, 0.0, w, add);
                }
            }
        }

        for &i in &self.order {
            let local = pose.locals[i].matrix();
            pose.world[i] = match self.parents[i] {
                Some(p) => pose.world[p] * local,
                None => local,
            };
            pose.palette[i] = pose.world[i] * self.inverse_bind[i];
        }
    }
}

/// Override blends towards `v`; additive adds `v`'s offset from `rest`.
fn mix(cur: f32, v: f32, rest: f32, w: f32, additive: bool) -> f32 {
    if additive { cur + (v - rest) * w } else { cur + (v - cur) * w }
}

/// Neighbouring samples and the fraction between them; `None` for an empty track.
fn span(frame: f32, len: usize) -> Option<(usize, usize, f32)> {
    let last = len.checked_sub(1)?;
    let f = frame.clamp(0.0, last as f32);
    let i0 = (f.floor() as usize).min(last);
    Some((i0, (i0 + 1).min(last), f - i0 as f32))
}

fn sample(track: &[f32], frame: f32) -> Option<f32> {
    let (i0, i1, t) = span(frame, track.len())?;
    Some(track[i0] + (track[i1] - track[i0]) * t)
}

/// Memory layout for [`Pose::write_palette`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// 16 floats per bone, columns contiguous (WGSL/GLSL `mat4x4<f32>` as-is).
    ColumnMajor,
    /// 16 floats per bone, rows contiguous (HLSL `row_major`, or a transposed upload).
    RowMajor,
}

/// Output of [`Rig::evaluate`] plus the scratch it needs; make one per playing instance.
#[derive(Debug, Clone)]
pub struct Pose {
    locals: Vec<Transform>,
    world: Vec<Mat4>,
    palette: Vec<Mat4>,
    alpha: Vec<f32>,
    extras: Vec<f32>,
    morphs: Vec<f32>,
}

impl Pose {
    /// Starts in the rest pose.
    pub fn new(rig: &Rig) -> Pose {
        let n = rig.bone_count();
        let mut pose = Pose {
            locals: vec![Transform::IDENTITY; n],
            world: vec![Mat4::IDENTITY; n],
            palette: vec![Mat4::IDENTITY; n],
            alpha: vec![1.0; n],
            extras: vec![0.0; rig.extra_channels],
            morphs: vec![0.0; rig.morph_channels],
        };
        rig.evaluate(&[], 0.0, &mut pose);
        pose
    }

    /// Blended local transform per bone.
    pub fn locals(&self) -> &[Transform] {
        &self.locals
    }

    /// Model-space transform per bone.
    pub fn world(&self) -> &[Mat4] {
        &self.world
    }

    /// Skinning matrix per bone: `world × inverse(bind world)`, column-major.
    pub fn palette(&self) -> &[Mat4] {
        &self.palette
    }

    /// Bone opacity, `0..=1` (1 when no clip carries alpha tracks).
    pub fn bone_alpha(&self) -> &[f32] {
        &self.alpha
    }

    /// Blended extra (texture-channel blend) tracks, one value per channel.
    pub fn extra_weights(&self) -> &[f32] {
        &self.extras
    }

    /// Blend-shape weight per morph target.
    pub fn morph_weights(&self) -> &[f32] {
        &self.morphs
    }

    /// Copies the palette into `out` (`16 × bone_count` floats) for upload.
    pub fn write_palette(&self, layout: Layout, out: &mut [f32]) {
        assert!(out.len() >= self.palette.len() * 16, "palette needs {} floats", self.palette.len() * 16);
        for (m, dst) in self.palette.iter().zip(out.as_chunks_mut::<16>().0) {
            let m = if layout == Layout::RowMajor { m.transposed() } else { *m };
            dst.copy_from_slice(&m.0);
        }
    }
}
