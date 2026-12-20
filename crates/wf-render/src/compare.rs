//! Image comparison for render tests: PSNR, SSIM, mean absolute error and a diff image.

use crate::Rgba;

#[derive(Clone, Debug)]
pub struct Comparison {
    /// Peak signal-to-noise ratio over RGB in dB; `f64::INFINITY` when identical.
    pub psnr: f64,
    /// Mean structural similarity of luma over 8×8 windows (1 = identical).
    pub ssim: f64,
    /// Mean absolute RGB difference, 0..255.
    pub mae: f64,
    /// Largest single-channel difference.
    pub max_diff: u8,
    /// Per-pixel |a−b| amplified ×4, opaque.
    pub diff: Rgba,
}

/// Compares two same-sized images; `None` when the sizes differ.
pub fn compare(a: &Rgba, b: &Rgba) -> Option<Comparison> {
    if (a.width, a.height) != (b.width, b.height) || a.pixels.len() != b.pixels.len() {
        return None;
    }
    let (mut se, mut ae, mut max) = (0f64, 0f64, 0u8);
    let mut diff = Vec::with_capacity(a.pixels.len());
    for (p, q) in a.pixels.as_chunks::<4>().0.iter().zip(b.pixels.as_chunks::<4>().0.iter()) {
        for c in 0..3 {
            let d = p[c].abs_diff(q[c]);
            max = max.max(d);
            se += f64::from(d) * f64::from(d);
            ae += f64::from(d);
            diff.push(d.saturating_mul(4));
        }
        diff.push(255);
    }
    let n = (a.pixels.len() / 4 * 3).max(1) as f64;
    let mse = se / n;
    let psnr = if mse == 0.0 { f64::INFINITY } else { 10.0 * (255.0f64 * 255.0 / mse).log10() };
    Some(Comparison { psnr, ssim: ssim(a, b), mae: ae / n, max_diff: max, diff: Rgba { width: a.width, height: a.height, pixels: diff } })
}

fn luma(img: &Rgba) -> Vec<f64> {
    img.pixels.as_chunks::<4>().0.iter().map(|p| 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2])).collect()
}

fn ssim(a: &Rgba, b: &Rgba) -> f64 {
    const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
    const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);
    let (la, lb) = (luma(a), luma(b));
    let (w, h) = (a.width as usize, a.height as usize);
    let win = 8.min(w).min(h).max(1);
    let (mut total, mut count) = (0.0, 0usize);
    let mut y = 0;
    while y + win <= h {
        let mut x = 0;
        while x + win <= w {
            let (mut ma, mut mb) = (0.0, 0.0);
            for j in y..y + win {
                for i in x..x + win {
                    ma += la[j * w + i];
                    mb += lb[j * w + i];
                }
            }
            let k = (win * win) as f64;
            (ma, mb) = (ma / k, mb / k);
            let (mut va, mut vb, mut cov) = (0.0, 0.0, 0.0);
            for j in y..y + win {
                for i in x..x + win {
                    let (da, db) = (la[j * w + i] - ma, lb[j * w + i] - mb);
                    va += da * da;
                    vb += db * db;
                    cov += da * db;
                }
            }
            (va, vb, cov) = (va / k, vb / k, cov / k);
            total += ((2.0 * ma * mb + C1) * (2.0 * cov + C2)) / ((ma * ma + mb * mb + C1) * (va + vb + C2));
            count += 1;
            x += win;
        }
        y += win;
    }
    if count == 0 { 1.0 } else { total / count as f64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32) -> Rgba {
        Rgba { width: w, height: h, pixels: (0..w * h).flat_map(|i| [(i % 256) as u8, (i / 3 % 256) as u8, 40, 255]).collect() }
    }

    #[test]
    fn identical_images_are_perfect_and_modified_ones_are_bounded() {
        let a = gradient(32, 32);
        let same = compare(&a, &a).unwrap();
        assert!(same.psnr.is_infinite() && (same.ssim - 1.0).abs() < 1e-12 && same.mae == 0.0 && same.max_diff == 0);
        let mut b = a.clone();
        for p in b.pixels.as_chunks_mut::<4>().0.iter_mut().step_by(3) {
            p[0] = p[0].wrapping_add(60);
        }
        let c = compare(&a, &b).unwrap();
        assert!(c.psnr.is_finite() && c.psnr > 5.0 && c.psnr < 40.0, "{}", c.psnr);
        assert!(c.ssim < 0.999 && c.ssim > -1.0, "{}", c.ssim);
        assert!(c.mae > 0.0 && c.max_diff > 0);
        assert_eq!(c.diff.pixels.len(), a.pixels.len());
        assert!(compare(&a, &gradient(16, 32)).is_none());
    }
}
