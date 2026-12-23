//! Fast polygon mesh modifiers (inset, extrude, shell, subdivide, simplify, direct patterns).
use alloc::vec;
use alloc::vec::Vec;
use crate::math::{Quat, TAU, V3};
use crate::mesh::{Builder, Mesh, Result, face_normal_pts};

fn selected(name: &str, n: V3) -> Result<bool> {
    Ok(match name.strip_prefix("tag:").unwrap_or(name) {
        "all" => true,
        "top" => n.y > 0.9,
        "bottom" | "bot" => n.y < -0.9,
        "left" => n.x < -0.9,
        "right" => n.x > 0.9,
        "front" => n.z > 0.9,
        "back" => n.z < -0.9,
        "sides" => n.y.abs() <= 0.9,
        _ => return Err("unknown face selector"),
    })
}

fn face_center(m: &Mesh, f: &[u32]) -> V3 {
    let mut s = V3::ZERO;
    for &i in f {
        s += m.p[i as usize];
    }
    s / (f.len() as f64)
}

pub fn relief(m: &Mesh, name: &str, width: f64, height: f64) -> Result<Mesh> {
    let fc = m.face_count();
    let mut b = Builder::with_capacity(m.p.len() * 2, fc * 2);
    let mut hits = 0usize;
    for fi in 0..fc {
        let f = m.face(fi);
        let n = face_normal_pts(&m.p, f);
        let old: Vec<V3> = f.iter().map(|&i| m.p[i as usize]).collect();
        if !selected(name, n)? {
            b.face(old);
            continue;
        }
        hits += 1;
        let ctr = face_center(m, f);
        let mut cap = Vec::with_capacity(f.len());
        for i in 0..f.len() {
            let v = old[i];
            let u = n.cross(v - old[(i + f.len() - 1) % f.len()]).normalize();
            let w = n.cross(old[(i + 1) % f.len()] - v).normalize();
            let inner = v + (u + w) * (width / (1.0 + u.dot(w)));
            if (inner - ctr).dot(v - ctr) <= 0.0 {
                return Err("inset exceeds face");
            }
            cap.push(inner + n * height);
        }
        for i in 0..f.len() {
            let j = (i + 1) % f.len();
            if (cap[j] - cap[i]).dot(old[j] - old[i]) <= 0.0 {
                return Err("inset crosses an edge");
            }
            b.face([old[i], old[j], cap[j], cap[i]]);
        }
        b.face(cap);
    }
    if hits == 0 {
        return Err("no matching faces");
    }
    Ok(b.mesh)
}

/// Hollow a solid, leaving walls `t` thick.
pub fn shell(m: &Mesh, t: f64, open_top: bool) -> Result<Mesh> {
    if t <= 0.0 {
        return Err("shell thickness must be above 0");
    }
    // Moving corners inwards keeps the faces matched one to one. Where walls
    // are thicker than a rounding, some faces vanish instead.
    let tidy = without_midpoints(m)?;
    shell_by_corners(tidy.as_ref().unwrap_or(m), t, open_top).and_then(|m| crate::spatial::checked(m, true)).or_else(|e| match crate::boolean::hollow(m, t, open_top)? {
        Some(inside) => crate::boolean::combine(m, &inside, crate::boolean::BoolMode::Cut),
        // Walls that nearly line up can defeat the booleans. Walls that differ
        // by a few millionths do not line up.
        None => [0.0, 4e-6, 3e-5, 2e-4].iter().fold(Err(""), |done, &vary| match done {
            Err(x) if x != NO_ROOM => shell_by_slabs(tidy.as_ref().unwrap_or(m), t, vary, open_top),
            _ => done,
        }).map_err(|x| if x == NO_ROOM { x } else { e }),
    })
}

const NO_ROOM: &str = "shell thickness leaves no room inside";

/// Which faces an open shell leaves out: the highest of those that look up.
fn open_faces(m: &Mesh, normals: &[V3], open_top: bool) -> Result<Vec<bool>> {
    let up = normals.iter().fold(0.0f64, |u, n| u.max(n.y));
    // Steps further down stay closed.
    let looks_up = |fi: usize| open_top && up > 0.0 && normals[fi].y >= up - 1e-8;
    let height = |fi: usize| m.face(fi).iter().map(|&i| m.p[i as usize].y).fold(f64::MIN, f64::max);
    let top = (0..normals.len()).filter(|&fi| looks_up(fi)).map(height).fold(f64::MIN, f64::max);
    let slack = 1e-6 * m.bounds().extent().max_elem();
    let open: Vec<bool> = (0..normals.len()).map(|fi| looks_up(fi) && height(fi) >= top - slack).collect();
    if open_top && !open.iter().any(|&r| r) {
        return Err("no top face to open");
    }
    Ok(open)
}

/// Hollow a solid some of whose parts are thinner than the walls. What lies
/// within `t` of a face is taken off a copy, a slab for each flat side and a
/// wedge along each inner edge. The rest of the copy is the space inside.
fn shell_by_slabs(m: &Mesh, t: f64, vary: f64, open_top: bool) -> Result<Mesh> {
    let normals: Vec<V3> = (0..m.face_count()).map(|fi| face_normal_pts(&m.p, m.face(fi))).collect();
    let open = open_faces(m, &normals, open_top)?;
    let adj = m.adjacency_list()?;
    let mut region = flat_sides(&normals, &adj);
    for (i, r) in region.iter_mut().enumerate() {
        if *r == ALONE {
            *r = i as u32;
        }
    }
    let mut cutters = Vec::new();
    for (id, ring, lens) in outlines(m, &region) {
        if open[id as usize] {
            continue;
        }
        let n = normals[id as usize];
        let t = t * (1.0 + vary * (id * 7 % 11) as f64);
        let f = crate::csg::flat(n);
        let mut tris = Vec::new();
        crate::tri2d::triangulate(&ring, &lens, |v| f(m.p[v as usize]), &mut tris)?;
        let mut b = Builder::with_capacity(ring.len() * 2, tris.len() * 2 + ring.len());
        // A little outside too, so that no slab ends flush with the body.
        let (over, under) = (|v: u32| m.p[v as usize] + n * (0.1 * t), |v: u32| m.p[v as usize] - n * t);
        for t in tris {
            b.face(t.map(over));
            b.face([t[2], t[1], t[0]].map(under));
        }
        let mut from = 0;
        for len in lens {
            let ring = &ring[from..from + len as usize];
            from += len as usize;
            for k in 0..ring.len() {
                let (x, y) = (ring[k], ring[(k + 1) % ring.len()]);
                b.face([over(y), over(x), under(x), under(y)]);
            }
        }
        b.mesh.analytic_clean = true;
        cutters.push(b.mesh);
    }
    // The different planes at each corner.
    let mut planes: Vec<Vec<(V3, f64)>> = vec![Vec::new(); m.p.len()];
    for (fi, &n) in normals.iter().enumerate() {
        for &i in m.face(fi) {
            let list = &mut planes[i as usize];
            if !list.iter().any(|&(o, _)| o.dot(n) > 1.0 - 1e-10) {
                list.push((n, if open[fi] { 0.0 } else { t }));
            }
        }
    }
    for &(x, y, f, g) in &adj {
        let (u, v) = (normals[f as usize], normals[g as usize]);
        if open[f as usize] || open[g as usize] || region[f as usize] == region[g as usize] {
            continue;
        }
        let ring = m.face(f as usize);
        let forward = (0..ring.len()).any(|k| ring[k] == x && ring[(k + 1) % ring.len()] == y);
        let (x, y) = if forward { (x, y) } else { (y, x) };
        let (p, q) = (m.p[x as usize], m.p[y as usize]);
        let dir = (q - p).normalize();
        // Outer edges need nothing more than their slabs.
        if v.dot(u.cross(dir)) <= 1e-9 || u.dot(v) < -0.99 {
            continue;
        }
        let across = [V3::ZERO, -u * t, (u + v) * (-t / (1.0 + u.dot(v))), -v * t];
        // Past the corner as far as the walls beyond it are thick.
        let past = |i: u32, away: V3| {
            planes[i as usize].iter().map(|&(n, d)| if n.dot(away) < -0.2 { d / -n.dot(away) } else { 0.0 }).fold(0.0, f64::max)
        };
        let (p, q) = (p - dir * past(x, -dir), q + dir * past(y, dir));
        // Sideways a little over, into the slabs' own space.
        let out = (u + v).normalize_or_zero() * (0.05 * t);
        let (a, b) = (across.map(|s| p + s), across.map(|s| q + s));
        let (a, b) = ([a[0] + out, a[1], a[2], a[3]], [b[0] + out, b[1], b[2], b[3]]);
        let mut w = Builder::with_capacity(8, 6);
        for k in 0..4 {
            let l = (k + 1) % 4;
            w.face([a[k], a[l], b[l], b[k]]);
        }
        w.face([a[3], a[2], a[1], a[0]]);
        w.face(b);
        w.mesh.orient();
        w.mesh.analytic_clean = true;
        cutters.push(w.mesh);
    }
    // Large slabs first: they leave less for the small ones to meet.
    let mut sized: Vec<(_, Mesh)> = cutters.into_iter().enumerate().map(|(i, c)| (((c.signed_volume() / (t * t * t) * 1e3) as u64, core::cmp::Reverse(i)), c)).collect();
    crate::math::sort_by(&mut sized, |a, b| a.0 > b.0);
    let cutters = sized.into_iter().map(|c| c.1).collect();
    let mut inside = crate::csg::Solid::new(m.clone());
    inside.cut_all(cutters).map_err(|e| if e == crate::csg::EMPTY { NO_ROOM } else { e })?;
    let inside = inside.finish()?;
    let done = crate::boolean::combine(m, &inside, crate::boolean::BoolMode::Cut)?;
    if done.analytic_clean { Ok(done) } else { crate::spatial::checked(done, false) }
}

/// The step that takes a corner off each of its planes `(n, d)` by `d`.
fn inward(planes: &[(V3, f64)], t: f64) -> Option<V3> {
    let fits = |s: V3, slack: f64| planes.iter().all(|&(n, d)| (n.dot(s) - d).abs() <= slack * t);
    // Three planes that differ most define the corner; the rest should agree.
    let (a, da) = *planes.first()?;
    let far = |f: &dyn Fn(V3) -> f64| planes.iter().copied().max_by(|x, y| f(x.0).total_cmp(&f(y.0)));
    let (b, db) = far(&|n| a.cross(n).len_sq())?;
    let ab = a.cross(b);
    if ab.len_sq() < 1e-9 {
        return Some(a * da).filter(|&s| fits(s, 0.02));
    }
    let on_edge = (b.cross(ab) * da + ab.cross(a) * db) / ab.len_sq();
    let (c, dc) = far(&|n| ab.dot(n).abs())?;
    let det = ab.dot(c);
    if det.abs() > 0.05 * ab.len() {
        let s = on_edge + ab * ((dc - c.dot(on_edge)) / det);
        if fits(s, 1e-6) {
            return Some(s);
        }
    }
    if fits(on_edge, 1e-6) {
        return Some(on_edge);
    }
    // A rounded corner: share the difference evenly.
    let sum = planes.iter().filter(|q| q.1 > 0.0).fold(V3::ZERO, |s, q| s + q.0).normalize_or_zero();
    let least = planes.iter().filter(|q| q.1 > 0.0).fold(1.0f64, |k, q| k.min(q.0.dot(sum)));
    if least <= 1e-3 {
        return None;
    }
    Some(sum * (t / least))
}

/// A face with no neighbour in its own plane.
const ALONE: u32 = u32::MAX;

/// For each face, the first face of the flat side it belongs to.
fn flat_sides(normals: &[V3], adj: &[(u32, u32, u32, u32)]) -> Vec<u32> {
    let mut of: Vec<u32> = (0..normals.len() as u32).collect();
    let root = |of: &mut Vec<u32>, mut i: u32| {
        while of[i as usize] != i {
            of[i as usize] = of[of[i as usize] as usize];
            i = of[i as usize];
        }
        i
    };
    let mut shared = vec![false; normals.len()];
    for &(_, _, f, g) in adj {
        if normals[f as usize].dot(normals[g as usize]) > 1.0 - 1e-10 {
            let (x, y) = (root(&mut of, f), root(&mut of, g));
            of[x.max(y) as usize] = x.min(y);
            shared[f as usize] = true;
            shared[g as usize] = true;
        }
    }
    (0..normals.len()).map(|i| if shared[i] { root(&mut of, i as u32) } else { ALONE }).collect()
}

/// Booleans leave points along straight edges. They are no corners, and a wall
/// has nowhere to move them, so give the flat sides outlines without them.
fn without_midpoints(m: &Mesh) -> Result<Option<Mesh>> {
    let normals: Vec<V3> = (0..m.face_count()).map(|i| m.face_normal(i)).collect();
    let mut planes: Vec<([V3; 2], u8)> = vec![([V3::ZERO; 2], 0); m.p.len()];
    for (fi, &n) in normals.iter().enumerate() {
        for &v in m.face(fi) {
            let (list, count) = &mut planes[v as usize];
            if *count < 3 && !list[..(*count).min(2) as usize].iter().any(|o| o.dot(n) > 1.0 - 1e-10) {
                if *count < 2 {
                    list[*count as usize] = n;
                }
                *count += 1;
            }
        }
    }
    if !planes.iter().any(|p| p.1 == 2) {
        return Ok(None);
    }
    let mut region = flat_sides(&normals, &m.adjacency_list()?);
    for (i, r) in region.iter_mut().enumerate() {
        if *r == ALONE {
            *r = i as u32;
        }
    }
    let mut b = Builder::with_capacity(m.p.len(), m.face_count());
    for (id, ring, lens) in outlines(m, &region) {
        let (mut ids, mut counts, mut from) = (Vec::new(), Vec::new(), 0);
        for len in lens {
            let start = ids.len();
            ids.extend(ring[from..from + len as usize].iter().filter(|&&v| planes[v as usize].1 != 2));
            from += len as usize;
            counts.push((ids.len() - start) as u32);
        }
        let f = crate::csg::flat(normals[id as usize]);
        let mut tris = Vec::new();
        crate::tri2d::triangulate(&ids, &counts, |v| f(m.p[v as usize]), &mut tris)?;
        for t in tris {
            b.face(t.map(|i| m.p[i as usize]));
        }
    }
    Ok(Some(b.mesh))
}

/// The outline of each flat side: its name, the corners of all loops with the
/// outer one first, and the loops' lengths.
fn outlines(m: &Mesh, region: &[u32]) -> Vec<(u32, Vec<u32>, Vec<u32>)> {
    // Every step from corner to corner, with its face and place there.
    let mut steps: Vec<(u64, u32, u32)> = Vec::new();
    let key = |a: u32, b: u32| (a as u64) << 32 | b as u64;
    for (fi, _) in region.iter().enumerate().filter(|&(_, &r)| r != ALONE) {
        let f = m.face(fi);
        for k in 0..f.len() {
            steps.push((key(f[k], f[(k + 1) % f.len()]), fi as u32, k as u32));
        }
    }
    crate::math::sort_by(&mut steps, |a, b| a < b);
    // The same edge seen from the other face of this side, if there is one.
    let across = |i: usize| {
        let (k, f, _) = steps[i];
        let j = steps.binary_search_by_key(&(k << 32 | k >> 32), |s| s.0).ok()?;
        (region[steps[j].1 as usize] == region[f as usize]).then_some(j)
    };
    let next = |i: usize| {
        let (_, fi, k) = steps[i];
        let f = m.face(fi as usize);
        let (a, b) = (f[(k as usize + 1) % f.len()], f[(k as usize + 2) % f.len()]);
        steps.partition_point(|s| (s.0, s.1) < (key(a, b), fi))
    };
    let mut seen = vec![false; steps.len()];
    let mut loops: Vec<(u32, f64, Vec<u32>)> = Vec::new();
    for start in 0..steps.len() {
        if seen[start] || across(start).is_some() {
            continue;
        }
        let (mut i, mut ring) = (start, Vec::new());
        while !seen[i] {
            seen[i] = true;
            ring.push((steps[i].0 >> 32) as u32);
            i = next(i);
            while let Some(j) = across(i) {
                i = next(j);
            }
        }
        let id = region[steps[start].1 as usize];
        let (n, o) = (m.face_normal(id as usize), m.p[ring[0] as usize]);
        let at = |k: usize| m.p[ring[k % ring.len()] as usize] - o;
        let area = (0..ring.len()).map(|k| at(k).cross(at(k + 1)).dot(n)).sum();
        loops.push((id, area, ring));
    }
    // The outer loop is the largest and the only one to run forwards.
    crate::math::sort_by(&mut loops, |a, b| a.0 < b.0 || a.0 == b.0 && a.1 > b.1);
    let mut out: Vec<(u32, Vec<u32>, Vec<u32>)> = Vec::new();
    for (id, _, ring) in loops {
        if out.last().is_none_or(|o| o.0 != id) {
            out.push((id, Vec::new(), Vec::new()));
        }
        let o = out.last_mut().unwrap();
        o.2.push(ring.len() as u32);
        o.1.extend(ring);
    }
    out
}

fn shell_by_corners(m: &Mesh, t: f64, open_top: bool) -> Result<Mesh> {
    let fc = m.face_count();
    let vp = m.p.len();
    let normals: Vec<V3> = (0..fc).map(|fi| face_normal_pts(&m.p, m.face(fi))).collect();
    let removed = open_faces(m, &normals, open_top)?;
    // The different planes that meet at each corner, and how far each moves.
    // The rim stays level: an open face does not push its corners inwards.
    let mut planes: Vec<Vec<(V3, f64)>> = vec![Vec::new(); vp];
    for fi in 0..fc {
        let (n, move_by) = (normals[fi], if removed[fi] { 0.0 } else { t });
        for &i in m.face(fi) {
            let list = &mut planes[i as usize];
            if !list.iter().any(|&(o, _)| o.dot(n) > 1.0 - 1e-10) {
                list.push((n, move_by));
            }
        }
    }
    let mut inner = Vec::with_capacity(vp);
    for (list, &p) in planes.iter().zip(&m.p) {
        inner.push(p - inward(list, t).ok_or("cannot offset folded corner")?);
    }
    let adj = m.adjacency_list()?;
    let region = flat_sides(&normals, &adj);
    // An edge that turns around has no room for the walls beside it.
    for &(x, y, f, g) in &adj {
        let seam = region[f as usize] != ALONE && region[f as usize] == region[g as usize];
        let (x, y) = (x as usize, y as usize);
        if !seam && !(removed[f as usize] && removed[g as usize]) && (m.p[y] - m.p[x]).dot(inner[y] - inner[x]) <= 0.0 {
            return Err("shell thickness exceeds feature size");
        }
    }
    let mut b = Builder::with_capacity(vp * 2, fc * 2);
    for fi in 0..fc {
        if removed[fi] {
            continue;
        }
        let f = m.face(fi);
        b.face(f.iter().map(|&i| m.p[i as usize]));
        if region[fi] == ALONE {
            b.face(f.iter().rev().map(|&i| inner[i as usize]));
        }
    }
    // A flat side made of several faces gets new ones: a hole in it grows, and
    // may reach over the seams between the old faces.
    for (id, ring, lens) in outlines(m, &region) {
        let n = normals[id as usize];
        if removed[id as usize] {
            continue;
        }
        let f = crate::csg::flat(n);
        let mut tris = Vec::new();
        crate::tri2d::triangulate(&ring, &lens, |v| f(inner[v as usize]), &mut tris)?;
        for [x, y, z] in tris {
            b.face([z, y, x].map(|i| inner[i as usize]));
        }
    }
    // Stitch rim along edges between kept and removed faces
    for (lo, hi, fa, fb) in adj {
        let ra = removed[fa as usize];
        let rb = removed[fb as usize];
        if ra == rb {
            continue;
        }
        let kept_f = if ra { fb } else { fa };
        // Find orientation of (lo, hi) in kept_f
        let f = m.face(kept_f as usize);
        let n = f.len();
        let mut forward = false;
        for j in 0..n {
            if f[j] == lo && f[(j + 1) % n] == hi {
                forward = true;
                break;
            }
        }
        let (a, c) = if forward { (lo as usize, hi as usize) } else { (hi as usize, lo as usize) };
        b.face([m.p[c], m.p[a], inner[a], inner[c]]);
    }
    if !b.mesh.touching_edges()?.is_empty() {
        b.mesh.separate()?;
    }
    Ok(b.mesh)
}

pub fn subdivide(m: &Mesh) -> Result<Mesh> {
    let adj = m.adjacency_list()?;
    let fc = m.face_count();
    let vp = m.p.len();
    let centers: Vec<V3> = (0..fc).map(|fi| face_center(m, m.face(fi))).collect();
    let mut points = vec![V3::ZERO; vp];
    let mut valence = vec![0.0f64; vp];
    let mut mid: Vec<((u32, u32), V3)> = Vec::with_capacity(adj.len());
    for (a, b, i, j) in adj {
        let sum = m.p[a as usize] + m.p[b as usize];
        let mean = (centers[i as usize] + centers[j as usize]) * 0.5;
        mid.push(((a, b), sum * 0.25 + mean * 0.5));
        for k in [a as usize, b as usize] {
            points[k] += sum + mean;
            valence[k] += 1.0;
        }
    }
    // `adj` from `adjacency_list()` is already sorted by `(lo, hi)`!
    let get_mid = |e: (u32, u32)| -> V3 {
        let idx = mid.binary_search_by_key(&e, |&(k, _)| k).unwrap();
        mid[idx].1
    };
    for i in 0..vp {
        let n = valence[i];
        if n > 0.0 {
            points[i] = (points[i] / n + m.p[i] * (n - 3.0)) / n;
        }
    }
    let mut b = Builder::with_capacity(vp + fc + mid.len(), m.face_idx.len());
    for fi in 0..fc {
        let f = m.face(fi);
        let fl = f.len();
        for j in 0..fl {
            let i = f[j];
            let next_v = f[(j + 1) % fl];
            let prev_v = f[(j + fl - 1) % fl];
            let e1 = (i.min(next_v), i.max(next_v));
            let e2 = (i.min(prev_v), i.max(prev_v));
            b.face([points[i as usize], get_mid(e1), centers[fi], get_mid(e2)]);
        }
    }
    Ok(b.mesh)
}

pub fn simplify(m: &Mesh, ratio: f64) -> Result<Mesh> {
    if !(0.0 < ratio && ratio <= 1.0) {
        return Err("simplify ratio must be in (0, 1]");
    }
    let mut tris = m.triangles()?;
    let mut p = m.p.clone();
    let target = (crate::math::fceil(tris.len() as f64 * ratio) as usize).max(4);
    for _ in 0..24 {
        if tris.len() <= target {
            break;
        }
        let vp = p.len();
        let mut neighbours: Vec<Vec<u32>> = vec![Vec::new(); vp];
        let mut incident: Vec<Vec<usize>> = vec![Vec::new(); vp];
        let mut candidates: Vec<(f64, u32, u32)> = Vec::with_capacity(tris.len() * 3 / 2);
        for (ti, f) in tris.iter().enumerate() {
            for k in 0..3 {
                let a = f[k];
                let b = f[(k + 1) % 3];
                incident[a as usize].push(ti);
                if !neighbours[a as usize].contains(&b) {
                    neighbours[a as usize].push(b);
                }
                if !neighbours[b as usize].contains(&a) {
                    neighbours[b as usize].push(a);
                }
                if a < b {
                    candidates.push((p[a as usize].dist_sq(p[b as usize]), a, b));
                }
            }
        }
        crate::math::sort_by(&mut candidates, |a, b| a.0 < b.0);
        let mut used = vec![false; vp];
        let mut remap: Vec<u32> = (0..vp as u32).collect();
        let mut remaining = tris.len();
        for (_, a, b) in candidates {
            if remaining <= target {
                break;
            }
            if used[a as usize] || used[b as usize] {
                continue;
            }
            let shared = neighbours[a as usize]
                .iter()
                .filter(|v| neighbours[b as usize].contains(v))
                .count();
            if shared != 2 {
                continue;
            }
            let v = (p[a as usize] + p[b as usize]) * 0.5;
            let flips = incident[a as usize]
                .iter()
                .chain(&incident[b as usize])
                .any(|&k| {
                    let t = tris[k];
                    if (t[0] == a || t[1] == a || t[2] == a) && (t[0] == b || t[1] == b || t[2] == b) {
                        return false;
                    }
                    let old_n = face_normal_pts(&p, &t);
                    let x = if t[0] == a || t[0] == b { v } else { p[t[0] as usize] };
                    let y = if t[1] == a || t[1] == b { v } else { p[t[1] as usize] };
                    let z = if t[2] == a || t[2] == b { v } else { p[t[2] as usize] };
                    old_n.dot((y - x).cross(z - x)) <= 1e-18
                });
            if flips {
                continue;
            }
            for &j in neighbours[a as usize].iter().chain(&neighbours[b as usize]) {
                used[j as usize] = true;
            }
            used[a as usize] = true;
            used[b as usize] = true;
            p[a as usize] = v;
            remap[b as usize] = a;
            remaining -= 2;
        }
        if remaining == tris.len() {
            break;
        }
        tris = tris
            .into_iter()
            .map(|t| [remap[t[0] as usize], remap[t[1] as usize], remap[t[2] as usize]])
            .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
            .collect();
    }
    let mut b = Builder::with_capacity(p.len(), tris.len());
    for t in tris {
        b.face([p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]]);
    }
    Ok(b.mesh)
}

/// Direct-indexed linear/radial pattern (ZERO HashMap welding!).
pub fn pattern(m: &Mesh, count: usize, step: V3, radial: bool) -> Result<Mesh> {
    if !(1..=512).contains(&count)
        || count * m.tri_count_estimate() > crate::mesh::MAX_PART_TRIS
    {
        return Err("pattern requires 1..512 copies within triangle budget");
    }
    let vp = m.p.len();
    let fc = m.face_count();
    let mut out = Mesh::with_capacity(vp * count, fc * count, m.face_idx.len() * count);
    for i in 0..count {
        let off = (i * vp) as u32;
        let a = i as f64;
        if radial {
            let rot = Quat::from_rotation_y(a * TAU / (count as f64));
            for &pt in &m.p {
                out.p.push(rot.rotate(pt + step));
            }
        } else {
            let delta = step * a;
            for &pt in &m.p {
                out.p.push(pt + delta);
            }
        }
        for fi in 0..fc {
            for &vi in m.face(fi) {
                out.face_idx.push(vi + off);
            }
            out.face_off.push(out.face_idx.len() as u32);
        }
    }
    out.analytic_clean = false; // copies might overlap if user set bad step; verify!
    Ok(out)
}
