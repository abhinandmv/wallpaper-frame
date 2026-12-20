//! Stereo spectrum analyser: our own radix-2 FFT, 64 log-spaced bands per side,
//! attack/decay smoothing and a soft automatic gain.

use std::f32::consts::PI;

/// Bands per channel. [`Spectrum::update`] returns `2 * BANDS` values: left then right.
pub const BANDS: usize = 64;

/// FFT length in frames (~43 ms at 48 kHz; 23 Hz bins).
const N: usize = 2048;
const LOW_HZ: f32 = 40.0;
const HIGH_HZ: f32 = 16_000.0;
/// Loudest input sample below this (about -80 dBFS) counts as real silence.
const SILENCE: f32 = 1e-4;
/// Band level (after gain) shown as 0 is this many dB below full scale.
const RANGE_DB: f32 = 48.0;
/// The gain aims to put the strongest band at this linear level.
const AGC_TARGET: f32 = 0.5;
const AGC_MAX: f32 = 16.0;
/// How slowly the gain rises again after loud passages (seconds).
const AGC_RELEASE: f32 = 3.0;
const ATTACK: f32 = 0.02;
const DECAY: f32 = 0.12;

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f32,
    im: f32,
}

impl Complex {
    fn mul(self, o: Complex) -> Complex {
        Complex { re: self.re * o.re - self.im * o.im, im: self.re * o.im + self.im * o.re }
    }
}

/// In-place iterative radix-2 FFT. `twiddles[k] = e^(-2πik/n)` for k < n/2.
fn fft(buf: &mut [Complex], twiddles: &[Complex]) {
    let n = buf.len();
    debug_assert!(n.is_power_of_two() && twiddles.len() == n / 2);
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if j > i {
            buf.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let stride = n / len;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let a = buf[start + k];
                let b = buf[start + k + len / 2].mul(twiddles[k * stride]);
                buf[start + k] = Complex { re: a.re + b.re, im: a.im + b.im };
                buf[start + k + len / 2] = Complex { re: a.re - b.re, im: a.im - b.im };
            }
        }
        len *= 2;
    }
}

/// Turns a stream of interleaved stereo samples into 128 smoothed band levels in 0..1.
///
/// Feed audio with [`push`](Self::push) / [`push_silence`](Self::push_silence),
/// then call [`update`](Self::update) once per frame.
pub struct Spectrum {
    /// Last `N` frames, interleaved L,R, as a ring.
    history: Vec<f32>,
    write: usize,
    window: Vec<f32>,
    twiddles: Vec<Complex>,
    /// Half-open FFT bin range of each band.
    edges: [(usize, usize); BANDS],
    scratch: Vec<Complex>,
    /// Slow follower of the strongest band, drives the gain.
    loudness: f32,
    levels: [f32; 2 * BANDS],
}

impl Spectrum {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(8_000) as f32;
        let bin_hz = rate / N as f32;
        let high = HIGH_HZ.min(rate * 0.45);
        let mut edges = [(0, 0); BANDS];
        for (b, edge) in edges.iter_mut().enumerate() {
            let f = |i: usize| LOW_HZ * (high / LOW_HZ).powf(i as f32 / BANDS as f32);
            let lo = ((f(b) / bin_hz) as usize).max(1);
            let hi = ((f(b + 1) / bin_hz).ceil() as usize).clamp(lo + 1, N / 2);
            *edge = (lo.min(hi - 1), hi);
        }
        Self {
            history: vec![0.0; N * 2],
            write: 0,
            window: (0..N).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / N as f32).cos()).collect(),
            twiddles: (0..N / 2)
                .map(|k| {
                    let a = -2.0 * PI * k as f32 / N as f32;
                    Complex { re: a.cos(), im: a.sin() }
                })
                .collect(),
            edges,
            scratch: vec![Complex::default(); N],
            loudness: 0.0,
            levels: [0.0; 2 * BANDS],
        }
    }

    /// Appends interleaved L,R samples (a trailing odd sample is ignored).
    pub fn push(&mut self, stereo: &[f32]) {
        // Only the newest N frames matter.
        let frames = stereo.len() / 2;
        let skip = frames.saturating_sub(N);
        for [l, r] in stereo[skip * 2..frames * 2].as_chunks::<2>().0 {
            self.history[self.write * 2] = *l;
            self.history[self.write * 2 + 1] = *r;
            self.write = (self.write + 1) % N;
        }
    }

    /// Appends `frames` frames of silence.
    pub fn push_silence(&mut self, frames: usize) {
        for _ in 0..frames.min(N) {
            self.history[self.write * 2] = 0.0;
            self.history[self.write * 2 + 1] = 0.0;
            self.write = (self.write + 1) % N;
        }
    }

    /// Analyses the newest audio and moves the levels towards it; `dt` is the
    /// time since the last update in seconds. Returns 64 left then 64 right levels.
    pub fn update(&mut self, dt: f32) -> [f32; 2 * BANDS] {
        let dt = dt.clamp(0.0, 1.0);
        let mut peak_in = 0.0f32;
        for i in 0..N {
            let at = (self.write + i) % N;
            let (l, r) = (self.history[at * 2], self.history[at * 2 + 1]);
            peak_in = peak_in.max(l.abs()).max(r.abs());
            // Left in the real part, right in the imaginary: one FFT for both.
            self.scratch[i] = Complex { re: l * self.window[i], im: r * self.window[i] };
        }

        let mut targets = [0.0f32; 2 * BANDS];
        if peak_in >= SILENCE {
            fft(&mut self.scratch, &self.twiddles);
            // A full-scale sine through a Hann window peaks at N/4.
            let scale = 4.0 / N as f32;
            let mut raw = [0.0f32; 2 * BANDS];
            for (b, &(lo, hi)) in self.edges.iter().enumerate() {
                for k in lo..hi {
                    let x = self.scratch[k];
                    let y = self.scratch[N - k];
                    // L[k] = (X[k] + conj X[N-k]) / 2, R[k] = (X[k] - conj X[N-k]) / 2i
                    let l = (x.re + y.re).hypot(x.im - y.im) * 0.5 * scale;
                    let r = (x.re - y.re).hypot(x.im + y.im) * 0.5 * scale;
                    raw[b] = raw[b].max(l);
                    raw[BANDS + b] = raw[BANDS + b].max(r);
                }
            }
            let strongest = raw.iter().copied().fold(0.0, f32::max);
            if strongest > self.loudness {
                self.loudness = strongest;
            } else {
                self.loudness += (strongest - self.loudness) * (1.0 - (-dt / AGC_RELEASE).exp());
            }
            let gain = (AGC_TARGET / self.loudness.max(1e-9)).clamp(1.0, AGC_MAX);
            for (t, m) in targets.iter_mut().zip(raw) {
                let db = 20.0 * (m * gain).max(1e-9).log10();
                *t = ((db + RANGE_DB) / RANGE_DB).clamp(0.0, 1.0);
            }
        }

        let rise = 1.0 - (-dt / ATTACK).exp();
        let fall = (-dt / DECAY).exp();
        for (v, t) in self.levels.iter_mut().zip(targets) {
            *v = if t > *v { *v + (t - *v) * rise } else { t + (*v - t) * fall };
            if *v < 1e-3 {
                *v = 0.0;
            }
        }
        self.levels
    }

    /// The levels from the last [`update`](Self::update).
    pub fn levels(&self) -> [f32; 2 * BANDS] {
        self.levels
    }

    /// Shrinks 64+64 levels to `per_side`+`per_side` (e.g. 16 or 32) by taking
    /// the loudest band of each group. `per_side` must divide 64.
    pub fn coarse(levels: &[f32; 2 * BANDS], per_side: usize) -> Vec<f32> {
        assert!(per_side > 0 && BANDS.is_multiple_of(per_side), "per_side must divide {BANDS}");
        levels.chunks(BANDS / per_side).map(|g| g.iter().copied().fold(0.0, f32::max)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn sines(frames: usize, start: usize, left: (f32, f32), right: (f32, f32)) -> Vec<f32> {
        let mut v = Vec::with_capacity(frames * 2);
        for n in start..start + frames {
            let t = n as f32 / RATE as f32;
            v.push((2.0 * PI * left.0 * t).sin() * left.1);
            v.push((2.0 * PI * right.0 * t).sin() * right.1);
        }
        v
    }

    fn argmax(v: &[f32]) -> (usize, f32) {
        v.iter().copied().enumerate().fold((0, f32::MIN), |a, (i, x)| if x > a.1 { (i, x) } else { a })
    }

    /// Runs `secs` of audio through at 60 updates per second.
    fn run(s: &mut Spectrum, secs: f32, left: (f32, f32), right: (f32, f32)) -> [f32; 128] {
        let step = RATE as usize / 60;
        let mut out = [0.0; 128];
        for i in 0..(secs * 60.0) as usize {
            s.push(&sines(step, i * step, left, right));
            out = s.update(1.0 / 60.0);
        }
        out
    }

    #[test]
    fn fft_finds_a_pure_bin_and_matches_naive_dft() {
        let tw: Vec<Complex> = (0..8)
            .map(|k| {
                let a = -2.0 * PI * k as f32 / 16.0;
                Complex { re: a.cos(), im: a.sin() }
            })
            .collect();
        let input: Vec<Complex> =
            (0..16).map(|n| Complex { re: (n as f32 * 0.7).sin(), im: (n as f32 * 1.3).cos() }).collect();
        let mut buf = input.clone();
        fft(&mut buf, &tw);
        for (k, got) in buf.iter().enumerate() {
            let mut want = Complex::default();
            for (n, x) in input.iter().enumerate() {
                let a = -2.0 * PI * (k * n) as f32 / 16.0;
                let p = x.mul(Complex { re: a.cos(), im: a.sin() });
                want.re += p.re;
                want.im += p.im;
            }
            assert!((got.re - want.re).abs() < 1e-3 && (got.im - want.im).abs() < 1e-3, "bin {k}");
        }
    }

    #[test]
    fn left_440_and_right_3k_land_in_different_bands_then_decay_to_zero() {
        let mut s = Spectrum::new(RATE);
        let out = run(&mut s, 0.5, (440.0, 0.8), (3_000.0, 0.8));
        let (li, lv) = argmax(&out[..BANDS]);
        let (ri, rv) = argmax(&out[BANDS..]);
        assert!(lv > 0.8 && rv > 0.8, "peaks {lv} {rv}");
        assert!(li < 32 && ri > 40, "left band {li}, right band {ri}");
        // Each side only shows its own tone.
        assert!(out[BANDS + li] < 0.3, "440 Hz leaked right: {}", out[BANDS + li]);
        assert!(out[ri] < 0.3, "3 kHz leaked left: {}", out[ri]);
        // The lowest and highest bands stay quiet.
        assert!(out[0] < 0.2 && out[2 * BANDS - 1] < 0.2);

        // 16-band view keeps the peaks in the right groups.
        let c = Spectrum::coarse(&out, 16);
        assert_eq!(c.len(), 32);
        assert_eq!(c[li / 4], lv);
        assert_eq!(c[16 + ri / 4], rv);

        // Silence: values fall and reach exactly zero within a second.
        let step = RATE as usize / 60;
        for i in 0..60 {
            s.push_silence(step);
            let v = s.update(1.0 / 60.0);
            if i == 2 {
                // Window is fully silent now; levels fade rather than cut out.
                assert!(v[BANDS + ri] > 0.0 && v[BANDS + ri] < rv, "{}", v[BANDS + ri]);
            }
        }
        assert!(s.levels().iter().all(|&v| v == 0.0), "{:?}", s.levels());
    }

    #[test]
    fn soft_gain_lifts_quiet_music_but_silence_stays_zero() {
        // 3% amplitude: without gain this would sit around 0.37.
        let mut s = Spectrum::new(RATE);
        let out = run(&mut s, 0.5, (523.25, 0.03), (523.25, 0.03));
        let (_, peak) = argmax(&out);
        assert!(peak > 0.75, "quiet audio should be lifted, peak {peak}");

        // Loud input is never pushed past 1.
        let out = run(&mut s, 0.5, (523.25, 1.0), (523.25, 1.0));
        assert!(out.iter().all(|&v| v <= 1.0));

        // True silence after a long quiet stretch (gain maxed) stays at zero.
        let mut s = Spectrum::new(RATE);
        run(&mut s, 0.2, (523.25, 0.001), (523.25, 0.001));
        let step = RATE as usize / 60;
        for _ in 0..120 {
            s.push_silence(step);
            s.update(1.0 / 60.0);
        }
        assert!(s.levels().iter().all(|&v| v == 0.0));
        // Never-fed analyser is silent too.
        assert!(Spectrum::new(44_100).update(0.016).iter().all(|&v| v == 0.0));
    }

    #[test]
    fn works_at_other_sample_rates() {
        for rate in [22_050, 44_100, 96_000, 192_000] {
            let s = Spectrum::new(rate);
            for &(lo, hi) in &s.edges {
                assert!(lo >= 1 && lo < hi && hi <= N / 2, "{rate}: {lo}..{hi}");
            }
        }
    }
}
