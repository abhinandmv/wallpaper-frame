//! Keyframe animation attached to a property (`{ "animation": { "c0": [..], "options": {..} } }`).

use crate::coerce::{flag, number, text};
use serde_json::Value;

/// What happens when the playhead passes the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    /// Jump back to the start.
    Loop,
    /// Play backwards, then forwards again.
    Mirror,
    /// Stop on the last frame.
    Single,
}

/// One keyframe. Handles are `(frames, value)` offsets from the key itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub frame: f32,
    pub value: f32,
    /// Handle towards the previous key.
    pub handle_in: Option<[f32; 2]>,
    /// Handle towards the next key.
    pub handle_out: Option<[f32; 2]>,
}

/// A keyframed track with up to four channels (x, y, z, w).
#[derive(Debug, Clone, PartialEq)]
pub struct Timeline {
    /// Keys per channel, sorted by frame; an empty channel leaves that component alone.
    pub channels: Vec<Vec<Key>>,
    pub fps: f32,
    /// Track length in frames.
    pub length: f32,
    pub playback: Playback,
    /// Keys are offsets added to the property's own value.
    pub relative: bool,
    pub name: Option<String>,
    pub start_paused: bool,
}

fn handle(v: Option<&Value>) -> Option<[f32; 2]> {
    let h = v?.as_object()?;
    if !h.get("enabled").and_then(flag).unwrap_or(true) {
        return None;
    }
    Some([
        h.get("x").and_then(number).unwrap_or(0.0),
        h.get("y").and_then(number).unwrap_or(0.0),
    ])
}

fn key(v: &Value) -> Option<Key> {
    let m = v.as_object()?;
    Some(Key {
        frame: m.get("frame").and_then(number)?,
        value: m.get("value").and_then(number)?,
        handle_in: handle(m.get("back")),
        handle_out: handle(m.get("front")),
    })
}

/// Point on a cubic Bézier between two keys at `frame`, found by bisection on x.
fn bezier(a: &Key, b: &Key, frame: f32) -> f32 {
    let span = b.frame - a.frame;
    let out = a.handle_out.unwrap_or([span / 3.0, (b.value - a.value) / 3.0]);
    let inn = b.handle_in.unwrap_or([-span / 3.0, (a.value - b.value) / 3.0]);
    // Handles past the neighbouring key would make x fold back on itself.
    let x = [
        a.frame,
        (a.frame + out[0]).clamp(a.frame, b.frame),
        (b.frame + inn[0]).clamp(a.frame, b.frame),
        b.frame,
    ];
    let y = [a.value, a.value + out[1], b.value + inn[1], b.value];
    let at = |p: [f32; 4], t: f32| {
        let s = 1.0 - t;
        s * s * s * p[0] + 3.0 * s * s * t * p[1] + 3.0 * s * t * t * p[2] + t * t * t * p[3]
    };
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if at(x, mid) < frame {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(y, 0.5 * (lo + hi))
}

impl Timeline {
    /// Reads an `animation` object. `None` when it holds no usable keys.
    pub fn parse(v: &Value) -> Option<Timeline> {
        let m = v.as_object()?;
        let mut channels: Vec<Vec<Key>> = (0..4)
            .map(|i| {
                let mut keys: Vec<Key> = m
                    .get(&format!("c{i}"))
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(key).collect())
                    .unwrap_or_default();
                keys.sort_by(|a, b| a.frame.total_cmp(&b.frame));
                keys
            })
            .collect();
        while channels.last().is_some_and(Vec::is_empty) {
            channels.pop();
        }
        if channels.is_empty() {
            return None;
        }
        let opts = m.get("options").and_then(Value::as_object);
        let opt = |k: &str| opts.and_then(|o| o.get(k));
        let last_frame = channels.iter().flatten().map(|k| k.frame).fold(0.0, f32::max);
        Some(Timeline {
            fps: opt("fps").and_then(number).filter(|f| *f > 0.0).unwrap_or(30.0),
            length: opt("length").and_then(number).filter(|l| *l > 0.0).unwrap_or(last_frame),
            playback: match opt("mode").and_then(text).as_deref() {
                Some("mirror") => Playback::Mirror,
                Some("single") => Playback::Single,
                _ => Playback::Loop,
            },
            relative: m.get("relative").and_then(flag).unwrap_or(false),
            name: opt("name").and_then(text),
            start_paused: opt("startpaused").and_then(flag).unwrap_or(false),
            channels,
        })
    }

    /// The frame shown `seconds` after the track started.
    pub fn frame_at(&self, seconds: f32) -> f32 {
        let f = seconds * self.fps;
        let len = self.length;
        if len <= 0.0 {
            return 0.0;
        }
        match self.playback {
            Playback::Loop => f.rem_euclid(len),
            Playback::Mirror => {
                let p = f.rem_euclid(2.0 * len);
                if p > len { 2.0 * len - p } else { p }
            }
            Playback::Single => f.clamp(0.0, len),
        }
    }

    /// Channel `ch` at `frame`, or `None` if that channel has no keys.
    pub fn channel_at(&self, ch: usize, frame: f32) -> Option<f32> {
        let keys = self.channels.get(ch).filter(|k| !k.is_empty())?;
        let next = keys.partition_point(|k| k.frame <= frame);
        Some(match next {
            0 => keys[0].value,
            n if n == keys.len() => keys[n - 1].value,
            n => bezier(&keys[n - 1], &keys[n], frame),
        })
    }

    /// The animated value `seconds` in, starting from the property's own value `base`.
    pub fn sample<const N: usize>(&self, seconds: f32, base: [f32; N]) -> [f32; N] {
        let frame = self.frame_at(seconds);
        let mut out = base;
        for (i, slot) in out.iter_mut().enumerate() {
            if let Some(v) = self.channel_at(i, frame) {
                *slot = if self.relative { *slot + v } else { v };
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mirror_bounces_and_single_holds_last_frame() {
        let mirror = Timeline::parse(&json!({
            "c0": [{ "frame": 0, "value": 2.0 }, { "frame": 20, "value": 6.0 }],
            "options": { "fps": 40, "length": 20, "mode": "mirror" }
        }))
        .unwrap();
        for (t, want) in [(0.25, 4.0), (0.5, 6.0), (0.625, 5.0), (1.0, 2.0)] {
            assert!((mirror.sample(t, [0.0])[0] - want).abs() < 1e-3, "t={t}");
        }
        let single = Timeline::parse(&json!({
            "c0": [{ "frame": 4, "value": -3.0 }, { "frame": 12, "value": 9.0 }],
            "options": { "fps": 8, "length": 12, "mode": "single" }
        }))
        .unwrap();
        assert_eq!(single.playback, Playback::Single);
        assert!((single.sample(30.0, [0.0])[0] - 9.0).abs() < 1e-4);
        assert!((single.sample(0.0, [7.0])[0] + 3.0).abs() < 1e-4, "before first key holds it");
    }

    #[test]
    fn looping_offset_track_with_flat_handles_is_linear() {
        // Zero-length handles collapse onto their keys, so the curve is a straight line.
        let t = Timeline::parse(&json!({
            "c0": [{ "frame": 0, "value": 1.0 }],
            "c1": [{ "frame": 0, "value": 0.0 }],
            "c2": [
                { "frame": 0, "value": 0.0, "front": { "enabled": true, "x": 0, "y": 0 } },
                { "frame": 48, "value": 12.0, "back": { "enabled": true, "x": 0, "y": 0 } }
            ],
            "options": { "fps": 24, "length": 48, "mode": "loop", "wraploop": null },
            "relative": true
        }))
        .unwrap();
        let base = [3.0, 4.0, 5.0];
        assert_eq!(t.sample(0.0, base), [4.0, 4.0, 5.0]);
        let quarter = t.sample(0.5, base); // frame 12
        assert!((quarter[2] - 8.0).abs() < 0.05, "{quarter:?}");
        assert!((t.sample(1.0, base)[2] - 11.0).abs() < 0.05); // frame 24
        assert!((t.sample(2.0, base)[2] - 5.0).abs() < 1e-3); // wrapped to frame 0
    }

    #[test]
    fn ease_handles_bend_the_curve_and_untouched_channels_keep_base() {
        // Real-world style handles: flat tangents one frame long.
        let h = json!({ "enabled": true, "x": 1, "y": 0 });
        let hb = json!({ "enabled": true, "x": -1, "y": 0 });
        let t = Timeline::parse(&json!({
            "c0": [
                { "frame": 0, "value": 0, "front": h, "back": hb },
                { "frame": 2, "value": 1, "front": h, "back": hb }
            ],
            "options": { "fps": 1, "length": 2, "mode": "single" }
        }))
        .unwrap();
        let [early, y, z] = t.sample(0.25, [0.0, 5.0, 6.0]);
        assert!(early > 0.0 && early < 0.125, "eased start should be slow: {early}");
        assert!((t.sample(1.0, [0.0])[0] - 0.5).abs() < 1e-3);
        assert_eq!((y, z), (5.0, 6.0));
        assert!(Timeline::parse(&json!({ "options": {} })).is_none());
    }
}
