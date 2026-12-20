//! Row-vector 4×4 matrices (`clip = pos × M`), the convention wf-shader's HLSL expects.

use std::ops::Mul;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat4(pub [[f32; 4]; 4]);

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4([[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);

    pub fn translate(t: [f32; 3]) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        m.0[3] = [t[0], t[1], t[2], 1.0];
        m
    }

    pub fn scale(s: [f32; 3]) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        (m.0[0][0], m.0[1][1], m.0[2][2]) = (s[0], s[1], s[2]);
        m
    }

    /// Euler angles in radians, applied X then Y then Z.
    pub fn rotate(a: [f32; 3]) -> Mat4 {
        let (sx, cx) = a[0].sin_cos();
        let (sy, cy) = a[1].sin_cos();
        let (sz, cz) = a[2].sin_cos();
        let rx = Mat4([[1.0, 0.0, 0.0, 0.0], [0.0, cx, sx, 0.0], [0.0, -sx, cx, 0.0], [0.0, 0.0, 0.0, 1.0]]);
        let ry = Mat4([[cy, 0.0, -sy, 0.0], [0.0, 1.0, 0.0, 0.0], [sy, 0.0, cy, 0.0], [0.0, 0.0, 0.0, 1.0]]);
        let rz = Mat4([[cz, sz, 0.0, 0.0], [-sz, cz, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);
        rx * ry * rz
    }

    /// Scale, rotate, then translate.
    pub fn srt(s: [f32; 3], r: [f32; 3], t: [f32; 3]) -> Mat4 {
        Mat4::scale(s) * Mat4::rotate(r) * Mat4::translate(t)
    }

    /// Maps x∈[l,r], y∈[b,t], z∈[n,f] to D3D clip space (z → 0..1).
    pub fn ortho(l: f32, r: f32, b: f32, t: f32, n: f32, f: f32) -> Mat4 {
        Mat4([
            [2.0 / (r - l), 0.0, 0.0, 0.0],
            [0.0, 2.0 / (t - b), 0.0, 0.0],
            [0.0, 0.0, 1.0 / (f - n), 0.0],
            [-(r + l) / (r - l), -(t + b) / (t - b), -n / (f - n), 1.0],
        ])
    }

    /// Right-handed perspective (camera looks down −z), D3D depth range.
    pub fn perspective(fov_y_deg: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
        let h = 1.0 / (fov_y_deg.to_radians() * 0.5).tan();
        let w = h / aspect.max(1e-6);
        let q = far / (near - far);
        Mat4([[w, 0.0, 0.0, 0.0], [0.0, h, 0.0, 0.0], [0.0, 0.0, q, -1.0], [0.0, 0.0, q * near, 0.0]])
    }

    /// Right-handed view matrix.
    pub fn look_at(eye: [f32; 3], center: [f32; 3], up: [f32; 3]) -> Mat4 {
        let z = normalize(sub(eye, center));
        let z = if z == [0.0; 3] { [0.0, 0.0, 1.0] } else { z };
        let x = normalize(cross(up, z));
        let x = if x == [0.0; 3] { [1.0, 0.0, 0.0] } else { x };
        let y = cross(z, x);
        Mat4([
            [x[0], y[0], z[0], 0.0],
            [x[1], y[1], z[1], 0.0],
            [x[2], y[2], z[2], 0.0],
            [-dot(x, eye), -dot(y, eye), -dot(z, eye), 1.0],
        ])
    }

    pub fn transform(&self, p: [f32; 4]) -> [f32; 4] {
        let m = &self.0;
        std::array::from_fn(|c| p[0] * m[0][c] + p[1] * m[1][c] + p[2] * m[2][c] + p[3] * m[3][c])
    }

    pub fn flat(&self) -> [f32; 16] {
        let m = &self.0;
        std::array::from_fn(|i| m[i / 4][i % 4])
    }

    /// General inverse (cofactors); a singular matrix returns identity.
    pub fn inverse(&self) -> Mat4 {
        let a = self.flat();
        let mut inv = [0f32; 16];
        inv[0] = a[5] * a[10] * a[15] - a[5] * a[11] * a[14] - a[9] * a[6] * a[15] + a[9] * a[7] * a[14] + a[13] * a[6] * a[11] - a[13] * a[7] * a[10];
        inv[4] = -a[4] * a[10] * a[15] + a[4] * a[11] * a[14] + a[8] * a[6] * a[15] - a[8] * a[7] * a[14] - a[12] * a[6] * a[11] + a[12] * a[7] * a[10];
        inv[8] = a[4] * a[9] * a[15] - a[4] * a[11] * a[13] - a[8] * a[5] * a[15] + a[8] * a[7] * a[13] + a[12] * a[5] * a[11] - a[12] * a[7] * a[9];
        inv[12] = -a[4] * a[9] * a[14] + a[4] * a[10] * a[13] + a[8] * a[5] * a[14] - a[8] * a[6] * a[13] - a[12] * a[5] * a[10] + a[12] * a[6] * a[9];
        inv[1] = -a[1] * a[10] * a[15] + a[1] * a[11] * a[14] + a[9] * a[2] * a[15] - a[9] * a[3] * a[14] - a[13] * a[2] * a[11] + a[13] * a[3] * a[10];
        inv[5] = a[0] * a[10] * a[15] - a[0] * a[11] * a[14] - a[8] * a[2] * a[15] + a[8] * a[3] * a[14] + a[12] * a[2] * a[11] - a[12] * a[3] * a[10];
        inv[9] = -a[0] * a[9] * a[15] + a[0] * a[11] * a[13] + a[8] * a[1] * a[15] - a[8] * a[3] * a[13] - a[12] * a[1] * a[11] + a[12] * a[3] * a[9];
        inv[13] = a[0] * a[9] * a[14] - a[0] * a[10] * a[13] - a[8] * a[1] * a[14] + a[8] * a[2] * a[13] + a[12] * a[1] * a[10] - a[12] * a[2] * a[9];
        inv[2] = a[1] * a[6] * a[15] - a[1] * a[7] * a[14] - a[5] * a[2] * a[15] + a[5] * a[3] * a[14] + a[13] * a[2] * a[7] - a[13] * a[3] * a[6];
        inv[6] = -a[0] * a[6] * a[15] + a[0] * a[7] * a[14] + a[4] * a[2] * a[15] - a[4] * a[3] * a[14] - a[12] * a[2] * a[7] + a[12] * a[3] * a[6];
        inv[10] = a[0] * a[5] * a[15] - a[0] * a[7] * a[13] - a[4] * a[1] * a[15] + a[4] * a[3] * a[13] + a[12] * a[1] * a[7] - a[12] * a[3] * a[5];
        inv[14] = -a[0] * a[5] * a[14] + a[0] * a[6] * a[13] + a[4] * a[1] * a[14] - a[4] * a[2] * a[13] - a[12] * a[1] * a[6] + a[12] * a[2] * a[5];
        inv[3] = -a[1] * a[6] * a[11] + a[1] * a[7] * a[10] + a[5] * a[2] * a[11] - a[5] * a[3] * a[10] - a[9] * a[2] * a[7] + a[9] * a[3] * a[6];
        inv[7] = a[0] * a[6] * a[11] - a[0] * a[7] * a[10] - a[4] * a[2] * a[11] + a[4] * a[3] * a[10] + a[8] * a[2] * a[7] - a[8] * a[3] * a[6];
        inv[11] = -a[0] * a[5] * a[11] + a[0] * a[7] * a[9] + a[4] * a[1] * a[11] - a[4] * a[3] * a[9] - a[8] * a[1] * a[7] + a[8] * a[3] * a[5];
        inv[15] = a[0] * a[5] * a[10] - a[0] * a[6] * a[9] - a[4] * a[1] * a[10] + a[4] * a[2] * a[9] + a[8] * a[1] * a[6] - a[8] * a[2] * a[5];
        let det = a[0] * inv[0] + a[1] * inv[4] + a[2] * inv[8] + a[3] * inv[12];
        if det.abs() < 1e-12 {
            return Mat4::IDENTITY;
        }
        Mat4(std::array::from_fn(|r| std::array::from_fn(|c| inv[r * 4 + c] / det)))
    }

    /// Upper-left 3×3 transposed, as 9 floats row by row (inverse-transpose → normal matrix).
    pub fn upper3_transposed(&self) -> [f32; 9] {
        let m = &self.0;
        std::array::from_fn(|i| m[i % 3][i / 3])
    }
}

impl Mul for Mat4 {
    type Output = Mat4;
    fn mul(self, o: Mat4) -> Mat4 {
        Mat4(std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| self.0[r][k] * o.0[k][c]).sum())))
    }
}

pub fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub fn normalize(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt();
    if l < 1e-12 { [0.0; 3] } else { [a[0] / l, a[1] / l, a[2] / l] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ortho_maps_corners_and_inverse_round_trips() {
        let p = Mat4::ortho(0.0, 100.0, 0.0, 50.0, -1.0, 1.0);
        let c = p.transform([100.0, 50.0, 0.0, 1.0]);
        assert!((c[0] - 1.0).abs() < 1e-5 && (c[1] - 1.0).abs() < 1e-5 && (c[2] - 0.5).abs() < 1e-5);
        let m = Mat4::srt([2.0, 3.0, 1.0], [0.1, 0.2, 0.3], [5.0, 6.0, 7.0]);
        let i = m * m.inverse();
        for (r, row) in i.0.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                assert!((v - f32::from(u8::from(r == c))).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn perspective_puts_points_in_front_inside_depth_range() {
        let v = Mat4::look_at([0.0, 0.0, 100.0], [0.0; 3], [0.0, 1.0, 0.0]);
        let p = Mat4::perspective(60.0, 1.0, 0.1, 1000.0);
        let c = (v * p).transform([0.0, 0.0, 0.0, 1.0]);
        let z = c[2] / c[3];
        assert!(z > 0.0 && z < 1.0 && c[0].abs() < 1e-4);
    }
}
