//! `motion3.json` curves and a priority-aware motion player with fades.

use serde::Deserialize;

/// Sine ease used for every fade: 0 → 1 over `x` in `[0, 1]`.
pub fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    0.5 - 0.5 * (x * std::f32::consts::PI).cos()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct MotionFile {
    meta: MetaJson,
    curves: Vec<CurveJson>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct MetaJson {
    duration: f32,
    #[serde(rename = "Loop")]
    looping: bool,
    are_beziers_restricted: bool,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct CurveJson {
    target: String,
    id: String,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
    segments: Vec<f32>,
}

/// What a curve animates.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A parameter, by id.
    Parameter(String),
    /// A part's visibility switch (read by the pose), by part id.
    PartOpacity(String),
    /// Model-level channel: `EyeBlink`, `LipSync` or `Opacity`.
    Model(String),
}

/// One curve segment ending at `end`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Linear { end: [f32; 2] },
    Bezier { c1: [f32; 2], c2: [f32; 2], end: [f32; 2] },
    /// Holds the start value until `end`.
    Stepped { end: [f32; 2] },
    /// Jumps to the end value right after the start.
    InverseStepped { end: [f32; 2] },
}

impl Segment {
    fn end(&self) -> [f32; 2] {
        match *self {
            Segment::Linear { end }
            | Segment::Bezier { end, .. }
            | Segment::Stepped { end }
            | Segment::InverseStepped { end } => end,
        }
    }
}

/// An animated channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub target: Target,
    pub start: [f32; 2],
    pub segments: Vec<Segment>,
    pub fade_in: Option<f32>,
    pub fade_out: Option<f32>,
}

impl Curve {
    /// Value at time `t` seconds.
    pub fn sample(&self, t: f32, restricted_beziers: bool) -> f32 {
        let i = self.segments.partition_point(|s| s.end()[0] < t);
        let Some(seg) = self.segments.get(i) else {
            return self.segments.last().map_or(self.start[1], |s| s.end()[1]);
        };
        let p0 = if i == 0 { self.start } else { self.segments[i - 1].end() };
        if t <= p0[0] {
            return p0[1];
        }
        let span = seg.end()[0] - p0[0];
        let f = if span > 0.0 { ((t - p0[0]) / span).clamp(0.0, 1.0) } else { 1.0 };
        match *seg {
            Segment::Linear { end } => p0[1] + (end[1] - p0[1]) * f,
            Segment::Stepped { .. } => p0[1],
            Segment::InverseStepped { end } => end[1],
            Segment::Bezier { c1, c2, end } => {
                let cubic = |a: f32, b: f32, c: f32, d: f32, u: f32| {
                    let v = 1.0 - u;
                    v * v * v * a + 3.0 * v * v * u * b + 3.0 * v * u * u * c + u * u * u * d
                };
                let u = if restricted_beziers {
                    f
                } else {
                    // Find the curve parameter whose x equals t (x is monotone for sane data).
                    let (mut lo, mut hi) = (0.0f32, 1.0f32);
                    for _ in 0..24 {
                        let mid = 0.5 * (lo + hi);
                        if cubic(p0[0], c1[0], c2[0], end[0], mid) < t { lo = mid } else { hi = mid }
                    }
                    0.5 * (lo + hi)
                };
                cubic(p0[1], c1[1], c2[1], end[1], u)
            }
        }
    }
}

/// A parsed motion.
#[derive(Clone, Debug, PartialEq)]
pub struct Motion {
    pub duration: f32,
    pub looping: bool,
    pub restricted_beziers: bool,
    pub fade_in: f32,
    pub fade_out: f32,
    pub curves: Vec<Curve>,
}

impl Motion {
    /// Parses `motion3.json` text. `fade_in`/`fade_out` from model3.json
    /// override the file's own values; 1 s is used when neither has one.
    pub fn from_json(text: &str, fade_in: Option<f32>, fade_out: Option<f32>) -> Result<Motion, String> {
        let f: MotionFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let mut curves = Vec::with_capacity(f.curves.len());
        for c in f.curves {
            let s = &c.segments;
            if s.len() < 2 {
                return Err(format!("curve {} has no start point", c.id));
            }
            let mut segments = Vec::new();
            let mut i = 2;
            while i < s.len() {
                let need = if s[i] as i32 == 1 { 6 } else { 2 };
                let Some(v) = s.get(i + 1..i + 1 + need) else {
                    return Err(format!("curve {} has a truncated segment", c.id));
                };
                segments.push(match s[i] as i32 {
                    0 => Segment::Linear { end: [v[0], v[1]] },
                    1 => Segment::Bezier { c1: [v[0], v[1]], c2: [v[2], v[3]], end: [v[4], v[5]] },
                    2 => Segment::Stepped { end: [v[0], v[1]] },
                    3 => Segment::InverseStepped { end: [v[0], v[1]] },
                    k => return Err(format!("curve {} has unknown segment type {k}", c.id)),
                });
                i += 1 + need;
            }
            let target = match c.target.as_str() {
                "PartOpacity" => Target::PartOpacity(c.id),
                "Model" => Target::Model(c.id),
                _ => Target::Parameter(c.id),
            };
            curves.push(Curve {
                target,
                start: [s[0], s[1]],
                segments,
                fade_in: c.fade_in_time.filter(|v| *v >= 0.0),
                fade_out: c.fade_out_time.filter(|v| *v >= 0.0),
            });
        }
        Ok(Motion {
            duration: f.meta.duration.max(0.0),
            looping: f.meta.looping,
            restricted_beziers: f.meta.are_beziers_restricted,
            fade_in: fade_in.or(f.meta.fade_in_time).unwrap_or(1.0).max(0.0),
            fade_out: fade_out.or(f.meta.fade_out_time).unwrap_or(1.0).max(0.0),
            curves,
        })
    }
}

/// Who may interrupt whom: a motion starts only if its priority is at least
/// that of the running one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Idle = 1,
    Normal = 2,
    Force = 3,
}

#[derive(Clone, Debug)]
struct Track {
    motion: usize,
    priority: Priority,
    start: f32,
    fade_out_at: Option<f32>,
}

/// Values a motion step wants to write besides parameters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channels {
    /// `(part id, value)` switch writes for the pose.
    pub part_switches: Vec<(String, f32)>,
    /// `Model/EyeBlink` curve value, blended weight.
    pub eye_blink: Option<f32>,
    /// `Model/LipSync` curve value.
    pub lip_sync: Option<f32>,
    /// `Model/Opacity` curve value.
    pub opacity: Option<f32>,
}

/// Plays motions with fade-in/out cross-fades.
#[derive(Clone, Debug, Default)]
pub struct MotionPlayer {
    tracks: Vec<Track>,
    clock: f32,
}

impl MotionPlayer {
    /// Starts `motion` (an index into the caller's motion list). Returns false
    /// when a higher-priority motion is running.
    pub fn start(&mut self, motion: usize, priority: Priority) -> bool {
        if self.current_priority().is_some_and(|p| priority < p) {
            return false;
        }
        for t in &mut self.tracks {
            t.fade_out_at.get_or_insert(self.clock);
        }
        self.tracks.push(Track { motion, priority, start: self.clock, fade_out_at: None });
        true
    }

    /// Priority of the motion that is playing and not fading out.
    pub fn current_priority(&self) -> Option<Priority> {
        self.tracks.iter().filter(|t| t.fade_out_at.is_none()).map(|t| t.priority).max()
    }

    /// True when nothing is playing (except motions fading out).
    pub fn is_idle(&self) -> bool {
        self.current_priority().is_none()
    }

    /// Advances by `dt` and blends every track into `params` (looked up by id).
    pub fn update(
        &mut self,
        dt: f32,
        motions: &[Motion],
        param_index: impl Fn(&str) -> Option<usize>,
        params: &mut [f32],
    ) -> Channels {
        self.clock += dt.max(0.0);
        let now = self.clock;
        let mut out = Channels::default();
        self.tracks.retain(|t| t.motion < motions.len());
        for t in &mut self.tracks {
            let m = &motions[t.motion];
            let elapsed = now - t.start;
            if !m.looping && t.fade_out_at.is_none() && elapsed >= m.duration - m.fade_out {
                t.fade_out_at = Some(t.start + (m.duration - m.fade_out).max(0.0));
            }
            let fade = |len: f32, x: f32| if len <= 0.0 { 1.0 } else { ease(x / len) };
            let weight_for = |fi: f32, fo: f32| {
                fade(fi, elapsed) * t.fade_out_at.map_or(1.0, |at| fade(fo, at + fo - now))
            };
            let local = if m.looping && m.duration > 0.0 { elapsed % m.duration } else { elapsed };
            let motion_w = weight_for(m.fade_in, m.fade_out);
            for c in &m.curves {
                let v = c.sample(local, m.restricted_beziers);
                let w = if c.fade_in.is_some() || c.fade_out.is_some() {
                    weight_for(c.fade_in.unwrap_or(m.fade_in), c.fade_out.unwrap_or(m.fade_out))
                } else {
                    motion_w
                };
                let blend = |cur: Option<f32>| Some(cur.map_or(v, |c| c + (v - c) * w));
                match &c.target {
                    Target::Parameter(id) => {
                        if let Some(p) = param_index(id).and_then(|i| params.get_mut(i)) {
                            *p += (v - *p) * w;
                        }
                    }
                    Target::PartOpacity(id) => out.part_switches.push((id.clone(), v)),
                    Target::Model(id) => match id.as_str() {
                        "EyeBlink" => out.eye_blink = blend(out.eye_blink),
                        "LipSync" => out.lip_sync = blend(out.lip_sync),
                        "Opacity" => out.opacity = blend(out.opacity),
                        _ => {}
                    },
                }
            }
        }
        self.tracks.retain(|t| {
            let fo = motions[t.motion].fade_out;
            t.fade_out_at.is_none_or(|at| now < at + fo)
        });
        out
    }
}
