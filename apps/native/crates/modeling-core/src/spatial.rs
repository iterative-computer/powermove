//! World-space surface validation, stack-allocated BVH spatial queries,
//! horizontal cross-section slicing, and feature inspection.
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use crate::math::{Aabb, PI, V3, fatan2, fround};
use crate::mesh::{Mesh, Result, Tri, quant_key};

type Triangle = [V3; 3];
const EPS: f64 = 1e-8;

#[derive(Clone, Copy)]
struct Node {
    bounds: Aabb,
    start: u32,
    end: u32,
    left: u32,  // u32::MAX means leaf
    right: u32,
}

pub struct Surface {
    pub mesh: Mesh,
    pub tris: Vec<Tri>,
    order: Vec<u32>,
    nodes: Vec<Node>,
    pub genus: usize,
    pub components: usize,
    probes: Vec<u32>,
    pub volume: f64,
}

/// The same solid, once it is known not to cross itself. Without `touches`,
/// faces that only come within rounding of each other are fine.
pub fn checked(mesh: Mesh, touches: bool) -> Result<Mesh> {
    let mut m = Surface::build(mesh, true, touches)?.mesh;
    m.analytic_clean = true;
    Ok(m)
}

impl Surface {
    #[inline(always)]
    pub fn tri(&self, id: usize) -> Triangle {
        let t = self.tris[id];
        [
            self.mesh.p[t[0] as usize],
            self.mesh.p[t[1] as usize],
            self.mesh.p[t[2] as usize],
        ]
    }

    #[inline(always)]
    pub fn bounds(&self) -> Aabb {
        self.nodes[0].bounds
    }

    /// Build a validated watertight Surface.
    /// When `full_self_check` is false and `mesh.analytic_clean` is true, skips redundant
    /// O(T log T) triangle-vs-triangle intersection scan while STILL verifying exact
    /// O(E) manifoldness, Euler genus, and positive signed volume!
    pub fn new(mesh: Mesh, full_self_check: bool) -> Result<Self> {
        Self::build(mesh, full_self_check, true)
    }

    fn build(mesh: Mesh, full_self_check: bool, touches: bool) -> Result<Self> {
        let known = mesh.known_genus != Mesh::GENUS_UNKNOWN;
        let (genus, components) = if !full_self_check && mesh.analytic_clean && known {
            mesh.verify_watertight_fast()?;
            (mesh.known_genus as usize, 1)
        } else {
            let (_n_edges, g, c) = mesh.verify_manifold()?;
            (g, c)
        };
        let tris = mesh.triangles()?;
        if tris.is_empty() {
            return Err("empty triangle mesh");
        }

        let origin = mesh.p[0];
        let mut vol6 = 0.0;
        for t in &tris {
            let a = mesh.p[t[0] as usize] - origin;
            let b = mesh.p[t[1] as usize] - origin;
            let c = mesh.p[t[2] as usize] - origin;
            vol6 += a.dot(b.cross(c));
        }
        let volume = vol6 / 6.0;
        if !volume.is_finite() || volume <= 0.0 {
            return Err("expected a closed solid with positive volume");
        }

        let stride = tris.len().div_ceil(32).max(1);
        let mut probes = Vec::with_capacity(32);
        for i in (0..tris.len()).step_by(stride) {
            probes.push(i as u32);
        }

        let need_bvh = full_self_check || !mesh.analytic_clean;
        let mut s = Self {
            order: if need_bvh { (0..tris.len() as u32).collect() } else { Vec::new() },
            nodes: Vec::new(),
            mesh,
            tris,
            genus,
            components,
            probes,
            volume,
        };
        if need_bvh {
            s.nodes.reserve(s.tris.len() / 2 + 4);
            let len = s.tris.len();
            s.build_bvh(0, len);
            s.validate_self_intersection(touches)?;
        } else {
            let bb = s.mesh.bounds();
            s.nodes.push(Node {
                bounds: bb,
                start: 0,
                end: s.tris.len() as u32,
                left: u32::MAX,
                right: u32::MAX,
            });
        }
        Ok(s)
    }

    pub fn ensure_bvh(&mut self) {
        if self.order.is_empty() && !self.tris.is_empty() {
            self.order = (0..self.tris.len() as u32).collect();
            self.nodes.clear();
            let len = self.tris.len();
            self.build_bvh(0, len);
        }
    }

    fn build_bvh(&mut self, start: usize, end: usize) -> u32 {
        let mut bb = Aabb::EMPTY;
        for &i in &self.order[start..end] {
            let t = self.tris[i as usize];
            bb.include(self.mesh.p[t[0] as usize]);
            bb.include(self.mesh.p[t[1] as usize]);
            bb.include(self.mesh.p[t[2] as usize]);
        }
        let index = self.nodes.len() as u32;
        self.nodes.push(Node {
            bounds: bb,
            start: start as u32,
            end: end as u32,
            left: u32::MAX,
            right: u32::MAX,
        });
        if end - start > 6 {
            let axis = bb.extent().max_axis();
            let mid = (start + end) / 2;
            let p = &self.mesh.p;
            let tris = &self.tris;
            crate::math::sort_by(&mut self.order[start..end], |&a, &b| {
                let ta = tris[a as usize];
                let tb = tris[b as usize];
                let ca = p[ta[0] as usize].get(axis)
                    + p[ta[1] as usize].get(axis)
                    + p[ta[2] as usize].get(axis);
                let cb = p[tb[0] as usize].get(axis)
                    + p[tb[1] as usize].get(axis)
                    + p[tb[2] as usize].get(axis);
                ca < cb
            });
            let left = self.build_bvh(start, mid);
            let right = self.build_bvh(mid, end);
            self.nodes[index as usize].left = left;
            self.nodes[index as usize].right = right;
        }
        index
    }

    /// Zero-allocation stack BVH self-intersection test!
    fn validate_self_intersection(&self, touches: bool) -> Result<()> {
        let mut left_budget = 4_000_000usize;
        let mut stack = [0u32; 96];
        for i in 0..self.tris.len() {
            let t = self.tris[i];
            let tri = self.tri(i);
            let mut tbb = Aabb::EMPTY;
            tbb.include(tri[0]);
            tbb.include(tri[1]);
            tbb.include(tri[2]);
            let mut sp = 1usize;
            stack[0] = 0;
            while sp > 0 {
                sp -= 1;
                let node = self.nodes[stack[sp] as usize];
                if node.bounds.gap_sq(tbb) > EPS * EPS {
                    continue;
                }
                if node.left != u32::MAX {
                    if sp + 2 <= stack.len() {
                        stack[sp] = node.left;
                        stack[sp + 1] = node.right;
                        sp += 2;
                    }
                    continue;
                }
                for &ju in &self.order[node.start as usize..node.end as usize] {
                    let j = ju as usize;
                    if i >= j {
                        continue;
                    }
                    let tj = self.tris[j];
                    if tj[0] == t[0] || tj[0] == t[1] || tj[0] == t[2]
                        || tj[1] == t[0] || tj[1] == t[1] || tj[1] == t[2]
                        || tj[2] == t[0] || tj[2] == t[1] || tj[2] == t[2]
                    {
                        continue;
                    }
                    left_budget -= 1;
                    if left_budget == 0 {
                        return Err("solid too complex to validate");
                    }
                    let other = self.tri(j);
                    let mut obb = Aabb::EMPTY;
                    obb.include(other[0]);
                    obb.include(other[1]);
                    obb.include(other[2]);
                    if obb.gap_sq(tbb) > EPS * EPS {
                        continue;
                    }
                    let hits = [crossings(tri, other), crossings(other, tri)];
                    let through = hits.iter().flatten().any(|h| h.1);
                    // Bodies may touch at a corner, where each has its own copy.
                    let touch = touches && !tri.iter().any(|p| other.contains(p))
                        && (hits.iter().any(|h| h.is_some()) || coplanar_overlap(tri, other));
                    if through || touch {
                        return Err("self-intersection in solid");
                    }
                }
            }
        }
        Ok(())
    }

    pub fn translate(&mut self, delta: V3) {
        self.mesh.translate(delta);
        for n in &mut self.nodes {
            n.bounds.min += delta;
            n.bounds.max += delta;
        }
    }

    pub fn contains(&self, p: V3) -> bool {
        let bb = self.nodes[0].bounds;
        if p.x <= bb.min.x + EPS || p.y <= bb.min.y + EPS || p.z <= bb.min.z + EPS
            || p.x >= bb.max.x - EPS || p.y >= bb.max.y - EPS || p.z >= bb.max.z - EPS
        {
            return false;
        }
        let mut angle = 0.0;
        for i in 0..self.tris.len() {
            let [a, b, c] = self.tri(i);
            if nearest(p, [a, b, c]).dist_sq(p) < EPS * EPS {
                return false;
            }
            let x = (a - p).normalize();
            let y = (b - p).normalize();
            let z = (c - p).normalize();
            angle += fatan2(x.dot(y.cross(z)), 1.0 + x.dot(y) + y.dot(z) + z.dot(x));
        }
        angle.abs() > PI
    }

    pub fn compare(&mut self, other: &mut Self, exact: bool) -> Result<Option<Distance>> {
        let bb_a = self.nodes[0].bounds;
        let bb_b = other.nodes[0].bounds;
        let max_d2 = if exact { f64::INFINITY } else { 0.001 * 0.001 };
        if bb_a.gap_sq(bb_b) > max_d2 {
            return Ok(None);
        }
        self.ensure_bvh();
        other.ensure_bvh();

        let mut best = Distance {
            d2: max_d2,
            a: V3::ZERO,
            b: V3::ZERO,
            overlap: false,
        };
        let mut stack = Vec::with_capacity(64);
        stack.push((0u32, 0u32));
        let mut found = false;
        let mut work = 2_000_000usize;
        let extent = bb_a.max.min(bb_b.max) - bb_a.min.max(bb_b.min);
        let possible = extent.min_elem() > EPS;

        while let Some((i, j)) = stack.pop() {
            let a = self.nodes[i as usize];
            let b = other.nodes[j as usize];
            if a.bounds.gap_sq(b.bounds) > best.d2 {
                continue;
            }
            if a.left != u32::MAX && (b.left == u32::MAX || (a.end - a.start) >= (b.end - b.start)) {
                let mut kids = [a.left, a.right];
                if self.nodes[kids[0] as usize].bounds.gap_sq(b.bounds)
                    < self.nodes[kids[1] as usize].bounds.gap_sq(b.bounds)
                {
                    kids.swap(0, 1);
                }
                stack.push((kids[0], j));
                stack.push((kids[1], j));
                continue;
            }
            if b.left != u32::MAX {
                let mut kids = [b.left, b.right];
                if other.nodes[kids[0] as usize].bounds.gap_sq(a.bounds)
                    < other.nodes[kids[1] as usize].bounds.gap_sq(a.bounds)
                {
                    kids.swap(0, 1);
                }
                stack.push((i, kids[0]));
                stack.push((i, kids[1]));
                continue;
            }
            for &xu in &self.order[a.start as usize..a.end as usize] {
                let t = self.tri(xu as usize);
                for &yu in &other.order[b.start as usize..b.end as usize] {
                    work -= 1;
                    if work == 0 {
                        return Err("contact query exceeded geometry budget");
                    }
                    let u = other.tri(yu as usize);
                    for (l, r) in [(t, u), (u, t)] {
                        if let Some((p, cross)) = crossings(l, r) {
                            best.record(p, p);
                            found = true;
                            if possible && cross {
                                best.overlap = true;
                                return Ok(Some(best));
                            }
                        }
                    }
                    if best.d2 <= EPS * EPS && !possible {
                        best.d2 = 0.0;
                        return Ok(Some(best));
                    }
                    if best.d2 == 0.0 {
                        continue;
                    }
                    for p in t {
                        found |= best.record(p, nearest(p, u));
                    }
                    for p in u {
                        found |= best.record(nearest(p, t), p);
                    }
                    for (p, q) in edges(t) {
                        for (v, w) in edges(u) {
                            let d = q - p;
                            let e = w - v;
                            let n = d.cross(e);
                            let n2 = n.len_sq();
                            if n2 == 0.0 {
                                continue;
                            }
                            let s = (v - p).cross(e).dot(n) / n2;
                            let tv = (v - p).cross(d).dot(n) / n2;
                            if (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&tv) {
                                found |= best.record(p + d * s, v + e * tv);
                            }
                        }
                    }
                }
            }
        }
        if possible {
            for (one, two) in [(&*self, &*other), (&*other, &*self)] {
                let bb = one.nodes[0].bounds;
                let delta = (bb.extent().min_elem() * 1e-6).max(2.0 * EPS);
                for &k in &one.probes {
                    let [a, b, c] = one.tri(k as usize);
                    let p = (a + b + c) / 3.0 - (b - a).cross(c - a).normalize() * delta;
                    if two.contains(p) {
                        best.overlap = true;
                        found = true;
                        break;
                    }
                }
                if best.overlap {
                    break;
                }
            }
        }
        if !found {
            return Ok(None);
        }
        if best.d2 < EPS * EPS {
            best.d2 = 0.0;
        }
        Ok(Some(best))
    }
}

pub struct Distance {
    pub d2: f64,
    pub a: V3,
    pub b: V3,
    pub overlap: bool,
}

impl Distance {
    fn record(&mut self, a: V3, b: V3) -> bool {
        let d2 = a.dist_sq(b);
        if d2 > self.d2 {
            return false;
        }
        self.d2 = d2;
        self.a = a;
        self.b = b;
        true
    }
    pub fn kind(&self) -> &'static str {
        if self.overlap {
            "INTERSECTING"
        } else if self.d2 == 0.0 {
            "CONTACT"
        } else {
            "NEAR_GAP"
        }
    }
}

#[derive(Clone, Debug)]
pub struct SectionReport {
    pub y: f64,
    pub loops: usize,
    pub area: f64,
    pub perimeter: f64,
}

pub fn section(s: &Surface, y: f64) -> SectionReport {
    let mut segments: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
    let mut perimeter = 0.0;
    let mut area = 0.0;
    for i in 0..s.tris.len() {
        let f = s.tris[i];
        let mut points = [( (0u32, 0u32), V3::ZERO, false ); 3];
        let mut cnt = 0usize;
        for k in 0..3 {
            let a = f[k];
            let b = f[(k + 1) % 3];
            let (p, q) = (s.mesh.p[a as usize], s.mesh.p[b as usize]);
            if (p.y <= y) != (q.y <= y) {
                let e = (a.min(b), a.max(b));
                points[cnt] = (e, p.lerp(q, (y - p.y) / (q.y - p.y)), p.y <= y);
                cnt += 1;
            }
        }
        if cnt != 2 {
            continue;
        }
        if !points[0].2 {
            points.swap(0, 1);
        }
        let (ea, p, _) = points[0];
        let (eb, q, _) = points[1];
        segments.insert(ea, eb);
        perimeter += p.dist(q);
        area += p.cross(q).y * 0.5;
    }
    let mut loops = 0usize;
    while let Some((&a, _)) = segments.first_key_value() {
        let mut v = a;
        while let Some(next) = segments.remove(&v) {
            v = next;
        }
        if v == a {
            loops += 1;
        }
    }
    SectionReport { y, loops, area: area.abs(), perimeter }
}

#[derive(Clone, Debug)]
pub struct CylinderFeature {
    pub center: [f64; 3],
    pub axis: [f64; 3],
    pub radius: f64,
    pub height: f64,
    pub kind: &'static str,
}

#[derive(Clone, Debug)]
pub struct WallThickness {
    pub min: f64,
    pub p01: f64,
    pub median: f64,
    pub samples: usize,
}

#[derive(Clone, Debug)]
pub struct FeaturesReport {
    pub planes: usize,
    pub cylinders: Vec<CylinderFeature>,
    pub cylinder_count: usize,
    pub symmetry: [bool; 3],
    pub wall_thickness: Option<WallThickness>,
}

pub fn features(s: &Surface) -> FeaturesReport {
    let m = &s.mesh;
    let bb = m.bounds();
    let mut pts_sorted: Vec<[i64; 3]> = m.p.iter().copied().map(quant_key).collect();
    crate::math::sort_by(&mut pts_sorted, |a, b| a < b);
    let symmetry = [0, 1, 2].map(|axis| {
        m.p.iter().all(|&p| {
            let mut q = p;
            q.set(axis, bb.min.get(axis) + bb.max.get(axis) - p.get(axis));
            pts_sorted.binary_search(&quant_key(q)).is_ok()
        })
    });
    let mut planes: Vec<([i64; 3], i64)> = Vec::with_capacity(m.face_count());
    let mut sides: BTreeMap<(i64, i64), Vec<(V3, V3, V3)>> = BTreeMap::new();
    for fi in 0..m.face_count() {
        let f = m.face(fi);
        let n = m.face_normal(fi);
        planes.push((quant_key(n), fround(n.dot(m.p[f[0] as usize]) * 1e6) as i64));
        let fl = f.len();
        for k in 0..fl {
            let p = m.p[f[k] as usize];
            let q = m.p[f[(k + 1) % fl] as usize];
            if (p.x - q.x).abs() < 1e-8 && (p.z - q.z).abs() < 1e-8 && p.y < q.y {
                sides
                    .entry((quant_key(p)[1], quant_key(q)[1]))
                    .or_default()
                    .push((p, q, n));
            }
        }
    }
    crate::math::sort_by(&mut planes, |a, b| a < b);
    planes.dedup();
    let mut cylinders = Vec::new();
    for row in sides.values().filter(|r| r.len() >= 6) {
        let (p, q, n) = row[0];
        let mut center = V3::ZERO;
        for t in row {
            center += t.0;
        }
        center = center / (row.len() as f64);
        let radius = p.dist(center);
        if row.iter().all(|t| (t.0.dist(center) - radius).abs() < 1e-6) {
            cylinders.push(CylinderFeature {
                center: (center + (q - p) * 0.5).to_array(),
                axis: [0.0, 1.0, 0.0],
                radius,
                height: q.y - p.y,
                kind: if (p - center).dot(n) > 0.0 { "outer" } else { "bore" },
            });
        }
    }
    let mut thickness = Vec::new();
    let step = s.tris.len().div_ceil(64).max(1);
    for i in (0..s.tris.len()).step_by(step) {
        let [a, b, c] = s.tri(i);
        let o = (a + b + c) / 3.0;
        let d = (c - a).cross(b - a).normalize();
        let mut distance = f64::INFINITY;
        for j in 0..s.tris.len() {
            if i == j {
                continue;
            }
            let [x, y, z] = s.tri(j);
            let u = y - x;
            let v = z - x;
            let n = u.cross(v);
            let det = d.dot(n);
            if det <= 0.0 {
                continue;
            }
            let t = (x - o).dot(n) / det;
            if t <= 1e-9 || t >= distance {
                continue;
            }
            let pt = o + d * t - x;
            let ba = pt.cross(v).dot(n);
            let bb = u.cross(pt).dot(n);
            if ba >= -1e-16 && bb >= -1e-16 && ba + bb <= n.len_sq() + 1e-16 {
                distance = t;
            }
        }
        if distance.is_finite() {
            thickness.push(distance);
        }
    }
    crate::math::sort_by(&mut thickness, |a, b| a < b);
    let wall_thickness = thickness.first().map(|&min| WallThickness {
        min,
        p01: thickness[thickness.len() / 100],
        median: thickness[thickness.len() / 2],
        samples: thickness.len(),
    });
    let cylinder_count = cylinders.len();
    cylinders.truncate(8);
    FeaturesReport {
        planes: planes.len(),
        cylinders,
        cylinder_count,
        symmetry,
        wall_thickness,
    }
}

#[inline]
fn edges([a, b, c]: Triangle) -> [(V3, V3); 3] {
    [(a, b), (b, c), (c, a)]
}

fn nearest(p: V3, t: Triangle) -> V3 {
    let [a, b, c] = t;
    let n = (b - a).cross(c - a);
    if edges(t).iter().all(|&(x, y)| (y - x).cross(p - x).dot(n) >= 0.0) {
        return p - n * ((p - a).dot(n) / n.len_sq());
    }
    let mut best_pt = a;
    let mut best_d2 = f64::INFINITY;
    for (x, y) in edges(t) {
        let d = y - x;
        let q = x + d * ((p - x).dot(d) / d.len_sq()).clamp(0.0, 1.0);
        let d2 = p.dist_sq(q);
        if d2 < best_d2 {
            best_d2 = d2;
            best_pt = q;
        }
    }
    best_pt
}

fn crossings(t: Triangle, u: Triangle) -> Option<(V3, bool)> {
    let [a, b, c] = u;
    let n = (b - a).cross(c - a).normalize();
    let mut hit = None;
    for (p, q) in edges(t) {
        let s = (p - a).dot(n);
        let r = (q - a).dot(n);
        if (s - r).abs() < EPS || s.min(r) > EPS || s.max(r) < -EPS {
            continue;
        }
        let v = p.lerp(q, (s / (s - r)).clamp(0.0, 1.0));
        let w = edges(u).map(|(x, y)| (y - x).normalize().cross(v - x).dot(n));
        if w.iter().all(|&d| d >= -EPS) {
            if s * r < -EPS * EPS && w.iter().all(|&d| d > EPS) {
                return Some((v, true));
            }
            hit = Some((v, false));
        }
    }
    hit
}

fn coplanar_overlap(a: Triangle, b: Triangle) -> bool {
    let n = (a[1] - a[0]).cross(a[2] - a[0]).normalize();
    if b.iter().any(|&p| (p - a[0]).dot(n).abs() > 1e-10) {
        return false;
    }
    for (x, y) in edges(a).into_iter().chain(edges(b)) {
        let axis = n.cross(y - x).normalize();
        let interval = |t: Triangle| {
            let p = (t[0] - x).dot(axis);
            let q = (t[1] - x).dot(axis);
            let r = (t[2] - x).dot(axis);
            (p.min(q).min(r), p.max(q).max(r))
        };
        let (l, h) = interval(a);
        let (lo, hi) = interval(b);
        if h < lo - 1e-10 || hi < l - 1e-10 {
            return false;
        }
    }
    true
}
