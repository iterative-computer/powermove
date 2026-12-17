use crate::{
    Result, V,
    mesh::{Builder, Mesh, edge, normal, pairs},
};
use std::collections::{BTreeMap, HashSet};

fn selected(name: &str, n: V) -> Result<bool> {
    Ok(match name.strip_prefix("tag:").unwrap_or(name) {
        "all" => true,
        "top" => n.y > 0.9,
        "bottom" => n.y < -0.9,
        "left" => n.x < -0.9,
        "right" => n.x > 0.9,
        "front" => n.z > 0.9,
        "back" => n.z < -0.9,
        "sides" => n.y.abs() <= 0.9,
        _ => return Err(format!("unknown face selector {name}")),
    })
}
fn center(m: &Mesh, f: &[usize]) -> V {
    f.iter().map(|&i| m.p[i]).sum::<V>() / f.len() as f64
}
pub fn relief(m: &Mesh, name: &str, width: f64, height: f64) -> Result<Mesh> {
    let mut b = Builder::default();
    let mut hits = 0;
    for f in &m.faces {
        let n = normal(&m.p, f);
        let old: Vec<_> = f.iter().map(|&i| m.p[i]).collect();
        if !selected(name, n)? {
            b.face(old);
            continue;
        }
        hits += 1;
        let mut cap = vec![];
        for i in 0..f.len() {
            let v = old[i];
            let u = n.cross(v - old[(i + f.len() - 1) % f.len()]).normalize();
            let w = n.cross(old[(i + 1) % f.len()] - v).normalize();
            let inner = v + width * (u + w) / (1. + u.dot(w));
            if (inner - center(m, f)).dot(v - center(m, f)) <= 0. {
                return Err("inset exceeds face".into());
            }
            cap.push(inner + height * n);
        }
        for i in 0..f.len() {
            let j = (i + 1) % f.len();
            if (cap[j] - cap[i]).dot(old[j] - old[i]) <= 0. {
                return Err("inset crosses an edge".into());
            }
            b.face([old[i], old[j], cap[j], cap[i]]);
        }
        b.face(cap);
    }
    if hits == 0 {
        return Err("no matching faces".into());
    }
    Ok(b.mesh)
}
pub fn shell(m: &Mesh, t: f64, open: bool) -> Result<Mesh> {
    let mut sums = vec![V::ZERO; m.p.len()];
    let normals: Vec<_> = m.faces.iter().map(|f| normal(&m.p, f)).collect();
    for (f, &n) in m.faces.iter().zip(&normals) {
        for &i in f {
            sums[i] += n
        }
    }
    // A rounded lid can end at a pole. Open its most upward-facing
    // ring instead of requiring a horizontal polygon.
    let up = normals.iter().map(|n| n.y).fold(0_f64, f64::max);
    let removed: Vec<_> = normals
        .iter()
        .map(|n| open && up > 0. && n.y >= up - 1e-8)
        .collect();
    if open && !removed.contains(&true) {
        return Err("no top face to open".into());
    }
    let mut scale = vec![1f64; m.p.len()];
    for (k, f) in m.faces.iter().enumerate() {
        for &i in f {
            scale[i] = scale[i].min(sums[i].normalize_or_zero().dot(normals[k]));
        }
    }
    let mut inner = vec![];
    for (i, &v) in m.p.iter().enumerate() {
        if scale[i] <= 1e-6 {
            return Err("cannot offset folded corner".into());
        }
        inner.push(v - sums[i].normalize() * t / scale[i]);
    }
    let mut b = Builder::default();
    let links = m.adjacency()?;
    for (k, f) in m.faces.iter().enumerate() {
        if removed[k] {
            continue;
        }
        b.face(f.iter().map(|&i| m.p[i]));
        b.face(f.iter().rev().map(|&i| inner[i]));
        for (a, c) in pairs(f) {
            if (m.p[c] - m.p[a]).dot(inner[c] - inner[a]) <= 0. {
                return Err("shell thickness exceeds feature size".into());
            }
            if links[&edge(a, c)].iter().any(|&j| removed[j]) {
                b.face([m.p[c], m.p[a], inner[a], inner[c]])
            }
        }
    }
    Ok(b.mesh)
}
pub fn subdivide(m: &Mesh) -> Result<Mesh> {
    let links = m.adjacency()?;
    let centers: Vec<_> = m.faces.iter().map(|f| center(m, f)).collect();
    let mut points = vec![V::ZERO; m.p.len()];
    let mut valence = vec![0.; m.p.len()];
    let mut mid = BTreeMap::new();
    for (&(a, b), &[i, j]) in &links {
        let sum = m.p[a] + m.p[b];
        let mean = (centers[i] + centers[j]) * 0.5;
        mid.insert((a, b), sum * 0.25 + mean * 0.5);
        for k in [a, b] {
            points[k] += sum + mean;
            valence[k] += 1.;
        }
    }
    for (i, v) in points.iter_mut().enumerate() {
        let n = valence[i];
        *v = (*v / n + (n - 3.) * m.p[i]) / n
    }
    let mut b = Builder::default();
    for (k, f) in m.faces.iter().enumerate() {
        for (j, &i) in f.iter().enumerate() {
            b.face([
                points[i],
                mid[&edge(i, f[(j + 1) % f.len()])],
                centers[k],
                mid[&edge(i, f[(j + f.len() - 1) % f.len()])],
            ]);
        }
    }
    Ok(b.mesh)
}
// Contract independent short edges in rounds. The link condition protects
// handles; reject a candidate if any surviving incident triangle would flip.
pub fn simplify(m: &Mesh, ratio: f64) -> Result<Mesh> {
    if !(0. < ratio && ratio <= 1.) {
        return Err("simplify ratio must be in (0,1]".into());
    }
    let mut tris = m.triangles()?;
    let mut p = m.p.clone();
    let target = ((tris.len() as f64 * ratio).ceil() as usize).max(4);
    for _ in 0..24 {
        if tris.len() <= target {
            break;
        }
        let mut neighbours = vec![HashSet::new(); p.len()];
        let mut incident = vec![vec![]; p.len()];
        let mut candidates = vec![];
        for (i, f) in tris.iter().enumerate() {
            for (a, b) in pairs(f) {
                incident[a].push(i);
                neighbours[a].insert(b);
                neighbours[b].insert(a);
                if a < b {
                    candidates.push((p[a].distance_squared(p[b]), a, b))
                }
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut used = vec![false; p.len()];
        let mut remap: Vec<_> = (0..p.len()).collect();
        let mut remaining = tris.len();
        for (_, a, b) in candidates {
            if remaining <= target {
                break;
            }
            if used[a] || used[b] || neighbours[a].intersection(&neighbours[b]).count() != 2 {
                continue;
            }
            let v = (p[a] + p[b]) * 0.5;
            if incident[a].iter().chain(&incident[b]).any(|&k| {
                let t = tris[k];
                if t.contains(&a) && t.contains(&b) {
                    return false;
                }
                let [x, y, z] = t.map(|i| if i == a || i == b { v } else { p[i] });
                normal(&p, &t).dot((y - x).cross(z - x)) <= 1e-18
            }) {
                continue;
            }
            for &j in neighbours[a].iter().chain(&neighbours[b]) {
                used[j] = true
            }
            p[a] = v;
            remap[b] = a;
            remaining -= 2;
        }
        if remaining == tris.len() {
            break;
        }
        tris = tris
            .into_iter()
            .map(|t| t.map(|v| remap[v]))
            .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
            .collect();
    }
    let mut b = Builder::default();
    for f in tris {
        b.face(f.map(|i| p[i]))
    }
    Ok(b.mesh)
}
