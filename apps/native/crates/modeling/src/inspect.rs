use crate::{
    V,
    mesh::{bounds, edge, key, normal, pairs},
    spatial::Surface,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

pub fn section(s: &Surface, y: f64) -> Value {
    let mut segments = BTreeMap::new();
    let mut perimeter = 0.;
    let mut area = 0.;
    for i in 0..s.tris.len() {
        let f = s.tris[i];
        let mut points = vec![];
        for (a, b) in pairs(&f) {
            let (p, q) = (s.mesh.p[a], s.mesh.p[b]);
            if (p.y <= y) != (q.y <= y) {
                points.push((edge(a, b), p.lerp(q, (y - p.y) / (q.y - p.y)), p.y <= y))
            }
        }
        if points.len() != 2 {
            continue;
        }
        if !points[0].2 {
            points.swap(0, 1)
        }
        let [(a, p, _), (b, q, _)] = [points[0], points[1]];
        segments.insert(a, b);
        perimeter += p.distance(q);
        area += p.cross(q).y * 0.5;
    }
    let mut loops = 0;
    while let Some((&a, _)) = segments.first_key_value() {
        let mut v = a;
        while let Some(next) = segments.remove(&v) {
            v = next
        }
        if v == a {
            loops += 1
        }
    }
    json!({"y":y,"loops":loops,"area":area.abs(),"perimeter":perimeter})
}
pub fn features(s: &Surface) -> Value {
    let m = &s.mesh;
    let (lo, hi) = bounds(&m.p);
    let points: HashSet<_> = m.p.iter().copied().map(key).collect();
    let symmetry = [0, 1, 2].map(|axis| {
        m.p.iter().all(|&p| {
            let mut q = p;
            q[axis] = lo[axis] + hi[axis] - p[axis];
            points.contains(&key(q))
        })
    });
    let mut planes = HashSet::new();
    let mut cylinders = vec![];
    let mut sides: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for f in &m.faces {
        let n = normal(&m.p, f);
        planes.insert((key(n), (n.dot(m.p[f[0]]) * 1e8).round() as i64));
        for (a, b) in pairs(f) {
            let (p, q) = (m.p[a], m.p[b]);
            if (p.x - q.x).abs() < 1e-8 && (p.z - q.z).abs() < 1e-8 && p.y < q.y {
                sides
                    .entry((key(p)[1], key(q)[1]))
                    .or_default()
                    .push((p, q, n));
            }
        }
    }
    for row in sides.values().filter(|r| r.len() >= 6) {
        let (p, q, n) = row[0];
        let center = row.iter().map(|t| t.0).sum::<V>() / row.len() as f64;
        let radius = p.distance(center);
        if row
            .iter()
            .all(|t| (t.0.distance(center) - radius).abs() < 1e-7)
        {
            cylinders.push(
                json!({"center":(center+(q-p)*0.5).to_array(),"axis":[0,1,0],"radius":radius,
   "height":q.y-p.y,"kind":if (p-center).dot(n)>0.{"outer"}else{"bore"}}),
            )
        }
    }
    // Sample inward rays from triangle centroids. Report the first exit along
    // each normal, excluding the source plane and all hits behind the origin.
    let mut thickness = vec![];
    for i in (0..s.tris.len()).step_by(s.tris.len().div_ceil(64)) {
        let [a, b, c] = s.tri(i);
        let o = (a + b + c) / 3.;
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
            if det <= 0. {
                continue;
            }
            let t = (x - o).dot(n) / det;
            if t <= 1e-9 || t >= distance {
                continue;
            }
            let p = o + d * t - x;
            let a = p.cross(v).dot(n);
            let b = u.cross(p).dot(n);
            if a >= -1e-16 && b >= -1e-16 && a + b <= n.length_squared() + 1e-16 {
                distance = t
            }
        }
        if distance.is_finite() {
            thickness.push(distance)
        }
    }
    thickness.sort_by(f64::total_cmp);
    let wall=thickness.first().map(|t|json!({"min":t,"p01":thickness[thickness.len()/100],"median":thickness[thickness.len()/2],"samples":thickness.len()}));
    let count = cylinders.len();
    cylinders.truncate(8);
    json!({"planes":planes.len(),"cylinders":cylinders,"cylinderCount":count,"symmetry":symmetry,"wallThickness":wall})
}
