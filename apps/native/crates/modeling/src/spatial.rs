//! World-space surface tests. A median tree bounds both closest-point
//! queries and the non-adjacent triangle checks performed before baking.
use crate::{
    Result, V,
    mesh::{Mesh, Tri, bounds},
};
use serde_json::{Value, json};
type Triangle = [V; 3];
const EPS: f64 = 1e-8;
#[derive(Clone, Copy)]
struct Box3(V, V);
impl Box3 {
    fn gap(self, b: Self) -> f64 {
        (self.0 - b.1)
            .max(b.0 - self.1)
            .max(V::ZERO)
            .length_squared()
    }
    fn extent(self) -> V {
        self.1 - self.0
    }
}
struct Node {
    bounds: Box3,
    range: std::ops::Range<usize>,
    children: Option<[usize; 2]>,
}
pub struct Surface {
    pub mesh: Mesh,
    pub tris: Vec<Tri>,
    order: Vec<usize>,
    nodes: Vec<Node>,
    pub genus: usize,
    probes: Vec<usize>,
    pub volume: f64,
}
impl Surface {
    pub fn tri(&self, id: usize) -> Triangle {
        self.tris[id].map(|k| self.mesh.p[k])
    }
    pub fn new(mesh: Mesh) -> Result<Self> {
        let links = mesh.adjacency()?;
        let mut parent: Vec<_> = (0..mesh.p.len()).collect();
        fn root(p: &mut [usize], mut x: usize) -> usize {
            while p[x] != x {
                p[x] = p[p[x]];
                x = p[x]
            }
            x
        }
        for &(i, j) in links.keys() {
            let a = root(&mut parent, i);
            parent[a] = root(&mut parent, j)
        }
        let components = parent.iter().enumerate().filter(|&(i, &p)| i == p).count();
        let chi = (mesh.p.len() + mesh.faces.len()) as isize - links.len() as isize;
        if chi % 2 != 0 || chi > 2 * components as isize {
            return Err("invalid surface topology".into());
        }
        let genus = (components as isize - chi / 2) as usize;
        let tris = mesh.triangles()?;
        // Visit each connected shell even when an array has many copies.
        let mut seen = vec![false; mesh.p.len()];
        let mut probes = vec![];
        let stride = tris.len().div_ceil(32);
        for (i, t) in tris.iter().enumerate() {
            let c = root(&mut parent, t[0]);
            if !seen[c] || i % stride == 0 {
                probes.push(i);
                seen[c] = true;
            }
        }
        let origin = mesh.p[0];
        let volume = tris
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|k| mesh.p[k] - origin);
                a.dot(b.cross(c)) / 6.
            })
            .sum::<f64>();
        if !volume.is_finite() || volume <= 0. {
            return Err("expected a closed solid with positive volume".into());
        }
        let mut s = Self {
            mesh,
            order: (0..tris.len()).collect(),
            tris,
            nodes: vec![],
            volume,
            genus,
            probes,
        };
        s.tree(0, s.tris.len());
        s.validate()?;
        Ok(s)
    }
    fn tree(&mut self, start: usize, end: usize) -> usize {
        let mut bb = Box3(V::splat(f64::INFINITY), V::splat(f64::NEG_INFINITY));
        for &i in &self.order[start..end] {
            for p in self.tri(i) {
                bb.0 = bb.0.min(p);
                bb.1 = bb.1.max(p)
            }
        }
        let index = self.nodes.len();
        self.nodes.push(Node {
            bounds: bb,
            range: start..end,
            children: None,
        });
        if end - start > 6 {
            let axis = bb.extent().max_position();
            let mid = (start + end) / 2;
            let center = |i: usize| {
                self.tris[i]
                    .iter()
                    .map(|&v| self.mesh.p[v][axis])
                    .sum::<f64>()
            };
            self.order[start..end]
                .select_nth_unstable_by(mid - start, |&a, &b| center(a).total_cmp(&center(b)));
            self.nodes[index].children = Some([self.tree(start, mid), self.tree(mid, end)]);
        }
        index
    }
    fn validate(&self) -> Result<()> {
        let mut left = 2_000_000;
        for (i, t) in self.tris.iter().enumerate() {
            let tri = self.tri(i);
            let (lo, hi) = bounds(&tri);
            let mut stack = vec![0];
            while let Some(k) = stack.pop() {
                let node = &self.nodes[k];
                if node.bounds.gap(Box3(lo, hi)) > EPS * EPS {
                    continue;
                }
                if let Some(kids) = node.children {
                    stack.extend(kids);
                    continue;
                }
                for &j in &self.order[node.range.clone()] {
                    if i >= j || self.tris[j].iter().any(|v| t.contains(v)) {
                        continue;
                    }
                    left -= 1;
                    if left == 0 {
                        return Err("solid too complex to validate".into());
                    }
                    let other = self.tri(j);
                    let (min, max) = bounds(&other);
                    if Box3(min, max).gap(Box3(lo, hi)) > EPS * EPS {
                        continue;
                    }
                    if crossings(tri, other).is_some()
                        || crossings(other, tri).is_some()
                        || coplanar_overlap(tri, other)
                    {
                        return Err("self-intersection in solid".into());
                    }
                }
            }
        }
        Ok(())
    }
    fn contains(&self, p: V) -> bool {
        let bb = self.nodes[0].bounds;
        if !p.cmpgt(bb.0 + EPS).all() || !p.cmplt(bb.1 - EPS).all() {
            return false;
        }
        // Oriented solid angle is invariant to ray/edge coincidences.
        let mut angle = 0.;
        for i in 0..self.tris.len() {
            let [a, b, c] = self.tri(i);
            if nearest(p, [a, b, c]).distance_squared(p) < EPS * EPS {
                return false;
            }
            let [x, y, z] = [a - p, b - p, c - p].map(V::normalize);
            angle += x.dot(y.cross(z)).atan2(1. + x.dot(y) + y.dot(z) + z.dot(x));
        }
        angle.abs() > std::f64::consts::PI
    }
    pub fn compare(&self, other: &Self, exact: bool) -> Result<Option<Distance>> {
        let mut best = Distance {
            d2: if exact {
                f64::INFINITY
            } else {
                0.001_f64.powi(2)
            },
            a: V::ZERO,
            b: V::ZERO,
            overlap: false,
        };
        let mut stack = vec![(0, 0)];
        let mut found = false;
        let mut work = 2_000_000;
        let extent = self.nodes[0].bounds.1.min(other.nodes[0].bounds.1)
            - self.nodes[0].bounds.0.max(other.nodes[0].bounds.0);
        let possible = extent.min_element() > EPS;
        while let Some((i, j)) = stack.pop() {
            let a = &self.nodes[i];
            let b = &other.nodes[j];
            let gap = a.bounds.gap(b.bounds);
            if gap > best.d2 {
                continue;
            }
            if let Some(mut kids) = a.children
                && (b.children.is_none() || a.range.len() >= b.range.len())
            {
                if self.nodes[kids[0]].bounds.gap(b.bounds)
                    < self.nodes[kids[1]].bounds.gap(b.bounds)
                {
                    kids.swap(0, 1)
                }
                stack.extend(kids.map(|k| (k, j)));
                continue;
            }
            if let Some(mut kids) = b.children {
                if other.nodes[kids[0]].bounds.gap(a.bounds)
                    < other.nodes[kids[1]].bounds.gap(a.bounds)
                {
                    kids.swap(0, 1)
                }
                stack.extend(kids.map(|k| (i, k)));
                continue;
            }
            for &x in &self.order[a.range.clone()] {
                for &y in &other.order[b.range.clone()] {
                    work -= 1;
                    if work == 0 {
                        return Err("contact query exceeded geometry budget".into());
                    }
                    let t = self.tri(x);
                    let u = other.tri(y);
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
                        best.d2 = 0.;
                        return Ok(Some(best));
                    }
                    if best.d2 == 0. {
                        continue;
                    }
                    for p in t {
                        found |= best.record(p, nearest(p, u))
                    }
                    for p in u {
                        found |= best.record(nearest(p, t), p)
                    }
                    for (p, q) in edges(t) {
                        for (v, w) in edges(u) {
                            let d = q - p;
                            let e = w - v;
                            let n = d.cross(e);
                            let n2 = n.length_squared();
                            if n2 == 0. {
                                continue;
                            }
                            let s = (v - p).cross(e).dot(n) / n2;
                            let t = (v - p).cross(d).dot(n) / n2;
                            if (0.0..=1.).contains(&s) && (0.0..=1.).contains(&t) {
                                found |= best.record(p + s * d, v + t * e)
                            }
                        }
                    }
                }
            }
        }
        if possible {
            for (one, two) in [(self, other), (other, self)] {
                let bb = one.nodes[0].bounds;
                let delta = (bb.extent().min_element() * 1e-6).max(2. * EPS);
                for &k in &one.probes {
                    let [a, b, c] = one.tri(k);
                    let p = (a + b + c) / 3. - (b - a).cross(c - a).normalize() * delta;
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
            best.d2 = 0.
        }
        Ok(Some(best))
    }
}
pub struct Distance {
    d2: f64,
    a: V,
    b: V,
    pub overlap: bool,
}
impl Distance {
    fn record(&mut self, a: V, b: V) -> bool {
        let d2 = a.distance_squared(b);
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
        } else if self.d2 == 0. {
            "CONTACT"
        } else {
            "NEAR_GAP"
        }
    }
    pub fn report(&self, a: &str, b: &str) -> Value {
        json!({"a":a,"b":b,"distance":self.d2.sqrt(),"intersecting":self.overlap,"pointA":self.a.to_array(),"pointB":self.b.to_array()})
    }
}
fn edges([a, b, c]: Triangle) -> [(V, V); 3] {
    [(a, b), (b, c), (c, a)]
}
fn nearest(p: V, t: Triangle) -> V {
    let [a, b, c] = t;
    let n = (b - a).cross(c - a);
    if edges(t)
        .iter()
        .all(|&(x, y)| (y - x).cross(p - x).dot(n) >= 0.)
    {
        return p - n * (p - a).dot(n) / n.length_squared();
    }
    edges(t)
        .map(|(x, y)| {
            let d = y - x;
            x + d * ((p - x).dot(d) / d.length_squared()).clamp(0., 1.)
        })
        .into_iter()
        .min_by(|a, b| p.distance_squared(*a).total_cmp(&p.distance_squared(*b)))
        .unwrap()
}
fn crossings(t: Triangle, u: Triangle) -> Option<(V, bool)> {
    let [a, b, c] = u;
    let n = (b - a).cross(c - a).normalize();
    let mut hit = None;
    for (p, q) in edges(t) {
        let s = (p - a).dot(n);
        let r = (q - a).dot(n);
        if (s - r).abs() < EPS || s.min(r) > EPS || s.max(r) < -EPS {
            continue;
        }
        let v = p.lerp(q, (s / (s - r)).clamp(0., 1.));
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
impl Surface {
    pub fn translate(&mut self, delta: V) {
        for p in &mut self.mesh.p {
            *p += delta;
        }
        for n in &mut self.nodes {
            n.bounds.0 += delta;
            n.bounds.1 += delta
        }
    }
}

// The segment-plane test skips parallel triangles. Their in-plane edge
// normals provide the separating axes when both surfaces share a plane.
fn coplanar_overlap(a: Triangle, b: Triangle) -> bool {
    let n = (a[1] - a[0]).cross(a[2] - a[0]).normalize();
    if b.iter().any(|&p| (p - a[0]).dot(n).abs() > 1e-10) {
        return false;
    }
    for (x, y) in edges(a).into_iter().chain(edges(b)) {
        let axis = n.cross(y - x).normalize();
        let interval = |t: Triangle| {
            let [p, q, r] = t.map(|v| (v - x).dot(axis));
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
