//! Renderer-independent view maths: framing, background colours and the
//! layout of the clipping-mask atlas.

use crate::moc::{BlendMode, Moc};

impl BlendMode {
    /// Slot of this mode in the renderer's blend state table.
    pub fn index(self) -> usize {
        match self {
            BlendMode::Normal => 0,
            BlendMode::Additive => 1,
            BlendMode::Multiplicative => 2,
        }
    }
}

/// Axis-aligned rectangle in model units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl Bounds {
    /// Bounds of a point set; `None` when empty.
    pub fn of(points: impl IntoIterator<Item = [f32; 2]>) -> Option<Bounds> {
        points.into_iter().fold(None, |b, p| {
            Some(match b {
                None => Bounds { min: p, max: p },
                Some(Bounds { min, max }) => Bounds {
                    min: [min[0].min(p[0]), min[1].min(p[1])],
                    max: [max[0].max(p[0]), max[1].max(p[1])],
                },
            })
        })
    }

    /// The canvas rectangle in model units, if sensible.
    pub fn canvas(moc: &Moc) -> Option<Bounds> {
        let c = moc.canvas;
        let ppu = c.pixels_per_unit;
        let b = Bounds {
            min: [-c.origin[0] / ppu, (c.origin[1] - c.size[1]) / ppu],
            max: [(c.size[0] - c.origin[0]) / ppu, c.origin[1] / ppu],
        };
        (b.max[0] > b.min[0] && b.max[1] > b.min[1]).then_some(b)
    }
}

/// Column-major 4x4 matrix mapping model units to clip space so `bounds`
/// is centred and fits entirely inside a `width × height` target.
pub fn fit(bounds: Bounds, width: u32, height: u32) -> [f32; 16] {
    let bw = (bounds.max[0] - bounds.min[0]).max(1e-6);
    let bh = (bounds.max[1] - bounds.min[1]).max(1e-6);
    let aspect = width.max(1) as f32 / height.max(1) as f32;
    let (sx, sy) = if bw / bh > aspect { (2.0 / bw, 2.0 / bw * aspect) } else { (2.0 / bh / aspect, 2.0 / bh) };
    let cx = 0.5 * (bounds.min[0] + bounds.max[0]);
    let cy = 0.5 * (bounds.min[1] + bounds.max[1]);
    [sx, 0.0, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -cx * sx, -cy * sy, 0.0, 1.0]
}

/// Inverse of [`fit`] for a clip-space point (x right, y up, `[-1,1]`).
pub fn unproject(m: &[f32; 16], clip: [f32; 2]) -> [f32; 2] {
    [(clip[0] - m[12]) / m[0], (clip[1] - m[13]) / m[5]]
}

/// Parses a background colour: `#RRGGBB`, or three numbers separated by
/// spaces/commas (`0..1` floats, or `0..255` if any exceeds 1). Components
/// are clamped. `None` for anything else.
pub fn parse_color(s: &str) -> Option<[f32; 3]> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() != 6 || !hex.is_ascii() {
            return None;
        }
        let ch = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|v| v as f32 / 255.0);
        return Some([ch(0)?, ch(2)?, ch(4)?]);
    }
    let v: Vec<f32> = s
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<f32>().ok().filter(|x| x.is_finite()))
        .collect::<Option<_>>()?;
    let [r, g, b] = <[f32; 3]>::try_from(v).ok()?;
    let k = if r > 1.0 || g > 1.0 || b > 1.0 { 255.0 } else { 1.0 };
    Some([r, g, b].map(|x| (x / k).clamp(0.0, 1.0)))
}

/// Where one clipping mask lives in the mask atlas: a colour channel
/// (0..4 = R,G,B,A) and a rectangle `[x, y, w, h]` in atlas UV.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaskSlot {
    pub channel: usize,
    pub rect: [f32; 4],
}

/// Lays out `n` mask slots: spread over the four channels, each channel a
/// square grid just big enough for its share.
pub fn mask_slots(n: usize) -> Vec<MaskSlot> {
    let per_channel = n.div_ceil(4);
    let side = (1..).find(|s| s * s >= per_channel).unwrap_or(1);
    let cell = 1.0 / side as f32;
    (0..n)
        .map(|i| {
            let (channel, k) = (i % 4, i / 4);
            MaskSlot { channel, rect: [(k % side) as f32 * cell, (k / side) as f32 * cell, cell, cell] }
        })
        .collect()
}
