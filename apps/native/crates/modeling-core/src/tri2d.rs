//! Fast triangulation of planar polygons with holes.
//!
//! Holes are bridged right to left (Eberly), then ears are clipped. Edges sit in
//! horizontal bands and reflex corners in a grid, so both steps look only at
//! their neighbourhood. No vertex is ever dropped: points along a straight
//! edge stay corners of triangles, which keeps shared edges closed.
use alloc::vec;
use alloc::vec::Vec;
use crate::math::fsqrt;
use crate::mesh::Result;

type P2 = (f64, f64);

#[inline(always)]
fn cross(a: P2, b: P2, c: P2) -> f64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

const EPS: f64 = 1e-13;

struct Ring {
    /// Input index of each node. Bridges visit two corners twice.
    id: Vec<u32>,
    p: Vec<P2>,
    prev: Vec<u32>,
    next: Vec<u32>,
}

impl Ring {
    #[inline(always)]
    fn turn(&self, i: usize) -> f64 {
        cross(self.p[self.prev[i] as usize], self.p[i], self.p[self.next[i] as usize])
    }
    /// Whether the diagonal from node `i` towards `q` starts inside the polygon.
    fn sees(&self, i: usize, q: P2) -> bool {
        let (a, v, b) = (self.p[self.prev[i] as usize], self.p[i], self.p[self.next[i] as usize]);
        if cross(a, v, b) >= 0.0 {
            cross(a, v, q) >= -EPS && cross(v, b, q) >= -EPS
        } else {
            !(cross(a, v, q) < -EPS && cross(v, b, q) < -EPS)
        }
    }
}

/// Triangulate one outer loop (counter-clockwise) with holes (clockwise).
/// `loops` holds the lengths of consecutive runs in `ids`, the outer loop first.
/// Appends corner triples taken from `ids`.
pub fn triangulate(
    ids: &[u32],
    loops: &[u32],
    point: impl Fn(u32) -> P2,
    out: &mut Vec<[u32; 3]>,
) -> Result<()> {
    let n = ids.len();
    if n < 3 {
        return Err("outline needs 3 points");
    }
    // Work in a unit square so tolerances do not depend on the model's size.
    let (mut lo, mut hi) = ((f64::INFINITY, f64::INFINITY), (f64::NEG_INFINITY, f64::NEG_INFINITY));
    for &i in ids {
        let q = point(i);
        lo = (lo.0.min(q.0), lo.1.min(q.1));
        hi = (hi.0.max(q.0), hi.1.max(q.1));
    }
    let span = (hi.0 - lo.0).max(hi.1 - lo.1);
    if !(span > 0.0) {
        return Err("outline has no area");
    }
    let s = 1.0 / span;
    let extra = 2 * loops.len();
    let mut r = Ring {
        id: Vec::with_capacity(n + extra),
        p: Vec::with_capacity(n + extra),
        prev: Vec::with_capacity(n + extra),
        next: Vec::with_capacity(n + extra),
    };
    let mut at = 0usize;
    for &len in loops {
        let len = len as usize;
        for k in 0..len {
            let q = point(ids[at + k]);
            r.id.push(ids[at + k]);
            r.p.push(((q.0 - lo.0) * s, (q.1 - lo.1) * s));
            r.prev.push((at + (k + len - 1) % len) as u32);
            r.next.push((at + (k + 1) % len) as u32);
        }
        at += len;
    }
    if loops.len() > 1 {
        bridge(&mut r, loops)?;
    }
    clip(&mut r, out)
}

/// Join every hole to the outline with a two-way edge.
fn bridge(r: &mut Ring, loops: &[u32]) -> Result<()> {
    let n = r.p.len();
    let rows = (n / 8).clamp(1, 512);
    let row = |y: f64| ((y * rows as f64) as isize).clamp(0, rows as isize - 1) as usize;
    let mut bands: Vec<Vec<u32>> = vec![Vec::new(); rows];
    let add = |r: &Ring, bands: &mut Vec<Vec<u32>>, i: usize| {
        let (a, b) = (r.p[i].1, r.p[r.next[i] as usize].1);
        for band in &mut bands[row(a.min(b) - 1e-9)..=row(a.max(b) + 1e-9)] {
            band.push(i as u32);
        }
    };
    let first = loops[0] as usize;
    for i in 0..first {
        add(r, &mut bands, i);
    }
    let mut order: Vec<(f64, u32, u32)> = Vec::with_capacity(loops.len() - 1);
    let mut at = first;
    for &len in &loops[1..] {
        let mut best = at;
        for i in at..at + len as usize {
            if r.p[i].0 > r.p[best].0 {
                best = i;
            }
        }
        order.push((r.p[best].0, best as u32, at as u32));
        at += len as usize;
    }
    crate::math::sort_by(&mut order, |a, b| a.0 > b.0 || a.0 == b.0 && a.1 < b.1);
    for (_, m, start) in order {
        let m = m as usize;
        let q = r.p[m];
        // Nearest place where a ray to the right meets the outline.
        let mut hit = f64::INFINITY;
        let mut edge = usize::MAX;
        for &i in &bands[row(q.1)] {
            let i = i as usize;
            let (a, b) = (r.p[i], r.p[r.next[i] as usize]);
            if a.1 <= q.1 && b.1 >= q.1 && a.1 < b.1 {
                let x = a.0 + (b.0 - a.0) * ((q.1 - a.1) / (b.1 - a.1));
                if x >= q.0 - 1e-12 && x < hit {
                    hit = x;
                    edge = i;
                }
            }
        }
        if edge == usize::MAX {
            return Err("holes overlap or leave the outline");
        }
        let far = r.next[edge] as usize;
        let mut best = if r.p[edge].0 > r.p[far].0 { edge } else { far };
        for end in [edge, far] {
            if (r.p[end].1 - q.1).abs() < 1e-12 && r.sees(end, q) {
                best = end;
            }
        }
        // A corner inside the triangle (hole, hit, end) hides that end: take
        // the one closest in angle to the ray instead.
        let c = r.p[best];
        let mut slope = f64::INFINITY;
        let mut near = f64::INFINITY;
        let (y0, y1) = (q.1.min(c.1), q.1.max(c.1));
        let mut pick = usize::MAX;
        if (c.1 - q.1).abs() >= 1e-12 || !r.sees(best, q) {
            for band in &bands[row(y0 - 1e-9)..=row(y1 + 1e-9)] {
                for &i in band {
                    let i = i as usize;
                    let v = r.p[i];
                    if v.0 < q.0 - 1e-12 || v.0 > hit.max(c.0) + 1e-12 || v.1 < y0 - 1e-12 || v.1 > y1 + 1e-12 {
                        continue;
                    }
                    let (d, e, f) = (cross(q, (hit, q.1), v), cross((hit, q.1), c, v), cross(c, q, v));
                    let inside = (d >= -1e-12 && e >= -1e-12 && f >= -1e-12)
                        || (d <= 1e-12 && e <= 1e-12 && f <= 1e-12);
                    if !inside || !r.sees(i, q) {
                        continue;
                    }
                    let dx = v.0 - q.0;
                    let t = (v.1 - q.1).abs() / dx.max(1e-15);
                    let d2 = dx * dx + (v.1 - q.1) * (v.1 - q.1);
                    if d2 < 1e-24 {
                        continue;
                    }
                    if t < slope - 1e-12 || (t <= slope + 1e-12 && d2 < near) {
                        slope = t;
                        near = d2;
                        pick = i;
                    }
                }
            }
        }
        if pick != usize::MAX {
            best = pick;
        }
        // best -> m .. round the hole .. m' -> best' -> old next
        let (m2, b2) = (r.p.len(), r.p.len() + 1);
        let (before, after) = (r.prev[m] as usize, r.next[best] as usize);
        r.id.extend_from_slice(&[r.id[m], r.id[best]]);
        r.p.extend_from_slice(&[q, r.p[best]]);
        r.prev.extend_from_slice(&[before as u32, m2 as u32]);
        r.next.extend_from_slice(&[b2 as u32, after as u32]);
        r.next[before] = m2 as u32;
        r.prev[after] = b2 as u32;
        r.next[best] = m as u32;
        r.prev[m] = best as u32;
        let _ = start;
        let mut i = best;
        loop {
            add(r, &mut bands, i);
            if i == b2 {
                break;
            }
            i = r.next[i] as usize;
        }
    }
    Ok(())
}

fn clip(r: &mut Ring, out: &mut Vec<[u32; 3]>) -> Result<()> {
    let n = r.p.len();
    let g = (fsqrt(n as f64) as usize).clamp(1, 256);
    let cell = |v: f64| ((v * g as f64) as isize).clamp(0, g as isize - 1) as usize;
    // Linked lists of reflex or straight corners, one per grid cell.
    let mut head = vec![u32::MAX; g * g];
    let mut link = vec![u32::MAX; n];
    let mut reflex = vec![false; n];
    for i in 0..n {
        if r.turn(i) <= EPS {
            reflex[i] = true;
            let c = cell(r.p[i].1) * g + cell(r.p[i].0);
            link[i] = head[c];
            head[c] = i as u32;
        }
    }
    out.reserve(n);
    let mut left = n;
    let mut cur = 0usize;
    let mut idle = 0usize;
    // The first passes refuse needles while anything rounder is available.
    let mut min_area = 1e-7;
    while left > 3 {
        let (a, b) = (r.prev[cur] as usize, r.next[cur] as usize);
        let (pa, pc, pb) = (r.p[a], r.p[cur], r.p[b]);
        let area = cross(pa, pc, pb);
        let mut ear = area > min_area && r.id[a] != r.id[b];
        if ear {
            let (x0, x1) = (pa.0.min(pc.0).min(pb.0), pa.0.max(pc.0).max(pb.0));
            let (y0, y1) = (pa.1.min(pc.1).min(pb.1), pa.1.max(pc.1).max(pb.1));
            'scan: for cy in cell(y0 - 1e-9)..=cell(y1 + 1e-9) {
                for cx in cell(x0 - 1e-9)..=cell(x1 + 1e-9) {
                    let mut i = head[cy * g + cx];
                    while i != u32::MAX {
                        let k = i as usize;
                        i = link[k];
                        if !reflex[k] || r.id[k] == r.id[a] || r.id[k] == r.id[b] || r.id[k] == r.id[cur] {
                            continue;
                        }
                        let q = r.p[k];
                        if q.0 < x0 - EPS || q.0 > x1 + EPS || q.1 < y0 - EPS || q.1 > y1 + EPS {
                            continue;
                        }
                        if cross(pa, pc, q) >= -EPS && cross(pc, pb, q) >= -EPS && cross(pb, pa, q) >= -EPS {
                            ear = false;
                            break 'scan;
                        }
                    }
                }
            }
        }
        if ear {
            out.push([r.id[a], r.id[cur], r.id[b]]);
            r.next[a] = b as u32;
            r.prev[b] = a as u32;
            reflex[cur] = false;
            left -= 1;
            idle = 0;
            for i in [a, b] {
                // Clipping only opens reflex corners; a straight one may appear.
                let now = r.turn(i) <= EPS;
                if now && !reflex[i] {
                    let c = cell(r.p[i].1) * g + cell(r.p[i].0);
                    // It may still be linked from before; relink only when new.
                    let mut k = head[c];
                    while k != u32::MAX && k != i as u32 {
                        k = link[k as usize];
                    }
                    if k == u32::MAX {
                        link[i] = head[c];
                        head[c] = i as u32;
                    }
                }
                reflex[i] = now;
            }
            // Step past the new diagonal: alternating sides avoids long fans.
            cur = r.next[b] as usize;
        } else {
            cur = b;
            idle += 1;
            if idle > left {
                idle = 0;
                if min_area > 1e-10 {
                    min_area *= 1e-2;
                } else if min_area > EPS {
                    min_area = EPS;
                } else {
                    return Err("outline crosses itself");
                }
            }
        }
    }
    let (a, b) = (r.prev[cur] as usize, r.next[cur] as usize);
    if cross(r.p[a], r.p[cur], r.p[b]) <= EPS * 0.01 {
        return Err("outline crosses itself");
    }
    out.push([r.id[a], r.id[cur], r.id[b]]);
    Ok(())
}