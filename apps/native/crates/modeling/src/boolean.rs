//! Boundary classification by successive plane partitions. Both operands
//! retain their own exact surface coordinates, including shared planar faces.
use crate::solid::Mode;
use crate::{
    MAX, Result, V,
    mesh::{Builder, Mesh, normal},
};

const EPS: f64 = 1e-9;
type Loop = Vec<V>;
struct Plane {
    n: V,
    origin: V,
}
impl Plane {
    fn distance(&self, p: V) -> f64 {
        self.n.dot(p - self.origin)
    }
    fn split(&self, p: &Loop) -> (Loop, Loop) {
        let mut outer = vec![];
        let mut inner = vec![];
        for (&v, &w) in p.iter().zip(p.iter().cycle().skip(1)) {
            let (a, b) = (self.distance(v), self.distance(w));
            if a >= -EPS {
                outer.push(v)
            }
            if a <= EPS {
                inner.push(v)
            }
            if (a > EPS && b < -EPS) || (a < -EPS && b > EPS) {
                let x = v + (w - v) * (a / (a - b));
                outer.push(x);
                inner.push(x)
            }
        }
        (outer, inner)
    }
}
fn direction(poly: &[V]) -> V {
    poly[1..]
        .windows(2)
        .map(|p| (p[0] - poly[0]).cross(p[1] - poly[0]))
        .sum::<V>()
        .normalize_or_zero()
}
fn polygons(m: &Mesh) -> Result<Vec<Loop>> {
    Ok(m.triangles()?
        .into_iter()
        .map(|t| t.map(|i| m.p[i]).to_vec())
        .collect())
}
struct Cell {
    plane: Plane,
    nodes: [Option<usize>; 2],
}
// Bound both fragment count and work even on pathological overlapping inputs.
fn spend(left: &mut usize, n: usize) -> Result<()> {
    *left = left
        .checked_sub(n)
        .ok_or("boolean partition budget exceeded")?;
    Ok(())
}
fn partition(polys: Vec<Loop>, left: &mut usize) -> Result<Vec<Cell>> {
    let mut tasks = vec![(polys, None::<(usize, usize)>)];
    let mut cells: Vec<Cell> = vec![];
    while let Some((mut polys, parent)) = tasks.pop() {
        if cells.len() > MAX {
            return Err("too many solid partitions".into());
        }
        let base = polys.pop().unwrap();
        let plane = Plane {
            n: direction(&base),
            origin: base[0],
        };
        let mut sides = [vec![], vec![]];
        for p in polys {
            spend(left, p.len())?;
            if p.iter().all(|&v| plane.distance(v).abs() <= EPS) {
                continue;
            }
            let (a, b) = plane.split(&p);
            for (i, q) in [a, b].into_iter().enumerate() {
                if q.len() >= 3 && direction(&q) != V::ZERO {
                    sides[i].push(q)
                }
            }
        }
        let index = cells.len();
        if let Some((k, j)) = parent {
            cells[k].nodes[j] = Some(index)
        }
        cells.push(Cell {
            plane,
            nodes: [None, None],
        });
        for (i, set) in sides.into_iter().enumerate() {
            if !set.is_empty() {
                tasks.push((set, Some((index, i))))
            }
        }
    }
    Ok(cells)
}
#[derive(Clone, Copy)]
enum Coplanar {
    Outward,
    Inward,
    AlwaysInside,
    AlwaysOutside,
}

fn retain(
    surface: Vec<Loop>,
    other: &[Cell],
    inside: bool,
    flip: bool,
    coplanar_rule: Coplanar,
    out: &mut Vec<Loop>,
    left: &mut usize,
) -> Result<()> {
    let mut work: Vec<_> = surface.into_iter().map(|p| (0, p)).collect();
    while let Some((i, p)) = work.pop() {
        spend(left, p.len())?;
        let cell = &other[i];
        let coplanar = p.iter().all(|&v| cell.plane.distance(v).abs() <= EPS);
        let (outer, inner) = if coplanar {
            // Sample just across the shared plane on the same side for both
            // operands. This assigns a coincident patch to only one operand.
            let same = direction(&p).dot(cell.plane.n) > 0.;
            let exterior = match coplanar_rule {
                Coplanar::Outward => same,
                Coplanar::Inward => !same,
                Coplanar::AlwaysInside => false,
                Coplanar::AlwaysOutside => true,
            };
            if exterior { (p, vec![]) } else { (vec![], p) }
        } else {
            cell.plane.split(&p)
        };
        for (j, mut q) in [outer, inner].into_iter().enumerate() {
            if q.len() < 3 || direction(&q) == V::ZERO {
                continue;
            }
            if let Some(child) = cell.nodes[j] {
                work.push((child, q))
            } else if inside == (j == 1) {
                if flip {
                    q.reverse()
                }
                out.push(q);
                if out.len() > MAX {
                    return Err("boolean exceeds triangle budget".into());
                }
            }
        }
    }
    Ok(())
}
fn stitch(polys: Vec<Loop>) -> Result<Mesh> {
    let mut b = Builder::default();
    for p in polys {
        b.face(p)
    }
    let mut mesh = b.mesh;
    mesh.budget()?;
    // A cut may split just one side of an edge. Include the same intermediate
    // vertices in both loops so later edits see a single manifold.
    let mut order: Vec<_> = (0..mesh.p.len()).collect();
    order.sort_by(|&a, &b| mesh.p[a].x.total_cmp(&mesh.p[b].x));
    let mut left = 12_000_000;
    for f in &mut mesh.faces {
        let mut ring = vec![];
        for (i, j) in crate::mesh::pairs(f) {
            ring.push(i);
            let (a, b) = (mesh.p[i], mesh.p[j]);
            let ab = b - a;
            let lo = order.partition_point(|&k| mesh.p[k].x < a.x.min(b.x) - EPS);
            let hi = order.partition_point(|&k| mesh.p[k].x <= a.x.max(b.x) + EPS);
            spend(&mut left, hi - lo)?;
            let mut extra = vec![];
            for &k in &order[lo..hi] {
                if k == i || k == j {
                    continue;
                }
                let p = mesh.p[k];
                let t = (p - a).dot(ab) / ab.length_squared();
                if t > 0. && t < 1. && p.distance_squared(a + t * ab) < EPS * EPS {
                    extra.push((t, k))
                }
            }
            extra.sort_by(|x, y| x.0.total_cmp(&y.0));
            ring.extend(extra.into_iter().map(|(_, k)| k));
        }
        *f = ring;
    }
    mesh.budget()?;
    mesh.adjacency()?;
    Ok(mesh)
}
pub fn combine(a: &Mesh, b: &Mesh, mode: &Mode) -> Result<Mesh> {
    let mut out = vec![];
    let mut left = 12_000_000;
    let (cut, intersect) = (matches!(mode, Mode::Cut), matches!(mode, Mode::Intersect));
    let (x, y) = (polygons(a)?, polygons(b)?);
    let first = partition(x.clone(), &mut left)?;
    let second = partition(y.clone(), &mut left)?;
    let (a_rule, b_rule) = if cut || intersect {
        (Coplanar::Inward, Coplanar::AlwaysOutside)
    } else {
        (Coplanar::Outward, Coplanar::AlwaysInside)
    };
    retain(x, &second, intersect, false, a_rule, &mut out, &mut left)?;
    retain(
        y,
        &first,
        intersect || cut,
        cut,
        b_rule,
        &mut out,
        &mut left,
    )?;
    stitch(out)
}

// Successive supporting planes produce a segmented fillet on convex edges.
pub fn bevel(m: &Mesh, edges: &str, width: f64, steps: usize) -> Result<Mesh> {
    let ns: Vec<_> = m.faces.iter().map(|f| normal(&m.p, f)).collect();
    if m.faces.len() > 512
        || m.faces
            .iter()
            .enumerate()
            .any(|(i, f)| m.p.iter().any(|&p| ns[i].dot(p - m.p[f[0]]) > EPS))
    {
        return Err("bevel a convex part before combining or bending it".into());
    }
    let mut faces: Vec<Loop> = m
        .faces
        .iter()
        .map(|f| f.iter().map(|&i| m.p[i]).collect())
        .collect();
    let mut cuts = 0;
    let mut work = 4_000_000;
    for ((i, j), [a, b]) in m.adjacency()? {
        let (p, q) = (m.p[i], m.p[j]);
        let (u, v) = (ns[a], ns[b]);
        let cos = u.dot(v);
        let vertical = (q - p).normalize().y.abs();
        if cos > 0.999999
            || !match edges {
                "vertical" => vertical > 0.999,
                "horizontal" => vertical < 0.001,
                "top_rim" => u.y.max(v.y) > 0.999,
                "bottom_rim" => u.y.min(v.y) < -0.999,
                "sharp" | "outer_rim" => cos < 0.8,
                "all" | "seam" => true,
                _ => false,
            }
        {
            continue;
        }
        let center = p - width * (u + v) / (1. + cos);
        let arc = cos.clamp(-1., 1.).acos();
        for k in 0..steps {
            let angle = arc * (k as f64 + 0.5) / steps as f64;
            let n = (u * (arc - angle).sin() + v * angle.sin()).normalize();
            let plane = Plane {
                n,
                origin: center + n * width * (arc / (2. * steps as f64)).cos(),
            };
            let mut next = vec![];
            let mut rim = vec![];
            for f in faces {
                spend(&mut work, f.len())?;
                let (_, mut kept) = plane.split(&f);
                kept.dedup_by(|a, b| a.distance(*b) < EPS);
                if kept.len() >= 3 {
                    rim.extend(
                        kept.iter()
                            .copied()
                            .filter(|&p| plane.distance(p).abs() < EPS),
                    );
                    next.push(kept);
                }
            }
            if rim.len() >= 3 {
                let c = rim.iter().sum::<V>() / rim.len() as f64;
                let x = n.any_orthonormal_vector();
                let y = n.cross(x);
                let theta = |p: V| (p - c).dot(y).atan2((p - c).dot(x));
                rim.sort_by(|&a, &b| theta(a).total_cmp(&theta(b)));
                rim.dedup_by(|a, b| a.distance(*b) < EPS);
                if rim.len() >= 3 {
                    next.push(rim);
                    cuts += 1
                }
            }
            faces = next;
        }
    }
    if cuts == 0 {
        return Err("no matching bevel edges".into());
    }
    stitch(faces)
}
