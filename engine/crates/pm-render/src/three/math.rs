//! three.js r180's math, ported where the 3D pass needs its exact numbers:
//! `Matrix4` (`lookAt`, `compose`, `invert`, `multiplyMatrices`,
//! `makePerspective`, `makeOrthographic`), `Quaternion.setFromRotationMatrix`,
//! `Matrix3.getNormalMatrix`, `Vector3.transformDirection` and `normalize`,
//! and `Color.setHex` with sRGB to linear conversion.
//!
//! Every function keeps three.js's operation order in f64; uniforms are then
//! converted to f32 as `Float32Array` does, so the values the GPU receives
//! equal three.js's (checked against recorded draws by `tests/scene3d.rs`).
//! Matrices are column-major (`elements`).

use pm_geom3d::gltf::math::{compose, quaternion_from_rotation};
use pm_geom3d::query::{make_orthographic, make_perspective};

pub type Mat4 = [f64; 16];
pub type Mat3 = [f64; 9];
pub type Vec3 = [f64; 3];

pub const IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

fn length_sq(v: Vec3) -> f64 {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
}

/// `Vector3.normalize()`: `divideScalar(length() || 1)` (a multiply by the
/// reciprocal).
pub fn normalize(v: Vec3) -> Vec3 {
    let l = length_sq(v).sqrt();
    let l = if l == 0.0 || l.is_nan() { 1.0 } else { l };
    let s = 1.0 / l;
    [v[0] * s, v[1] * s, v[2] * s]
}

/// `Vector3.crossVectors(a, b)`.
pub fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `Matrix4.lookAt(eye, target, up)`: the rotation part only (the rest of
/// `m` is kept, as three.js does).
pub fn look_at(m: &mut Mat4, eye: Vec3, target: Vec3, up: Vec3) {
    let mut z = [eye[0] - target[0], eye[1] - target[1], eye[2] - target[2]];
    if length_sq(z) == 0.0 {
        z[2] = 1.0;
    }
    z = normalize(z);
    let mut x = cross(up, z);
    if length_sq(x) == 0.0 {
        if up[2].abs() == 1.0 {
            z[0] += 0.0001;
        } else {
            z[2] += 0.0001;
        }
        z = normalize(z);
        x = cross(up, z);
    }
    x = normalize(x);
    let y = cross(z, x);
    m[0] = x[0];
    m[4] = y[0];
    m[8] = z[0];
    m[1] = x[1];
    m[5] = y[1];
    m[9] = z[1];
    m[2] = x[2];
    m[6] = y[2];
    m[10] = z[2];
}

/// `Matrix3.getNormalMatrix(m)`: `setFromMatrix4(m).invert().transpose()`.
pub fn normal_matrix(m: &Mat4) -> Mat3 {
    let te = [m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]];
    let (n11, n21, n31) = (te[0], te[1], te[2]);
    let (n12, n22, n32) = (te[3], te[4], te[5]);
    let (n13, n23, n33) = (te[6], te[7], te[8]);
    let t11 = n33 * n22 - n32 * n23;
    let t12 = n32 * n13 - n33 * n12;
    let t13 = n23 * n12 - n22 * n13;
    let det = n11 * t11 + n21 * t12 + n31 * t13;
    let inv = if det == 0.0 {
        [0.0; 9]
    } else {
        let d = 1.0 / det;
        [
            t11 * d,
            (n31 * n23 - n33 * n21) * d,
            (n32 * n21 - n31 * n22) * d,
            t12 * d,
            (n33 * n11 - n31 * n13) * d,
            (n31 * n12 - n32 * n11) * d,
            t13 * d,
            (n21 * n13 - n23 * n11) * d,
            (n22 * n11 - n21 * n12) * d,
        ]
    };
    // transpose()
    [
        inv[0], inv[3], inv[6], inv[1], inv[4], inv[7], inv[2], inv[5], inv[8],
    ]
}

/// `Vector3.transformDirection(m)` (normalized).
pub fn transform_direction(v: Vec3, e: &Mat4) -> Vec3 {
    let (x, y, z) = (v[0], v[1], v[2]);
    normalize([
        e[0] * x + e[4] * y + e[8] * z,
        e[1] * x + e[5] * y + e[9] * z,
        e[2] * x + e[6] * y + e[10] * z,
    ])
}

/// `PerspectiveCamera.updateProjectionMatrix()` without a view offset or
/// film offset.
pub fn perspective(fov: f64, aspect: f64, zoom: f64, near: f64, far: f64) -> Mat4 {
    let deg2rad = std::f64::consts::PI / 180.0;
    let top = near * libm::tan(deg2rad * 0.5 * fov) / zoom;
    let height = 2.0 * top;
    let width = aspect * height;
    let left = -0.5 * width;
    make_perspective(left, left + width, top, top - height, near, far)
}

/// `OrthographicCamera.updateProjectionMatrix()` for the frustum
/// `resizeCamera` sets (`±3 · aspect`, `±3`).
pub fn orthographic(aspect: f64, zoom: f64, near: f64, far: f64) -> Mat4 {
    let (l, r, t, b) = (-3.0 * aspect, 3.0 * aspect, 3.0, -3.0);
    let dx = (r - l) / (2.0 * zoom);
    let dy = (t - b) / (2.0 * zoom);
    let cx = (r + l) / 2.0;
    let cy = (t + b) / 2.0;
    make_orthographic(cx - dx, cx + dx, cy + dy, cy - dy, near, far)
}

/// `SRGBToLinear(c)` as three.js r180 writes it.
pub fn srgb_to_linear(c: f64) -> f64 {
    if c < 0.04045 {
        c * 0.0773993808
    } else {
        libm::pow(c * 0.9478672986 + 0.0521327014, 2.4)
    }
}

/// `LinearToSRGB(c)` as three.js r180 writes it.
pub fn linear_to_srgb(c: f64) -> f64 {
    if c < 0.0031308 {
        c * 12.92
    } else {
        1.055 * libm::pow(c, 0.41666) - 0.055
    }
}

/// `new Color().set('#RRGGBB')`: the working (linear sRGB) components.
/// `None` for anything but six hex digits (the scene schema allows only
/// those).
pub fn color_hex(s: &str) -> Option<[f64; 3]> {
    let b = s.as_bytes();
    if b.len() != 7 || b[0] != b'#' || !b[1..].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let hex = u32::from_str_radix(&s[1..], 16).ok()?;
    Some([
        srgb_to_linear(f64::from((hex >> 16) & 255) / 255.0),
        srgb_to_linear(f64::from((hex >> 8) & 255) / 255.0),
        srgb_to_linear(f64::from(hex & 255) / 255.0),
    ])
}

/// A camera's `matrixWorld` as `Object3D.lookAt` then `updateMatrixWorld`
/// leave it: the look-at rotation goes through a quaternion and
/// `compose` (scale 1).
pub fn camera_world(position: Vec3, target: Vec3, up: Vec3) -> Mat4 {
    let mut m = IDENTITY;
    look_at(&mut m, position, target, up);
    let q = quaternion_from_rotation(&m);
    compose(position, q, [1.0, 1.0, 1.0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_geom3d::gltf::math::{determinant, invert, multiply};

    #[test]
    fn invert_round_trips() {
        let m = camera_world([3.0, 2.0, 6.0], [0.0; 3], [0.0, 1.0, 0.0]);
        let p = multiply(&m, &invert(&m));
        for (i, v) in p.iter().enumerate() {
            let e = if i % 5 == 0 { 1.0 } else { 0.0 };
            assert!((v - e).abs() < 1e-12, "{i}: {v}");
        }
        assert!((determinant(&m) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn colors_decode_like_three() {
        let c = color_hex("#4C8DFF").unwrap();
        // Recorded `diffuse` for #4C8DFF (sphere-corpus). `libm::pow` and
        // V8's differ by at most an ulp of f64; the GPU receives f32.
        let recorded = [0.0722718506743852f64, 0.2663556047920505, 1.0];
        for k in 0..3 {
            assert_eq!(c[k] as f32, recorded[k] as f32);
            assert!((c[k] - recorded[k]).abs() <= 2.0 * f64::EPSILON * recorded[k]);
        }
        assert_eq!(color_hex("#4C8DF"), None);
    }

    #[test]
    fn orthographic_frustum() {
        let p = orthographic(2.0, 1.0, 0.01, 1000.0);
        assert!((p[0] - 1.0 / 6.0).abs() < 1e-15);
        assert!((p[5] - 1.0 / 3.0).abs() < 1e-15);
    }
}
