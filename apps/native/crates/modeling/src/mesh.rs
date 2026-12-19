//! Polygon loops stay intact through editing. Triangles, shading and UV seams
//! are derived at the boundary where an assembly becomes a Studio mesh.
use crate::{MAX, Result, V};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

pub type Face = Vec<usize>;
pub type Tri = [usize; 3];
pub type Edge = (usize, usize);
pub fn edge(a: usize, b: usize) -> Edge {
    (a.min(b), a.max(b))
}
pub fn pairs(f: &[usize]) -> impl Iterator<Item = Edge> + '_ {
    f.iter().copied().zip(f.iter().copied().cycle().skip(1))
}
pub fn key(v: V) -> [i64; 3] {
    (v * 1e9).round().as_i64vec3().to_array()
}

#[derive(Default, Clone)]
pub struct Mesh {
    pub p: Vec<V>,
    pub faces: Vec<Face>,
}
#[derive(Default)]
pub struct Builder {
    pub mesh: Mesh,
    ids: HashMap<[i64; 3], usize>,
}
impl Builder {
    pub fn face(&mut self, pts: impl IntoIterator<Item = V>) {
        let mut f = vec![];
        for v in pts {
            let id = *self.ids.entry(key(v)).or_insert_with(|| {
                self.mesh.p.push(v);
                self.mesh.p.len() - 1
            });
            if f.last() != Some(&id) {
                f.push(id)
            }
        }
        if f.first() == f.last() {
            f.pop();
        }
        if f.len() >= 3 {
            self.mesh.faces.push(f)
        }
    }
}
pub fn normal(points: &[V], f: &[usize]) -> V {
    let a = points[f[0]];
    pairs(f)
        .map(|(i, j)| (points[i] - a).cross(points[j] - a))
        .sum::<V>()
        .normalize_or_zero()
}
pub fn bounds(p: &[V]) -> (V, V) {
    p.iter().fold(
        (V::splat(f64::INFINITY), V::splat(f64::NEG_INFINITY)),
        |(a, b), &v| (a.min(v), b.max(v)),
    )
}

impl Mesh {
    pub fn budget(&self) -> Result<()> {
        if self.faces.is_empty()
            || self.p.len() > MAX
            || self.faces.iter().map(|f| f.len() - 2).sum::<usize>() > MAX
            || self
                .p
                .iter()
                .any(|v| !v.is_finite() || v.abs().max_element() > 100000.)
        {
            return Err("empty solid or geometry outside 8192 triangles / ±100000 units".into());
        }
        Ok(())
    }
    pub fn orient(&mut self) {
        let volume = self
            .faces
            .iter()
            .map(|f| {
                let a = self.p[f[0]];
                f[1..]
                    .windows(2)
                    .map(|w| a.dot(self.p[w[0]].cross(self.p[w[1]])))
                    .sum::<f64>()
            })
            .sum::<f64>();
        if volume < 0. {
            for f in &mut self.faces {
                f.reverse()
            }
        }
    }
    pub fn adjacency(&self) -> Result<BTreeMap<Edge, [usize; 2]>> {
        let mut links = BTreeMap::new();
        for (i, f) in self.faces.iter().enumerate() {
            for (a, b) in pairs(f) {
                let row = links.entry(edge(a, b)).or_insert([usize::MAX; 2]);
                let side = &mut row[usize::from(a > b)];
                if a == b || *side != usize::MAX {
                    return Err("non-manifold edge or inconsistent winding".into());
                }
                *side = i;
            }
        }
        if links.values().any(|s| s.contains(&usize::MAX)) {
            return Err("open edge in solid".into());
        }
        Ok(links)
    }
    pub fn triangles(&self) -> Result<Vec<Tri>> {
        let mut out = vec![];
        for f in &self.faces {
            let n = normal(&self.p, f);
            if n == V::ZERO {
                return Err("degenerate face".into());
            }
            let mut ring = f.clone();
            // Ear clipping in the dominant plane, preserving collinear boundary vertices.
            let turn = |a: usize, b: usize, c: usize| {
                (self.p[b] - self.p[a]).cross(self.p[c] - self.p[a]).dot(n)
            };
            while ring.len() > 3 {
                let len = ring.len();
                let mut found = false;
                for j in 0..len {
                    let (a, b, c) = (ring[(j + len - 1) % len], ring[j], ring[(j + 1) % len]);
                    let area = turn(a, b, c);
                    if area <= 1e-18 {
                        continue;
                    }
                    let eps = -area * 1e-10;
                    if ring.iter().any(|&d| {
                        d != a
                            && d != b
                            && d != c
                            && turn(a, b, d) >= eps
                            && turn(b, c, d) >= eps
                            && turn(c, a, d) >= eps
                    }) {
                        continue;
                    }
                    out.push([a, b, c]);
                    ring.remove(j);
                    found = true;
                    break;
                }
                if !found {
                    return Err("profile folds over itself or is collinear".into());
                }
            }
            if turn(ring[0], ring[1], ring[2]) <= 1e-18 {
                return Err("degenerate triangle".into());
            }
            out.push([ring[0], ring[1], ring[2]]);
        }
        Ok(out)
    }
    pub fn bake(&self, triangles: &[Tri], angle: f64, uv: bool) -> Value {
        let normals: Vec<_> = self.faces.iter().map(|f| normal(&self.p, f)).collect();
        let mut incident = vec![Vec::new(); self.p.len()];
        for (f, face) in self.faces.iter().enumerate() {
            for &v in face {
                incident[v].push(f)
            }
        }
        let mut positions = vec![];
        let mut shading = vec![];
        let mut indices = vec![];
        let mut uvs = vec![];
        let grid = (self.faces.len() as f64).sqrt().ceil();
        let mut offset = 0;
        let mut remap = vec![0; self.p.len()];
        for (i, f) in self.faces.iter().enumerate() {
            let n = normals[i];
            let u = n.any_orthonormal_vector();
            let v = n.cross(u);
            let project = |p: V| V::new(p.dot(u), p.dot(v), 0.);
            let (lo, hi) = bounds(&f.iter().map(|&j| project(self.p[j])).collect::<Vec<_>>());
            for &j in f {
                remap[j] = positions.len() / 3;
                positions.extend(self.p[j].to_array());
                let sum = incident[j]
                    .iter()
                    .map(|&k| normals[k])
                    .filter(|k| k.dot(n) >= angle.to_radians().cos() - 1e-10)
                    .sum::<V>();
                shading.extend(
                    sum.try_normalize()
                        .unwrap_or(n)
                        .clamp(V::NEG_ONE, V::ONE)
                        .to_array(),
                );
                if uv {
                    let q = (project(self.p[j]) - lo) / (hi - lo).max_element();
                    uvs.extend([
                        (i as f64 % grid + 0.025 + 0.95 * q.x) / grid,
                        ((i as f64 / grid).floor() + 0.025 + 0.95 * q.y) / grid,
                    ]);
                }
            }
            for tri in &triangles[offset..offset + f.len() - 2] {
                indices.extend(tri.map(|j| remap[j]))
            }
            offset += f.len() - 2;
        }
        let mut mesh = json!({"positions":positions,"normals":shading,"indices":indices});
        if uv {
            mesh["uvs"] = json!(uvs)
        }
        json!({"mesh":mesh})
    }
}
