//! CPU simulation of Wallpaper Engine particle systems.
//!
//! A [`Simulation`] is built from a parsed [`ParticleSystem`] preset plus the
//! scene's [`ParticleTuning`]. Each [`Simulation::step`] spawns, ages, moves and
//! retires particles, then writes a compact [`Instance`] array ready for GPU
//! upload (and trail points for rope trails). Buffers are sized once from the
//! effective particle cap, so a running simulation does not allocate.
//!
//! Randomness comes from our own seeded generator: the same seed, preset and
//! time steps always give the same particles.

mod modules;
mod noise;
mod rng;

pub use noise::{fbm3, noise_vec3, noise3};
pub use modules::{AUDIO_BANDS, AudioResponse};
pub use rng::{Rng, hash_unit, hsv_to_rgb, mix64};

use modules::{EmitterRt, Init, Op, Remap, RemapFn, RemapIn, RemapOp, RemapOut, Shape, normalize};
use std::collections::BTreeMap;
use std::f32::consts::TAU;
use wf_scene::{ParticleSystem, ParticleTuning};

/// Control point slots per system.
pub const CONTROL_POINTS: usize = 8;
/// Hard ceiling on particles per system, whatever a preset asks for.
pub const MAX_PARTICLES: usize = 250_000;
const MAX_CHILD_DEPTH: u32 = 4;
const MAX_PREWARM_SECONDS: f32 = 30.0;

/// One particle as the GPU sees it (16 floats, 64 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Instance {
    pub position: [f32; 3],
    pub size: f32,
    /// Linear RGB times brightness, alpha in 0..1.
    pub color: [f32; 4],
    /// Euler angles in radians; z spins a camera-facing sprite.
    pub rotation: [f32; 3],
    /// Sprite-sheet frame index (whole number, below the frame count).
    pub frame: f32,
    /// Units per second; sprite trails stretch along it.
    pub velocity: [f32; 3],
    /// Fraction of lifetime used, 0..1.
    pub age: f32,
}

/// How the instances should be drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum Renderer {
    Sprite,
    /// Sprite stretched along velocity: `|v| * length`, clamped to the bounds.
    SpriteTrail {
        length: f32,
        min_length: f32,
        max_length: f32,
    },
    /// Instances joined in order into one strip.
    Rope {
        subdivision: u32,
    },
    /// Each particle drags a strip through [`Simulation::trail_points`].
    RopeTrail {
        length: f32,
        segments: u32,
    },
}

/// When a child system emits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildKind {
    /// Runs on its own next to the parent.
    Static,
    /// Emits continuously from every live parent particle.
    Follow,
    /// Bursts where a parent particle is born.
    OnSpawn,
    /// Bursts where a parent particle dies.
    OnDeath,
}

/// A nested system driven by its parent.
#[derive(Debug, Clone)]
pub struct Child {
    pub kind: ChildKind,
    pub probability: f32,
    pub sim: Simulation,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum FrameMode {
    Sequence,
    Random,
    Once,
}

#[derive(Debug, Clone, Copy, Default)]
struct Particle {
    pos: [f32; 3],
    vel: [f32; 3],
    rot: [f32; 3],
    spin: [f32; 3],
    size0: f32,
    alpha0: f32,
    color0: [f32; 3],
    size: f32,
    alpha: f32,
    color: [f32; 3],
    age: f32,
    life: f32,
    seed: u64,
    pick: f32,
    trail_head: u16,
    trail_len: u16,
    trail_timer: f32,
}

#[derive(Debug, Clone, Copy)]
struct Event {
    death: bool,
    pos: [f32; 3],
}

#[derive(Debug, Clone)]
struct Scale {
    size: f32,
    speed: f32,
    life: f32,
    alpha: f32,
    brightness: f32,
    color: Option<[f32; 3]>,
}

/// A running particle system.
#[derive(Debug, Clone)]
pub struct Simulation {
    material: Option<String>,
    renderer: Renderer,
    emitters: Vec<EmitterRt>,
    inits: Vec<Init>,
    ops: Vec<Op>,
    /// `audioprocessing*` settings per initializer / operator, and their current gains.
    init_audio: Vec<Option<AudioResponse>>,
    op_audio: Vec<Option<AudioResponse>>,
    init_gain: Vec<f32>,
    op_gain: Vec<f32>,
    /// Spectrum per channel; `None` until [`Simulation::set_audio`] is called.
    audio: Option<Box<([f32; AUDIO_BANDS], [f32; AUDIO_BANDS])>>,
    moves: bool,
    spins: bool,
    cap: usize,
    rate_scale: f32,
    quality: f32,
    scale: Scale,
    particles: Vec<Particle>,
    instances: Vec<Instance>,
    trail_hist: Vec<[f32; 3]>,
    trail_out: Vec<[f32; 3]>,
    trail_segments: usize,
    trail_interval: f32,
    rng: Rng,
    time: f32,
    spawned: u64,
    cps: [[f32; 3]; CONTROL_POINTS],
    cp_offsets: [[f32; 3]; CONTROL_POINTS],
    cp_follow: [bool; CONTROL_POINTS],
    cp_start: usize,
    inherit_cps: bool,
    cursor: Option<[f32; 3]>,
    frames: u32,
    frame_mode: FrameMode,
    sequence_multiplier: f32,
    children: Vec<Child>,
    events: Vec<Event>,
    driven: bool,
    anchor: [f32; 3],
    xform: Option<[[f32; 3]; 3]>,
    /// System flag 1: particles live in scene space, the object only places the emitter.
    world_space: bool,
    unknown: Vec<String>,
}

/// Tuning that leaves a preset as authored.
pub fn neutral_tuning() -> ParticleTuning {
    ParticleTuning {
        count: 1.0,
        rate: 1.0,
        size: 1.0,
        speed: 1.0,
        lifetime: 1.0,
        alpha: 1.0,
        brightness: 1.0,
        color: None,
        control_points: BTreeMap::new(),
    }
}

/// Particle cap after the scene's `count` override and the user's quality (0..1).
/// The override may zero a system out; quality alone keeps at least one particle.
pub fn effective_cap(max_count: u32, count: f32, quality: f32) -> usize {
    let base = (max_count as f32 * finite_or(count, 1.0).max(0.0)).floor() as usize;
    let base = base.min(MAX_PARTICLES);
    if base == 0 {
        return 0;
    }
    ((base as f32 * finite_or(quality, 1.0).clamp(0.0, 1.0)).floor() as usize).max(1)
}

fn finite_or(v: f32, d: f32) -> f32 {
    if v.is_finite() { v } else { d }
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn mul(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

fn scaled(a: [f32; 3], s: f32) -> [f32; 3] {
    a.map(|x| x * s)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn transform(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [dot(m[0], v), dot(m[1], v), dot(m[2], v)]
}

/// Rows of `Rz * Ry * Rx * diag(scale)`, angles in degrees.
fn child_matrix(scale: [f32; 3], angles: [f32; 3]) -> Option<[[f32; 3]; 3]> {
    if scale == [1.0; 3] && angles == [0.0; 3] {
        return None;
    }
    let [x, y, z] = angles.map(f32::to_radians);
    let (sx, cx, sy, cy, sz, cz) = (x.sin(), x.cos(), y.sin(), y.cos(), z.sin(), z.cos());
    let r = [
        [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
        [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
        [-sy, cy * sx, cy * cx],
    ];
    Some(r.map(|row| mul(row, scale)))
}

fn skewed3(rng: &mut Rng, r: &modules::Range3) -> [f32; 3] {
    std::array::from_fn(|i| rng.skewed(r.min[i], r.max[i], r.exp))
}

struct SpawnCtx<'a> {
    cps: &'a [[f32; 3]; CONTROL_POINTS],
    time: f32,
    index: u64,
    offset: [f32; 3],
}

/// `gain` is the module's audio response (1 without audio).
fn apply_init(init: &Init, gain: f32, p: &mut Particle, rng: &mut Rng, c: &SpawnCtx) {
    match init {
        Init::Lifetime(r) => p.life = rng.skewed(r.min, r.max, r.exp),
        Init::Size(r) => p.size0 = rng.skewed(r.min, r.max, r.exp),
        Init::Alpha(r) => p.alpha0 = rng.skewed(r.min, r.max, r.exp),
        Init::Color(r) => {
            let t = rng.skewed(0.0, 1.0, r.exp);
            p.color0 = std::array::from_fn(|i| lerp(r.min[i], r.max[i], t));
        }
        Init::Hsv { h, s, v } => {
            p.color0 = hsv_to_rgb(
                rng.range(h[0], h[1]),
                rng.range(s[0], s[1]),
                rng.range(v[0], v[1]),
            )
        }
        Init::Velocity(r) => p.vel = add(p.vel, skewed3(rng, r)),
        Init::Rotation(r) => p.rot = skewed3(rng, r),
        Init::AngularVelocity(r) => p.spin = skewed3(rng, r),
        Init::TurbulentVelocity {
            speed,
            scale,
            timescale,
            phase,
        } => {
            let tt = (c.time + rng.range(phase[0], phase[1])) * timescale;
            let n = noise_vec3(add(scaled(p.pos, *scale), [tt, tt * 0.61, tt * 0.29]));
            let dir = normalize(n).unwrap_or_else(|| rng.direction());
            p.vel = add(p.vel, scaled(dir, rng.range(speed[0], speed[1]) * gain));
        }
        Init::PositionOffset(r) => p.pos = add(p.pos, skewed3(rng, r)),
        Init::SequenceAround {
            count,
            cp,
            speed_min,
            speed_max,
            limit,
        } => {
            let a = limit.apply(c.index as f32 / count) * TAU;
            let (s, co) = a.sin_cos();
            let r = (c.offset[0] * c.offset[0] + c.offset[1] * c.offset[1]).sqrt();
            p.pos = add(c.cps[*cp], [co * r, s * r, c.offset[2]]);
            let v: [f32; 3] = std::array::from_fn(|i| rng.range(speed_min[i], speed_max[i]));
            p.vel = add(p.vel, [v[0] * co - v[1] * s, v[0] * s + v[1] * co, v[2]]);
        }
        Init::SequenceBetween {
            count,
            from,
            to,
            limit,
        } => {
            let span = (count - 1.0).max(1.0);
            // Repeat cycles over `count` slots so both end points are reached.
            let t = match limit {
                modules::Limit::Repeat => ((c.index as f32 % (span + 1.0)) / span).min(1.0),
                _ => limit.apply(c.index as f32 / span),
            };
            let (a, b) = (c.cps[*from], c.cps[*to]);
            p.pos = add(std::array::from_fn(|i| lerp(a[i], b[i], t)), c.offset);
        }
    }
}

/// Per-particle constant for operator `k`, slot `s`.
fn pconst(p: &Particle, k: usize, s: u64) -> f32 {
    hash_unit(p.seed, (k as u64) << 8 | s)
}

fn oscillate(o: &modules::Osc, p: &Particle, k: usize, axis: u64, age: f32) -> f32 {
    let freq = lerp(o.freq[0], o.freq[1], pconst(p, k, 0));
    let phase = lerp(o.phase[0], o.phase[1], pconst(p, k, 1 + axis));
    (TAU * freq * age + phase).sin()
}

struct OpCtx<'a> {
    cps: &'a [[f32; 3]; CONTROL_POINTS],
    time: f32,
}

/// `gain` is the module's audio response (1 without audio).
fn apply_op(op: &Op, gain: f32, k: usize, p: &mut Particle, dt: f32, t: f32, c: &OpCtx) {
    match op {
        Op::Movement { gravity, drag } => {
            p.vel = scaled(add(p.vel, scaled(*gravity, dt)), (1.0 - drag * dt).max(0.0));
        }
        Op::AngularMovement { force, drag } => {
            p.spin = scaled(add(p.spin, scaled(*force, dt)), (1.0 - drag * dt).max(0.0));
        }
        Op::AlphaFade { fade_in, fade_out } => {
            if *fade_in > 0.0 && t < *fade_in {
                p.alpha *= t / fade_in;
            }
            if *fade_out > 0.0 && t > 1.0 - fade_out {
                p.alpha *= ((1.0 - t) / fade_out).max(0.0);
            }
        }
        Op::SizeChange(ch) => p.size *= ch.at(t)[0],
        Op::AlphaChange(ch) => p.alpha *= ch.at(t)[0],
        Op::ColorChange(ch) => p.color = mul(p.color, ch.at(t)),
        Op::OscillateAlpha(o) => {
            p.alpha *= lerp(
                o.scale[0],
                o.scale[1],
                0.5 + 0.5 * oscillate(o, p, k, 0, p.age),
            )
        }
        Op::OscillateSize(o) => {
            p.size *= lerp(
                o.scale[0],
                o.scale[1],
                0.5 + 0.5 * oscillate(o, p, k, 0, p.age),
            )
        }
        Op::OscillatePosition { osc, mask } => {
            let amp = lerp(osc.scale[0], osc.scale[1], pconst(p, k, 7));
            let prev = (p.age - dt).max(0.0);
            // Move by the change in offset so the base path never drifts.
            let delta: [f32; 3] = std::array::from_fn(|i| {
                let i64_ = i as u64;
                mask[i]
                    * amp
                    * (oscillate(osc, p, k, i64_, p.age) - oscillate(osc, p, k, i64_, prev))
            });
            p.pos = add(p.pos, delta);
        }
        Op::Turbulence {
            scale,
            timescale,
            speed,
            phase,
            mask,
        } => {
            let speed = lerp(speed[0], speed[1], pconst(p, k, 2));
            let tt = (c.time + lerp(phase[0], phase[1], pconst(p, k, 3))) * timescale;
            let n = noise_vec3(add(scaled(p.pos, *scale), [tt, tt * 0.61, tt * 0.29]));
            p.vel = add(p.vel, scaled(mul(n, *mask), speed * gain * dt));
        }
        Op::Vortex {
            axis,
            offset,
            cp,
            inner,
            outer,
        } => {
            let r = sub(p.pos, add(c.cps[*cp], *offset));
            let rp = sub(r, scaled(*axis, dot(r, *axis)));
            let d = length(rp);
            if let Some(tangent) = normalize(cross(*axis, rp)) {
                let s = if d <= inner[0] {
                    inner[1]
                } else if d >= outer[0] {
                    outer[1]
                } else {
                    lerp(inner[1], outer[1], (d - inner[0]) / (outer[0] - inner[0]))
                };
                p.vel = add(p.vel, scaled(tangent, s * gain * dt));
            }
        }
        Op::Attract {
            cp,
            origin,
            scale,
            threshold,
        } => {
            let d = sub(add(c.cps[*cp], *origin), p.pos);
            let l = length(d);
            if l < *threshold && l > 1e-4 {
                p.vel = add(p.vel, scaled(d, scale * dt / l));
            }
        }
        Op::CapVelocity { max } => {
            let l = length(p.vel);
            if l > *max {
                p.vel = scaled(p.vel, max / l);
            }
        }
        Op::Remap(r) => remap(r, k, p, t),
    }
}

fn remap(r: &Remap, k: usize, p: &mut Particle, t: f32) {
    let x = match r.input {
        RemapIn::LifeFraction => t,
        RemapIn::Age => p.age,
        RemapIn::Speed => length(p.vel),
    };
    let span = r.in_range[1] - r.in_range[0];
    let x = if span.abs() > 1e-6 {
        (x - r.in_range[0]) / span
    } else {
        x
    };
    let salt = pconst(p, k, 4) * 97.0;
    let v: [f32; 3] = std::array::from_fn(|i| {
        let y = match r.func {
            RemapFn::Linear => x.clamp(0.0, 1.0),
            RemapFn::Sine => 0.5 + 0.5 * (TAU * x * r.in_scale).sin(),
            RemapFn::Noise => 0.5 + 0.5 * noise3([x * r.in_scale, salt, i as f32 * 17.31]),
            RemapFn::Fbm => 0.5 + 0.5 * fbm3([x * r.in_scale, salt, i as f32 * 17.31]),
        };
        lerp(r.out_min[i], r.out_max[i], y)
    });
    let vec = |cur: [f32; 3]| match r.op {
        RemapOp::Set => v,
        RemapOp::Add => add(cur, v),
        RemapOp::Multiply => mul(cur, v),
    };
    let one = |cur: f32| match r.op {
        RemapOp::Set => v[0],
        RemapOp::Add => cur + v[0],
        RemapOp::Multiply => cur * v[0],
    };
    match r.output {
        RemapOut::Velocity => p.vel = vec(p.vel),
        RemapOut::Speed => {
            let l = length(p.vel);
            if let Some(dir) = normalize(p.vel) {
                p.vel = scaled(dir, one(l));
            }
        }
        RemapOut::Size => p.size = one(p.size),
        RemapOut::Alpha => p.alpha = one(p.alpha),
        RemapOut::Color => p.color = vec(p.color),
        RemapOut::Rotation => p.rot = vec(p.rot),
        RemapOut::AngularVelocity => p.spin = vec(p.spin),
    }
}

impl Simulation {
    /// Builds a simulation and pre-runs the preset's `starttime`.
    ///
    /// `load` resolves child preset paths (`particles/x.json`); unresolved
    /// children are listed in [`Simulation::unknown_modules`]. `quality` (0..1)
    /// scales particle counts and emission rates.
    pub fn new(
        system: &ParticleSystem,
        tuning: &ParticleTuning,
        seed: u64,
        quality: f32,
        load: &mut dyn FnMut(&str) -> Option<ParticleSystem>,
    ) -> Simulation {
        let mut sim = Simulation::build(system, tuning, seed, quality, load, 0, None);
        let mut left = finite_or(system.start_time, 0.0).clamp(0.0, MAX_PREWARM_SECONDS);
        while left > 0.0 {
            let dt = left.min(1.0 / 30.0);
            sim.step(dt);
            left -= dt;
        }
        sim
    }

    fn build(
        sys: &ParticleSystem,
        tuning: &ParticleTuning,
        seed: u64,
        quality: f32,
        load: &mut dyn FnMut(&str) -> Option<ParticleSystem>,
        depth: u32,
        max_override: Option<u32>,
    ) -> Simulation {
        let mut unknown = Vec::new();
        let emitters = sys
            .emitters
            .iter()
            .map(|e| {
                let (rt, u) = modules::emitter(e);
                unknown.extend(u);
                rt
            })
            .collect();
        let mut inits = Vec::new();
        let mut init_audio = Vec::new();
        for m in &sys.initializers {
            match modules::initializer(m) {
                Some(i) => {
                    inits.push(i);
                    init_audio.push(modules::audio_response(&m.params));
                }
                None => unknown.push(format!("initializer:{}", m.name)),
            }
        }
        let mut ops = Vec::new();
        let mut op_audio = Vec::new();
        for m in &sys.operators {
            match modules::operator(m) {
                Some(o) => {
                    ops.push(o);
                    op_audio.push(modules::audio_response(&m.params));
                }
                None => unknown.push(format!("operator:{}", m.name)),
            }
        }
        let mut renderer = None;
        for m in &sys.renderers {
            let f = |k: &str, d: f32| m.f32(k).filter(|v| v.is_finite()).unwrap_or(d);
            let r = match m.name.as_str() {
                "sprite" => Renderer::Sprite,
                "spritetrail" => Renderer::SpriteTrail {
                    length: f("length", 0.05),
                    min_length: f("minlength", 0.0),
                    max_length: f("maxlength", 10.0),
                },
                "rope" => Renderer::Rope {
                    subdivision: f("subdivision", 0.0).clamp(0.0, 64.0) as u32,
                },
                "ropetrail" => Renderer::RopeTrail {
                    length: f("length", 0.2).max(1e-3),
                    segments: f("segments", 8.0).clamp(1.0, 64.0) as u32,
                },
                _ => {
                    unknown.push(format!("renderer:{}", m.name));
                    continue;
                }
            };
            renderer.get_or_insert(r);
        }
        let renderer = renderer.unwrap_or(Renderer::Sprite);
        let (trail_segments, trail_interval) = match renderer {
            Renderer::RopeTrail { length, segments } => {
                (segments as usize, length / segments as f32)
            }
            _ => (0, 0.0),
        };

        let cap = effective_cap(max_override.unwrap_or(sys.max_count), tuning.count, quality);
        let mut cp_offsets = [[0.0; 3]; CONTROL_POINTS];
        let mut cp_follow = [false; CONTROL_POINTS];
        for c in &sys.control_points {
            if let Ok(i) = usize::try_from(c.id)
                && i < CONTROL_POINTS
            {
                cp_offsets[i] = c.offset;
                cp_follow[i] = c.flags & 1 != 0;
            }
        }
        for (&i, &pos) in &tuning.control_points {
            if let Some(slot) = cp_offsets.get_mut(i as usize) {
                *slot = pos;
            }
        }

        let mut rng = Rng::new(seed);
        let mut children = Vec::new();
        for (n, c) in sys.children.iter().enumerate() {
            if depth >= MAX_CHILD_DEPTH {
                unknown.push(format!("child-too-deep:{}", c.path));
                continue;
            }
            let Some(child_sys) = load(&c.path) else {
                unknown.push(format!("child-missing:{}", c.path));
                continue;
            };
            let kind = match c.kind.as_deref() {
                Some("eventfollow") => ChildKind::Follow,
                Some("eventspawn") => ChildKind::OnSpawn,
                Some("eventdeath") => ChildKind::OnDeath,
                _ => ChildKind::Static,
            };
            let probability = finite_or(c.probability, 1.0).clamp(0.0, 1.0);
            if kind == ChildKind::Static && rng.unit() >= probability {
                continue;
            }
            let child_seed = mix64(seed ^ (n as u64 + 1).wrapping_mul(0x9e37_79b9));
            let max = c.max_count.filter(|&m| m > 0);
            let mut sim = Simulation::build(
                &child_sys,
                tuning,
                child_seed,
                quality,
                load,
                depth + 1,
                max,
            );
            sim.driven = kind != ChildKind::Static;
            sim.anchor = c.origin;
            sim.xform = child_matrix(c.scale, c.angles);
            sim.inherit_cps = true;
            sim.cp_start = c.control_point_start.clamp(0, CONTROL_POINTS as i64 - 1) as usize;
            unknown.extend(sim.unknown.iter().cloned());
            children.push(Child {
                kind,
                probability,
                sim,
            });
        }
        let wants_events = children
            .iter()
            .any(|c| matches!(c.kind, ChildKind::OnSpawn | ChildKind::OnDeath));

        let q = finite_or(quality, 1.0).clamp(0.0, 1.0);
        Simulation {
            material: sys.material.clone(),
            renderer,
            emitters,
            moves: ops.iter().any(|o| matches!(o, Op::Movement { .. })),
            spins: ops.iter().any(|o| matches!(o, Op::AngularMovement { .. })),
            init_gain: vec![1.0; inits.len()],
            op_gain: vec![1.0; ops.len()],
            inits,
            ops,
            init_audio,
            op_audio,
            audio: None,
            cap,
            rate_scale: finite_or(tuning.rate, 1.0).max(0.0) * q,
            quality: q,
            scale: Scale {
                size: finite_or(tuning.size, 1.0),
                speed: finite_or(tuning.speed, 1.0),
                life: finite_or(tuning.lifetime, 1.0).max(0.0),
                alpha: finite_or(tuning.alpha, 1.0),
                brightness: finite_or(tuning.brightness, 1.0),
                color: tuning.color,
            },
            particles: Vec::with_capacity(cap),
            instances: Vec::with_capacity(cap),
            trail_hist: vec![[0.0; 3]; cap * trail_segments],
            trail_out: Vec::with_capacity(if trail_segments > 0 {
                cap * (trail_segments + 1)
            } else {
                0
            }),
            trail_segments,
            trail_interval,
            rng,
            time: 0.0,
            spawned: 0,
            cps: cp_offsets,
            cp_offsets,
            cp_follow,
            cp_start: 0,
            inherit_cps: false,
            cursor: None,
            frames: 1,
            frame_mode: match sys.animation_mode.as_deref() {
                Some("randomframe") => FrameMode::Random,
                Some("once") => FrameMode::Once,
                _ => FrameMode::Sequence,
            },
            sequence_multiplier: finite_or(sys.sequence_multiplier, 1.0),
            children,
            events: Vec::with_capacity(if wants_events { cap * 2 } else { 0 }),
            driven: false,
            anchor: [0.0; 3],
            xform: None,
            world_space: sys.flags & 1 != 0,
            unknown,
        }
    }

    /// Advances by `dt` seconds (clamped to 0..0.25).
    pub fn step(&mut self, dt: f32) {
        self.update_gains();
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.25)
        } else {
            0.0
        };
        if !self.inherit_cps {
            for i in 0..CONTROL_POINTS {
                self.cps[i] = match (self.cp_follow[i], self.cursor) {
                    (true, Some(c)) => add(c, self.cp_offsets[i]),
                    _ => self.cp_offsets[i],
                };
            }
        }
        self.events.clear();
        if !self.driven {
            self.emit(dt);
        }
        self.update(dt);
        self.time += dt;
        self.drive_children(dt);
        self.write_output();
    }

    /// Recomputes audio gains from the latest spectrum; silence until audio is set, as with no sound playing.
    fn update_gains(&mut self) {
        const SILENCE: [f32; AUDIO_BANDS] = [0.0; AUDIO_BANDS];
        let (l, r) = self.audio.as_deref().map_or((&SILENCE, &SILENCE), |a| (&a.0, &a.1));
        let gain = |x: &Option<AudioResponse>| x.map_or(1.0, |x| x.gain(l, r));
        for e in &mut self.emitters {
            e.gain = gain(&e.audio);
        }
        for (g, a) in self.init_gain.iter_mut().zip(&self.init_audio) {
            *g = gain(a);
        }
        for (g, a) in self.op_gain.iter_mut().zip(&self.op_audio) {
            *g = gain(a);
        }
    }

    fn emit(&mut self, dt: f32) {
        for i in 0..self.emitters.len() {
            let e = &mut self.emitters[i];
            let t = self.time - e.delay;
            if t + dt <= 0.0 {
                continue;
            }
            let mut n = 0;
            if !e.fired {
                e.fired = true;
                n += burst_count(e.burst, self.quality);
            }
            if e.duration <= 0.0 || t < e.duration {
                e.accum += e.rate * e.gain * self.rate_scale * dt;
                let whole = e.accum.floor();
                e.accum -= whole;
                n += whole as u32;
            }
            let anchor = match e.control_point {
                Some(c) => add(self.anchor, self.cps[c]),
                None => self.anchor,
            };
            for _ in 0..n {
                if !self.spawn(i, anchor) {
                    break;
                }
            }
        }
    }

    /// Continuous emission from a moving point (follow children).
    fn emit_follow(&mut self, at: [f32; 3], dt: f32) {
        for i in 0..self.emitters.len() {
            let n = self
                .rng
                .round_stochastic(self.emitters[i].rate * self.emitters[i].gain * self.rate_scale * dt);
            for _ in 0..n {
                if !self.spawn(i, add(at, self.anchor)) {
                    return;
                }
            }
        }
    }

    /// One-off burst at a point (spawn/death children): each emitter's
    /// instantaneous count, or one particle for rate-only emitters.
    fn burst_at(&mut self, at: [f32; 3]) {
        for i in 0..self.emitters.len() {
            let n = burst_count(self.emitters[i].burst.max(1), self.quality);
            for _ in 0..n {
                if !self.spawn(i, add(at, self.anchor)) {
                    return;
                }
            }
        }
    }

    fn spawn(&mut self, ei: usize, anchor: [f32; 3]) -> bool {
        if self.particles.len() >= self.cap {
            return false;
        }
        let e = &self.emitters[ei];
        let rng = &mut self.rng;
        let mut off = match e.shape {
            Shape::Box => std::array::from_fn(|a| {
                let m = rng.range(e.dmin[a], e.dmax[a]);
                (if rng.unit() < 0.5 { -m } else { m }) * e.directions[a]
            }),
            Shape::Sphere => {
                let r = rng.range(e.dmin[0], e.dmax[0]);
                // a flat shell stays a ring: pick the direction in the xy plane, not a 3D one squashed onto it
                let dir = if e.directions[2] == 0.0 {
                    let a = rng.range(0.0, std::f32::consts::TAU);
                    [a.cos(), a.sin(), 0.0]
                } else {
                    rng.direction()
                };
                mul(scaled(dir, r), e.directions)
            }
            Shape::Point => [0.0; 3],
        };
        let signed = |v: [f32; 3]| -> [f32; 3] {
            std::array::from_fn(|a| {
                if e.sign[a] == 0.0 {
                    v[a]
                } else {
                    v[a].abs() * e.sign[a]
                }
            })
        };
        off = signed(off);
        let mut vel = [0.0; 3];
        if let Some([lo, hi]) = e.speed {
            let dir = match normalize(off) {
                Some(d) => d,
                None => {
                    normalize(signed(mul(rng.direction(), e.directions))).unwrap_or([0.0, 1.0, 0.0])
                }
            };
            vel = scaled(dir, rng.range(lo, hi));
        }
        if let Some(m) = &self.xform {
            off = transform(m, off);
        }
        let mut p = Particle {
            pos: add(add(anchor, e.origin), off),
            vel,
            size0: 20.0,
            alpha0: 1.0,
            color0: [1.0; 3],
            life: 1.0,
            seed: rng.next_u64(),
            pick: rng.unit(),
            ..Particle::default()
        };
        let ctx = SpawnCtx {
            cps: &self.cps,
            time: self.time,
            index: self.spawned,
            offset: off,
        };
        for (init, gain) in self.inits.iter().zip(&self.init_gain) {
            apply_init(init, *gain, &mut p, rng, &ctx);
        }
        let s = &self.scale;
        if let Some(m) = &self.xform {
            p.vel = transform(m, p.vel);
        }
        p.vel = scaled(p.vel, s.speed);
        p.life = (p.life * s.life).max(1e-3);
        p.size0 *= s.size;
        p.alpha0 *= s.alpha;
        p.color0 = scaled(s.color.unwrap_or(p.color0), s.brightness);
        p.size = p.size0;
        p.alpha = p.alpha0;
        p.color = p.color0;
        if self.events.len() < self.events.capacity() {
            self.events.push(Event {
                death: false,
                pos: p.pos,
            });
        }
        self.particles.push(p);
        self.spawned += 1;
        true
    }

    fn update(&mut self, dt: f32) {
        let ctx = OpCtx {
            cps: &self.cps,
            time: self.time,
        };
        let seg = self.trail_segments;
        let mut w = 0;
        for r in 0..self.particles.len() {
            let mut p = self.particles[r];
            p.age += dt;
            if p.age >= p.life {
                if self.events.len() < self.events.capacity() {
                    self.events.push(Event {
                        death: true,
                        pos: p.pos,
                    });
                }
                continue;
            }
            let t = p.age / p.life;
            p.size = p.size0;
            p.alpha = p.alpha0;
            p.color = p.color0;
            for (k, (op, gain)) in self.ops.iter().zip(&self.op_gain).enumerate() {
                apply_op(op, *gain, k, &mut p, dt, t, &ctx);
            }
            if self.moves {
                p.pos = add(p.pos, scaled(p.vel, dt));
            }
            if self.spins {
                p.rot = add(p.rot, scaled(p.spin, dt));
            }
            if seg > 0 {
                if r != w {
                    self.trail_hist.copy_within(r * seg..(r + 1) * seg, w * seg);
                }
                p.trail_timer += dt;
                if p.trail_timer >= self.trail_interval || p.trail_len == 0 {
                    p.trail_timer = 0.0;
                    self.trail_hist[w * seg + p.trail_head as usize] = p.pos;
                    p.trail_head = ((p.trail_head as usize + 1) % seg) as u16;
                    p.trail_len = (p.trail_len + 1).min(seg as u16);
                }
            }
            self.particles[w] = p;
            w += 1;
        }
        self.particles.truncate(w);
    }

    fn drive_children(&mut self, dt: f32) {
        let Simulation {
            children,
            particles,
            events,
            rng,
            cps,
            ..
        } = self;
        for (n, child) in children.iter_mut().enumerate() {
            let sim = &mut child.sim;
            for i in 0..CONTROL_POINTS {
                sim.cps[i] = cps[(sim.cp_start + i).min(CONTROL_POINTS - 1)];
            }
            match child.kind {
                ChildKind::Static => {}
                ChildKind::Follow => {
                    for p in particles.iter() {
                        if hash_unit(p.seed, 0xc41d + n as u64) < child.probability {
                            sim.emit_follow(p.pos, dt);
                        }
                    }
                }
                ChildKind::OnSpawn | ChildKind::OnDeath => {
                    let death = child.kind == ChildKind::OnDeath;
                    for e in events.iter().filter(|e| e.death == death) {
                        if rng.unit() < child.probability {
                            sim.burst_at(e.pos);
                        }
                    }
                }
            }
            sim.step(dt);
        }
    }

    fn write_output(&mut self) {
        self.instances.clear();
        self.trail_out.clear();
        let frames = self.frames.max(1) as f32;
        let seg = self.trail_segments;
        for (slot, p) in self.particles.iter().enumerate() {
            let t = (p.age / p.life).clamp(0.0, 1.0);
            let f = match self.frame_mode {
                FrameMode::Random => p.pick,
                FrameMode::Once => t,
                FrameMode::Sequence => (t * self.sequence_multiplier).rem_euclid(1.0),
            };
            self.instances.push(Instance {
                position: p.pos,
                size: p.size.max(0.0),
                color: [p.color[0], p.color[1], p.color[2], p.alpha.clamp(0.0, 1.0)],
                rotation: p.rot,
                frame: (f * frames).floor().min(frames - 1.0),
                velocity: p.vel,
                age: t,
            });
            if seg > 0 {
                self.trail_out.push(p.pos);
                let hist = &self.trail_hist[slot * seg..(slot + 1) * seg];
                let len = p.trail_len as usize;
                let mut last = p.pos;
                for j in 0..seg {
                    if j < len {
                        last = hist[(p.trail_head as usize + seg - 1 - j) % seg];
                    }
                    self.trail_out.push(last);
                }
            }
        }
    }

    /// This frame's particles, in spawn order.
    pub fn instances(&self) -> &[Instance] {
        &self.instances
    }

    /// Rope-trail points: [`Simulation::trail_stride`] points per instance,
    /// newest (the particle itself) first. Empty for other renderers.
    pub fn trail_points(&self) -> &[[f32; 3]] {
        &self.trail_out
    }

    /// Points per particle in [`Simulation::trail_points`] (0 when there are no trails).
    pub fn trail_stride(&self) -> usize {
        if self.trail_segments == 0 {
            0
        } else {
            self.trail_segments + 1
        }
    }

    pub fn renderer(&self) -> &Renderer {
        &self.renderer
    }

    pub fn material(&self) -> Option<&str> {
        self.material.as_deref()
    }

    pub fn children(&self) -> &[Child] {
        &self.children
    }

    pub fn children_mut(&mut self) -> &mut [Child] {
        &mut self.children
    }

    /// Most particles alive at once.
    pub fn capacity(&self) -> usize {
        self.cap
    }

    pub fn live(&self) -> usize {
        self.particles.len()
    }

    /// Seconds simulated, including the start-time pre-run.
    pub fn time(&self) -> f32 {
        self.time
    }

    /// `kind:name` of every module (here and in children) we could not simulate.
    pub fn unknown_modules(&self) -> &[String] {
        &self.unknown
    }

    /// For a scene-space system (flag 1), takes the object's linear transform (rows of the
    /// matrix mapping particle space to the scene) to apply to emission only, and returns true:
    /// the caller then draws it without the object's rotation and scale, so sizes, speeds and
    /// operator distances stay in scene units. Returns false for an object-space system.
    pub fn place_in_scene(&mut self, linear: [[f32; 3]; 3]) -> bool {
        if self.world_space {
            self.xform = Some(linear);
        }
        self.world_space
    }

    /// Cursor in particle space; control points flagged to follow it track it.
    pub fn set_cursor(&mut self, cursor: Option<[f32; 3]>) {
        self.cursor = cursor;
    }

    /// Moves control point `id` (ignored when out of range).
    pub fn set_control_point(&mut self, id: usize, pos: [f32; 3]) {
        if let Some(slot) = self.cp_offsets.get_mut(id) {
            *slot = pos;
        }
    }

    /// Current control point positions.
    pub fn control_points(&self) -> &[[f32; 3]; CONTROL_POINTS] {
        &self.cps
    }

    /// Feeds the audio spectrum (any number of bins per channel, 0..1, low frequencies first).
    /// Modules with `audioprocessing*` keys follow it from the next step; until the first call
    /// they hear silence. Child systems get the same spectrum.
    pub fn set_audio(&mut self, left: &[f32], right: &[f32]) {
        fn bands(src: &[f32]) -> [f32; AUDIO_BANDS] {
            std::array::from_fn(|i| {
                let (a, b) = (i * src.len() / AUDIO_BANDS, ((i + 1) * src.len() / AUDIO_BANDS).max(i * src.len() / AUDIO_BANDS + 1));
                let part = src.get(a..b.min(src.len())).unwrap_or(&[]);
                if part.is_empty() { 0.0 } else { part.iter().map(|v| finite_or(*v, 0.0)).sum::<f32>() / part.len() as f32 }
            })
        }
        let spectrum = (bands(left), bands(right));
        match &mut self.audio {
            Some(a) => **a = spectrum,
            None => self.audio = Some(Box::new(spectrum)),
        }
        for c in &mut self.children {
            c.sim.set_audio(left, right);
        }
    }

    /// Frames in the material's sprite sheet; frame indices stay below it.
    pub fn set_sprite_frames(&mut self, frames: u32) {
        self.frames = frames.max(1);
    }

    /// Total reserved buffer slots, children included. Constant once running:
    /// a change means something allocated.
    pub fn buffer_capacity(&self) -> usize {
        self.particles.capacity()
            + self.instances.capacity()
            + self.trail_hist.capacity()
            + self.trail_out.capacity()
            + self.events.capacity()
            + self
                .children
                .iter()
                .map(|c| c.sim.buffer_capacity())
                .sum::<usize>()
    }
}

fn burst_count(burst: u32, quality: f32) -> u32 {
    if burst == 0 {
        0
    } else {
        ((burst as f32 * quality).ceil() as u32).max(1)
    }
}
