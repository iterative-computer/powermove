//! The three.js r180 matrix operations model import needs, in f64 with
//! three.js's operation order: column-major 4 × 4 matrices (`elements`).

use crate::gltf::math::{Mat4, apply, determinant, quaternion_from_rotation};

/// `Matrix4.decompose()`: translation, quaternion, scale.
pub fn decompose(m: &Mat4) -> ([f64; 3], [f64; 4], [f64; 3]) {
    let len = |x: f64, y: f64, z: f64| (x * x + y * y + z * z).sqrt();
    let mut sx = len(m[0], m[1], m[2]);
    let sy = len(m[4], m[5], m[6]);
    let sz = len(m[8], m[9], m[10]);
    if determinant(m) < 0.0 {
        sx = -sx;
    }
    let t = [m[12], m[13], m[14]];
    let mut r = *m;
    let (ix, iy, iz) = (1.0 / sx, 1.0 / sy, 1.0 / sz);
    r[0] *= ix;
    r[1] *= ix;
    r[2] *= ix;
    r[4] *= iy;
    r[5] *= iy;
    r[6] *= iy;
    r[8] *= iz;
    r[9] *= iz;
    r[10] *= iz;
    (t, quaternion_from_rotation(&r), [sx, sy, sz])
}

/// An axis-aligned box (`Box3`), empty as three.js makes it empty.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Box3 {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Default for Box3 {
    fn default() -> Self {
        Box3 {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        }
    }
}

impl Box3 {
    pub fn is_empty(&self) -> bool {
        self.max[0] < self.min[0] || self.max[1] < self.min[1] || self.max[2] < self.min[2]
    }

    pub fn expand_by_point(&mut self, p: [f64; 3]) {
        for (c, v) in p.into_iter().enumerate() {
            self.min[c] = self.min[c].min(v);
            self.max[c] = self.max[c].max(v);
        }
    }

    pub fn union(&mut self, b: &Box3) {
        for c in 0..3 {
            self.min[c] = self.min[c].min(b.min[c]);
            self.max[c] = self.max[c].max(b.max[c]);
        }
    }

    /// `Box3.applyMatrix4(m)`: the box of its 8 transformed corners.
    pub fn apply_matrix(&self, m: &Mat4) -> Box3 {
        if self.is_empty() {
            return *self;
        }
        let (lo, hi) = (self.min, self.max);
        let mut out = Box3::default();
        for &x in &[lo[0], hi[0]] {
            for &y in &[lo[1], hi[1]] {
                for &z in &[lo[2], hi[2]] {
                    out.expand_by_point(apply(m, [x, y, z]));
                }
            }
        }
        out
    }

    /// `getCenter` (three.js: `(min + max) · 0.5`).
    pub fn center(&self) -> [f64; 3] {
        std::array::from_fn(|c| (self.min[c] + self.max[c]) * 0.5)
    }

    /// `getSize(...).length()`.
    pub fn diagonal(&self) -> f64 {
        let s: [f64; 3] = std::array::from_fn(|c| self.max[c] - self.min[c]);
        (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gltf::math::{IDENTITY, compose, invert, multiply};

    #[test]
    fn compose_and_decompose_round_trip() {
        let q = {
            let (s, c) = (0.3f64.sin(), 0.3f64.cos());
            [0.0, s, 0.0, c]
        };
        let m = compose([1.0, 2.0, 3.0], q, [2.0, 3.0, 4.0]);
        let (t, r, s) = decompose(&m);
        assert_eq!(t, [1.0, 2.0, 3.0]);
        for c in 0..4 {
            assert!((r[c] - q[c]).abs() < 1e-12);
        }
        for (a, b) in s.iter().zip([2.0, 3.0, 4.0]) {
            assert!((a - b).abs() < 1e-12);
        }
        assert_eq!(multiply(&IDENTITY, &m), m);
        let back = multiply(&m, &invert(&m));
        for (a, b) in back.iter().zip(IDENTITY) {
            assert!((a - b).abs() < 1e-12);
        }
        assert_eq!(invert(&[0.0; 16]), [0.0; 16]);
        assert_eq!(apply(&m, [0.0; 3]), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn boxes_transform_their_corners() {
        let mut b = Box3::default();
        assert!(b.is_empty());
        b.expand_by_point([-1.0, -1.0, -1.0]);
        b.expand_by_point([1.0, 1.0, 1.0]);
        let q = [
            0.0,
            (std::f64::consts::FRAC_PI_8).sin(),
            0.0,
            (std::f64::consts::FRAC_PI_8).cos(),
        ];
        let r = b.apply_matrix(&compose([0.0; 3], q, [1.0; 3]));
        assert!((r.max[0] - 2f64.sqrt()).abs() < 1e-12);
        assert_eq!(b.center(), [0.0; 3]);
        assert!((b.diagonal() - 12f64.sqrt()).abs() < 1e-12);
    }
}
