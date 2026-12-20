//! Seedable randomness, hashing and colour helpers. No external crates.

/// Finaliser that scrambles a 64-bit value into a well-mixed one.
pub fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// A stable value in `[0, 1)` for a pair of keys (per-particle constants without storage).
pub fn hash_unit(a: u64, b: u64) -> f32 {
    to_unit(mix64(a ^ mix64(b.wrapping_add(0x51_7cc1_b727_220a))))
}

fn to_unit(x: u64) -> f32 {
    (x >> 40) as f32 / (1u64 << 24) as f32
}

/// Deterministic generator: a Weyl sequence fed through [`mix64`].
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(mix64(seed ^ 0x2545_f491_4f6c_dd1d))
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix64(self.0)
    }

    /// Uniform in `[0, 1)`.
    pub fn unit(&mut self) -> f32 {
        to_unit(self.next_u64())
    }

    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }

    /// `lo + (hi - lo) * u^exp`: exponents above 1 bunch values near `lo`.
    pub fn skewed(&mut self, lo: f32, hi: f32, exp: f32) -> f32 {
        lo + (hi - lo) * self.unit().powf(exp.max(1e-3))
    }

    /// A uniformly distributed unit vector.
    pub fn direction(&mut self) -> [f32; 3] {
        let z = self.range(-1.0, 1.0);
        let a = self.range(0.0, std::f32::consts::TAU);
        let r = (1.0 - z * z).max(0.0).sqrt();
        [r * a.cos(), r * a.sin(), z]
    }

    /// `floor(x)` plus one more with probability `fract(x)`, so fractional rates average out.
    pub fn round_stochastic(&mut self, x: f32) -> u32 {
        let x = x.max(0.0);
        let whole = x.floor();
        whole as u32 + u32::from(self.unit() < x - whole)
    }
}

/// Hue (wraps, 0..1), saturation and value (0..1) to linear RGB.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = h.rem_euclid(1.0) * 6.0;
    let sector = h.floor();
    let f = h - sector;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match sector as u32 % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    #[test]
    fn hsv_primaries_and_greys() {
        assert!(close(hsv_to_rgb(0.0, 1.0, 1.0), [1.0, 0.0, 0.0]));
        assert!(close(hsv_to_rgb(1.0 / 3.0, 1.0, 1.0), [0.0, 1.0, 0.0]));
        assert!(close(hsv_to_rgb(0.5, 1.0, 1.0), [0.0, 1.0, 1.0]));
        assert!(close(hsv_to_rgb(2.0 / 3.0, 1.0, 0.5), [0.0, 0.0, 0.5]));
        assert!(close(hsv_to_rgb(0.37, 0.0, 0.25), [0.25; 3]));
        assert!(close(
            hsv_to_rgb(1.25, 1.0, 1.0),
            hsv_to_rgb(0.25, 1.0, 1.0)
        ));
    }

    #[test]
    fn uniform_and_skewed_ranges_have_expected_means() {
        let mut r = Rng::new(42);
        let n = 20_000;
        let uni: f32 = (0..n).map(|_| r.range(50.0, 450.0)).sum::<f32>() / n as f32;
        assert!((uni - 250.0).abs() < 5.0, "{uni}");
        // E[50 + 400 u^5] = 50 + 400 / 6.
        let skew: f32 = (0..n).map(|_| r.skewed(50.0, 450.0, 5.0)).sum::<f32>() / n as f32;
        assert!((skew - 116.7).abs() < 5.0, "{skew}");
        assert!((0..n).all(|_| (0.0..1.0).contains(&r.unit())));
    }

    #[test]
    fn same_seed_same_stream_and_stochastic_rounding_averages() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        assert!((0..100).all(|_| a.next_u64() == b.next_u64()));
        assert_ne!(Rng::new(8).next_u64(), Rng::new(7).next_u64());
        let total: u32 = (0..10_000).map(|_| a.round_stochastic(0.25)).sum();
        assert!((2300..2700).contains(&total), "{total}");
        let d = a.direction();
        assert!(((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() - 1.0).abs() < 1e-4);
    }
}
