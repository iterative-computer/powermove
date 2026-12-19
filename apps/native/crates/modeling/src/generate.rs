//! Studio coordinates throughout. Each section runs counterclockwise as seen
//! from the end of a path. Degenerate rings at poles collapse to one vertex.
use crate::{
    Result, V,
    mesh::{Builder, Mesh},
};
use std::f64::consts::{FRAC_PI_2, TAU};

pub type Profile = Vec<(f64, f64)>;
fn join(b: &mut Builder, rings: &[Vec<V>], closed: bool) {
    let last = rings.len() - 1;
    if !closed {
        b.face(rings[0].iter().rev().copied());
        b.face(rings[last].iter().copied());
    }
    for k in 0..if closed { last + 1 } else { last } {
        let (a, c) = (&rings[k], &rings[(k + 1) % rings.len()]);
        for i in 0..a.len() {
            let j = (i + 1) % a.len();
            b.face([a[i], a[j], c[j], c[i]]);
        }
    }
}
pub fn circle(r: f64, n: usize) -> Profile {
    (0..n)
        .map(|i| {
            let (s, c) = (TAU * i as f64 / n as f64).sin_cos();
            (r * c, r * s)
        })
        .collect()
}
pub fn revolve(profile: &Profile, n: usize) -> Result<Mesh> {
    if !(2..=64).contains(&profile.len()) || profile.iter().any(|&(r, _)| r < 0.) {
        return Err("expected 2..64 nonnegative radii".into());
    }
    let closed = profile.first() == profile.last();
    let points = &profile[..profile.len() - usize::from(closed)];
    if points.len() < 2 || points.windows(2).any(|w| w[0] == w[1]) {
        return Err("repeated profile point".into());
    }
    let rings: Vec<_> = points
        .iter()
        .map(|&(r, y)| {
            circle(r, n)
                .into_iter()
                .map(|(x, t)| V::new(x, y, -t))
                .collect()
        })
        .collect();
    let mut b = Builder::default();
    join(&mut b, &rings, closed);
    b.mesh.orient();
    Ok(b.mesh)
}
fn winding(p: &Profile, limit: usize) -> Result<f64> {
    let area = p
        .iter()
        .zip(p.iter().cycle().skip(1))
        .map(|(&(x, y), &(u, v))| x * v - y * u)
        .sum::<f64>();
    if !(3..=limit).contains(&p.len()) || area.abs() < 1e-18 {
        return Err(format!("expected 3..{limit} points enclosing an area"));
    }
    Ok(area.signum())
}
pub fn loft(sections: &[(f64, Profile)]) -> Result<Mesh> {
    if !(2..=32).contains(&sections.len()) || sections.windows(2).any(|p| p[0].0 >= p[1].0) {
        return Err("loft requires 2..32 increasing section heights".into());
    }
    let n = sections.iter().map(|(_, p)| p.len()).max().unwrap();
    let mut rings = vec![];
    for (y, p) in sections {
        let sign = winding(p, 64)?;
        let mut ring = vec![];
        // Split edges without rounding off the original corners.
        for i in 0..p.len() {
            let (a, b) = p[i];
            let (c, d) = p[(i + 1) % p.len()];
            let count = (i + 1) * n / p.len() - i * n / p.len();
            for j in 0..count {
                let t = j as f64 / count as f64;
                ring.push(V::new(a + (c - a) * t, *y, -b - (d - b) * t));
            }
        }
        if sign < 0. {
            ring[1..].reverse()
        }
        rings.push(ring);
    }
    let mut b = Builder::default();
    join(&mut b, &rings, false);
    Ok(b.mesh)
}
pub fn sweep(profile: &Profile, path: &[[f64; 3]], limit: usize) -> Result<Mesh> {
    if !(2..=64).contains(&path.len()) {
        return Err("sweep needs 2..64 path points".into());
    }
    let signed = winding(profile, limit)?;
    let path: Vec<_> = path.iter().copied().map(V::from).collect();
    let dirs = path
        .windows(2)
        .map(|q| (q[1] - q[0]).try_normalize().ok_or("repeated path point"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut u = if dirs[0].x.abs() < 0.9 { V::X } else { V::Y };
    let mut prev = dirs[0];
    let mut rings = vec![];
    for (i, &point) in path.iter().enumerate() {
        let tangent = (dirs[i.saturating_sub(1)] + dirs[i.min(dirs.len() - 1)])
            .try_normalize()
            .ok_or("path doubles back")?;
        // Parallel transport avoids flips on vertical portions of a bent tube.
        u = glam::DQuat::from_rotation_arc(prev, tangent) * u;
        u = (u - tangent * u.dot(tangent)).normalize();
        let v = tangent.cross(u) * signed;
        rings.push(
            profile
                .iter()
                .map(|&(x, y)| point + x * u + y * v)
                .collect(),
        );
        prev = tangent;
    }
    let mut b = Builder::default();
    join(&mut b, &rings, false);
    Ok(b.mesh)
}

// Rounded cuboid via horizontal slices with exact tangent points. The cap
// rings can collapse to four corners while their adjacent bands stay stitched.
pub fn cuboid(size: V, edges: &str, r: f64, n: usize) -> Result<Mesh> {
    let h = size * 0.5;
    let vertical = matches!(edges, "all" | "vertical" | "sharp" | "outer_rim" | "seam");
    let top = edges != "vertical" && edges != "bottom_rim";
    let bottom = edges != "vertical" && edges != "top_rim";
    if r >= h.x.min(h.z) || r * (usize::from(top) + usize::from(bottom)) as f64 >= size.y {
        return Err("bevel exceeds box dimensions".into());
    }
    let mut rings = vec![];
    for (sign, round) in [(-1., bottom), (1., top)] {
        let steps = if round && r > 0. { n } else { 0 };
        for j in 0..=steps {
            let a = if steps == 0 {
                0.
            } else {
                FRAC_PI_2 * (if sign < 0. { steps - j } else { j }) as f64 / n as f64
            };
            let inset = r * (1. - a.cos());
            let y = sign * (h.y - if steps == 0 { 0. } else { r * (1. - a.sin()) });
            let radius = if vertical { r - inset } else { 0. };
            let mut ring = vec![];
            for k in 0..4 {
                let x = if k == 0 || k == 3 { 1. } else { -1. };
                let z = if k < 2 { -1. } else { 1. };
                for t in 0..=if vertical && r > 0. { n } else { 0 } {
                    let theta = FRAC_PI_2 * (k as f64 + t as f64 / n as f64);
                    ring.push(V::new(
                        x * (h.x - inset - radius) + radius * theta.cos(),
                        y,
                        z * (h.z - inset - radius) - radius * theta.sin(),
                    ));
                }
            }
            rings.push(ring);
        }
    }
    let mut b = Builder::default();
    join(&mut b, &rings, false);
    Ok(b.mesh)
}
