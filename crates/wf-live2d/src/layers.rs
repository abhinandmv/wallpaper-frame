//! Procedural layers applied on top of motions: expressions, pose
//! (part switching), eye blink, breathing and cursor tracking.

use serde::Deserialize;

use crate::motion::ease;

// ---------------------------------------------------------------- expressions

/// How an expression value combines with the current parameter value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize)]
pub enum ExprBlend {
    #[default]
    Add,
    Multiply,
    Overwrite,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct ExprFile {
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
    parameters: Vec<ExprEntry>,
}

/// One parameter change of an expression.
#[derive(Clone, Debug, PartialEq, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct ExprEntry {
    pub id: String,
    pub value: f32,
    pub blend: ExprBlend,
}

/// A parsed `exp3.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct Expression {
    pub name: String,
    pub fade_in: f32,
    pub fade_out: f32,
    pub entries: Vec<ExprEntry>,
}

impl Expression {
    pub fn from_json(name: &str, text: &str) -> Result<Expression, String> {
        let f: ExprFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        Ok(Expression {
            name: name.to_owned(),
            fade_in: f.fade_in_time.unwrap_or(1.0).max(0.0),
            fade_out: f.fade_out_time.unwrap_or(1.0).max(0.0),
            entries: f.parameters,
        })
    }

    /// Applies with weight `w` in `[0,1]`.
    pub fn apply(&self, w: f32, param_index: impl Fn(&str) -> Option<usize>, params: &mut [f32]) {
        for e in &self.entries {
            if let Some(p) = param_index(&e.id).and_then(|i| params.get_mut(i)) {
                match e.blend {
                    ExprBlend::Add => *p += e.value * w,
                    ExprBlend::Multiply => *p *= 1.0 + (e.value - 1.0) * w,
                    ExprBlend::Overwrite => *p += (e.value - *p) * w,
                }
            }
        }
    }
}

/// Active expression with a fading-out predecessor.
#[derive(Clone, Debug, Default)]
pub struct ExpressionMixer {
    /// `(expression index, age, fade-out age)`.
    slots: Vec<(usize, f32, Option<f32>)>,
}

impl ExpressionMixer {
    /// Switches to `index`; `None` fades everything out.
    pub fn set(&mut self, index: Option<usize>) {
        for s in &mut self.slots {
            s.2.get_or_insert(0.0);
        }
        if let Some(i) = index {
            self.slots.push((i, 0.0, None));
        }
    }

    pub fn update(&mut self, dt: f32, exprs: &[Expression], param_index: impl Fn(&str) -> Option<usize>, params: &mut [f32]) {
        self.slots.retain(|s| s.0 < exprs.len());
        for s in &mut self.slots {
            let e = &exprs[s.0];
            s.1 += dt;
            if let Some(out) = &mut s.2 {
                *out += dt;
            }
            let fade = |len: f32, x: f32| if len <= 0.0 { 1.0 } else { ease(x / len) };
            let w = fade(e.fade_in, s.1) * s.2.map_or(1.0, |o| 1.0 - fade(e.fade_out, o));
            e.apply(w, &param_index, params);
        }
        self.slots.retain(|s| s.2.is_none_or(|o| o < exprs[s.0].fade_out));
    }
}

// ----------------------------------------------------------------------- pose

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct PoseFile {
    fade_in_time: Option<f32>,
    groups: Vec<Vec<PoseEntry>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct PoseEntry {
    id: String,
    link: Vec<String>,
}

/// Mutually exclusive part groups (e.g. alternative arm poses).
#[derive(Clone, Debug, PartialEq)]
pub struct Pose {
    pub fade: f32,
    /// Per group: `(part, linked parts)`; unknown ids are dropped.
    pub groups: Vec<Vec<(usize, Vec<usize>)>>,
}

impl Pose {
    pub fn from_json(text: &str, part_index: impl Fn(&str) -> Option<usize>) -> Result<Pose, String> {
        let f: PoseFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let groups = f
            .groups
            .into_iter()
            .map(|g| {
                g.into_iter()
                    .filter_map(|e| Some((part_index(&e.id)?, e.link.iter().filter_map(|l| part_index(l)).collect())))
                    .collect::<Vec<_>>()
            })
            .filter(|g| !g.is_empty())
            .collect();
        Ok(Pose { fade: f.fade_in_time.unwrap_or(0.5).max(0.0), groups })
    }

    /// Initial switch values: first part of each group shown.
    pub fn initial_switches(&self, parts: usize) -> Vec<f32> {
        let mut s = vec![1.0; parts];
        for g in &self.groups {
            for (i, (p, _)) in g.iter().enumerate() {
                s[*p] = if i == 0 { 1.0 } else { 0.0 };
            }
        }
        s
    }

    /// Moves `opacity` toward the parts selected by `switches`.
    pub fn update(&self, dt: f32, switches: &[f32], opacity: &mut [f32]) {
        let step = if self.fade <= 0.0 { 1.0 } else { dt / self.fade };
        for g in &self.groups {
            let shown = g.iter().position(|(p, _)| switches[*p] > 0.001).unwrap_or(0);
            let a = (opacity[g[shown].0] + step).min(1.0);
            opacity[g[shown].0] = a;
            for (i, (p, _)) in g.iter().enumerate() {
                if i != shown {
                    // Cross-fade: hidden parts never exceed what the shown one leaves.
                    opacity[*p] = opacity[*p].min(1.0 - a);
                }
            }
            for (p, links) in g {
                for &l in links {
                    opacity[l] = opacity[*p];
                }
            }
        }
    }
}

// ------------------------------------------------------------------ eye blink

/// Periodic blinking with randomised intervals.
#[derive(Clone, Debug)]
pub struct Blinker {
    rng: u32,
    phase: f32,
    wait: f32,
}

/// Seconds the lids take to close, stay shut and reopen.
pub const BLINK_CLOSE: f32 = 0.1;
pub const BLINK_HOLD: f32 = 0.05;
pub const BLINK_OPEN: f32 = 0.15;
/// Range of the open interval between blinks.
pub const BLINK_INTERVAL: (f32, f32) = (1.5, 5.5);

impl Blinker {
    pub fn new(seed: u32) -> Blinker {
        let mut b = Blinker { rng: seed | 1, phase: 0.0, wait: 0.0 };
        b.wait = b.next_interval();
        b
    }

    fn next_interval(&mut self) -> f32 {
        // xorshift32
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        let u = self.rng as f32 / u32::MAX as f32;
        BLINK_INTERVAL.0 + (BLINK_INTERVAL.1 - BLINK_INTERVAL.0) * u
    }

    /// Advances and returns eye openness (1 = open).
    pub fn update(&mut self, dt: f32) -> f32 {
        self.phase += dt.max(0.0);
        let cycle = self.wait + BLINK_CLOSE + BLINK_HOLD + BLINK_OPEN;
        if self.phase >= cycle {
            self.phase -= cycle;
            self.wait = self.next_interval();
        }
        let t = self.phase - self.wait;
        if t < 0.0 {
            1.0
        } else if t < BLINK_CLOSE {
            1.0 - t / BLINK_CLOSE
        } else if t < BLINK_CLOSE + BLINK_HOLD {
            0.0
        } else {
            ((t - BLINK_CLOSE - BLINK_HOLD) / BLINK_OPEN).min(1.0)
        }
    }
}

// ------------------------------------------------------------------ breathing

/// `(parameter id, amplitude, period seconds)`; `ParamBreath` oscillates in [0,1].
pub const BREATH_SWAY: [(&str, f32, f32); 4] = [
    ("ParamAngleX", 4.0, 6.3),
    ("ParamAngleY", 3.0, 4.1),
    ("ParamAngleZ", 3.0, 5.7),
    ("ParamBodyAngleX", 2.0, 9.1),
];

/// Breathing offsets at time `t`: `(param id, additive offset)`, plus
/// `ParamBreath` as an absolute value.
pub fn breath(t: f32) -> ([(&'static str, f32); 4], f32) {
    let wave = |period: f32| (std::f32::consts::TAU * t / period).sin();
    (BREATH_SWAY.map(|(id, amp, period)| (id, amp * wave(period))), 0.5 + 0.5 * wave(3.4))
}

// ----------------------------------------------------------- cursor tracking

/// Smoothly follows a look target in `[-1,1]²`.
#[derive(Clone, Debug, Default)]
pub struct Gaze {
    pub current: [f32; 2],
}

/// How fast the gaze closes the distance to its target (per second).
pub const GAZE_RATE: f32 = 6.0;

impl Gaze {
    pub fn update(&mut self, target: [f32; 2], dt: f32) -> [f32; 2] {
        let k = 1.0 - (-GAZE_RATE * dt.max(0.0)).exp();
        for i in 0..2 {
            self.current[i] += (target[i].clamp(-1.0, 1.0) - self.current[i]) * k;
        }
        self.current
    }

    /// Additive parameter offsets for the current gaze.
    pub fn offsets(&self) -> [(&'static str, f32); 6] {
        let [x, y] = self.current;
        [
            ("ParamAngleX", 30.0 * x),
            ("ParamAngleY", 30.0 * y),
            ("ParamAngleZ", -20.0 * x * y),
            ("ParamBodyAngleX", 10.0 * x),
            ("ParamEyeBallX", x),
            ("ParamEyeBallY", y),
        ]
    }
}
