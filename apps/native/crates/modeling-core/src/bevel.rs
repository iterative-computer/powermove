//! Bevels on bodies of any shape.
//!
//! Sharp outer edges are followed into chains. Along each chain runs a wedge
//! with mitred corners, whose inner side is the bevel; cutting it away leaves
//! the finished edge. Convex bodies take the shorter way in `boolean::bevel`.
use alloc::vec;
use alloc::vec::Vec;
use crate::boolean::BoolMode;
use crate::csg::Solid;
use crate::math::{V3, facos, fcos, fsin, ftan};
use crate::mesh::{Mesh, Result};

/// Edges that turn less than this are taken for parts of a curved face.
const SMOOTH: f64 = 0.9;

/// An edge to bevel, running from corner `a` to `b` with face `l` on its left.
#[derive(Clone)]
struct Edge {
    a: u32,
    b: u32,
    dir: V3,
    nl: V3,
    nr: V3,
    /// Along the faces, away from the edge.
    tl: V3,
    tr: V3,
    /// Angle between the normals.
    arc: f64,
    /// How far the bevel reaches onto the faces.
    reach: f64,
}

impl Edge {
    fn reversed(&self) -> Edge {
        Edge { a: self.b, b: self.a, dir: -self.dir, nl: self.nr, nr: self.nl, tl: self.tr, tr: self.tl, arc: self.arc, reach: self.reach }
    }
}

/// Where the bevels of two edges meet on one side of their common corner,
/// relative to it. `n` and `t` are the normals and inward directions there.
fn corner(n: [V3; 2], t: [V3; 2], reach: f64) -> Result<V3> {
    let across = n[0].cross(n[1]);
    let sum = t[0] + t[1];
    if across.len() > 1e-6 {
        // On the edge between two different faces.
        let line = across.normalize();
        let k = line.dot(sum) * 0.5;
        if k.abs() > 0.35 {
            return Ok(line * (reach / k));
        }
    }
    let k = 1.0 + t[0].dot(t[1]);
    if k < 0.1 {
        return Err("a corner is too sharp to bevel");
    }
    Ok(sum * (reach / k))
}

/// Points of the bevel from the left face to the right one, as weights of the
/// two reaches: `corner + x * left + y * right`.
fn profile(arc: f64, steps: usize) -> Vec<(f64, f64)> {
    let (u, v) = ((1.0f64, 0.0f64), (fcos(arc), fsin(arc)));
    let width = 1.0 / ftan(arc * 0.5); // radius for a reach of 1
    let k = width / (1.0 + v.0);
    let center = (-(u.0 + v.0) * k, -v.1 * k);
    // In the plane across the edge: into the left face, into the right face.
    let (tl, tr) = ((0.0f64, -1.0f64), (-fsin(arc), fcos(arc)));
    let c = tl.0 * tr.0 + tl.1 * tr.1;
    (0..=steps)
        .map(|i| {
            let a = arc * i as f64 / steps as f64;
            let p = (center.0 + width * fcos(a), center.1 + width * fsin(a));
            let (x, y) = (p.0 * tl.0 + p.1 * tl.1, p.0 * tr.0 + p.1 * tr.1);
            let d = 1.0 - c * c;
            ((x - c * y) / d, (y - c * x) / d)
        })
        .collect()
}

/// A cross-section of the wedge: outside point first, then the bevel.
fn section(at: V3, out: V3, left: V3, right: V3, arc: f64, steps: usize, ring: &mut Vec<V3>) {
    let reach = left.len().max(right.len());
    ring.push(at + out.normalize_or_zero() * (reach * 0.1));
    ring.extend(profile(arc, steps).into_iter().map(|(x, y)| at + left * x + right * y));
}

/// The matching test for a pair of face normals and an edge direction.
pub fn selector(name: &str) -> Option<fn(V3, V3, V3) -> bool> {
    Some(match name {
        "vertical" | "vert" => |_, _, d| d.y.abs() > 0.999,
        "horizontal" | "horiz" => |_, _, d| d.y.abs() < 0.001,
        "top_rim" | "top" => |u, v, _| u.y.max(v.y) > 0.999,
        "bottom_rim" | "bot" | "bottom" => |u, v, _| u.y.min(v.y) < -0.999,
        "rim" => |u, v, _| u.y.abs().max(v.y.abs()) > 0.999,
        "sharp" | "outer_rim" => |u, v, _| u.dot(v) < 0.8,
        "all" | "seam" => |_, _, _| true,
        _ => return None,
    })
}

/// Round (`steps` > 1) or chamfer the chosen outer edges with radius `width`.
pub fn bevel(m: &Mesh, edges: fn(V3, V3, V3) -> bool, width: f64, steps: usize) -> Result<Mesh> {
    let normals: Vec<V3> = (0..m.face_count()).map(|i| m.face_normal(i)).collect();
    // Direction of each edge as its left face walks it.
    let mut list = m.adjacency_list()?;
    for e in &mut list {
        let f = m.face(e.2 as usize);
        if !(0..f.len()).any(|k| f[k] == e.0 && f[(k + 1) % f.len()] == e.1) {
            (e.2, e.3) = (e.3, e.2);
        }
    }
    let mut chosen: Vec<Edge> = Vec::new();
    // Per corner: whether an inner edge ends there, and the steepest face.
    let mut inner = vec![false; m.p.len()];
    for &(a, b, l, r) in &list {
        let (p, q) = (m.p[a as usize], m.p[b as usize]);
        let (nl, nr) = (normals[l as usize], normals[r as usize]);
        let cos = nl.dot(nr);
        if cos > 0.999999 || p.dist(q) < 1e-12 {
            continue;
        }
        let dir = (q - p).normalize();
        let (tl, tr) = (nl.cross(dir), dir.cross(nr));
        if nr.dot(tl) > 0.0 {
            inner[a as usize] = true;
            inner[b as usize] = true;
            continue;
        }
        if cos > SMOOTH || !edges(nl, nr, dir) {
            continue;
        }
        if cos < -0.98 {
            return Err("an edge is too sharp to bevel");
        }
        let arc = facos(cos.clamp(-1.0, 1.0));
        chosen.push(Edge { a, b, dir, nl, nr, tl, tr, arc, reach: width * ftan(arc * 0.5) });
    }
    if chosen.is_empty() {
        return Err("no matching bevel edges");
    }
    let mut ends: Vec<Vec<u32>> = vec![Vec::new(); m.p.len()];
    for (i, e) in chosen.iter().enumerate() {
        ends[e.a as usize].push(i as u32);
        ends[e.b as usize].push(i as u32);
    }
    let mut around: Vec<Vec<u32>> = vec![Vec::new(); m.p.len()];
    for f in 0..m.face_count() {
        for &v in m.face(f) {
            if !ends[v as usize].is_empty() {
                around[v as usize].push(f as u32);
            }
        }
    }

    let mut used = vec![false; chosen.len()];
    let mut solid = Solid::new(m.clone());
    let mut cutters: Vec<Mesh> = Vec::new();
    for start in 0..chosen.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        // Follow the chain to its beginning, then forward from there.
        let step = |e: &Edge, used: &mut Vec<bool>| -> Option<Edge> {
            let [i, j] = ends[e.b as usize][..] else { return None };
            let next = [i, j].into_iter().find(|&k| !used[k as usize])?;
            used[next as usize] = true;
            let n = &chosen[next as usize];
            Some(if n.a == e.b { n.clone() } else { n.reversed() })
        };
        let mut back = vec![chosen[start].reversed()];
        while let Some(e) = step(back.last().unwrap(), &mut used) {
            back.push(e);
        }
        let mut chain: Vec<Edge> = back.iter().rev().map(Edge::reversed).collect();
        while let Some(e) = step(chain.last().unwrap(), &mut used) {
            chain.push(e);
        }
        let closed = chain.len() > 2 && chain[0].a == chain[chain.len() - 1].b && ends[chain[0].a as usize].len() == 2;
        cutters.push(wedge(m, &normals, &chain, closed, steps, &inner, &around)?);
    }
    // Wedges that keep clear of each other go together.
    let mut batch: Option<Mesh> = None;
    let mut boxes = Vec::new();
    for c in cutters {
        let b = c.bounds();
        match &mut batch {
            Some(all) if boxes.len() < 512 && boxes.iter().all(|o: &crate::math::Aabb| !o.overlaps(b, 1e-6 * b.extent().max_elem())) => all.append(&c),
            _ => {
                if let Some(all) = batch.take() {
                    solid.apply(&all, BoolMode::Cut)?;
                    boxes.clear();
                }
                batch = Some(c);
            }
        }
        boxes.push(b);
    }
    if let Some(all) = batch {
        solid.apply(&all, BoolMode::Cut)?;
    }
    solid.finish()
}

fn wedge(m: &Mesh, normals: &[V3], chain: &[Edge], closed: bool, steps: usize, inner: &[bool], around: &[Vec<u32>]) -> Result<Mesh> {
    let n = steps + 2;
    let mut ring: Vec<V3> = Vec::with_capacity((chain.len() + 1) * n);
    let mut count = 0;
    // The corner before edge `i`, met by the edge before it.
    for i in 0..chain.len() + !closed as usize {
        let before = if i > 0 { Some(&chain[i - 1]) } else if closed { chain.last() } else { None };
        let after = chain.get(i);
        let at = |v: u32| m.p[v as usize];
        match (before, after) {
            (Some(e), Some(f)) => {
                if e.dir.dot(f.dir) > 1.0 - 1e-12 && e.nl.dot(f.nl) > 1.0 - 1e-12 && e.nr.dot(f.nr) > 1.0 - 1e-12 {
                    continue; // a point along a straight edge
                }
                let reach = (e.reach + f.reach) * 0.5;
                let left = corner([e.nl, f.nl], [e.tl, f.tl], reach)?;
                let right = corner([e.nr, f.nr], [e.tr, f.tr], reach)?;
                let out = e.nl + e.nr + f.nl + f.nr;
                section(at(f.a), out, left, right, (e.arc + f.arc) * 0.5, steps, &mut ring);
            }
            (e, f) => {
                // An end. `away` leaves the edge.
                let (g, v, away) = match (e, f) {
                    (Some(e), _) => (e, e.b, e.dir),
                    (_, Some(f)) => (f, f.a, -f.dir),
                    _ => unreachable!(),
                };
                let from = ring.len();
                section(at(v), g.nl + g.nr, g.tl * g.reach, g.tr * g.reach, g.arc, steps, &mut ring);
                // The face the edge runs into.
                let wall = around[v as usize]
                    .iter()
                    .map(|&k| normals[k as usize])
                    .filter(|w| w.dot(g.nl) < 0.999999 && w.dot(g.nr) < 0.999999)
                    .max_by(|a, b| a.dot(away).abs().total_cmp(&b.dot(away).abs()));
                for p in &mut ring[from..] {
                    if !inner[v as usize] {
                        // Nothing but air beyond: run past the end.
                        *p += away * (2.0 * g.reach);
                    } else if let Some(w) = wall.filter(|w| w.dot(away).abs() > 0.2) {
                        *p += away * ((at(v) - *p).dot(w) / away.dot(w));
                    }
                }
            }
        }
        count += 1;
    }
    // Where the bevel turns back on itself it is wider than the edge is long.
    let spans = if closed { count } else { count - 1 };
    for i in 0..spans {
        let (a, b) = (&ring[i * n..][..n], &ring[(i + 1) % count * n..][..n]);
        let along = b[0] - a[0];
        if (1..n).any(|k| (b[k] - a[k]).dot(along) <= 0.0) {
            return Err("bevel is wider than an edge next to it");
        }
    }
    let mut mesh = Mesh::with_capacity(count * n, spans * n * 2 + 2 * n, (spans * n * 2 + 2 * n) * 3);
    mesh.p = ring;
    for i in 0..spans {
        let (a, b) = ((i * n) as u32, ((i + 1) % count * n) as u32);
        for k in 0..n as u32 {
            let l = (k + 1) % n as u32;
            let q = [a + k, a + l, b + l, b + k];
            let [p0, p1, p2, p3] = q.map(|v| mesh.p[v as usize]);
            let across = (p2 - p0).cross(p3 - p1);
            // Flat sides stay whole, so that no needless edges cross the bevel.
            if (p1 - p0).dot(across).abs() < 1e-10 * across.len() * (p2 - p0).len() {
                mesh.push_quad(q[0], q[1], q[2], q[3]);
            } else {
                mesh.push_tri(q[0], q[1], q[2]);
                mesh.push_tri(q[0], q[2], q[3]);
            }
        }
    }
    if !closed {
        let end = ((count - 1) * n) as u32;
        for k in 1..n as u32 - 1 {
            mesh.push_tri(0, k + 1, k);
            mesh.push_tri(end, end + k, end + k + 1);
        }
    }
    // Six times the volume, seen from the first corner.
    let volume: f64 = (0..mesh.face_count())
        .flat_map(|i| {
            let f = mesh.face(i);
            let at = |k: usize| mesh.p[f[k] as usize] - mesh.p[0];
            (1..f.len() - 1).map(move |k| at(0).dot(at(k).cross(at(k + 1))))
        })
        .sum();
    if volume < 0.0 {
        for i in 0..mesh.face_count() {
            let (from, to) = (mesh.face_off[i] as usize, mesh.face_off[i + 1] as usize);
            mesh.face_idx[from..to].reverse();
        }
    }
    Ok(mesh)
}
