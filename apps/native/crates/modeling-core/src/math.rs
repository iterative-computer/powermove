//! Minimal zero-dependency 3D math for no_std + alloc.
use core::ops::{Add, AddAssign, Div, Mul, MulAssign, Neg, Sub, SubAssign};

pub const PI: f64 = core::f64::consts::PI;
pub const TAU: f64 = core::f64::consts::TAU;
pub const FRAC_PI_2: f64 = core::f64::consts::FRAC_PI_2;

#[cfg(not(feature = "std"))]
unsafe extern "C" {
    fn sin(x: f64) -> f64;
    fn cos(x: f64) -> f64;
    fn tan(x: f64) -> f64;
    fn acos(x: f64) -> f64;
    fn atan2(y: f64, x: f64) -> f64;
    fn sqrt(x: f64) -> f64;
    fn floor(x: f64) -> f64;
    fn ceil(x: f64) -> f64;
    fn round(x: f64) -> f64;
    fn pow(x: f64, y: f64) -> f64;
    fn sqrtf(x: f32) -> f32;
}

#[inline(always)]
pub fn fsin(x: f64) -> f64 {
    #[cfg(feature = "std")]
    { x.sin() }
    #[cfg(not(feature = "std"))]
    unsafe { sin(x) }
}
#[inline(always)]
pub fn fcos(x: f64) -> f64 {
    #[cfg(feature = "std")]
    { x.cos() }
    #[cfg(not(feature = "std"))]
    unsafe { cos(x) }
}
#[inline(always)]
pub fn ftan(x: f64) -> f64 {
    #[cfg(feature = "std")]
    { x.tan() }
    #[cfg(not(feature = "std"))]
    unsafe { tan(x) }
}
#[inline(always)]
pub fn facos(x: f64) -> f64 {
    #[cfg(feature = "std")]
    { x.acos() }
    #[cfg(not(feature = "std"))]
    unsafe { acos(x) }
}
#[inline(always)]
pub fn fatan2(y: f64, x: f64) -> f64 {
    #[cfg(feature = "std")]
    { y.atan2(x) }
    #[cfg(not(feature = "std"))]
    unsafe { atan2(y, x) }
}
#[inline(always)]
pub fn fsqrt(x: f64) -> f64 {
    #[cfg(feature = "std")]
    { x.sqrt() }
    #[cfg(not(feature = "std"))]
    unsafe { sqrt(x) }
}
#[inline(always)]
pub fn fsqrt32(x: f32) -> f32 {
    #[cfg(feature = "std")]
    { x.sqrt() }
    #[cfg(not(feature = "std"))]
    unsafe { sqrtf(x) }
}
#[inline(always)]
pub fn ffloor(x: f64) -> f64 {
    #[cfg(feature = "std")]
    { x.floor() }
    #[cfg(not(feature = "std"))]
    unsafe { floor(x) }
}
#[inline(always)]
pub fn fceil(x: f64) -> f64 {
    #[cfg(feature = "std")]
    { x.ceil() }
    #[cfg(not(feature = "std"))]
    unsafe { ceil(x) }
}
#[inline(always)]
pub fn fround(x: f64) -> f64 {
    #[cfg(feature = "std")]
    { x.round() }
    #[cfg(not(feature = "std"))]
    unsafe { round(x) }
}
#[inline(always)]
pub fn fpow(x: f64, y: f64) -> f64 {
    #[cfg(feature = "std")]
    { x.powf(y) }
    #[cfg(not(feature = "std"))]
    unsafe { pow(x, y) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct V3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl V3 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0, z: 0.0 };
    pub const ONE: Self = Self { x: 1.0, y: 1.0, z: 1.0 };
    pub const NEG_ONE: Self = Self { x: -1.0, y: -1.0, z: -1.0 };
    pub const X: Self = Self { x: 1.0, y: 0.0, z: 0.0 };
    pub const Y: Self = Self { x: 0.0, y: 1.0, z: 0.0 };
    pub const Z: Self = Self { x: 0.0, y: 0.0, z: 1.0 };

    #[inline(always)]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
    #[inline(always)]
    pub const fn splat(v: f64) -> Self {
        Self { x: v, y: v, z: v }
    }
    #[inline(always)]
    pub const fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }
    #[inline(always)]
    pub const fn to_f32(self) -> [f32; 3] {
        [self.x as f32, self.y as f32, self.z as f32]
    }
    #[inline(always)]
    pub fn dot(self, o: Self) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    #[inline(always)]
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    #[inline(always)]
    pub fn len_sq(self) -> f64 {
        self.dot(self)
    }
    #[inline(always)]
    pub fn len(self) -> f64 {
        fsqrt(self.len_sq())
    }
    #[inline(always)]
    pub fn dist_sq(self, o: Self) -> f64 {
        (self - o).len_sq()
    }
    #[inline(always)]
    pub fn dist(self, o: Self) -> f64 {
        (self - o).len()
    }
    #[inline(always)]
    pub fn normalize(self) -> Self {
        let l = self.len();
        if l > 0.0 { self * (1.0 / l) } else { Self::ZERO }
    }
    #[inline(always)]
    pub fn normalize_or_zero(self) -> Self {
        let l = self.len();
        if l > 1e-30 { self * (1.0 / l) } else { Self::ZERO }
    }
    #[inline(always)]
    pub fn try_normalize(self) -> Option<Self> {
        let l = self.len();
        if l > 1e-15 && l.is_finite() { Some(self * (1.0 / l)) } else { None }
    }
    #[inline(always)]
    pub fn min(self, o: Self) -> Self {
        Self::new(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z))
    }
    #[inline(always)]
    pub fn max(self, o: Self) -> Self {
        Self::new(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z))
    }
    #[inline(always)]
    pub fn abs(self) -> Self {
        Self::new(self.x.abs(), self.y.abs(), self.z.abs())
    }
    #[inline(always)]
    pub fn clamp(self, lo: Self, hi: Self) -> Self {
        self.max(lo).min(hi)
    }
    #[inline(always)]
    pub fn lerp(self, o: Self, t: f64) -> Self {
        self + (o - self) * t
    }
    #[inline(always)]
    pub fn max_elem(self) -> f64 {
        self.x.max(self.y).max(self.z)
    }
    #[inline(always)]
    pub fn min_elem(self) -> f64 {
        self.x.min(self.y).min(self.z)
    }
    #[inline(always)]
    pub fn max_axis(self) -> usize {
        if self.x >= self.y && self.x >= self.z { 0 }
        else if self.y >= self.z { 1 }
        else { 2 }
    }
    #[inline(always)]
    pub fn get(self, i: usize) -> f64 {
        match i { 0 => self.x, 1 => self.y, _ => self.z }
    }
    #[inline(always)]
    pub fn set(&mut self, i: usize, v: f64) {
        match i { 0 => self.x = v, 1 => self.y = v, _ => self.z = v }
    }
    #[inline(always)]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }
    #[inline(always)]
    pub fn any_ortho(self) -> Self {
        let a = if self.x.abs() < 0.9 { Self::X } else { Self::Y };
        self.cross(a).normalize()
    }
    #[inline(always)]
    pub fn mul_vec(self, o: Self) -> Self {
        Self::new(self.x * o.x, self.y * o.y, self.z * o.z)
    }
}

impl From<[f64; 3]> for V3 {
    #[inline(always)]
    fn from(a: [f64; 3]) -> Self { Self::new(a[0], a[1], a[2]) }
}
impl Add for V3 {
    type Output = Self;
    #[inline(always)]
    fn add(self, o: Self) -> Self { Self::new(self.x + o.x, self.y + o.y, self.z + o.z) }
}
impl AddAssign for V3 {
    #[inline(always)]
    fn add_assign(&mut self, o: Self) { self.x += o.x; self.y += o.y; self.z += o.z; }
}
impl Sub for V3 {
    type Output = Self;
    #[inline(always)]
    fn sub(self, o: Self) -> Self { Self::new(self.x - o.x, self.y - o.y, self.z - o.z) }
}
impl SubAssign for V3 {
    #[inline(always)]
    fn sub_assign(&mut self, o: Self) { self.x -= o.x; self.y -= o.y; self.z -= o.z; }
}
impl Mul<f64> for V3 {
    type Output = Self;
    #[inline(always)]
    fn mul(self, s: f64) -> Self { Self::new(self.x * s, self.y * s, self.z * s) }
}
impl Mul<V3> for f64 {
    type Output = V3;
    #[inline(always)]
    fn mul(self, v: V3) -> V3 { V3::new(self * v.x, self * v.y, self * v.z) }
}
impl MulAssign<f64> for V3 {
    #[inline(always)]
    fn mul_assign(&mut self, s: f64) { self.x *= s; self.y *= s; self.z *= s; }
}
impl Div<f64> for V3 {
    type Output = Self;
    #[inline(always)]
    fn div(self, s: f64) -> Self { let inv = 1.0 / s; Self::new(self.x * inv, self.y * inv, self.z * inv) }
}
impl Neg for V3 {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self { Self::new(-self.x, -self.y, -self.z) }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

impl Default for Quat {
    fn default() -> Self { Self::IDENTITY }
}

impl Quat {
    pub const IDENTITY: Self = Self { x: 0.0, y: 0.0, z: 0.0, w: 1.0 };

    #[inline(always)]
    pub fn from_axis_angle(axis: V3, angle: f64) -> Self {
        let half = angle * 0.5;
        let s = fsin(half);
        let c = fcos(half);
        Self { x: axis.x * s, y: axis.y * s, z: axis.z * s, w: c }
    }
    #[inline(always)]
    pub fn from_rotation_x(a: f64) -> Self {
        let h = a * 0.5;
        Self { x: fsin(h), y: 0.0, z: 0.0, w: fcos(h) }
    }
    #[inline(always)]
    pub fn from_rotation_y(a: f64) -> Self {
        let h = a * 0.5;
        Self { x: 0.0, y: fsin(h), z: 0.0, w: fcos(h) }
    }
    #[inline(always)]
    pub fn from_rotation_z(a: f64) -> Self {
        let h = a * 0.5;
        Self { x: 0.0, y: 0.0, z: fsin(h), w: fcos(h) }
    }
    /// Intrinsic ZYX Euler (matches glam EulerRot::ZYX with degrees [rx, ry, rz]).
    #[inline(always)]
    pub fn from_euler_deg(deg: [f64; 3]) -> Self {
        let rx = Self::from_rotation_x(deg[0].to_radians());
        let ry = Self::from_rotation_y(deg[1].to_radians());
        let rz = Self::from_rotation_z(deg[2].to_radians());
        rz.mul(ry).mul(rx)
    }
    #[inline(always)]
    pub fn from_rotation_arc(from: V3, to: V3) -> Self {
        let dot = from.dot(to);
        if dot > 0.999999999 {
            return Self::IDENTITY;
        }
        if dot < -0.999999999 {
            let axis = from.any_ortho();
            return Self { x: axis.x, y: axis.y, z: axis.z, w: 0.0 };
        }
        let c = from.cross(to);
        let w = 1.0 + dot;
        let len = fsqrt(c.len_sq() + w * w);
        let inv = 1.0 / len;
        Self { x: c.x * inv, y: c.y * inv, z: c.z * inv, w: w * inv }
    }
    #[inline(always)]
    pub fn mul(self, o: Self) -> Self {
        Self {
            x: self.w * o.x + self.x * o.w + self.y * o.z - self.z * o.y,
            y: self.w * o.y - self.x * o.z + self.y * o.w + self.z * o.x,
            z: self.w * o.z + self.x * o.y - self.y * o.x + self.z * o.w,
            w: self.w * o.w - self.x * o.x - self.y * o.y - self.z * o.z,
        }
    }
    #[inline(always)]
    pub fn rotate(self, v: V3) -> V3 {
        let u = V3::new(self.x, self.y, self.z);
        let t = u.cross(v) * 2.0;
        v + t * self.w + u.cross(t)
    }
    #[inline(always)]
    pub fn to_array_f32(self) -> [f32; 4] {
        [self.x as f32, self.y as f32, self.z as f32, self.w as f32]
    }
    #[inline(always)]
    pub fn is_identity(self) -> bool {
        self.x.abs() < 1e-12 && self.y.abs() < 1e-12 && self.z.abs() < 1e-12 && (self.w.abs() - 1.0).abs() < 1e-12
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Transform {
    pub pos: V3,
    pub rot: Quat,
    pub scale: V3,
}

impl Default for Transform {
    fn default() -> Self {
        Self { pos: V3::ZERO, rot: Quat::IDENTITY, scale: V3::ONE }
    }
}

impl Transform {
    #[inline(always)]
    pub fn apply(self, p: V3) -> V3 {
        self.rot.rotate(p.mul_vec(self.scale)) + self.pos
    }
    #[inline(always)]
    pub fn compose(self, child: Self) -> Self {
        Self {
            pos: self.pos + self.rot.rotate(child.pos.mul_vec(self.scale)),
            rot: self.rot.mul(child.rot),
            scale: self.scale.mul_vec(child.scale),
        }
    }
    #[inline(always)]
    pub fn is_identity(self) -> bool {
        self.pos.len_sq() < 1e-24
            && self.rot.is_identity()
            && (self.scale - V3::ONE).len_sq() < 1e-24
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: V3,
    pub max: V3,
}

impl Aabb {
    pub const EMPTY: Self = Self {
        min: V3::splat(f64::INFINITY),
        max: V3::splat(f64::NEG_INFINITY),
    };
    #[inline(always)]
    pub fn include(&mut self, p: V3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }
    #[inline(always)]
    pub fn union(self, o: Self) -> Self {
        Self { min: self.min.min(o.min), max: self.max.max(o.max) }
    }
    #[inline(always)]
    pub fn extent(self) -> V3 {
        self.max - self.min
    }
    #[inline(always)]
    pub fn center(self) -> V3 {
        (self.min + self.max) * 0.5
    }
    #[inline(always)]
    pub fn gap_sq(self, b: Self) -> f64 {
        (self.min - b.max).max(b.min - self.max).max(V3::ZERO).len_sq()
    }
    #[inline(always)]
    pub fn overlaps(self, b: Self, eps: f64) -> bool {
        self.min.x <= b.max.x + eps && self.max.x >= b.min.x - eps
            && self.min.y <= b.max.y + eps && self.max.y >= b.min.y - eps
            && self.min.z <= b.max.z + eps && self.max.z >= b.min.z - eps
    }
    pub fn transformed(self, tf: Transform) -> Self {
        let mut out = Self::EMPTY;
        for ix in 0..2 {
            let x = if ix == 0 { self.min.x } else { self.max.x };
            for iy in 0..2 {
                let y = if iy == 0 { self.min.y } else { self.max.y };
                for iz in 0..2 {
                    let z = if iz == 0 { self.min.z } else { self.max.z };
                    out.include(tf.apply(V3::new(x, y, z)));
                }
            }
        }
        out
    }
}

/// Sorts in place with little code: by insertion when short, else as a heap.
/// Each use of the standard sort for another type adds about 8 KB.
#[inline(never)]
pub(crate) fn sort_by<T, F: FnMut(&T, &T) -> bool>(a: &mut [T], mut lt: F) {
    let n = a.len();
    if n <= 20 {
        for i in 1..n {
            let mut j = i;
            while j > 0 && lt(&a[j], &a[j - 1]) {
                a.swap(j, j - 1);
                j -= 1;
            }
        }
        return;
    }
    let mut sift = |a: &mut [T], mut root: usize, end: usize| loop {
        let mut child = root * 2 + 1;
        if child >= end {
            break;
        }
        if child + 1 < end && lt(&a[child], &a[child + 1]) {
            child += 1;
        }
        if lt(&a[root], &a[child]) {
            a.swap(root, child);
            root = child;
        } else {
            break;
        }
    };
    for start in (0..n / 2).rev() {
        sift(a, start, n);
    }
    for end in (1..n).rev() {
        a.swap(0, end);
        sift(a, 0, end);
    }
}

/// A number that looks random but depends only on `h`.
#[inline(always)]
pub fn scramble(mut h: u64) -> u64 {
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}
