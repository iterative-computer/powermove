//! How far each placed object moved between two frames.

/// For a point at camera-relative position p, its model coordinate is
/// inverse(current.linear) * (p + eye - current.translation). Apply the
/// change of placement in this basis, without ever rounding a world point.
/// Placements are validated as invertible before building the scene.
pub(super) fn motion_delta(old: &[f32; 12], current: &[f32; 12], eye: [f32; 4]) -> [f32; 12] {
    use glam::{DMat3, DVec3};
    if old == current {
        return [0.; 12];
    }
    let mut delta = std::array::from_fn(|i| old[i] - current[i]);
    if (0..3).all(|r| old[4*r..4*r+3] == current[4*r..4*r+3]) {
        return delta;
    }
    let linear = |m: &[f32; 12]| {
        let col = |i: usize| DVec3::new(m[i] as f64, m[4+i] as f64, m[8+i] as f64);
        DMat3::from_cols(col(0), col(1), col(2))
    };
    let now = linear(current);
    let change = (linear(old) - now) * now.inverse();
    let origin = DVec3::new(
        eye[0] as f64 - current[3] as f64,
        eye[1] as f64 - current[7] as f64,
        eye[2] as f64 - current[11] as f64,
    );
    let offset = change * origin;
    for r in 0..3 {
        let row = change.row(r).as_vec3().to_array();
        delta[4*r..4*r+3].copy_from_slice(&row);
        delta[4*r+3] = (offset[r] + (old[4*r+3] as f64 - current[4*r+3] as f64)) as f32;
    }
    delta
}

/// The change of every placement, or nothing while the scene stands still.
#[cfg(all(feature = "oidn", target_os = "macos"))]
pub(super) fn motion_deltas(old: &[[f32; 12]], current: &[[f32; 12]], eye: [f32; 4]) -> Vec<[f32; 12]> {
    if old.len() != current.len() || old == current {
        return Vec::new();
    }
    old.iter().zip(current).map(|(old, now)| motion_delta(old, now, eye)).collect()
}
