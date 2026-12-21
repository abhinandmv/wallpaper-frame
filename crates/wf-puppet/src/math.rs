//! The small amount of 3D math a skeleton needs: vectors, quaternions, 4×4 matrices and
//! translation/rotation/scale transforms.
//!
//! Matrices are column-major (`m[col * 4 + row]`, translation in `12..15`), matching `.mdl`.
//! Rotations compose as `Rz · Ry · Rx` (x applied first), which is how `.mdl` Euler keys read.

use std::ops::{Add, Mul, Neg, Sub};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Vec3 = Vec3::new(0.0, 0.0, 0.0);
    pub const ONE: Vec3 = Vec3::new(1.0, 1.0, 1.0);

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn from_array(a: [f32; 3]) -> Self {
        Self::new(a[0], a[1], a[2])
    }

    pub fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }

    pub fn dot(self, o: Vec3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(self.y * o.z - self.z * o.y, self.z * o.x - self.x * o.z, self.x * o.y - self.y * o.x)
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    pub fn lerp(self, to: Vec3, t: f32) -> Vec3 {
        self + (to - self) * t
    }

    /// Component-wise product.
    pub fn scaled(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x * o.x, self.y * o.y, self.z * o.z)
    }
}

impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

impl Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, s: f32) -> Vec3 {
        Vec3::new(self.x * s, self.y * s, self.z * s)
    }
}

impl Neg for Vec3 {
    type Output = Vec3;
    fn neg(self) -> Vec3 {
        self * -1.0
    }
}

/// Unit quaternion (`w` is the scalar part).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Default for Quat {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Quat = Quat { x: 0.0, y: 0.0, z: 0.0, w: 1.0 };

    pub fn from_axis_angle(axis: Vec3, radians: f32) -> Quat {
        let len = axis.length();
        if len <= f32::EPSILON {
            return Quat::IDENTITY;
        }
        let (s, c) = (radians * 0.5).sin_cos();
        let a = axis * (s / len);
        Quat { x: a.x, y: a.y, z: a.z, w: c }
    }

    /// Euler angles in radians, applied x, then y, then z (`Rz · Ry · Rx`).
    pub fn from_euler(r: [f32; 3]) -> Quat {
        Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), r[2])
            * Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), r[1])
            * Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), r[0])
    }

    pub fn dot(self, o: Quat) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z + self.w * o.w
    }

    /// Unit length; a degenerate (zero or non-finite) quaternion becomes identity.
    pub fn normalized(self) -> Quat {
        let len = self.dot(self).sqrt();
        if !(len > 1e-12 && len.is_finite()) {
            return Quat::IDENTITY;
        }
        let k = 1.0 / len;
        Quat { x: self.x * k, y: self.y * k, z: self.z * k, w: self.w * k }
    }

    pub fn conjugate(self) -> Quat {
        Quat { x: -self.x, y: -self.y, z: -self.z, w: self.w }
    }

    fn scale(self, k: f32) -> Quat {
        Quat { x: self.x * k, y: self.y * k, z: self.z * k, w: self.w * k }
    }

    /// Shortest-arc spherical interpolation; nearly parallel inputs fall back to a normalised lerp.
    pub fn slerp(self, to: Quat, t: f32) -> Quat {
        let mut d = self.dot(to);
        // q and -q are the same rotation; flip to take the short way round.
        let to = if d < 0.0 {
            d = -d;
            to.scale(-1.0)
        } else {
            to
        };
        let (a, b) = if d > 0.9995 {
            (1.0 - t, t)
        } else {
            let theta = d.min(1.0).acos();
            let s = theta.sin();
            (((1.0 - t) * theta).sin() / s, (t * theta).sin() / s)
        };
        Quat {
            x: self.x * a + to.x * b,
            y: self.y * a + to.y * b,
            z: self.z * a + to.z * b,
            w: self.w * a + to.w * b,
        }
        .normalized()
    }

    pub fn rotate(self, v: Vec3) -> Vec3 {
        let u = Vec3::new(self.x, self.y, self.z);
        let t = u.cross(v) * 2.0;
        v + t * self.w + u.cross(t)
    }

    /// From the three orthonormal basis columns of a rotation matrix.
    pub fn from_basis(c0: Vec3, c1: Vec3, c2: Vec3) -> Quat {
        let (m00, m11, m22) = (c0.x, c1.y, c2.z);
        let trace = m00 + m11 + m22;
        let q = if trace > 0.0 {
            let s = (trace + 1.0).sqrt() * 2.0;
            Quat { w: 0.25 * s, x: (c1.z - c2.y) / s, y: (c2.x - c0.z) / s, z: (c0.y - c1.x) / s }
        } else if m00 > m11 && m00 > m22 {
            let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
            Quat { w: (c1.z - c2.y) / s, x: 0.25 * s, y: (c1.x + c0.y) / s, z: (c2.x + c0.z) / s }
        } else if m11 > m22 {
            let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
            Quat { w: (c2.x - c0.z) / s, x: (c1.x + c0.y) / s, y: 0.25 * s, z: (c2.y + c1.z) / s }
        } else {
            let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
            Quat { w: (c0.y - c1.x) / s, x: (c2.x + c0.z) / s, y: (c2.y + c1.z) / s, z: 0.25 * s }
        };
        q.normalized()
    }
}

impl Mul for Quat {
    type Output = Quat;
    /// `a * b` rotates by `b` first, then `a`.
    fn mul(self, b: Quat) -> Quat {
        let a = self;
        Quat {
            w: a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
            x: a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
            y: a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
            z: a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        }
    }
}

/// Column-major 4×4 matrix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4(pub [f32; 16]);

impl Default for Mat4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat4 {
    pub const IDENTITY: Mat4 =
        Mat4([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);

    fn col(&self, c: usize) -> Vec3 {
        Vec3::new(self.0[c * 4], self.0[c * 4 + 1], self.0[c * 4 + 2])
    }

    pub fn translation(&self) -> Vec3 {
        self.col(3)
    }

    pub fn transposed(&self) -> Mat4 {
        let mut t = [0.0; 16];
        for c in 0..4 {
            for r in 0..4 {
                t[r * 4 + c] = self.0[c * 4 + r];
            }
        }
        Mat4(t)
    }

    /// `T · R · S`.
    pub fn compose(t: &Transform) -> Mat4 {
        let q = t.rotation;
        let (x, y, z, w) = (q.x, q.y, q.z, q.w);
        let c0 = Vec3::new(1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)) * t.scale.x;
        let c1 = Vec3::new(2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)) * t.scale.y;
        let c2 = Vec3::new(2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)) * t.scale.z;
        let p = t.translation;
        Mat4([c0.x, c0.y, c0.z, 0.0, c1.x, c1.y, c1.z, 0.0, c2.x, c2.y, c2.z, 0.0, p.x, p.y, p.z, 1.0])
    }

    /// Splits an affine matrix back into `T · R · S`. A mirroring matrix gets a negative x scale;
    /// a collapsed axis gets scale 0 and the rotation is rebuilt from the remaining axes.
    pub fn decompose(&self) -> Transform {
        let (mut c0, mut c1, mut c2) = (self.col(0), self.col(1), self.col(2));
        let mut s = Vec3::new(c0.length(), c1.length(), c2.length());
        if c0.dot(c1.cross(c2)) < 0.0 {
            s.x = -s.x;
        }
        let unit = |c: Vec3, len: f32| if len.abs() > 1e-8 { c * (1.0 / len) } else { Vec3::ZERO };
        c0 = unit(c0, s.x);
        c1 = unit(c1, s.y);
        c2 = unit(c2, s.z);
        // Rebuild a missing axis so the basis stays orthonormal.
        if c0 == Vec3::ZERO {
            c0 = c1.cross(c2);
        }
        if c1 == Vec3::ZERO {
            c1 = c2.cross(c0);
        }
        if c2 == Vec3::ZERO {
            c2 = c0.cross(c1);
        }
        let rotation = if c0.length() < 0.5 || c1.length() < 0.5 || c2.length() < 0.5 {
            Quat::IDENTITY
        } else {
            Quat::from_basis(c0, c1, c2)
        };
        Transform { translation: self.translation(), rotation, scale: s }
    }

    /// General inverse by Gauss-Jordan elimination with partial pivoting; `None` when singular.
    pub fn inverse(&self) -> Option<Mat4> {
        // Work row-major in `a`, augmented with identity in `b`.
        let mut a = self.transposed().0;
        let mut b = Mat4::IDENTITY.0;
        for col in 0..4 {
            let pivot = (col..4).max_by(|&i, &j| a[i * 4 + col].abs().total_cmp(&a[j * 4 + col].abs()))?;
            let p = a[pivot * 4 + col];
            if p.is_nan() || p.abs() <= 1e-12 {
                return None;
            }
            for k in 0..4 {
                a.swap(col * 4 + k, pivot * 4 + k);
                b.swap(col * 4 + k, pivot * 4 + k);
            }
            for k in 0..4 {
                a[col * 4 + k] /= p;
                b[col * 4 + k] /= p;
            }
            for row in (0..4).filter(|&r| r != col) {
                let f = a[row * 4 + col];
                for k in 0..4 {
                    a[row * 4 + k] -= f * a[col * 4 + k];
                    b[row * 4 + k] -= f * b[col * 4 + k];
                }
            }
        }
        Some(Mat4(b).transposed())
    }

    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        self.col(0) * p.x + self.col(1) * p.y + self.col(2) * p.z + self.col(3)
    }

    pub fn is_finite(&self) -> bool {
        self.0.iter().all(|v| v.is_finite())
    }
}

impl Mul for Mat4 {
    type Output = Mat4;
    fn mul(self, b: Mat4) -> Mat4 {
        let mut out = [0.0; 16];
        for c in 0..4 {
            for r in 0..4 {
                out[c * 4 + r] = (0..4).map(|k| self.0[k * 4 + r] * b.0[c * 4 + k]).sum();
            }
        }
        Mat4(out)
    }
}

/// Translation, rotation and scale of one bone relative to its parent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Transform = Transform { translation: Vec3::ZERO, rotation: Quat::IDENTITY, scale: Vec3::ONE };

    /// From an `.mdl` key: position, Euler rotation (radians), scale.
    pub fn from_key(k: &wf_pkg::mdl::Key) -> Transform {
        Transform {
            translation: Vec3::from_array(k.position),
            rotation: Quat::from_euler(k.rotation).normalized(),
            scale: Vec3::from_array(k.scale),
        }
    }

    pub fn matrix(&self) -> Mat4 {
        Mat4::compose(self)
    }

    /// Linear in translation and scale, spherical in rotation.
    pub fn interpolate(&self, to: &Transform, t: f32) -> Transform {
        Transform {
            translation: self.translation.lerp(to.translation, t),
            rotation: self.rotation.slerp(to.rotation, t),
            scale: self.scale.lerp(to.scale, t),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &Mat4, b: &Mat4, eps: f32) -> bool {
        a.0.iter().zip(b.0.iter()).all(|(x, y)| (x - y).abs() <= eps)
    }

    #[test]
    fn matrix_from_parts_splits_back_and_inverts() {
        let t = Transform {
            translation: Vec3::new(3.0, -7.5, 0.25),
            rotation: Quat::from_euler([0.3, -1.1, 2.4]),
            scale: Vec3::new(1.5, 0.5, 2.0),
        };
        let m = t.matrix();
        let back = m.decompose();
        assert!(close(&back.matrix(), &m, 1e-5), "{back:?}");
        assert!((back.scale - t.scale).length() < 1e-5);
        assert!(back.rotation.dot(t.rotation).abs() > 0.99999);
        let inv = m.inverse().unwrap();
        assert!(close(&(m * inv), &Mat4::IDENTITY, 1e-5));
        assert!(close(&(inv * m), &Mat4::IDENTITY, 1e-5));
        // Mirrored matrices keep their handedness through a round trip.
        let mirrored = Transform { scale: Vec3::new(-2.0, 1.0, 1.0), ..t }.matrix();
        assert!(close(&mirrored.decompose().matrix(), &mirrored, 1e-5));
        // Singular matrices have no inverse.
        let flat = Transform { scale: Vec3::new(1.0, 0.0, 1.0), ..t }.matrix();
        assert!(flat.inverse().is_none());
        assert!(close(&flat.decompose().matrix(), &flat, 1e-5));
    }

    #[test]
    fn euler_order_is_x_then_y_then_z() {
        let q = Quat::from_euler([std::f32::consts::FRAC_PI_2, 0.0, std::f32::consts::FRAC_PI_2]);
        // x first takes +y to +z; z then leaves +z alone.
        let v = q.rotate(Vec3::new(0.0, 1.0, 0.0));
        assert!((v - Vec3::new(0.0, 0.0, 1.0)).length() < 1e-6, "{v:?}");
        // The matrix agrees with the quaternion.
        let m = Transform { rotation: q, ..Transform::IDENTITY }.matrix();
        assert!((m.transform_point(Vec3::new(1.0, 2.0, 3.0)) - q.rotate(Vec3::new(1.0, 2.0, 3.0))).length() < 1e-5);
    }

    #[test]
    fn slerp_edge_cases() {
        let z = Vec3::new(0.0, 0.0, 1.0);
        let a = Quat::from_axis_angle(z, 0.2);
        let b = Quat::from_axis_angle(z, 1.0);
        // Halfway between 0.2 and 1.0 rad.
        assert!(a.slerp(b, 0.5).dot(Quat::from_axis_angle(z, 0.6)).abs() > 0.99999);
        // Opposite hemisphere: -b is the same rotation and must take the same short path.
        let neg = Quat { x: -b.x, y: -b.y, z: -b.z, w: -b.w };
        assert!(a.slerp(neg, 0.5).dot(Quat::from_axis_angle(z, 0.6)).abs() > 0.99999);
        // Tiny angles do not divide by ~0.
        let c = Quat::from_axis_angle(z, 0.2 + 1e-6);
        let m = a.slerp(c, 0.5);
        assert!(m.x.is_finite() && (m.dot(m) - 1.0).abs() < 1e-5);
        // Endpoints are exact and degenerate input normalises to identity.
        assert!(a.slerp(b, 0.0).dot(a) > 0.99999 && a.slerp(b, 1.0).dot(b) > 0.99999);
        assert_eq!(Quat { x: 0.0, y: 0.0, z: 0.0, w: 0.0 }.normalized(), Quat::IDENTITY);
        // 180° apart about different axes still yields a unit quaternion.
        let h = Quat::IDENTITY.slerp(Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), std::f32::consts::PI), 0.5);
        assert!((h.dot(h) - 1.0).abs() < 1e-5);
    }
}
