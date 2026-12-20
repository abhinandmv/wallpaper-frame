//! Smooth 3D gradient noise for turbulence: hashed lattice gradients blended
//! with a quintic curve, so values and first derivatives are continuous.

use crate::rng::mix64;

fn corner(i: [i32; 3], d: [f32; 3]) -> f32 {
    let h = mix64(
        (i[0] as u32 as u64)
            ^ mix64((i[1] as u32 as u64) ^ mix64(i[2] as u32 as u64 ^ 0xa076_1d64_78bd_642f)),
    );
    // One of twelve cube-edge directions.
    let [x, y, z] = d;
    match h % 12 {
        0 => x + y,
        1 => -x + y,
        2 => x - y,
        3 => -x - y,
        4 => x + z,
        5 => -x + z,
        6 => x - z,
        7 => -x - z,
        8 => y + z,
        9 => -y + z,
        10 => y - z,
        _ => -y - z,
    }
}

fn ease(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Noise in `[-1, 1]`, zero at every lattice point.
pub fn noise3(p: [f32; 3]) -> f32 {
    let cell = p.map(|v| v.floor());
    let i = cell.map(|v| v as i32);
    let f = [p[0] - cell[0], p[1] - cell[1], p[2] - cell[2]];
    let w = f.map(ease);
    let g = |dx: i32, dy: i32, dz: i32| {
        corner(
            [
                i[0].wrapping_add(dx),
                i[1].wrapping_add(dy),
                i[2].wrapping_add(dz),
            ],
            [f[0] - dx as f32, f[1] - dy as f32, f[2] - dz as f32],
        )
    };
    let x00 = lerp(g(0, 0, 0), g(1, 0, 0), w[0]);
    let x10 = lerp(g(0, 1, 0), g(1, 1, 0), w[0]);
    let x01 = lerp(g(0, 0, 1), g(1, 0, 1), w[0]);
    let x11 = lerp(g(0, 1, 1), g(1, 1, 1), w[0]);
    let v = lerp(lerp(x00, x10, w[1]), lerp(x01, x11, w[1]), w[2]);
    v.clamp(-1.0, 1.0)
}

/// Three decorrelated noise channels: a smooth vector field.
pub fn noise_vec3(p: [f32; 3]) -> [f32; 3] {
    [
        noise3(p),
        noise3([p[0] + 31.416, p[1] - 47.853, p[2] + 12.679]),
        noise3([p[0] - 19.191, p[1] + 73.204, p[2] - 58.337]),
    ]
}

/// Three octaves of [`noise3`], still in `[-1, 1]`.
pub fn fbm3(p: [f32; 3]) -> f32 {
    let mut sum = 0.0;
    let mut amp = 0.5714;
    let mut q = p;
    for _ in 0..3 {
        sum += amp * noise3(q);
        amp *= 0.5;
        q = q.map(|v| v * 2.03 + 1.7);
    }
    sum.clamp(-1.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_is_smooth_bounded_and_varied() {
        let step = 0.001;
        let mut prev = noise3([0.3, 0.85, 0.11]);
        let (mut lo, mut hi, mut worst) = (f32::MAX, f32::MIN, 0.0f32);
        for k in 1..20_000 {
            let x = 0.3 + k as f32 * step;
            let v = noise3([x, 0.7 + x * 0.5, 0.11]);
            worst = worst.max((v - prev).abs());
            lo = lo.min(v);
            hi = hi.max(v);
            prev = v;
        }
        // Bounded gradient: samples a small step apart stay close.
        assert!(worst < step * 4.0, "jump {worst}");
        assert!(lo >= -1.0 && hi <= 1.0);
        assert!(hi - lo > 0.6, "too flat: {lo}..{hi}");
        assert_eq!(noise3([3.0, -2.0, 5.0]), 0.0);
        assert_eq!(noise3([0.4, 1.4, 2.4]), noise3([0.4, 1.4, 2.4]));
        let v = noise_vec3([0.5, 0.25, 0.75]);
        assert!(v[0] != v[1] && v[1] != v[2]);
        assert!(fbm3([1.3, 2.1, 0.2]).abs() <= 1.0);
    }
}
