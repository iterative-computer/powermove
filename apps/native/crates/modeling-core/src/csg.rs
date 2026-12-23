//! Local boolean operations by face arrangement.
//!
//! Only faces near the other solid are touched. Crossing faces are split along
//! the exact lines where they meet, the pieces are sorted into inside and
//! outside by flood fill, and every other face is kept as it is. A solid keeps
//! its large flat faces, so repeated cuts stay cheap and meshes stay small.
use alloc::vec;
use alloc::vec::Vec;
use crate::boolean::BoolMode;
use crate::math::{Aabb, V3, ffloor, sort_by};
use crate::mesh::{Mesh, Result};
use crate::tri2d;

const NONE: u32 = u32::MAX;

// ---------------------------------------------------------------- small maps

/// Open-addressing `u64 -> u32` map. Keys must not be `u64::MAX`.
struct Map {
    slots: Vec<(u64, u32)>,
    len: usize,
}

#[inline(always)]
fn mix(k: u64) -> usize {
    let h = k.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (h ^ (h >> 32)) as usize
}

impl Map {
    fn new(cap: usize) -> Self {
        Self { slots: vec![(u64::MAX, NONE); (cap * 2).max(16).next_power_of_two()], len: 0 }
    }
    #[inline]
    fn find(&self, k: u64) -> usize {
        let mask = self.slots.len() - 1;
        let mut i = mix(k) & mask;
        while self.slots[i].0 != k && self.slots[i].0 != u64::MAX {
            i = (i + 1) & mask;
        }
        i
    }
    #[inline]
    fn get(&self, k: u64) -> Option<u32> {
        let s = self.slots[self.find(k)];
        (s.0 == k).then_some(s.1)
    }
    /// The slot for `k`, created with `NONE` when it is new.
    #[inline]
    fn slot(&mut self, k: u64) -> &mut u32 {
        if self.len * 2 >= self.slots.len() {
            let old = core::mem::replace(&mut self.slots, vec![(u64::MAX, NONE); 0]);
            self.slots = vec![(u64::MAX, NONE); old.len() * 2];
            for s in old {
                if s.0 != u64::MAX {
                    let i = self.find(s.0);
                    self.slots[i] = s;
                }
            }
        }
        let i = self.find(k);
        if self.slots[i].0 == u64::MAX {
            self.slots[i] = (k, NONE);
            self.len += 1;
        }
        &mut self.slots[i].1
    }
}

#[inline(always)]
fn ekey(a: u32, b: u32) -> u64 {
    ((a.min(b) as u64) << 32) | a.max(b) as u64
}

/// Merges points closer than `tol`.
struct Weld {
    cells: Map,
    link: Vec<(u32, u32)>, // vertex, next
    inv: f64,
    tol: f64,
}

impl Weld {
    fn new(cap: usize, tol: f64) -> Self {
        Self { cells: Map::new(cap), link: Vec::with_capacity(cap), inv: 1.0 / (tol * 256.0), tol }
    }
    #[inline]
    fn cell(&self, v: f64) -> i64 {
        ffloor(v * self.inv) as i64
    }
    #[inline]
    fn key(c: [i64; 3]) -> u64 {
        let h = (c[0] as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ (c[1] as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f).rotate_left(21)
            ^ (c[2] as u64).wrapping_mul(0x1656_67b1_9e37_79f9).rotate_left(42);
        h & (u64::MAX >> 1)
    }
    fn find(&self, p: &[V3], q: V3) -> Option<u32> {
        let t = self.tol;
        let lo = [self.cell(q.x - t), self.cell(q.y - t), self.cell(q.z - t)];
        let hi = [self.cell(q.x + t), self.cell(q.y + t), self.cell(q.z + t)];
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    let mut i = self.cells.get(Self::key([x, y, z])).unwrap_or(NONE);
                    while i != NONE {
                        let (v, next) = self.link[i as usize];
                        if p[v as usize].dist_sq(q) <= t * t {
                            return Some(v);
                        }
                        i = next;
                    }
                }
            }
        }
        None
    }
    fn insert(&mut self, q: V3, v: u32) {
        let k = Self::key([self.cell(q.x), self.cell(q.y), self.cell(q.z)]);
        let n = self.link.len() as u32;
        let s = self.cells.slot(k);
        self.link.push((v, *s));
        *s = n;
    }
}

// ------------------------------------------------------------------- pieces

/// A flat convex face taking part in the operation.
struct Piece {
    start: u32,
    len: u32,
    n: V3,
    d: f64,
    bb: Aabb,
    /// Face of the original mesh.
    src: u32,
    /// Head of this piece's list of cuts, points and coplanar partners.
    cuts: u32,
    pts: u32,
    lines: u32,
    flush: u32,
}

impl Piece {
    #[inline(always)]
    fn ring<'a>(&self, pool: &'a [u32]) -> &'a [u32] {
        &pool[self.start as usize..(self.start + self.len) as usize]
    }
}

#[derive(Default)]
struct Side {
    pieces: Vec<Piece>,
    pool: Vec<u32>,
}

impl Side {
    #[inline(always)]
    fn ring(&self, i: usize) -> &[u32] {
        self.pieces[i].ring(&self.pool)
    }
    /// A face that nothing comes near. It needs no plane.
    fn idle(&mut self, ring: &[u32], src: u32) {
        let start = self.pool.len() as u32;
        self.pool.extend_from_slice(ring);
        self.pieces.push(Piece {
            start, len: ring.len() as u32, n: V3::ZERO, d: 0.0, bb: Aabb::EMPTY, src, cuts: NONE, pts: NONE, lines: NONE, flush: NONE,
        });
    }
    fn push(&mut self, p: &[V3], ring: &[u32], n: V3, src: u32) {
        let start = self.pool.len() as u32;
        self.pool.extend_from_slice(ring);
        let mut bb = Aabb::EMPTY;
        let mut c = V3::ZERO;
        for &v in ring {
            bb.include(p[v as usize]);
            c += p[v as usize];
        }
        let d = n.dot(c / ring.len() as f64);
        self.pieces.push(Piece {
            start, len: ring.len() as u32, n, d, bb, src, cuts: NONE, pts: NONE, lines: NONE, flush: NONE,
        });
    }
}

fn newell(p: &[V3], ring: &[u32]) -> V3 {
    let o = p[ring[0] as usize];
    let mut s = V3::ZERO;
    for w in ring[1..].windows(2) {
        s += (p[w[0] as usize] - o).cross(p[w[1] as usize] - o);
    }
    s
}

/// Drop the axis a normal points along most, keeping the winding.
#[inline(always)]
pub(crate) fn flat(n: V3) -> impl Fn(V3) -> (f64, f64) + Copy {
    let a = n.abs();
    let axis = a.max_axis();
    let pos = n.get(axis) > 0.0;
    move |v: V3| {
        let q = match axis {
            0 => (v.y, v.z),
            1 => (v.z, v.x),
            _ => (v.x, v.y),
        };
        if pos { q } else { (q.1, q.0) }
    }
}

fn is_convex(p: &[V3], ring: &[u32], n: V3) -> bool {
    let k = ring.len();
    let mut turns = 0.0;
    for i in 0..k {
        let (a, b, c) = (p[ring[i] as usize], p[ring[(i + 1) % k] as usize], p[ring[(i + 2) % k] as usize]);
        let (u, v) = (b - a, c - b);
        let x = u.cross(v).dot(n);
        let l2 = u.len_sq() * v.len_sq();
        if x < 0.0 && x * x > l2 * 1e-20 || u.dot(v) < 0.0 && x * x <= l2 * 1e-20 {
            return false;
        }
        if k > 4 && x > 0.0 {
            turns += crate::math::fatan2(x, u.dot(v));
        }
    }
    turns < 6.5
}

/// Add face `src` to `side` as flat convex pieces.
fn add_face(side: &mut Side, p: &[V3], ring: &[u32], src: u32, tol: f64, tris: &mut Vec<[u32; 3]>) -> Result<()> {
    let sum = newell(p, ring);
    let Some(n) = sum.try_normalize().or_else(|| {
        let l = sum.len();
        (l > 0.0).then(|| sum * (1.0 / l))
    }) else {
        return Err("a face has no area");
    };
    if ring.len() == 3 {
        side.push(p, ring, n, src);
        return Ok(());
    }
    let o = p[ring[0] as usize];
    let level = ring.iter().all(|&v| (p[v as usize] - o).dot(n).abs() <= tol * 0.25);
    if level && is_convex(p, ring, n) {
        side.push(p, ring, n, src);
        return Ok(());
    }
    tris.clear();
    if ring.len() == 4 {
        // The same diagonal the final mesh would use.
        let q = [p[ring[0] as usize], p[ring[1] as usize], p[ring[2] as usize], p[ring[3] as usize]];
        let area = |a: V3, b: V3, c: V3| (b - a).cross(c - a).dot(n);
        let one = area(q[0], q[1], q[2]).min(area(q[0], q[2], q[3]));
        let two = area(q[1], q[2], q[3]).min(area(q[1], q[3], q[0]));
        if one >= two {
            tris.extend([[ring[0], ring[1], ring[2]], [ring[0], ring[2], ring[3]]]);
        } else {
            tris.extend([[ring[1], ring[2], ring[3]], [ring[1], ring[3], ring[0]]]);
        }
    } else {
        let f = flat(n);
        tri2d::triangulate(ring, &[ring.len() as u32], |v| f(p[v as usize]), tris)?;
    }
    for t in tris.iter() {
        let m = newell(p, t);
        let l = m.len();
        if l <= 0.0 {
            return Err("a face has no area");
        }
        side.push(p, t, m * (1.0 / l), src);
    }
    Ok(())
}

// ------------------------------------------------------------- box hierarchy

struct Tree {
    order: Vec<u32>,
    /// bounds, first child or start, count (0 for an inner node)
    nodes: Vec<([f32; 6], u32, u32)>,
}

#[inline(always)]
fn box32(b: &Aabb, pad: f64) -> [f32; 6] {
    let lo = |v: f64| { let f = (v - pad) as f32; f - f.abs() * 1.2e-7 };
    let hi = |v: f64| { let f = (v + pad) as f32; f + f.abs() * 1.2e-7 };
    [lo(b.min.x), lo(b.min.y), lo(b.min.z), hi(b.max.x), hi(b.max.y), hi(b.max.z)]
}
#[inline(always)]
fn meet(a: &[f32; 6], b: &[f32; 6]) -> bool {
    (a[0] <= b[3]) & (a[1] <= b[4]) & (a[2] <= b[5]) & (b[0] <= a[3]) & (b[1] <= a[4]) & (b[2] <= a[5])
}

impl Tree {
    fn new(boxes: &[[f32; 6]]) -> Self {
        // Neighbours in space become neighbours in the list: the bits of the
        // three coordinates, one after the other, are the key to sort by.
        let all = union_box(boxes);
        let scale = |k: usize| if all[k + 3] > all[k] { 511.5 / (all[k + 3] - all[k]) } else { 0.0 };
        let scale = [scale(0), scale(1), scale(2)];
        let spread = |v: f32| {
            let mut v = v as u32 & 0x3ff;
            v = (v | v << 16) & 0x030000ff;
            v = (v | v << 8) & 0x0300f00f;
            v = (v | v << 4) & 0x030c30c3;
            (v | v << 2) & 0x09249249
        };
        let mut keys: Vec<u64> = boxes
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let c = |k: usize| spread((x[k] - all[k] + (x[k + 3] - all[k])) * scale[k]);
                ((c(0) | c(1) << 1 | c(2) << 2) as u64) << 32 | i as u64
            })
            .collect();
        keys.sort_unstable();
        let order: Vec<u32> = keys.iter().map(|&k| k as u32).collect();
        // Halve the list down to small groups, then grow the boxes back up.
        let mut nodes = Vec::with_capacity(boxes.len());
        nodes.push(([0.0; 6], 0, boxes.len() as u32));
        let mut n = 0;
        while n < nodes.len() {
            let (_, a, count) = nodes[n];
            if count > 4 {
                nodes[n].1 = nodes.len() as u32;
                nodes[n].2 = 0;
                nodes.push(([0.0; 6], a, count / 2));
                nodes.push(([0.0; 6], a + count / 2, count - count / 2));
            }
            n += 1;
        }
        for n in (0..nodes.len()).rev() {
            let (_, first, count) = nodes[n];
            nodes[n].0 = if count == 0 {
                union_box(&[nodes[first as usize].0, nodes[first as usize + 1].0])
            } else {
                join(order[first as usize..(first + count) as usize].iter().map(|&i| &boxes[i as usize]))
            };
        }
        Self { order, nodes }
    }
    #[inline]
    fn query(&self, boxes: &[[f32; 6]], q: &[f32; 6], mut hit: impl FnMut(u32)) {
        let mut stack = [0u32; 64];
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let (bb, first, count) = &self.nodes[stack[top] as usize];
            if !meet(bb, q) {
                continue;
            }
            if *count == 0 {
                stack[top] = *first;
                stack[top + 1] = *first + 1;
                top += 2;
            } else {
                for &i in &self.order[*first as usize..(*first + *count) as usize] {
                    if meet(&boxes[i as usize], q) {
                        hit(i);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- operation

/// Where a face crosses the other face's plane.
#[derive(Clone, Copy)]
struct End {
    t: f64,
    p: V3,
    /// Existing corner, or `NONE` when the point lies on edge `e`.
    v: u32,
    e: (u32, u32),
}

struct Crossing {
    a: End,
    b: End,
    /// Both ends are corners: the crossing runs along the face's own edge.
    along: bool,
}

struct Region {
    /// First loop in `loops`, and how many; the first is the outline.
    first: u32,
    count: u32,
    piece: u32,
    whole: bool,
}

/// What is known about a corner: an edge that ends here has points on it, it
/// lies on a line where surfaces meet, or it was looked at already.
const SPLIT: u8 = 1;
const SEAM: u8 = 2;
const SEEN: u8 = 4;

struct Work {
    tol: f64,
    p: Vec<V3>,
    marks: Vec<u8>,
    weld: Weld,
    /// Points inserted on edges: edge -> list
    on_edge: Map,
    edge_pts: Vec<(u32, u32)>,
    /// Lists of cuts `(a, b, next)` and points `(v, next)` per piece.
    cuts: Vec<(u32, u32, u32)>,
    pts: Vec<(u32, u32)>,
    /// Edges `(a, b, next)` of the other solid that lie in a piece.
    lines: Vec<(u32, u32, u32)>,
    flush: Vec<(u32, bool, u32)>,
    seam: Map,
    tris: Vec<[u32; 3]>,
}

impl Work {
    #[inline]
    fn mark(&mut self, v: u32, bit: u8) {
        if v as usize >= self.marks.len() {
            self.marks.resize((v as usize + 1).max(self.p.len()), 0);
        }
        self.marks[v as usize] |= bit;
    }
    /// Whether both ends of an edge have the mark.
    #[inline(always)]
    fn marked(&self, a: u32, b: u32, bit: u8) -> bool {
        let at = |v: u32| self.marks.get(v as usize).copied().unwrap_or(0);
        at(a) & at(b) & bit != 0
    }
    /// The first point on an edge, if it has any.
    #[inline(always)]
    fn first_on(&self, a: u32, b: u32) -> u32 {
        if self.marked(a, b, SPLIT) { self.on_edge.get(ekey(a, b)).unwrap_or(NONE) } else { NONE }
    }
    fn vertex(&mut self, e: &End) -> u32 {
        if e.v != NONE {
            return e.v;
        }
        if let Some(v) = self.weld.find(&self.p, e.p) {
            return v;
        }
        let v = self.p.len() as u32;
        self.p.push(e.p);
        self.weld.insert(e.p, v);
        v
    }
    fn split_edge(&mut self, e: (u32, u32), v: u32) {
        if v == e.0 || v == e.1 {
            return;
        }
        let head = self.on_edge.slot(ekey(e.0, e.1));
        let mut i = *head;
        while i != NONE {
            let (w, next) = self.edge_pts[i as usize];
            if w == v {
                return;
            }
            i = next;
        }
        self.edge_pts.push((v, *head));
        *head = self.edge_pts.len() as u32 - 1;
        self.mark(e.0, SPLIT | SEAM);
        self.mark(e.1, SPLIT | SEAM);
        self.mark(v, SEAM);
    }

    #[inline]
    fn each_on_edge(&self, a: u32, b: u32, mut f: impl FnMut(u32)) {
        let mut i = self.first_on(a, b);
        while i != NONE {
            f(self.edge_pts[i as usize].0);
            i = self.edge_pts[i as usize].1;
        }
    }

    /// How piece `ring` crosses the plane whose distances are in `s`.
    fn crossing(&self, ring: &[u32], s: &[f64], axis: usize) -> Option<Crossing> {
        let tol = self.tol;
        let k = ring.len();
        let mut ends: [Option<End>; 2] = [None, None];
        let mut corners = 0;
        let mut put = |e: End| {
            if ends[0].is_none_or(|x| e.t < x.t) {
                if ends[1].is_none() {
                    ends[1] = ends[0];
                }
                ends[0] = Some(e);
                if ends[1].is_none() {
                    ends[1] = Some(e);
                }
            } else if ends[1].is_none_or(|x| e.t > x.t) {
                ends[1] = Some(e);
            }
        };
        for i in 0..k {
            let j = if i + 1 == k { 0 } else { i + 1 };
            let (a, b) = (s[i], s[j]);
            if a.abs() <= tol {
                let p = self.p[ring[i] as usize];
                put(End { t: p.get(axis), p, v: ring[i], e: (NONE, NONE) });
                corners += 1;
            } else if b.abs() > tol && (a > 0.0) != (b > 0.0) {
                // Same arithmetic from both sides of the edge.
                let (u, v, du, dv) = if ring[i] < ring[j] { (ring[i], ring[j], a, b) } else { (ring[j], ring[i], b, a) };
                let (pu, pv) = (self.p[u as usize], self.p[v as usize]);
                let p = pu + (pv - pu) * (du / (du - dv));
                put(End { t: p.get(axis), p, v: NONE, e: (u, v) });
            }
        }
        let (a, b) = (ends[0]?, ends[1]?);
        Some(Crossing { a, b, along: corners >= 2 })
    }

    /// Register the segment two pieces share, if any.
    fn intersect(&mut self, sa: &mut Side, i: usize, sb: &mut Side, j: usize, da: &mut Vec<f64>, db: &mut Vec<f64>) {
        let tol = self.tol;
        let (na, dda) = (sa.pieces[i].n, sa.pieces[i].d);
        let (nb, ddb) = (sb.pieces[j].n, sb.pieces[j].d);
        da.clear();
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for &v in sa.ring(i) {
            let s = nb.dot(self.p[v as usize]) - ddb;
            lo = lo.min(s);
            hi = hi.max(s);
            da.push(s);
        }
        if lo > tol || hi < -tol {
            return;
        }
        let flush_a = lo >= -tol && hi <= tol;
        db.clear();
        (lo, hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for &v in sb.ring(j) {
            let s = na.dot(self.p[v as usize]) - dda;
            lo = lo.min(s);
            hi = hi.max(s);
            db.push(s);
        }
        if lo > tol || hi < -tol {
            return;
        }
        if flush_a || (lo >= -tol && hi <= tol) {
            let same = na.dot(nb) > 0.0;
            if na.dot(nb).abs() > 0.5 {
                self.flush.push((j as u32, same, sa.pieces[i].flush));
                sa.pieces[i].flush = self.flush.len() as u32 - 1;
                self.flush.push((i as u32, same, sb.pieces[j].flush));
                sb.pieces[j].flush = self.flush.len() as u32 - 1;
                return;
            }
        }
        let dir = na.cross(nb);
        let axis = dir.abs().max_axis();
        let Some(x) = self.crossing(sa.ring(i), da, axis) else { return };
        let Some(y) = self.crossing(sb.ring(j), db, axis) else { return };
        // The shared part of the two intervals.
        let near = self.weld.tol * self.weld.tol;
        let start = if x.a.p.dist_sq(y.a.p) <= near { (Some(x.a), Some(y.a)) } else if x.a.t > y.a.t { (Some(x.a), None) } else { (None, Some(y.a)) };
        let stop = if x.b.p.dist_sq(y.b.p) <= near { (Some(x.b), Some(y.b)) } else if x.b.t < y.b.t { (Some(x.b), None) } else { (None, Some(y.b)) };
        let first = start.0.or(start.1).unwrap();
        let last = stop.0.or(stop.1).unwrap();
        if first.t > last.t && first.p.dist_sq(last.p) > near {
            return;
        }
        let mut ids = [NONE; 2];
        for (k, (ea, eb)) in [start, stop].into_iter().enumerate() {
            // Prefer a corner that already exists.
            let e = match (ea, eb) {
                (Some(a), Some(b)) => if a.v != NONE { a } else { b },
                (a, b) => a.or(b).unwrap(),
            };
            let v = self.vertex(&e);
            ids[k] = v;
            for (end, side, piece, d, along) in [(ea, &*sa, i, &*da, x.along), (eb, &*sb, j, &*db, y.along)] {
                match end {
                    Some(e) if e.v == NONE => self.split_edge(e.e, v),
                    Some(_) => {}
                    None if along => {
                        // The point lies on this piece's own edge.
                        let ring = side.ring(piece);
                        let t = self.p[v as usize].get(axis);
                        for q in 0..ring.len() {
                            let r = if q + 1 == ring.len() { 0 } else { q + 1 };
                            if d[q].abs() <= tol && d[r].abs() <= tol {
                                let (s, u) = (self.p[ring[q] as usize].get(axis), self.p[ring[r] as usize].get(axis));
                                if t > s.min(u) && t < s.max(u) {
                                    self.split_edge((ring[q], ring[r]), v);
                                }
                            }
                        }
                    }
                    None => {}
                }
            }
        }
        // Corners in between must also split the other face's line.
        let (t0, t1) = (first.t, last.t);
        let (ra, rb) = (sa.pieces[i].ring(&sa.pool), sb.pieces[j].ring(&sb.pool));
        for (from, d, to) in [(ra, &*da, &mut sb.pieces[j].pts), (rb, &*db, &mut sa.pieces[i].pts)] {
            for (q, &v) in from.iter().enumerate() {
                let t = self.p[v as usize].get(axis);
                if d[q].abs() <= tol && t > t0 && t < t1 {
                    self.pts.push((v, *to));
                    *to = self.pts.len() as u32 - 1;
                }
            }
        }
        if ids[0] == ids[1] {
            return;
        }
        // Points found later on an edge lying in the other face divide it too.
        for (along, from, d, to) in [(x.along, ra, &*da, &mut sb.pieces[j].lines), (y.along, rb, &*db, &mut sa.pieces[i].lines)] {
            if !along {
                continue;
            }
            for q in 0..from.len() {
                let r = if q + 1 == from.len() { 0 } else { q + 1 };
                if d[q].abs() <= tol && d[r].abs() <= tol {
                    self.lines.push((from[q], from[r], *to));
                    *to = self.lines.len() as u32 - 1;
                }
            }
        }
        for piece in [&mut sa.pieces[i].cuts, &mut sb.pieces[j].cuts] {
            self.cuts.push((ids[0], ids[1], *piece));
            *piece = self.cuts.len() as u32 - 1;
        }
    }

    /// The outline of a piece with every point found on its edges.
    fn outline(&self, ring: &[u32], out: &mut Vec<u32>, tmp: &mut Vec<(f64, u32)>) -> bool {
        out.clear();
        let mut changed = false;
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[if i + 1 == ring.len() { 0 } else { i + 1 }]);
            out.push(a);
            let mut k = self.first_on(a, b);
            if k == NONE {
                continue;
            }
            changed = true;
            tmp.clear();
            let (pa, dir) = (self.p[a as usize], self.p[b as usize] - self.p[a as usize]);
            while k != NONE {
                let (v, next) = self.edge_pts[k as usize];
                tmp.push(((self.p[v as usize] - pa).dot(dir), v));
                k = next;
            }
            sort_by(tmp, |x, y| x.0 < y.0);
            out.extend(tmp.iter().map(|x| x.1));
        }
        changed
    }
}

#[derive(Default)]
struct Regions {
    list: Vec<Region>,
    loops: Vec<(u32, u32)>,
    pool: Vec<u32>,
}

impl Regions {
    fn add(&mut self, ring: &[u32], piece: u32, whole: bool) {
        self.list.push(Region { first: self.loops.len() as u32, count: 1, piece, whole });
        self.push_loop(ring);
    }
    fn push_loop(&mut self, ring: &[u32]) {
        self.loops.push((self.pool.len() as u32, ring.len() as u32));
        self.pool.extend_from_slice(ring);
    }
    #[inline(always)]
    fn ring(&self, l: u32) -> &[u32] {
        let (a, n) = self.loops[l as usize];
        &self.pool[a as usize..(a + n) as usize]
    }
}

/// Scratch space for splitting one piece.
#[derive(Default)]
struct Split {
    segs: Vec<(u32, u32)>,
    ids: Vec<u32>,
    xy: Vec<(f64, f64)>,
    half: Vec<(u32, u32)>, // from, to (local)
    start: Vec<u32>,
    next: Vec<u32>,
    seen: Vec<bool>,
}

fn half_angle(d: (f64, f64)) -> f64 {
    // Monotonic stand-in for atan2 in [0, 4).
    let s = d.0.abs() + d.1.abs();
    if s == 0.0 {
        return 0.0;
    }
    let r = d.0 / s;
    if d.1 >= 0.0 { 1.0 - r } else { 3.0 + r }
}

/// Divide a piece along its cuts into regions.
fn split_piece(w: &mut Work, piece: &Piece, index: u32, outline: &[u32], sp: &mut Split, out: &mut Regions) -> Result<()> {
    let f = flat(piece.n);
    sp.segs.clear();
    let mut k = piece.cuts;
    while k != NONE {
        let (a, b, next) = w.cuts[k as usize];
        sp.segs.push((a.min(b), a.max(b)));
        k = next;
    }
    sp.segs.sort_unstable();
    sp.segs.dedup();
    // Points that may sit in the middle of a cut.
    sp.ids.clear();
    let mut k = piece.pts;
    while k != NONE {
        sp.ids.push(w.pts[k as usize].0);
        k = w.pts[k as usize].1;
    }
    let mut k = piece.lines;
    while k != NONE {
        let (a, b, next) = w.lines[k as usize];
        w.each_on_edge(a, b, |v| sp.ids.push(v));
        k = next;
    }
    for &(a, b) in &sp.segs {
        sp.ids.extend([a, b]);
        w.each_on_edge(a, b, |v| sp.ids.push(v));
    }
    sp.ids.extend_from_slice(outline);
    sp.ids.sort_unstable();
    sp.ids.dedup();
    {
        let mut order: Vec<(f64, u32)> = sp.ids.iter().map(|&v| (f(w.p[v as usize]).0, v)).collect();
        order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let tol = w.weld.tol;
        let mut i = 0;
        let mut on: Vec<(f64, u32)> = Vec::new();
        let n = sp.segs.len();
        while i < n {
            let (a, b) = sp.segs[i];
            let (pa, pb) = (w.p[a as usize], w.p[b as usize]);
            let (xa, xb) = (f(pa).0, f(pb).0);
            let from = order.partition_point(|x| x.0 < xa.min(xb) - tol);
            let dir = pb - pa;
            let len2 = dir.len_sq();
            on.clear();
            for &(x, v) in &order[from..] {
                if x > xa.max(xb) + tol {
                    break;
                }
                if v == a || v == b {
                    continue;
                }
                let r = w.p[v as usize] - pa;
                let t = r.dot(dir) / len2;
                if t > 0.0 && t < 1.0 && (r - dir * t).len_sq() <= tol * tol {
                    on.push((t, v));
                }
            }
            if !on.is_empty() {
                sort_by(&mut on, |a, b| a.0 < b.0);
                let mut prev = a;
                for &(_, v) in &on {
                    // The face on the other side of this cut needs it as well.
                    w.split_edge((a, b), v);
                    sp.segs.push((prev.min(v), prev.max(v)));
                    prev = v;
                }
                sp.segs[i] = (prev.min(b), prev.max(b));
            }
            i += 1;
        }
    }
    sp.segs.sort_unstable();
    sp.segs.dedup();
    for &(a, b) in &sp.segs {
        *w.seam.slot(ekey(a, b)) = 1;
        w.mark(a, SEAM);
        w.mark(b, SEAM);
    }
    // Cuts along the outline divide nothing.
    let mut rim: Vec<(u32, u32)> = (0..outline.len())
        .map(|i| (outline[i], outline[(i + 1) % outline.len()]))
        .map(|(a, b)| (a.min(b), a.max(b)))
        .collect();
    rim.sort_unstable();
    sp.segs.retain(|s| rim.binary_search(s).is_err());
    let local = |ids: &[u32], v: u32| ids.binary_search(&v).unwrap() as u32;
    // Loose ends enclose nothing.
    let mut degree = vec![0u32; sp.ids.len()];
    for &(a, b) in &sp.segs {
        degree[local(&sp.ids, a) as usize] += 1;
        degree[local(&sp.ids, b) as usize] += 1;
    }
    for &v in outline {
        degree[local(&sp.ids, v) as usize] += 2;
    }
    loop {
        let before = sp.segs.len();
        let ids = &sp.ids;
        sp.segs.retain(|&(a, b)| {
            let (a, b) = (local(ids, a) as usize, local(ids, b) as usize);
            let keep = degree[a] > 1 && degree[b] > 1;
            if !keep {
                degree[a] -= 1;
                degree[b] -= 1;
            }
            keep
        });
        if sp.segs.len() == before {
            break;
        }
    }
    if sp.segs.is_empty() {
        out.add(outline, index, false);
        return Ok(());
    }
    let m = sp.ids.len();
    let o = f(w.p[outline[0] as usize]);
    sp.xy.clear();
    sp.xy.extend(sp.ids.iter().map(|&v| {
        let q = f(w.p[v as usize]);
        (q.0 - o.0, q.1 - o.1)
    }));
    // Half edges, grouped by origin and sorted by angle.
    sp.half.clear();
    for i in 0..outline.len() {
        let (a, b) = (local(&sp.ids, outline[i]), local(&sp.ids, outline[(i + 1) % outline.len()]));
        sp.half.extend([(a, b), (b, a)]);
    }
    let rim_half = sp.half.len();
    for &(a, b) in &sp.segs {
        let (a, b) = (local(&sp.ids, a), local(&sp.ids, b));
        sp.half.extend([(a, b), (b, a)]);
    }
    let h = sp.half.len();
    sp.start.clear();
    sp.start.resize(m + 1, 0);
    for e in &sp.half {
        sp.start[e.0 as usize + 1] += 1;
    }
    for i in 0..m {
        sp.start[i + 1] += sp.start[i];
    }
    let mut fill = sp.start.clone();
    let mut fan = vec![0u32; h];
    for (i, e) in sp.half.iter().enumerate() {
        fan[fill[e.0 as usize] as usize] = i as u32;
        fill[e.0 as usize] += 1;
    }
    let (half, xy) = (&sp.half, &sp.xy);
    let angle = |i: u32| {
        let (a, b) = (xy[half[i as usize].0 as usize], xy[half[i as usize].1 as usize]);
        half_angle((b.0 - a.0, b.1 - a.1))
    };
    sp.next.clear();
    sp.next.resize(h, NONE);
    for v in 0..m {
        let s = &mut fan[sp.start[v] as usize..sp.start[v + 1] as usize];
        if s.len() > 2 {
            sort_by(s, |&a, &b| angle(a) < angle(b));
        }
        // Arriving along the twin of s[i], leave by the edge clockwise of it.
        for i in 0..s.len() {
            let before = s[if i == 0 { s.len() - 1 } else { i - 1 }];
            sp.next[(s[i] ^ 1) as usize] = before;
        }
    }
    sp.seen.clear();
    sp.seen.resize(h, false);
    let mut holes: Vec<(Vec<u32>, f64)> = Vec::new();
    let mut outers: Vec<(u32, f64)> = Vec::new();
    let mut walk: Vec<u32> = Vec::new();
    for s in 0..h {
        if sp.seen[s] {
            continue;
        }
        walk.clear();
        let mut e = s;
        let mut outside = false;
        let mut area = 0.0;
        while !sp.seen[e] {
            sp.seen[e] = true;
            outside |= e < rim_half && e & 1 == 1;
            let (a, b) = sp.half[e];
            walk.push(a);
            let (pa, pb) = (sp.xy[a as usize], sp.xy[b as usize]);
            area += pa.0 * pb.1 - pa.1 * pb.0;
            e = sp.next[e] as usize;
        }
        if outside {
            continue;
        }
        if area > 0.0 {
            outers.push((out.list.len() as u32, area));
            out.list.push(Region { first: out.loops.len() as u32, count: 1, piece: index, whole: false });
            out.loops.push((out.pool.len() as u32, walk.len() as u32));
            out.pool.extend(walk.iter().map(|&v| sp.ids[v as usize]));
        } else {
            holes.push((walk.clone(), -area));
        }
    }
    if holes.is_empty() {
        return Ok(());
    }
    // Give each island to the smallest region around it.
    let mut owner: Vec<(u32, usize)> = Vec::with_capacity(holes.len());
    let bounds: Vec<[f64; 4]> = outers.iter().map(|&(r, _)| {
        let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for &v in out.ring(out.list[r as usize].first) {
            let q = f(w.p[v as usize]);
            b = [b[0].min(q.0), b[1].min(q.1), b[2].max(q.0), b[3].max(q.1)];
        }
        b
    }).collect();
    for (hi, (ring, area)) in holes.iter().enumerate() {
        let q = f(w.p[sp.ids[ring[0] as usize] as usize]);
        let mut best = (f64::INFINITY, NONE);
        for (k, &(r, a)) in outers.iter().enumerate() {
            let b = &bounds[k];
            if a < best.0 && a > *area * (1.0 + 1e-9) && q.0 >= b[0] && q.0 <= b[2] && q.1 >= b[1] && q.1 <= b[3]
                && in_ring(out.ring(out.list[r as usize].first), |v| f(w.p[v as usize]), q)
            {
                best = (a, r);
            }
        }
        if best.1 == NONE {
            return Err("cut line leaves its face");
        }
        owner.push((best.1, hi));
    }
    sort_by(&mut owner, |a, b| a < b);
    // Regions with islands get their loops stored next to each other.
    let mut i = 0;
    while i < owner.len() {
        let r = owner[i].0 as usize;
        let l = out.loops[out.list[r].first as usize];
        out.list[r].first = out.loops.len() as u32;
        out.loops.push(l);
        while i < owner.len() && owner[i].0 as usize == r {
            out.loops.push((out.pool.len() as u32, holes[owner[i].1].0.len() as u32));
            out.pool.extend(holes[owner[i].1].0.iter().map(|&v| sp.ids[v as usize]));
            out.list[r].count += 1;
            i += 1;
        }
    }
    Ok(())
}

fn in_ring(ring: &[u32], at: impl Fn(u32) -> (f64, f64), q: (f64, f64)) -> bool {
    let mut inside = false;
    for i in 0..ring.len() {
        let (mut a, mut b) = (ring[i], ring[if i + 1 == ring.len() { 0 } else { i + 1 }]);
        if a > b {
            core::mem::swap(&mut a, &mut b);
        }
        let (a, b) = (at(a), at(b));
        if (a.1 > q.1) != (b.1 > q.1) && q.0 < a.0 + (b.0 - a.0) * ((q.1 - a.1) / (b.1 - a.1)) {
            inside = !inside;
        }
    }
    inside
}

/// Whether `q`, which is not on the surface, lies inside mesh `m`.
fn inside_mesh(p: &[V3], idx: &[u32], off: &[u32], boxes: &[[f32; 6]], tree: Option<&Tree>, q: V3, first_axis: usize) -> bool {
    let qf = [q.x, q.y, q.z];
    for k in 0..3 {
        let axis = (first_axis + k) % 3;
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let (qu, qv, qa) = (qf[u] as f32, qf[v] as f32, qf[axis] as f32);
        let mut inside = false;
        let mut sure = true;
        let mut hit = |i: usize| {
            let ring = &idx[off[i] as usize..off[i + 1] as usize];
            let o = p[ring[0] as usize];
            // Bent faces are tested as the triangles that make them up.
            let fan = ring.len() == 4;
            for t in 0..if fan { 2 } else { 1 } {
                let part = [ring[0], ring[(t + 1).min(ring.len() - 1)], ring[(t + 2).min(ring.len() - 1)]];
                let part: &[u32] = if fan { &part } else { ring };
                if !in_ring(part, |c| (p[c as usize].get(u), p[c as usize].get(v)), (qf[u], qf[v])) {
                    continue;
                }
                let n = newell(p, part);
                let na = n.get(axis);
                if na.abs() < 1e-9 * n.len() {
                    sure = false;
                    continue;
                }
                let depth = o.get(axis) - ((qf[u] - o.get(u)) * n.get(u) + (qf[v] - o.get(v)) * n.get(v)) / na;
                if depth > qf[axis] {
                    inside = !inside;
                }
            }
        };
        match tree {
            Some(t) => {
                let mut ray = [0.0f32; 6];
                (ray[u], ray[u + 3], ray[v], ray[v + 3]) = (qu, qu, qv, qv);
                (ray[axis], ray[axis + 3]) = (qa, f32::INFINITY);
                t.query(boxes, &ray, |i| hit(i as usize));
            }
            None => for (i, b) in boxes.iter().enumerate() {
                if (b[u] <= qu) & (b[u + 3] >= qu) & (b[v] <= qv) & (b[v + 3] >= qv) & (b[axis + 3] >= qa) {
                    hit(i);
                }
            }
        }
        if sure {
            return inside;
        }
    }
    // Every axis grazed a face: add up solid angles instead.
    let mut sum = 0.0;
    for i in 0..boxes.len() {
        let ring = &idx[off[i] as usize..off[i + 1] as usize];
        for t in 1..ring.len() - 1 {
            let [a, b, c] = [ring[0], ring[t], ring[t + 1]].map(|c| (p[c as usize] - q).normalize());
            sum += crate::math::fatan2(a.dot(b.cross(c)), 1.0 + a.dot(b) + b.dot(c) + c.dot(a));
        }
    }
    sum.abs() > crate::math::PI
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    Out,
    In,
    Same,
    Opposite,
}

/// The faces of a solid and their boxes, kept to undo a failed step.
type Faces = (Vec<u32>, Vec<u32>, Vec<[f32; 6]>);

/// A solid being edited by a run of booleans.
pub struct Solid {
    pub mesh: Mesh,
    boxes: Vec<[f32; 6]>,
    /// The last cut did not reach the body.
    pub missed: bool,
}

fn face_boxes(m: &Mesh) -> Vec<[f32; 6]> {
    (0..m.face_count()).map(|i| face_box(&m.p, m.face(i))).collect()
}
fn face_box(p: &[V3], ring: &[u32]) -> [f32; 6] {
    let mut bb = Aabb::EMPTY;
    for &v in ring {
        bb.include(p[v as usize]);
    }
    box32(&bb, 0.0)
}
fn union_box(b: &[[f32; 6]]) -> [f32; 6] {
    join(b.iter())
}
#[inline(always)]
fn join<'a>(b: impl Iterator<Item = &'a [f32; 6]>) -> [f32; 6] {
    let mut o = [f32::INFINITY, f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for x in b {
        for k in 0..3 {
            o[k] = if x[k] < o[k] { x[k] } else { o[k] };
            o[k + 3] = if x[k + 3] > o[k + 3] { x[k + 3] } else { o[k + 3] };
        }
    }
    o
}

impl Solid {
    pub fn new(mesh: Mesh) -> Self {
        let boxes = face_boxes(&mesh);
        Self { mesh, boxes, missed: false }
    }

    /// Apply one boolean in place. On error the solid is unchanged.
    pub fn apply(&mut self, tool: &Mesh, mode: BoolMode) -> Result<()> {
        self.apply_parts(tool, &[], mode)
    }

    /// The same for a tool made of separate bodies whose boxes are known.
    pub fn apply_parts(&mut self, tool: &Mesh, parts: &[Aabb], mode: BoolMode) -> Result<()> {
        // Most inputs pass with the first tolerance. Near misses at that scale
        // are settled by a slightly wider or tighter one.
        let mut first = None;
        for scale in [1.0, 40.0, 0.04, 400.0] {
            match self.attempt(tool, parts, mode, scale) {
                Ok(()) => return Ok(()),
                Err(e) if e == EMPTY => return Err(e),
                Err(e) => first = first.or(Some(e)),
            }
        }
        let mut m = crate::boolean::combine_bsp(&self.mesh, tool, mode).map_err(|_| first.unwrap())?;
        m.analytic_clean = false;
        *self = Self::new(m);
        Ok(())
    }

    /// Cut with many tools, together where they keep clear of each other.
    pub fn cut_all(&mut self, tools: Vec<Mesh>) -> Result<()> {
        let mut batches: Vec<(Mesh, Vec<Aabb>)> = Vec::new();
        for c in tools {
            let b = c.bounds();
            let gap = 1e-6 * b.extent().max_elem();
            match batches.iter_mut().find(|(_, boxes)| boxes.len() < 512 && !boxes.iter().any(|o| o.overlaps(b, gap))) {
                Some((all, boxes)) => {
                    all.append(&c);
                    boxes.push(b);
                }
                None => batches.push((c, vec![b])),
            }
        }
        batches.iter().try_for_each(|(all, boxes)| self.apply_parts(all, boxes, BoolMode::Cut))
    }

    fn attempt(&mut self, tool: &Mesh, parts: &[Aabb], mode: BoolMode, scale: f64) -> Result<()> {
        let a = &self.mesh;
        let tool_boxes = face_boxes(tool);
        let (bba, bbb) = (union_box(&self.boxes), union_box(&tool_boxes));
        let size = bba.iter().chain(&bbb).fold(0.0f32, |m, v| m.max(v.abs())) as f64;
        let tol = size * 1e-9 * scale;
        let grow = |b: [f32; 6]| {
            let t = (tol * 8.0) as f32;
            [b[0] - t, b[1] - t, b[2] - t, b[3] + t, b[4] + t, b[5] + t]
        };
        let (bba, bbb) = (grow(bba), grow(bbb));
        let mut near_a: Vec<u32> = (0..self.boxes.len() as u32).filter(|&i| meet(&self.boxes[i as usize], &bbb)).collect();
        if parts.len() > 1 && mode != BoolMode::Intersect {
            // Leave out what lies between the bodies of the tool.
            let boxes: Vec<_> = parts.iter().map(|b| box32(b, tol * 8.0)).collect();
            let tree = Tree::new(&boxes);
            near_a.retain(|&i| {
                let mut any = false;
                tree.query(&boxes, &self.boxes[i as usize], |_| any = true);
                any
            });
        }
        let near_b: Vec<u32> = (0..tool_boxes.len() as u32).filter(|&i| meet(&tool_boxes[i as usize], &bba)).collect();
        let base = a.p.len() as u32;
        let mut w = Work {
            tol,
            p: Vec::new(),
            marks: Vec::new(),
            weld: Weld::new(near_a.len() * 2 + near_b.len() * 2, tol * 4.0),
            on_edge: Map::new(64),
            edge_pts: Vec::new(),
            cuts: Vec::new(),
            pts: Vec::new(),
            lines: Vec::new(),
            flush: Vec::new(),
            seam: Map::new(64),
            tris: Vec::new(),
        };
        // Borrow the big vertex list instead of copying it.
        w.p = core::mem::take(&mut self.mesh.p);
        w.marks = vec![0; w.p.len() + tool.p.len()];
        let faces = self.mesh.face_count();
        let out = self.run(tool, &tool_boxes, mode, &near_a, &near_b, &mut w);
        self.mesh.p = w.p;
        self.missed = matches!(out, Ok(None)) && mode == BoolMode::Cut && faces == self.mesh.face_count();
        let failed = match out {
            Ok(None) => return Ok(()),
            // Bodies may touch along an edge, but not share a whole face.
            Ok(Some((idx, off, boxes))) => match self.mesh.touching_edges() {
                Ok(_) => return Ok(()),
                Err(e) => {
                    self.mesh.face_idx = idx;
                    self.mesh.face_off = off;
                    self.boxes = boxes;
                    e
                }
            },
            Err(e) => e,
        };
        self.mesh.p.truncate(base as usize);
        Err(failed)
    }

    fn run(&mut self, tool: &Mesh, tool_boxes: &[[f32; 6]], mode: BoolMode, near_a: &[u32], near_b: &[u32], w: &mut Work) -> Result<Option<Faces>> {
        let base = w.p.len();
        // Corners near the cut can merge with each other's.
        let mut copies: Vec<(u32, u32)> = Vec::new();
        for &i in near_a {
            for &v in self.mesh.face(i as usize) {
                if w.marks[v as usize] & SEEN == 0 {
                    w.marks[v as usize] |= SEEN;
                    let q = w.p[v as usize];
                    match w.weld.find(&w.p, q) {
                        Some(k) if w.p[k as usize] == q => {
                            w.marks[k as usize] |= SEAM;
                            copies.push((v, k));
                        }
                        _ => w.weld.insert(q, v),
                    }
                }
            }
        }
        if !copies.is_empty() {
            // Bodies that touch came with their own copies of the shared
            // corners. Here a place must have one name; `finish` parts them.
            sort_by(&mut copies, |a, b| a < b);
            for v in &mut self.mesh.face_idx {
                if let Ok(k) = copies.binary_search_by_key(v, |c| c.0) {
                    *v = copies[k].1;
                }
            }
        }
        let a = &self.mesh;
        let mut map = vec![NONE; tool.p.len()];
        let add = |w: &mut Work, map: &mut Vec<u32>, v: u32| {
            if map[v as usize] == NONE {
                let q = tool.p[v as usize];
                map[v as usize] = match w.weld.find(&w.p, q) {
                    Some(k) => {
                        w.mark(k, SEAM);
                        k
                    }
                    None => {
                        let k = w.p.len() as u32;
                        w.p.push(q);
                        w.weld.insert(q, k);
                        k
                    }
                };
            }
            map[v as usize]
        };
        // Every pair of faces whose boxes meet. Faces that meet none stay whole.
        let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(near_a.len() + near_b.len());
        if !near_a.is_empty() && !near_b.is_empty() {
            let pad = (w.tol * 4.0) as f32;
            let wide = |b: &[f32; 6]| [b[0] - pad, b[1] - pad, b[2] - pad, b[3] + pad, b[4] + pad, b[5] + pad];
            let ba: Vec<_> = near_a.iter().map(|&i| wide(&self.boxes[i as usize])).collect();
            let bb: Vec<_> = near_b.iter().map(|&i| wide(&tool_boxes[i as usize])).collect();
            if ba.len() >= bb.len() {
                let t = Tree::new(&ba);
                for (j, q) in bb.iter().enumerate() {
                    t.query(&ba, q, |i| pairs.push((i, j as u32)));
                }
            } else {
                let t = Tree::new(&bb);
                for (i, q) in ba.iter().enumerate() {
                    t.query(&bb, q, |j| pairs.push((i as u32, j)));
                }
            }
        }
        let (mut hit_a, mut hit_b) = (vec![false; near_a.len()], vec![false; near_b.len()]);
        for &(i, j) in &pairs {
            hit_a[i as usize] = true;
            hit_b[j as usize] = true;
        }
        let (mut sa, mut sb) = (Side::default(), Side::default());
        // Where the pieces of each face begin.
        let (mut at_a, mut at_b) = (Vec::with_capacity(near_a.len() + 1), Vec::with_capacity(near_b.len() + 1));
        let mut tris = core::mem::take(&mut w.tris);
        for (&i, &hit) in near_a.iter().zip(&hit_a) {
            at_a.push(sa.pieces.len());
            if hit {
                add_face(&mut sa, &w.p, a.face(i as usize), i, w.tol, &mut tris)?;
            } else {
                sa.idle(a.face(i as usize), i);
            }
        }
        at_a.push(sa.pieces.len());
        let mut ring = Vec::new();
        for (&i, &hit) in near_b.iter().zip(&hit_b) {
            ring.clear();
            for &v in tool.face(i as usize) {
                let k = add(w, &mut map, v);
                if ring.last() != Some(&k) {
                    ring.push(k);
                }
            }
            while ring.len() > 1 && ring.first() == ring.last() {
                ring.pop();
            }
            if ring.len() < 3 {
                return Err("a tool detail is too small for this model");
            }
            at_b.push(sb.pieces.len());
            if hit {
                add_face(&mut sb, &w.p, &ring, i, w.tol, &mut tris)?;
            } else {
                sb.idle(&ring, i);
            }
        }
        at_b.push(sb.pieces.len());
        w.tris = tris;
        let (mut da, mut db) = (Vec::new(), Vec::new());
        for (i, j) in pairs {
            for i in at_a[i as usize]..at_a[i as usize + 1] {
                for j in at_b[j as usize]..at_b[j as usize + 1] {
                    if sa.pieces[i].bb.overlaps(sb.pieces[j].bb, w.tol * 4.0) {
                        w.intersect(&mut sa, i, &mut sb, j, &mut da, &mut db);
                    }
                }
            }
        }

        // Cut the faces up and sort the parts.
        let mut keep_a = Regions::default();
        let mut keep_b = Regions::default();
        let mut split = Split::default();
        loop {
            let known = w.edge_pts.len();
            self.regions(w, &sa, None, &mut split, &mut keep_a)?;
            self.regions(w, &sb, Some((tool, &map)), &mut split, &mut keep_b)?;
            if w.edge_pts.len() == known {
                break;
            }
            // Splitting one face showed a point its neighbours had missed.
            keep_a = Regions::default();
            keep_b = Regions::default();
        }
        let place_a = self.sort(w, &sa, &keep_a, &sb, (&tool.p, &tool.face_idx, &tool.face_off, tool_boxes))?;
        let place_b = {
            let a = &self.mesh;
            self.sort(w, &sb, &keep_b, &sa, (&w.p, &a.face_idx, &a.face_off, &self.boxes))?
        };

        let (cut, both) = (mode == BoolMode::Cut, mode == BoolMode::Intersect);
        let want_a = |p: Place| match p {
            Place::Out => !both,
            Place::In => both,
            Place::Same => !cut,
            Place::Opposite => cut,
        };
        let want_b = |p: Place| match p {
            Place::Out => mode == BoolMode::Union,
            Place::In => mode != BoolMode::Union,
            _ => false,
        };

        // New faces, all in terms of w.p.
        let mut idx: Vec<u32> = Vec::new();
        let mut off: Vec<u32> = vec![0];
        let mut gone = vec![false; if keep_a.list.iter().zip(&place_a).all(|(r, &p)| r.whole && want_a(p)) { 0 } else { self.boxes.len() }];
        let mut fresh = |w: &mut Work, r: &Region, all: &Regions, n: V3, flip: bool| -> Result<()> {
            let ring = all.ring(r.first);
            let n = if n == V3::ZERO { newell(&w.p, ring).normalize_or_zero() } else { n };
            let f = flat(n);
            let simple = r.count == 1 && (ring.len() < 5 || {
                // Straight corners and dents are fine, a corner used twice is not.
                let mut s = ring.to_vec();
                s.sort_unstable();
                s.windows(2).all(|x| x[0] != x[1])
            });
            let mut put = |ring: &[u32]| {
                if flip { idx.extend(ring.iter().rev()) } else { idx.extend_from_slice(ring) }
                off.push(idx.len() as u32);
            };
            if simple && (ring.len() == 3 || r.whole && ring.len() == 4 || is_convex(&w.p, ring, n)) {
                put(ring);
                return Ok(());
            }
            w.tris.clear();
            let mut tris = core::mem::take(&mut w.tris);
            if r.count == 1 {
                tri2d::triangulate(ring, &[ring.len() as u32], |v| f(w.p[v as usize]), &mut tris)?;
            } else {
                let (mut ids, mut lens) = (Vec::new(), Vec::new());
                for l in r.first..r.first + r.count {
                    ids.extend_from_slice(all.ring(l));
                    lens.push(all.ring(l).len() as u32);
                }
                tri2d::triangulate(&ids, &lens, |v| f(w.p[v as usize]), &mut tris)?;
            }
            for t in &tris {
                put(t);
            }
            w.tris = tris;
            Ok(())
        };
        for (r, &p) in keep_a.list.iter().zip(&place_a) {
            if r.whole && want_a(p) {
                continue;
            }
            let piece = &sa.pieces[r.piece as usize];
            gone[piece.src as usize] = true;
            if want_a(p) {
                fresh(w, r, &keep_a, piece.n, false)?;
            }
        }
        for (r, &p) in keep_b.list.iter().zip(&place_b) {
            if want_b(p) {
                let n = sb.pieces[r.piece as usize].n;
                fresh(w, r, &keep_b, n, cut)?;
            }
        }
        if mode == BoolMode::Union {
            // The parts of the tool that are nowhere near.
            let mut far = near_b.iter().copied().peekable();
            for i in 0..tool.face_count() {
                if far.peek() == Some(&(i as u32)) {
                    far.next();
                    continue;
                }
                for &v in tool.face(i) {
                    let v = v as usize;
                    if map[v] == NONE {
                        map[v] = w.p.len() as u32;
                        w.p.push(tool.p[v]);
                    }
                    idx.push(map[v]);
                }
                off.push(idx.len() as u32);
            }
        }
        // Keep only the new corners in use.
        let mut slot = vec![NONE; w.p.len() - base];
        w.marks.resize(w.p.len(), 0);
        let mut n = base;
        for v in &mut idx {
            if *v as usize >= base {
                let s = &mut slot[*v as usize - base];
                if *s == NONE {
                    *s = 0;
                }
            }
        }
        for (i, s) in slot.iter_mut().enumerate() {
            if *s != NONE {
                *s = n as u32;
                w.p[n] = w.p[base + i];
                w.marks[n] = w.marks[base + i];
                n += 1;
            }
        }
        for v in &mut idx {
            if *v as usize >= base {
                *v = slot[*v as usize - base];
            }
        }
        let touching = self.seal(w, &gone, both, near_a, &idx, &off)?;
        w.p.truncate(n);
        let undo = touching.then(|| (self.mesh.face_idx.clone(), self.mesh.face_off.clone(), self.boxes.clone()));

        // Replace the old faces by the new ones.
        let m = &mut self.mesh;
        if both {
            // Only faces near the tool can remain.
            let mut near = near_a.iter().copied().peekable();
            gone.resize(self.boxes.len(), false);
            for (i, g) in gone.iter_mut().enumerate() {
                if near.peek() == Some(&(i as u32)) {
                    near.next();
                } else {
                    *g = true;
                }
            }
        }
        if gone.iter().any(|&g| g) {
            let mut face = 0usize;
            let mut end = 0usize;
            let mut i = 0usize;
            let count = self.boxes.len();
            while i < count {
                if gone[i] {
                    i += 1;
                    continue;
                }
                let from = i;
                while i < count && !gone[i] {
                    i += 1;
                }
                let (s, e) = (m.face_off[from] as usize, m.face_off[i] as usize);
                m.face_idx.copy_within(s..e, end);
                let shift = (s - end) as u32;
                for k in from..i {
                    m.face_off[face + k - from] = m.face_off[k] - shift;
                }
                self.boxes.copy_within(from..i, face);
                face += i - from;
                end += e - s;
            }
            m.face_idx.truncate(end);
            m.face_off.truncate(face);
            m.face_off.push(end as u32);
            self.boxes.truncate(face);
        }
        let shift = m.face_idx.len() as u32;
        for k in 0..off.len() - 1 {
            let ring = &idx[off[k] as usize..off[k + 1] as usize];
            self.boxes.push(face_box(&w.p, ring));
            m.face_off.push(shift + off[k + 1]);
        }
        m.face_idx.extend_from_slice(&idx);
        if m.face_count() == 0 {
            return Err(EMPTY);
        }
        m.analytic_clean &= tool.analytic_clean;
        m.known_genus = Mesh::GENUS_UNKNOWN;
        Ok(undo)
    }

    fn regions(&self, w: &mut Work, side: &Side, tool: Option<(&Mesh, &[u32])>, sp: &mut Split, out: &mut Regions) -> Result<()> {
        let mut line = Vec::new();
        let mut tmp = Vec::new();
        let mut ring = Vec::new();
        let count = side.pieces.len();
        let mut i = 0;
        while i < count {
            // Pieces of one original face stand together.
            let src = side.pieces[i].src;
            let mut end = i + 1;
            while end < count && side.pieces[end].src == src {
                end += 1;
            }
            let single = end == i + 1;
            let quiet = (i..end).all(|k| {
                let f = &side.pieces[k];
                f.cuts == NONE && (single || f.flush == NONE) && {
                    let r = side.ring(k);
                    (0..r.len()).all(|q| w.first_on(r[q], r[if q + 1 == r.len() { 0 } else { q + 1 }]) == NONE)
                }
            });
            if quiet {
                match tool {
                    None => out.add(self.mesh.face(src as usize), i as u32, true),
                    Some((m, map)) if end > i + 1 => {
                        ring.clear();
                        ring.extend(m.face(src as usize).iter().map(|&v| map[v as usize]));
                        ring.dedup();
                        out.add(&ring, i as u32, true);
                    }
                    Some(_) => out.add(side.ring(i), i as u32, true),
                }
            } else {
                for k in i..end {
                    w.outline(side.ring(k), &mut line, &mut tmp);
                    let piece = &side.pieces[k];
                    if piece.cuts == NONE {
                        out.add(&line, k as u32, false);
                    } else {
                        split_piece(w, piece, k as u32, &line, sp, out)?;
                    }
                }
            }
            i = end;
        }
        Ok(())
    }

    /// Place every region relative to the other solid.
    fn sort(&self, w: &Work, side: &Side, regs: &Regions, other: &Side, (p, idx, off, boxes): (&[V3], &[u32], &[u32], &[[f32; 6]])) -> Result<Vec<Place>> {
        let n = regs.list.len();
        let mut parent: Vec<u32> = (0..n as u32).collect();
        fn root(p: &mut [u32], mut x: u32) -> u32 {
            while p[x as usize] != x {
                p[x as usize] = p[p[x as usize] as usize];
                x = p[x as usize];
            }
            x
        }
        // A corner off the seam has all its faces on the same side. Between two
        // corners on the seam an edge off it says the same. Both faces at an edge
        // add up to nothing, so a patch with something left goes on to a face
        // far away, which is outside.
        let mut open = vec![0u64; n];
        let mut home = vec![NONE; w.p.len()];
        let mut seen = Map::new(64);
        let mut joins: Vec<(u32, u32)> = Vec::new();
        for (i, r) in regs.list.iter().enumerate() {
            for l in r.first..r.first + r.count {
                let ring = regs.ring(l);
                for q in 0..ring.len() {
                    let (a, b) = (ring[q], ring[if q + 1 == ring.len() { 0 } else { q + 1 }]);
                    let both = w.marked(a, b, SEAM);
                    if both && w.seam.get(ekey(a, b)).is_some() {
                        continue;
                    }
                    let h = crate::math::scramble(ekey(a, b));
                    open[i] = if a < b { open[i].wrapping_add(h) } else { open[i].wrapping_sub(h) };
                    if both {
                        let s = seen.slot(ekey(a, b));
                        if *s == NONE {
                            *s = i as u32;
                        } else if (*s as usize) < n {
                            joins.push((*s, i as u32));
                            *s = (n + joins.len() - 1) as u32;
                        } else {
                            // Bodies touch here, so the edge joins nothing.
                            joins[*s as usize - n].0 = NONE;
                        }
                    } else if !w.marked(a, a, SEAM) {
                        let s = &mut home[a as usize];
                        if *s == NONE {
                            *s = i as u32;
                        } else if *s != i as u32 {
                            joins.push((*s, i as u32));
                        }
                    }
                }
            }
        }
        for &(x, y) in joins.iter().filter(|j| j.0 != NONE) {
            let (x, y) = (root(&mut parent, x), root(&mut parent, y));
            parent[x.max(y) as usize] = x.min(y);
        }
        for i in 0..n {
            let g = root(&mut parent, i as u32) as usize;
            if g != i {
                open[g] = open[g].wrapping_add(open[i]);
            }
        }
        // One sample per connected patch, from its largest simple region.
        let mut pick: Vec<(f64, u32)> = vec![(-1.0, NONE); n];
        for (i, r) in regs.list.iter().enumerate() {
            let g = root(&mut parent, i as u32) as usize;
            if open[g] != 0 {
                continue;
            }
            let ring = regs.ring(r.first);
            let normal = newell(&w.p, ring);
            let mut area = normal.len();
            if area > pick[g].0 {
                if r.count > 1 || !(ring.len() == 3 || is_convex(&w.p, ring, normal * (1.0 / area))) {
                    area *= 1e-6;
                }
                if area > pick[g].0 {
                    pick[g] = (area, i as u32);
                }
            }
        }
        // A box tree pays off once there are many patches to place.
        let many = pick.iter().filter(|p| p.1 != NONE).count() > 24;
        let tree = many.then(|| Tree::new(boxes));
        let mut place = vec![Place::Out; n];
        for g in 0..n {
            let (_, i) = pick[g];
            if i == NONE {
                continue;
            }
            let r = &regs.list[i as usize];
            let piece = &side.pieces[r.piece as usize];
            let n = if piece.n == V3::ZERO { newell(&w.p, regs.ring(r.first)).normalize() } else { piece.n };
            let q = sample(w, regs, r, n)?;
            let mut found = None;
            let mut k = piece.flush;
            while k != NONE {
                let (j, same, next) = w.flush[k as usize];
                let f = flat(other.pieces[j as usize].n);
                let c = f(q);
                let ring = other.ring(j as usize);
                let slack = w.tol;
                if (0..ring.len()).all(|e| {
                    let (a, b) = (f(w.p[ring[e] as usize]), f(w.p[ring[if e + 1 == ring.len() { 0 } else { e + 1 }] as usize]));
                    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                    dx * (c.1 - a.1) - dy * (c.0 - a.0) >= -slack * (dx.abs() + dy.abs())
                }) {
                    found = Some(if same { Place::Same } else { Place::Opposite });
                    break;
                }
                k = next;
            }
            place[g] = match found {
                Some(p) => p,
                None if inside_mesh(p, idx, off, boxes, tree.as_ref(), q, n.abs().max_axis()) => Place::In,
                None => Place::Out,
            };
        }
        for i in 0..n {
            let g = root(&mut parent, i as u32) as usize;
            place[i] = place[g];
        }
        Ok(place)
    }

    /// Check that the new faces close the hole left by the removed ones: over
    /// every edge, the new faces must run exactly as the removed ones did.
    /// Returns whether bodies now touch along an edge.
    fn seal(&self, w: &Work, gone: &[bool], both: bool, near: &[u32], idx: &[u32], off: &[u32]) -> Result<bool> {
        // Every edge has its own large number, added for one way and taken off
        // for the other. Only a closed surface comes to nothing.
        let mut sum = 0u64;
        // Bodies can only touch along the seam. There, uses each way.
        let mut uses = Map::new(64);
        let mut add = |ring: &[u32], new: bool| {
            for i in 0..ring.len() {
                let (a, b) = (ring[i], ring[if i + 1 == ring.len() { 0 } else { i + 1 }]);
                let h = crate::math::scramble(ekey(a, b));
                sum = if (a < b) == new { sum.wrapping_add(h) } else { sum.wrapping_sub(h) };
                if new && w.marked(a, b, SEAM) {
                    let s = uses.slot(ekey(a, b));
                    if *s == NONE {
                        *s = 0;
                    }
                    *s += 1 << if a < b { 0 } else { 8 };
                }
            }
        };
        for k in 0..off.len() - 1 {
            add(&idx[off[k] as usize..off[k + 1] as usize], true);
        }
        for &i in near {
            let out = gone.get(i as usize).copied().unwrap_or(false);
            // An intersection keeps only faces near the tool, so those that
            // stay have to close together with the new ones.
            if both != out {
                add(self.mesh.face(i as usize), both);
            }
        }
        if sum != 0 {
            return Err("the boolean left an open edge");
        }
        let mut touching = uses.slots.iter().any(|s| s.0 != u64::MAX && { let c = s.1.to_le_bytes(); c[0] > 1 || c[1] > 1 });
        for &i in near {
            if !both && !gone.get(i as usize).copied().unwrap_or(false) {
                let f = self.mesh.face(i as usize);
                touching |= (0..f.len()).any(|k| {
                    let (a, b) = (f[k], f[if k + 1 == f.len() { 0 } else { k + 1 }]);
                    w.marked(a, b, SEAM) && uses.get(ekey(a, b)).is_some_and(|c| c & 0xff > 0 && c & 0xff00 > 0)
                });
            }
        }
        Ok(touching)
    }

    /// Finish the run: drop corners no longer used.
    pub fn finish(self) -> Result<Mesh> {
        let mut m = self.mesh;
        m.compact();
        m.separate()?;
        Ok(m)
    }
}

pub(crate) const EMPTY: &str = "nothing is left after the boolean";

/// A point well inside a region.
fn sample(w: &Work, regs: &Regions, r: &Region, n: V3) -> Result<V3> {
    let ring = regs.ring(r.first);
    // Uneven weights keep rays off the symmetry lines of regular shapes.
    let blend = |a: V3, b: V3, c: V3| a * 0.3471 + b * 0.3127 + c * 0.3402;
    let at = |v: u32| w.p[v as usize];
    if r.count == 1 && ring.len() == 3 {
        return Ok(blend(at(ring[0]), at(ring[1]), at(ring[2])));
    }
    let mut best = (-1.0, V3::ZERO);
    if r.count == 1 && is_convex(&w.p, ring, n) {
        for k in 1..ring.len() - 1 {
            let (a, b, c) = (at(ring[0]), at(ring[k]), at(ring[k + 1]));
            let area = (b - a).cross(c - a).len_sq();
            if area > best.0 {
                best = (area, blend(a, b, c));
            }
        }
        return Ok(best.1);
    }
    let (mut ids, mut lens, mut tris) = (Vec::new(), Vec::new(), Vec::new());
    for l in r.first..r.first + r.count {
        ids.extend_from_slice(regs.ring(l));
        lens.push(regs.ring(l).len() as u32);
    }
    let f = flat(n);
    tri2d::triangulate(&ids, &lens, |v| f(w.p[v as usize]), &mut tris)?;
    for t in tris {
        let (a, b, c) = (at(t[0]), at(t[1]), at(t[2]));
        let area = (b - a).cross(c - a).len_sq();
        if area > best.0 {
            best = (area, blend(a, b, c));
        }
    }
    Ok(best.1)
}

/// Combine two solids.
pub fn combine(a: Mesh, b: &Mesh, mode: BoolMode) -> Result<Mesh> {
    let mut s = Solid::new(a);
    s.apply(b, mode)?;
    s.finish()
}
