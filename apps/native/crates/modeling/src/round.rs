//! Edges that catch the light. No real part has a perfectly sharp edge, and
//! without the thin highlight along it two flat faces of one colour run together.
//!
//! Only the shading changes: close to a sharp outer edge the normals turn towards
//! the face across it. Every point stays on the surface it was on, so this works
//! for any mesh and never moves an outline.
use pm_modeling_core::math::V3;
use std::collections::HashMap;

pub struct Shaded {
    pub positions: Vec<V3>,
    pub normals: Vec<V3>,
    pub triangles: Vec<[u32; 3]>,
}

/// A sharp outer edge, seen from the smooth patch on one side of it.
struct Edge {
    ends: [V3; 2],
    /// Normals of the patch across the edge, at each end.
    across: [V3; 2],
    /// Along this side's face, away from the edge.
    inward: V3,
}

/// Faces that meet at more than this angle have an edge between them.
const SHARP: f64 = 0.92;
const CELLS: usize = 48;
/// Share of the width that cuts may be off by. The normals have settled by then.
const SLACK: f64 = 0.2;

fn segment_distance(p: V3, [a, b]: [V3; 2]) -> (f64, f64) {
    let d = b - a;
    let t = ((p - a).dot(d) / d.dot(d).max(1e-300)).clamp(0.0, 1.0);
    ((p - (a + d * t)).len(), t)
}

/// The part of a convex polygon where `side` is positive.
fn clip(poly: &[V3], side: impl Fn(V3) -> f64) -> Vec<V3> {
    let mut out = Vec::with_capacity(poly.len() + 1);
    for (i, &p) in poly.iter().enumerate() {
        let q = poly[(i + 1) % poly.len()];
        let (a, b) = (side(p), side(q));
        if a >= 0.0 {
            out.push(p);
        }
        if (a > 0.0 && b < 0.0) || (a < 0.0 && b > 0.0) {
            out.push(p + (q - p) * (a / (a - b)));
        }
    }
    out
}

fn area(poly: &[V3]) -> f64 {
    let fan = (2..poly.len()).fold(V3::ZERO, |s, i| {
        s + (poly[i - 1] - poly[0]).cross(poly[i] - poly[0])
    });
    fan.len() * 0.5
}

/// Edges of one patch, sorted into a grid over its two longest sides.
struct Grid {
    axes: [usize; 2],
    low: [f64; 2],
    scale: [f64; 2],
    cells: Vec<Vec<u32>>,
}

fn axis(v: V3, i: usize) -> f64 {
    [v.x, v.y, v.z][i]
}

impl Grid {
    fn new(edges: &[Edge]) -> Self {
        let ends = || edges.iter().flat_map(|e| e.ends);
        let span = [0, 1, 2].map(|i| {
            ends().fold((f64::MAX, f64::MIN), |(l, h), p| {
                (l.min(axis(p, i)), h.max(axis(p, i)))
            })
        });
        let mut order = [0, 1, 2];
        order.sort_by(|&a, &b| (span[b].1 - span[b].0).total_cmp(&(span[a].1 - span[a].0)));
        let axes = [order[0], order[1]];
        let mut grid = Self {
            axes,
            low: axes.map(|a| span[a].0),
            scale: axes.map(|a| CELLS as f64 / (span[a].1 - span[a].0).max(1e-12)),
            cells: vec![Vec::new(); CELLS * CELLS],
        };
        for (i, e) in edges.iter().enumerate() {
            let [x, y] = grid.range(&e.ends, 0.0);
            for c in y.flat_map(|y| x.clone().map(move |x| y * CELLS + x)) {
                grid.cells[c].push(i as u32);
            }
        }
        grid
    }

    fn range(&self, points: &[V3], margin: f64) -> [std::ops::RangeInclusive<usize>; 2] {
        [0, 1].map(|k| {
            let at = |v: f64| {
                ((v - self.low[k]) * self.scale[k]).clamp(0.0, CELLS as f64 - 1.0) as usize
            };
            let (l, h) = points.iter().fold((f64::MAX, f64::MIN), |(l, h), &p| {
                (l.min(axis(p, self.axes[k])), h.max(axis(p, self.axes[k])))
            });
            at(l - margin)..=at(h + margin)
        })
    }
}

/// Turn the normals within `width` of every sharp outer edge.
pub fn soften_edges(
    positions: &[V3],
    normals: &[V3],
    triangles: &[[u32; 3]],
    width: f64,
) -> Shaded {
    let mut out = Shaded {
        positions: positions.to_vec(),
        normals: normals.to_vec(),
        triangles: Vec::with_capacity(triangles.len() * 2),
    };
    let mut spots: HashMap<[u64; 3], u32> = HashMap::with_capacity(positions.len());
    let spot: Vec<u32> = positions
        .iter()
        .map(|p| {
            let next = spots.len() as u32;
            // Adding zero makes one key of both zeros.
            *spots
                .entry([p.x, p.y, p.z].map(|c| (c + 0.0).to_bits()))
                .or_insert(next)
        })
        .collect();
    let mut sides: HashMap<(u32, u32), Vec<(u32, u8)>> =
        HashMap::with_capacity(triangles.len() * 2);
    for (t, tri) in triangles.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (spot[tri[k] as usize], spot[tri[(k + 1) % 3] as usize]);
            sides
                .entry((a.min(b), a.max(b)))
                .or_default()
                .push((t as u32, k as u8));
        }
    }
    let corner = |t: u32, k: u8| triangles[t as usize][k as usize % 3] as usize;
    let face: Vec<V3> = triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| positions[i as usize]);
            (b - a).cross(c - a).normalize_or_zero()
        })
        .collect();

    // Triangles joined over smooth edges form one patch.
    let mut patch: Vec<u32> = (0..triangles.len() as u32).collect();
    fn root(patch: &mut [u32], mut i: u32) -> u32 {
        while patch[i as usize] != i {
            patch[i as usize] = patch[patch[i as usize] as usize];
            i = patch[i as usize];
        }
        i
    }
    let mut sharp = Vec::new();
    for pair in sides.values() {
        let &[(s, i), (t, j)] = &pair[..] else {
            continue;
        };
        // The two run along the edge in opposite directions.
        let ends = [
            (corner(s, i), corner(t, j + 1)),
            (corner(s, i + 1), corner(t, j)),
        ];
        if ends
            .iter()
            .all(|&(a, b)| normals[a].dot(normals[b]) > SHARP)
        {
            let (a, b) = (root(&mut patch, s), root(&mut patch, t));
            patch[a as usize] = b;
        } else if face[s as usize].dot(positions[corner(t, j + 2)] - positions[ends[0].0]) < 0.0 {
            sharp.push((s, t, ends));
        }
    }
    // A nick smaller than the highlight should not get one of its own. Edges
    // that share a corner belong together, and are judged by their joint reach.
    let mut group: HashMap<u32, u32> = HashMap::new();
    fn head(group: &mut HashMap<u32, u32>, mut i: u32) -> u32 {
        while let Some(&up) = group.get(&i).filter(|&&up| up != i) {
            i = up;
        }
        i
    }
    for (_, _, e) in &sharp {
        let (a, b) = (
            head(&mut group, spot[e[0].0]),
            head(&mut group, spot[e[1].0]),
        );
        group.insert(a.max(b), a.min(b));
        group.entry(a.min(b)).or_insert(a.min(b));
    }
    let mut reach: HashMap<u32, (V3, V3)> = HashMap::new();
    for i in sharp.iter().flat_map(|e| [e.2[0].0, e.2[1].0]) {
        let q = positions[i];
        let r = reach.entry(head(&mut group, spot[i])).or_insert((q, q));
        *r = (r.0.min(q), r.1.max(q));
    }
    sharp.retain(|e| {
        let (low, high) = reach[&head(&mut group, spot[e.2[0].0])];
        (high - low).len() > width * 3.0
    });
    let mut edges: HashMap<u32, Vec<Edge>> = HashMap::new();
    // In a fixed order, so that every run gives the same mesh.
    sharp.sort_by_key(|&(s, t, e)| (s.min(t), s.max(t), e[0].0.min(e[1].0)));
    for (s, t, e) in sharp {
        let ends = e.map(|(a, _)| positions[a]);
        let along = ends[1] - ends[0];
        for (own, inward, across) in [
            (s, face[s as usize].cross(along), e.map(|(_, b)| normals[b])),
            (t, along.cross(face[t as usize]), e.map(|(a, _)| normals[a])),
        ] {
            let own = root(&mut patch, own);
            edges.entry(own).or_default().push(Edge {
                ends,
                across,
                inward: inward.normalize_or_zero(),
            });
        }
    }
    let grids: HashMap<u32, (Vec<Edge>, Grid)> = edges
        .into_iter()
        .map(|(k, e)| {
            (k, {
                let g = Grid::new(&e);
                (e, g)
            })
        })
        .collect();

    let mut near: Vec<u32> = Vec::new();
    for (t, tri) in triangles.iter().enumerate() {
        let points = tri.map(|i| positions[i as usize]);
        let up = face[t];
        let own = root(&mut patch, t as u32);
        near.clear();
        if let Some((edges, grid)) = grids.get(&own) {
            let [x, y] = grid.range(&points, width);
            for c in y.flat_map(|y| x.clone().map(move |x| y * CELLS + x)) {
                near.extend_from_slice(&grid.cells[c]);
            }
            near.sort_unstable();
            near.dedup();
            let mut polys = vec![points.to_vec()];
            near.retain(|&i| {
                let e = &edges[i as usize];
                let along = (e.ends[1] - e.ends[0]).normalize_or_zero();
                let long = (e.ends[1] - e.ends[0]).len();
                let level = (e.inward - up * up.dot(e.inward)).normalize_or_zero();
                let (off, on) = (
                    |p: V3| (p - e.ends[0]).dot(level),
                    |p: V3| (p - e.ends[0]).dot(along),
                );
                // Most edges in the grid cells are nowhere near this shape.
                let far = |poly: &[V3]| {
                    let range = |f: &dyn Fn(V3) -> f64| {
                        poly.iter().fold((f64::MAX, f64::MIN), |(l, h), &p| {
                            (l.min(f(p)), h.max(f(p)))
                        })
                    };
                    let ((a, b), (c, d)) = (range(&off), range(&on));
                    a >= width || b <= -width || c >= long + width || d <= -width
                };
                if far(&points) || polys.iter().all(|p| far(p)) {
                    return false;
                }
                let mut used = false;
                let mut next = Vec::with_capacity(polys.len() + 1);
                for poly in polys.drain(..) {
                    if far(&poly) {
                        next.push(poly);
                        continue;
                    }
                    let mut zone = clip(&poly, |p| width - off(p));
                    for side in [&|p| off(p) + width, &|p| on(p) + width, &|p| {
                        long + width - on(p)
                    }] as [&dyn Fn(V3) -> f64; 3]
                    {
                        zone = clip(&zone, side);
                    }
                    if zone.len() < 3 || area(&zone) < 1e-9 * width * width {
                        next.push(poly);
                        continue;
                    }
                    used = true;
                    // The next piece of a round rim asks for almost the same cut.
                    // Slivers are slow to trace and shade badly, so leave it be.
                    let reach = poly
                        .iter()
                        .map(|&p| off(p) - width)
                        .fold((0.0, 0.0), |(l, h): (f64, f64), d| (l.min(d), h.max(d)));
                    if -reach.0 < SLACK * width || reach.1 < SLACK * width {
                        next.push(poly);
                        continue;
                    }
                    for part in [
                        clip(&poly, |p| width - off(p)),
                        clip(&poly, |p| off(p) - width),
                    ] {
                        if part.len() > 2 && area(&part) > 1e-12 * width * width {
                            next.push(part);
                        }
                    }
                }
                polys = next;
                used
            });
            if !near.is_empty() {
                let [a, b, c] = points;
                let whole = (b - a).cross(c - a).dot(up);
                let normal = |p: V3| {
                    let (u, v) = (
                        (c - b).cross(p - b).dot(up) / whole,
                        (a - c).cross(p - c).dot(up) / whole,
                    );
                    let [na, nb, nc] = tri.map(|i| normals[i as usize]);
                    let base = (na * u + nb * v + nc * (1.0 - u - v)).normalize_or_zero();
                    // Pieces of one long edge count once, by the closest.
                    let mut pulls: Vec<(V3, f64)> = Vec::new();
                    for e in near.iter().map(|&i| &edges[i as usize]) {
                        let (d, t) = segment_distance(p, e.ends);
                        let pull = (1.0 - d / width - SLACK) / (1.0 - SLACK);
                        if pull > 0.0 {
                            let to =
                                (e.across[0] * (1.0 - t) + e.across[1] * t).normalize_or_zero();
                            match pulls.iter_mut().find(|q| q.0.dot(to) > 0.8) {
                                Some(q) if q.1 >= pull => {}
                                Some(q) => *q = (to, pull),
                                None => pulls.push((to, pull)),
                            }
                        }
                    }
                    pulls
                        .iter()
                        .fold(base, |n, &(to, pull)| n + to * pull)
                        .normalize_or_zero()
                };
                for poly in &polys {
                    let first = out.positions.len() as u32;
                    for &p in poly {
                        out.positions.push(p);
                        out.normals.push(normal(p));
                    }
                    out.triangles
                        .extend((2..poly.len() as u32).map(|i| [first, first + i - 1, first + i]));
                }
                continue;
            }
        }
        out.triangles.push(*tri);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn softened(script: &str, width: f64) -> (Shaded, f64) {
        let scene = pm_modeling_core::dsl::eval_dsl(script, true).unwrap();
        let baked = &scene.meshes[0].baked;
        let v = |a: &Vec<[f32; 3]>| {
            a.iter()
                .map(|p| V3::new(p[0] as f64, p[1] as f64, p[2] as f64))
                .collect::<Vec<_>>()
        };
        let triangles: Vec<[u32; 3]> = baked
            .indices
            .chunks_exact(3)
            .map(|t| [t[0], t[1], t[2]])
            .collect();
        let (p, n) = (v(&baked.positions), v(&baked.normals));
        let total = triangles
            .iter()
            .map(|t| area(&t.map(|i| p[i as usize])))
            .sum();
        (soften_edges(&p, &n, &triangles, width), total)
    }

    #[test]
    fn a_box_keeps_its_faces_and_turns_its_edges() {
        let (s, total) = softened("B(2)", 0.1);
        let covered: f64 = s
            .triangles
            .iter()
            .map(|t| area(&t.map(|i| s.positions[i as usize])))
            .sum();
        assert!((covered - total).abs() < 1e-9, "{covered} {total}");
        let used: Vec<usize> = s.triangles.iter().flatten().map(|&i| i as usize).collect();
        for i in used {
            let (p, n) = (s.positions[i], s.normals[i]);
            let flat = [p.x, p.y, p.z].map(|c| c.abs() > 0.9 + 1e-9);
            let turned = [n.x, n.y, n.z].map(|c| c.abs() > 1e-9);
            assert_eq!(flat, turned, "{p:?} {n:?}");
            // Both faces at an edge agree, so the highlight runs over it.
            if [p.x, p.y].iter().all(|c| c.abs() > 1.0 - 1e-9) {
                assert!((n.x.abs() - n.y.abs()).abs() < 1e-9, "{p:?} {n:?}");
            }
        }
    }

    #[test]
    fn a_turned_corner_never_reaches_far_across_a_face() {
        // The wall of a hole points at its axis, but for a thin band at each rim.
        for sides in [12, 24, 48, 64] {
            let (s, _) = softened(&format!("B(8,1,8)-C(2,0,{sides})"), 0.05);
            for t in &s.triangles {
                let p = t.map(|i| s.positions[i as usize]);
                let n = t.map(|i| s.normals[i as usize]);
                let upright = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero().y.abs() < 0.1;
                if upright && p.iter().all(|p| p.x.hypot(p.z) < 2.001) {
                    let turned = n.iter().any(|n| n.y.abs() > 0.01);
                    let low = p.iter().map(|p| p.y.abs()).fold(f64::MAX, f64::min);
                    assert!(!turned || low > 0.449, "{sides} {p:?} {n:?}");
                    for (p, n) in p.iter().zip(n) {
                        assert!(n.x * p.x + n.z * p.z < 0.0, "{sides} {p:?} {n:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn round_rims_do_not_shatter() {
        for script in [
            "B(8,1,8)-C(2,0,96)",
            "G(40,4,12,8)-C(22,0,48)rad(6,45)",
            "C(3,1,128)",
        ] {
            let (whole, _) = softened(script, 1e-7);
            let (soft, _) = softened(script, 0.05);
            assert!(
                soft.triangles.len() < whole.triangles.len() * 5,
                "{script} {} {}",
                whole.triangles.len(),
                soft.triangles.len()
            );
        }
    }

    #[test]
    fn a_nick_smaller_than_the_highlight_gets_none() {
        let top = |script: &str| {
            let (s, _) = softened(script, 0.1);
            s.triangles
                .iter()
                .flatten()
                .map(|&i| i as usize)
                .filter(|&i| {
                    s.positions[i].x.hypot(s.positions[i].z) < 0.5 && s.positions[i].y > 0.499
                })
                .all(|i| s.normals[i].y > 0.999 || s.normals[i].y < 1e-3)
        };
        assert!(top("B(6,1,6)-C(.05,.2,8)@,.5,"));
        assert!(!top("B(6,1,6)-C(.4,.2,24)@,.5,"));
    }

    #[test]
    fn inner_corners_and_smooth_surfaces_stay_as_they_are() {
        let (ball, _) = softened("S(1,48)", 0.05);
        assert_eq!(
            ball.triangles.len(),
            softened("S(1,48)", 1e-9).0.triangles.len()
        );
        // Where the post meets the plate the corner stays crisp.
        let (s, _) = softened("B(6,1,6)+C(1,2,32)@,1,", 0.1);
        for (p, n) in s
            .triangles
            .iter()
            .flatten()
            .map(|&i| (s.positions[i as usize], s.normals[i as usize]))
        {
            if (p.y - 0.5).abs() < 1e-6 && p.x.hypot(p.z) < 1.2 {
                assert!(n.y > 0.999 || n.y.abs() < 1e-3, "{p:?} {n:?}");
            }
        }
    }
}
