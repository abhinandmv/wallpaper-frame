//! Preset modules compiled once into plain enums, so the per-frame loop never
//! looks at JSON.

use serde_json::{Map, Value};
use wf_scene::{Emitter, EmitterShape, Module, number, numbers, text, vector};

type Params = Map<String, Value>;

fn f(m: &Params, k: &str, d: f32) -> f32 {
    m.get(k)
        .and_then(number)
        .filter(|v| v.is_finite())
        .unwrap_or(d)
}

fn v3(m: &Params, k: &str, d: [f32; 3]) -> [f32; 3] {
    m.get(k)
        .and_then(|v| vector(v, d))
        .filter(|v| v.iter().all(|x| x.is_finite()))
        .unwrap_or(d)
}

/// Like [`v3`] but a lone number means the z component (screen-plane spin).
fn v3z(m: &Params, k: &str, d: [f32; 3]) -> [f32; 3] {
    match m.get(k).map(numbers) {
        Some(n) if n.len() == 1 && n[0].is_finite() => [0.0, 0.0, n[0]],
        _ => v3(m, k, d),
    }
}

fn cp(m: &Params, k: &str, d: usize) -> usize {
    (f(m, k, d as f32).max(0.0) as usize).min(crate::CONTROL_POINTS - 1)
}

/// Audio bands the simulation keeps per channel.
pub const AUDIO_BANDS: usize = 16;

/// How a module follows the audio spectrum (`audioprocessing*` keys).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioResponse {
    /// 1 = left, 2 = right, anything else = both channels averaged.
    pub channel: u8,
    /// Inclusive band range, 0..AUDIO_BANDS.
    pub bands: [usize; 2],
    /// The thresholded level is raised to this power (sharper peaks above 1).
    pub exponent: f32,
    /// Input thresholds: levels at or below the first give 0, at or above the second 1.
    pub bounds: [f32; 2],
}

impl AudioResponse {
    /// The gain for the current spectrum (`left`, `right` hold AUDIO_BANDS values in 0..1).
    pub fn gain(&self, left: &[f32; AUDIO_BANDS], right: &[f32; AUDIO_BANDS]) -> f32 {
        let [a, b] = self.bands;
        let band = |i: usize| match self.channel {
            1 => left[i],
            2 => right[i],
            _ => 0.5 * (left[i] + right[i]),
        };
        let level = (a..=b).map(band).sum::<f32>() / (b - a + 1) as f32;
        // bounds are input thresholds, as in the engine's audio shaders: a "0.9 1" emitter
        // only fires on peaks
        let [lo, hi] = self.bounds;
        let t = if hi > lo { ((level - lo) / (hi - lo)).clamp(0.0, 1.0) } else { f32::from(u8::from(level >= lo)) };
        (t * t * (3.0 - 2.0 * t)).powf(self.exponent.max(1e-3))
    }
}

/// `None` unless the module asks for audio (`audioprocessingmode` present and not 0).
pub(crate) fn audio_response(m: &Params) -> Option<AudioResponse> {
    let mode = f(m, "audioprocessingmode", 0.0);
    if mode <= 0.0 {
        return None;
    }
    let last = (AUDIO_BANDS - 1) as f32;
    let (has_start, has_end) = (m.contains_key("audioprocessingfrequencystart"), m.contains_key("audioprocessingfrequencyend"));
    let start = f(m, "audioprocessingfrequencystart", 0.0).clamp(0.0, last);
    // no range given: the whole spectrum; only a start: that one band
    let end = match (has_start, has_end) {
        (_, true) => f(m, "audioprocessingfrequencyend", 0.0).clamp(0.0, last),
        (true, false) => start,
        (false, false) => last,
    };
    let bounds = m.get("audioprocessingbounds").map(numbers).unwrap_or_default();
    let bounds = match bounds.as_slice() {
        [lo, hi, ..] if lo.is_finite() && hi.is_finite() => [*lo, *hi],
        _ => [0.0, 1.0],
    };
    Some(AudioResponse {
        channel: mode as u8,
        bands: [start.min(end) as usize, start.max(end) as usize],
        exponent: f(m, "audioprocessingexponent", 1.0),
        bounds,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shape {
    Box,
    Sphere,
    /// Shapes we do not know spawn at the origin.
    Point,
}

#[derive(Debug, Clone)]
pub(crate) struct EmitterRt {
    pub shape: Shape,
    pub origin: [f32; 3],
    pub directions: [f32; 3],
    pub dmin: [f32; 3],
    pub dmax: [f32; 3],
    pub sign: [f32; 3],
    pub speed: Option<[f32; 2]>,
    pub rate: f32,
    pub burst: u32,
    pub duration: f32,
    pub delay: f32,
    pub control_point: Option<usize>,
    pub accum: f32,
    pub fired: bool,
    pub audio: Option<AudioResponse>,
    /// Current audio gain on `rate` (1 without audio).
    pub gain: f32,
}

pub(crate) fn emitter(e: &Emitter) -> (EmitterRt, Option<String>) {
    let p = &e.params;
    let (shape, unknown) = match &e.shape {
        EmitterShape::Box => (Shape::Box, None),
        EmitterShape::Sphere => (Shape::Sphere, None),
        EmitterShape::Other(n) => (Shape::Point, Some(format!("emitter:{n}"))),
    };
    let speed = (p.contains_key("speedmin") || p.contains_key("speedmax")).then(|| {
        let max = f(p, "speedmax", 0.0);
        [f(p, "speedmin", max.min(0.0)), max]
    });
    let rt = EmitterRt {
        shape,
        origin: e.origin,
        directions: e.directions,
        dmin: e.distance_min,
        dmax: e.distance_max,
        // f32::signum(0.0) is 1.0, so zero (both directions) must be kept explicitly
        sign: v3(p, "sign", [0.0; 3]).map(|s| if s == 0.0 { 0.0 } else { s.signum() }),
        speed,
        rate: e.rate.max(0.0),
        burst: f(p, "instantaneous", 0.0).max(0.0) as u32,
        duration: f(p, "duration", 0.0),
        delay: f(p, "delay", 0.0).max(0.0),
        control_point: p
            .contains_key("controlpoint")
            .then(|| cp(p, "controlpoint", 0)),
        accum: 0.0,
        fired: false,
        audio: audio_response(p),
        gain: 1.0,
    };
    (rt, unknown)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Limit {
    Repeat,
    Mirror,
    Clamp,
}

impl Limit {
    pub fn apply(self, t: f32) -> f32 {
        match self {
            Limit::Repeat => t.rem_euclid(1.0),
            Limit::Mirror => 1.0 - ((t.rem_euclid(2.0)) - 1.0).abs(),
            Limit::Clamp => t.clamp(0.0, 1.0),
        }
    }
}

fn limit(m: &Params) -> Limit {
    match m.get("limitbehavior").and_then(text).as_deref() {
        Some("mirror") => Limit::Mirror,
        Some("clamp") => Limit::Clamp,
        _ => Limit::Repeat,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Range {
    pub min: f32,
    pub max: f32,
    pub exp: f32,
}

#[derive(Debug, Clone)]
pub(crate) struct Range3 {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub exp: f32,
}

fn range(m: &Params, min: f32, max: f32) -> Range {
    Range {
        min: f(m, "min", min),
        max: f(m, "max", max),
        exp: f(m, "exponent", 1.0),
    }
}

fn range3(m: &Params, min: [f32; 3], max: [f32; 3], z_only: bool) -> Range3 {
    let get = if z_only { v3z } else { v3 };
    Range3 {
        min: get(m, "min", min),
        max: get(m, "max", max),
        exp: f(m, "exponent", 1.0),
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Init {
    Lifetime(Range),
    Size(Range),
    Alpha(Range),
    /// Colours in 0..1, interpolated with one shared factor.
    Color(Range3),
    Hsv {
        h: [f32; 2],
        s: [f32; 2],
        v: [f32; 2],
    },
    Velocity(Range3),
    Rotation(Range3),
    AngularVelocity(Range3),
    TurbulentVelocity {
        speed: [f32; 2],
        scale: f32,
        timescale: f32,
        phase: [f32; 2],
    },
    PositionOffset(Range3),
    SequenceAround {
        count: f32,
        cp: usize,
        speed_min: [f32; 3],
        speed_max: [f32; 3],
        limit: Limit,
    },
    SequenceBetween {
        count: f32,
        from: usize,
        to: usize,
        limit: Limit,
    },
}

pub(crate) fn initializer(m: &Module) -> Option<Init> {
    let p = &m.params;
    Some(match m.name.as_str() {
        "lifetimerandom" => Init::Lifetime(range(p, 1.0, 2.0)),
        "sizerandom" => Init::Size(range(p, 20.0, 40.0)),
        "alpharandom" => Init::Alpha(range(p, 0.5, 1.0)),
        "colorrandom" => {
            let r = range3(p, [0.0; 3], [255.0; 3], false);
            Init::Color(Range3 {
                min: r.min.map(|c| c / 255.0),
                max: r.max.map(|c| c / 255.0),
                exp: r.exp,
            })
        }
        "hsvcolorrandom" => Init::Hsv {
            h: [f(p, "huemin", 0.0), f(p, "huemax", 1.0)],
            s: [f(p, "saturationmin", 0.0), f(p, "saturationmax", 1.0)],
            v: [f(p, "valuemin", 0.0), f(p, "valuemax", 1.0)],
        },
        "velocityrandom" => {
            Init::Velocity(range3(p, [-32.0, -32.0, 0.0], [32.0, 32.0, 0.0], false))
        }
        "rotationrandom" => {
            Init::Rotation(range3(p, [0.0; 3], [0.0, 0.0, std::f32::consts::TAU], true))
        }
        "angularvelocityrandom" => {
            Init::AngularVelocity(range3(p, [0.0, 0.0, -5.0], [0.0, 0.0, 5.0], true))
        }
        "turbulentvelocityrandom" => Init::TurbulentVelocity {
            speed: [f(p, "speedmin", 100.0), f(p, "speedmax", 250.0)],
            scale: f(p, "scale", 1.0),
            timescale: f(p, "timescale", 1.0),
            phase: [f(p, "phasemin", 0.0), f(p, "phasemax", 0.1)],
        },
        "positionoffsetrandom" => {
            let d = f(p, "distance", 0.0);
            Init::PositionOffset(range3(p, [-d; 3], [d; 3], false))
        }
        "mapsequencearoundcontrolpoint" => Init::SequenceAround {
            count: f(p, "count", 10.0).max(1e-3),
            cp: cp(p, "controlpoint", 0),
            speed_min: v3(p, "speedmin", [0.0; 3]),
            speed_max: v3(p, "speedmax", [0.0; 3]),
            limit: limit(p),
        },
        "mapsequencebetweencontrolpoints" => Init::SequenceBetween {
            count: f(p, "count", 10.0).max(1e-3),
            from: cp(p, "controlpointstart", 0),
            to: cp(p, "controlpointend", 1),
            limit: limit(p),
        },
        _ => return None,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct Change {
    pub start: f32,
    pub end: f32,
    pub from: [f32; 3],
    pub to: [f32; 3],
}

impl Change {
    /// Blend factor at life fraction `t`; an inverted window acts as a step.
    pub fn at(&self, t: f32) -> [f32; 3] {
        let k = if self.end > self.start {
            ((t - self.start) / (self.end - self.start)).clamp(0.0, 1.0)
        } else {
            f32::from(u8::from(t >= self.start))
        };
        std::array::from_fn(|i| self.from[i] + (self.to[i] - self.from[i]) * k)
    }
}

fn change(p: &Params, from: [f32; 3], to: [f32; 3]) -> Change {
    Change {
        start: f(p, "starttime", 0.0),
        end: f(p, "endtime", 1.0),
        from: v3(p, "startvalue", from),
        to: v3(p, "endvalue", to),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Osc {
    pub freq: [f32; 2],
    pub scale: [f32; 2],
    pub phase: [f32; 2],
}

fn osc(p: &Params, scale: [f32; 2]) -> Osc {
    Osc {
        freq: [f(p, "frequencymin", 0.0), f(p, "frequencymax", 10.0)],
        scale: [f(p, "scalemin", scale[0]), f(p, "scalemax", scale[1])],
        phase: [
            f(p, "phasemin", 0.0),
            f(p, "phasemax", std::f32::consts::TAU),
        ],
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RemapIn {
    LifeFraction,
    Age,
    Speed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RemapFn {
    Linear,
    Sine,
    Noise,
    Fbm,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RemapOut {
    Velocity,
    Speed,
    Size,
    Alpha,
    Color,
    Rotation,
    AngularVelocity,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RemapOp {
    Set,
    Add,
    Multiply,
}

#[derive(Debug, Clone)]
pub(crate) struct Remap {
    pub input: RemapIn,
    pub in_range: [f32; 2],
    pub func: RemapFn,
    pub in_scale: f32,
    pub output: RemapOut,
    pub out_min: [f32; 3],
    pub out_max: [f32; 3],
    pub op: RemapOp,
}

#[derive(Debug, Clone)]
pub(crate) enum Op {
    Movement {
        gravity: [f32; 3],
        drag: f32,
    },
    AngularMovement {
        force: [f32; 3],
        drag: f32,
    },
    AlphaFade {
        fade_in: f32,
        fade_out: f32,
    },
    SizeChange(Change),
    AlphaChange(Change),
    ColorChange(Change),
    OscillateAlpha(Osc),
    OscillateSize(Osc),
    OscillatePosition {
        osc: Osc,
        mask: [f32; 3],
    },
    Turbulence {
        scale: f32,
        timescale: f32,
        speed: [f32; 2],
        phase: [f32; 2],
        mask: [f32; 3],
    },
    Vortex {
        axis: [f32; 3],
        offset: [f32; 3],
        cp: usize,
        inner: [f32; 2],
        outer: [f32; 2],
    },
    Attract {
        cp: usize,
        origin: [f32; 3],
        scale: f32,
        threshold: f32,
    },
    CapVelocity {
        max: f32,
    },
    Remap(Remap),
}

pub(crate) fn operator(m: &Module) -> Option<Op> {
    let p = &m.params;
    Some(match m.name.as_str() {
        "movement" => Op::Movement {
            gravity: v3(p, "gravity", [0.0; 3]),
            drag: f(p, "drag", 0.0),
        },
        "angularmovement" => Op::AngularMovement {
            force: v3z(p, "force", [0.0; 3]),
            drag: f(p, "drag", 0.0),
        },
        "alphafade" => Op::AlphaFade {
            fade_in: f(p, "fadeintime", 0.5).clamp(0.0, 1.0),
            fade_out: f(p, "fadeouttime", 0.5).clamp(0.0, 1.0),
        },
        "sizechange" => Op::SizeChange(change(p, [1.0; 3], [0.0; 3])),
        "alphachange" => Op::AlphaChange(change(p, [1.0; 3], [0.0; 3])),
        "colorchange" => Op::ColorChange(change(p, [1.0; 3], [1.0; 3])),
        "oscillatealpha" => Op::OscillateAlpha(osc(p, [0.0, 1.0])),
        "oscillatesize" => Op::OscillateSize(osc(p, [0.8, 1.2])),
        "oscillateposition" => Op::OscillatePosition {
            osc: osc(p, [0.0, 10.0]),
            mask: v3(p, "mask", [1.0, 1.0, 0.0]),
        },
        "turbulence" => Op::Turbulence {
            scale: f(p, "scale", 0.01),
            timescale: f(p, "timescale", 1.0),
            speed: [f(p, "speedmin", 100.0), f(p, "speedmax", 250.0)],
            phase: [f(p, "phasemin", 0.0), f(p, "phasemax", 0.0)],
            mask: v3(p, "mask", [1.0, 1.0, 0.0]),
        },
        "vortex" => Op::Vortex {
            axis: normalize(v3(p, "axis", [0.0, 0.0, 1.0])).unwrap_or([0.0, 0.0, 1.0]),
            offset: v3(p, "offset", [0.0; 3]),
            cp: cp(p, "controlpoint", 0),
            inner: [f(p, "distanceinner", 0.0), f(p, "speedinner", 1000.0)],
            outer: [f(p, "distanceouter", 1000.0), f(p, "speedouter", 0.0)],
        },
        "controlpointattract" => Op::Attract {
            cp: cp(p, "controlpoint", 0),
            origin: v3(p, "origin", [0.0; 3]),
            scale: f(p, "scale", 100.0),
            threshold: f(p, "threshold", 128.0),
        },
        "capvelocity" => Op::CapVelocity {
            max: f(p, "maxspeed", 100.0).max(0.0),
        },
        "remapvalue" => Op::Remap(Remap {
            input: match p.get("input").and_then(text).as_deref() {
                Some("age") => RemapIn::Age,
                Some("speed" | "velocity") => RemapIn::Speed,
                _ => RemapIn::LifeFraction,
            },
            in_range: [f(p, "inputrangemin", 0.0), f(p, "inputrangemax", 1.0)],
            func: match p.get("transformfunction").and_then(text).as_deref() {
                Some("simplexnoise" | "noise") => RemapFn::Noise,
                Some("fbmnoise") => RemapFn::Fbm,
                Some("sine" | "sin") => RemapFn::Sine,
                _ => RemapFn::Linear,
            },
            in_scale: f(p, "transforminputscale", 1.0),
            output: match p.get("output").and_then(text).as_deref() {
                Some("speed") => RemapOut::Speed,
                Some("size") => RemapOut::Size,
                Some("alpha") => RemapOut::Alpha,
                Some("color") => RemapOut::Color,
                Some("rotation") => RemapOut::Rotation,
                Some("angularvelocity") => RemapOut::AngularVelocity,
                _ => RemapOut::Velocity,
            },
            out_min: v3(p, "outputrangemin", [0.0; 3]),
            out_max: v3(p, "outputrangemax", [1.0; 3]),
            op: match p.get("operation").and_then(text).as_deref() {
                Some("add") => RemapOp::Add,
                Some("multiply" | "mul") => RemapOp::Multiply,
                _ => RemapOp::Set,
            },
        }),
        _ => return None,
    })
}

pub(crate) fn normalize(v: [f32; 3]) -> Option<[f32; 3]> {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (l > 1e-6).then(|| v.map(|x| x / l))
}
