//! `physics3.json` pendulum chains (hair, clothes, accessories).
//!
//! Each setting reads parameters, turns them into a translation and tilt of
//! a chain root, simulates the chain at a fixed rate and writes particle
//! angles/offsets back to parameters, interpolating between fixed steps.

use serde::Deserialize;

use crate::moc::Parameter;

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct File {
    meta: Meta,
    physics_settings: Vec<SettingJson>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Meta {
    fps: Option<f32>,
    effective_forces: Forces,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Forces {
    gravity: Xy,
    wind: Xy,
}

impl Default for Forces {
    fn default() -> Self {
        Forces { gravity: Xy { x: 0.0, y: -1.0 }, wind: Xy::default() }
    }
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "PascalCase", default)]
struct Xy {
    x: f32,
    y: f32,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct SettingJson {
    input: Vec<InputJson>,
    output: Vec<OutputJson>,
    vertices: Vec<VertexJson>,
    normalization: NormJson,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Ref {
    id: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct InputJson {
    source: Ref,
    weight: f32,
    #[serde(rename = "Type")]
    kind: String,
    reflect: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct OutputJson {
    destination: Ref,
    vertex_index: usize,
    scale: f32,
    weight: f32,
    #[serde(rename = "Type")]
    kind: String,
    reflect: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct VertexJson {
    position: Xy,
    mobility: f32,
    delay: f32,
    acceleration: f32,
    radius: f32,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct NormJson {
    position: RangeJson,
    angle: RangeJson,
}

#[derive(Deserialize, Default, Clone, Copy, Debug)]
#[serde(rename_all = "PascalCase", default)]
struct RangeJson {
    minimum: f32,
    default: f32,
    maximum: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    X,
    Y,
    Angle,
}

fn kind(s: &str) -> Kind {
    match s {
        "X" => Kind::X,
        "Y" => Kind::Y,
        _ => Kind::Angle,
    }
}

#[derive(Clone, Debug)]
struct Input {
    param: usize,
    weight: f32,
    kind: Kind,
    sign: f32,
}

#[derive(Clone, Debug)]
struct Output {
    param: usize,
    vertex: usize,
    scale: f32,
    weight: f32,
    kind: Kind,
    sign: f32,
}

#[derive(Clone, Debug)]
struct Particle {
    pos: [f32; 2],
    vel: [f32; 2],
    mobility: f32,
    delay: f32,
    accel: f32,
    radius: f32,
}

#[derive(Clone, Debug)]
struct Chain {
    inputs: Vec<Input>,
    outputs: Vec<Output>,
    particles: Vec<Particle>,
    rest: Vec<Particle>,
    pos_range: RangeJson,
    angle_range: RangeJson,
    prev: Vec<f32>,
    cur: Vec<f32>,
}

/// A model's physics rig.
#[derive(Clone, Debug)]
pub struct Physics {
    chains: Vec<Chain>,
    /// Down direction in chain space (y down).
    gravity: [f32; 2],
    wind: [f32; 2],
    step: f32,
    acc: f32,
}

/// Most fixed steps run per update; longer stalls drop time instead.
const MAX_STEPS: usize = 8;

fn len(v: [f32; 2]) -> f32 {
    (v[0] * v[0] + v[1] * v[1]).sqrt()
}

/// Maps `v` from parameter range into the normalisation range.
fn normalize(v: f32, p: &Parameter, r: RangeJson) -> f32 {
    let (lo, hi) = (r.minimum.min(r.maximum), r.maximum.max(r.minimum));
    let d = r.default.clamp(lo, hi);
    let pd = p.default.clamp(p.min, p.max);
    let n = if v > pd {
        if p.max > pd { d + (v - pd) / (p.max - pd) * (hi - d) } else { d }
    } else if pd > p.min {
        d - (pd - v) / (pd - p.min) * (d - lo)
    } else {
        d
    };
    n.clamp(lo, hi)
}

impl Physics {
    pub fn from_json(text: &str, param_index: impl Fn(&str) -> Option<usize>) -> Result<Physics, String> {
        let f: File = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let g = f.meta.effective_forces.gravity;
        let gl = len([g.x, g.y]);
        let gravity = if gl > 0.0 { [g.x / gl, -g.y / gl] } else { [0.0, 1.0] };
        let w = f.meta.effective_forces.wind;
        let mut chains = Vec::new();
        for s in f.physics_settings {
            if s.vertices.len() < 2 {
                continue;
            }
            let inputs = s
                .input
                .iter()
                .filter_map(|i| {
                    Some(Input {
                        param: param_index(&i.source.id)?,
                        weight: i.weight / 100.0,
                        kind: kind(&i.kind),
                        sign: if i.reflect { -1.0 } else { 1.0 },
                    })
                })
                .collect();
            let outputs: Vec<Output> = s
                .output
                .iter()
                .filter_map(|o| {
                    Some(Output {
                        param: param_index(&o.destination.id)?,
                        vertex: o.vertex_index.clamp(1, s.vertices.len() - 1),
                        scale: o.scale,
                        weight: (o.weight / 100.0).clamp(0.0, 1.0),
                        kind: kind(&o.kind),
                        sign: if o.reflect { -1.0 } else { 1.0 },
                    })
                })
                .collect();
            let particles: Vec<Particle> = s
                .vertices
                .iter()
                .map(|v| Particle {
                    pos: [v.position.x, v.position.y],
                    vel: [0.0; 2],
                    mobility: v.mobility.clamp(0.0, 1.0),
                    delay: v.delay.max(0.0),
                    accel: v.acceleration,
                    radius: v.radius.max(0.0),
                })
                .collect();
            let n = outputs.len();
            chains.push(Chain {
                inputs,
                outputs,
                rest: particles.clone(),
                particles,
                pos_range: s.normalization.position,
                angle_range: s.normalization.angle,
                prev: vec![0.0; n],
                cur: vec![0.0; n],
            });
        }
        let fps = f.meta.fps.filter(|v| *v > 0.0).unwrap_or(60.0).clamp(10.0, 240.0);
        let mut p = Physics { chains, gravity, wind: [w.x, -w.y], step: 1.0 / fps, acc: 0.0 };
        p.reset();
        Ok(p)
    }

    /// Puts every chain back at rest, hanging along gravity.
    pub fn reset(&mut self) {
        let g = self.gravity;
        for c in &mut self.chains {
            c.particles = c.rest.clone();
            for i in 1..c.particles.len() {
                let prev = c.particles[i - 1].pos;
                let r = c.particles[i].radius;
                c.particles[i].pos = [prev[0] + g[0] * r, prev[1] + g[1] * r];
                c.particles[i].vel = [0.0; 2];
            }
            c.prev.fill(0.0);
            c.cur.fill(0.0);
        }
        self.acc = 0.0;
    }

    /// Reads inputs from `params`, simulates `dt` seconds and writes outputs.
    pub fn update(&mut self, dt: f32, defs: &[Parameter], params: &mut [f32]) {
        self.acc += dt.max(0.0);
        let mut steps = 0;
        while self.acc >= self.step {
            self.acc -= self.step;
            steps += 1;
            if steps > MAX_STEPS {
                self.acc = 0.0;
                break;
            }
            for i in 0..self.chains.len() {
                self.step_chain(i, defs, params);
            }
        }
        let alpha = self.acc / self.step;
        for c in &self.chains {
            for (k, o) in c.outputs.iter().enumerate() {
                let v = c.prev[k] + (c.cur[k] - c.prev[k]) * alpha;
                let (Some(def), Some(p)) = (defs.get(o.param), params.get_mut(o.param)) else { continue };
                *p = (*p * (1.0 - o.weight) + v * o.weight).clamp(def.min, def.max);
            }
        }
    }

    fn step_chain(&mut self, ci: usize, defs: &[Parameter], params: &[f32]) {
        let (g, wind, dt) = (self.gravity, self.wind, self.step);
        let c = &mut self.chains[ci];
        let (mut tx, mut ty, mut angle) = (0.0, 0.0, 0.0);
        for i in &c.inputs {
            let (Some(def), Some(&v)) = (defs.get(i.param), params.get(i.param)) else { continue };
            match i.kind {
                Kind::X => tx += normalize(v, def, c.pos_range) * i.weight * i.sign,
                Kind::Y => ty += normalize(v, def, c.pos_range) * i.weight * i.sign,
                Kind::Angle => angle += normalize(v, def, c.angle_range) * i.weight * i.sign,
            }
        }
        let (s, co) = (-angle).to_radians().sin_cos();
        let down = [g[0] * co - g[1] * s, g[0] * s + g[1] * co];
        c.particles[0].pos = [c.rest[0].pos[0] + tx, c.rest[0].pos[1] + ty];
        for i in 1..c.particles.len() {
            let anchor = c.particles[i - 1].pos;
            let p = &mut c.particles[i];
            let t = (dt * 30.0 * p.delay).min(1.0);
            let force = [down[0] * p.accel + wind[0], down[1] * p.accel + wind[1]];
            let old = p.pos;
            let mut pos = [
                old[0] + p.vel[0] * t + force[0] * t * t,
                old[1] + p.vel[1] * t + force[1] * t * t,
            ];
            let d = [pos[0] - anchor[0], pos[1] - anchor[1]];
            let l = len(d);
            pos = if l > 1e-6 {
                [anchor[0] + d[0] / l * p.radius, anchor[1] + d[1] / l * p.radius]
            } else {
                [anchor[0] + down[0] * p.radius, anchor[1] + down[1] * p.radius]
            };
            p.vel = if t > 0.0 {
                [(pos[0] - old[0]) / t * p.mobility * 0.98, (pos[1] - old[1]) / t * p.mobility * 0.98]
            } else {
                [0.0; 2]
            };
            p.pos = pos;
            if !(pos[0].is_finite() && pos[1].is_finite() && p.vel[0].is_finite() && p.vel[1].is_finite()) {
                p.pos = [anchor[0] + down[0] * p.radius, anchor[1] + down[1] * p.radius];
                p.vel = [0.0; 2];
            }
        }
        std::mem::swap(&mut c.prev, &mut c.cur);
        for (k, o) in c.outputs.iter().enumerate() {
            let pts = &c.particles;
            let seg = [pts[o.vertex].pos[0] - pts[o.vertex - 1].pos[0], pts[o.vertex].pos[1] - pts[o.vertex - 1].pos[1]];
            let raw = match o.kind {
                Kind::X => seg[0],
                Kind::Y => seg[1],
                Kind::Angle => {
                    let base = if o.vertex >= 2 {
                        [pts[o.vertex - 1].pos[0] - pts[o.vertex - 2].pos[0], pts[o.vertex - 1].pos[1] - pts[o.vertex - 2].pos[1]]
                    } else {
                        g
                    };
                    let a = (base[0] * seg[1] - base[1] * seg[0]).atan2(base[0] * seg[0] + base[1] * seg[1]);
                    -a.to_degrees()
                }
            };
            let v = raw * o.scale * o.sign;
            c.cur[k] = if v.is_finite() { v } else { 0.0 };
        }
    }
}
