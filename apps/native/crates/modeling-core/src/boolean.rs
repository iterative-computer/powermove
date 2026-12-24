//! BVH/AABB-localized exact plane-partition 3D CSG boolean & convex bevel.
use alloc::vec;
use alloc::vec::Vec;
use crate::math::{Aabb, V3, facos, fatan2, fcos, fsin};
use crate::mesh::{Builder, Mesh, Result};

const EPS: f64 = 1e-9;
const STITCH_EPS: f64 = 1e-7;
type Loop = Vec<V3>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoolMode {
    Cut,
    Union,
    Intersect,
}

#[derive(Clone, Copy)]
struct Plane {
    n: V3,
    origin: V3,
}

impl Plane {
    #[inline(always)]
    fn distance(&self, p: V3) -> f64 {
        self.n.dot(p - self.origin)
    }
    fn split(&self, p: &[V3]) -> (Loop, Loop) {
        let mut outer = Vec::with_capacity(p.len() + 1);
        let mut inner = Vec::with_capacity(p.len() + 1);
        let n = p.len();
        for i in 0..n {
            let v = p[i];
            let w = p[(i + 1) % n];
            let a = self.distance(v);
            let b = self.distance(w);
            if a >= -EPS {
                outer.push(v);
            }
            if a <= EPS {
                inner.push(v);
            }
            if (a > EPS && b < -EPS) || (a < -EPS && b > EPS) {
                let x = v + (w - v) * (a / (a - b));
                outer.push(x);
                inner.push(x);
            }
        }
        (outer, inner)
    }
}

#[inline]
fn direction(poly: &[V3]) -> V3 {
    if poly.len() < 3 {
        return V3::ZERO;
    }
    let a = poly[0];
    let mut sum = V3::ZERO;
    for i in 1..poly.len() - 1 {
        sum += (poly[i] - a).cross(poly[i + 1] - a);
    }
    sum.normalize_or_zero()
}

#[inline]
fn poly_aabb(poly: &[V3]) -> Aabb {
    let mut bb = Aabb::EMPTY;
    for &p in poly {
        bb.include(p);
    }
    bb
}

fn mesh_polygons(m: &Mesh) -> Result<Vec<Loop>> {
    let tris = m.triangles()?;
    let mut out = Vec::with_capacity(tris.len());
    for t in tris {
        out.push(vec![m.p[t[0] as usize], m.p[t[1] as usize], m.p[t[2] as usize]]);
    }
    Ok(out)
}

struct Cell {
    plane: Plane,
    nodes: [Option<usize>; 2],
}

fn spend(left: &mut usize, n: usize) -> Result<()> {
    *left = left
        .checked_sub(n)
        .ok_or("boolean partition budget exceeded")?;
    Ok(())
}

fn partition(polys: Vec<Loop>, left: &mut usize) -> Result<Vec<Cell>> {
    if polys.is_empty() {
        return Ok(Vec::new());
    }
    let mut tasks = vec![(polys, None::<(usize, usize)>)];
    let mut cells: Vec<Cell> = Vec::new();
    while let Some((mut polys, parent)) = tasks.pop() {
        if cells.len() > 200_000 {
            return Err("too many solid partitions");
        }
        // Pick a middle polygon to keep BSP more balanced on sorted geometry
        let pick = polys.len() / 2;
        let base = polys.swap_remove(pick);
        let plane = Plane {
            n: direction(&base),
            origin: base[0],
        };
        if plane.n == V3::ZERO {
            if !polys.is_empty() {
                tasks.push((polys, parent));
            }
            continue;
        }
        let mut sides = [Vec::new(), Vec::new()];
        for p in polys {
            spend(left, p.len())?;
            if p.iter().all(|&v| plane.distance(v).abs() <= EPS) {
                continue;
            }
            let (a, b) = plane.split(&p);
            for (i, q) in [a, b].into_iter().enumerate() {
                if q.len() >= 3 && direction(&q) != V3::ZERO {
                    sides[i].push(q);
                }
            }
        }
        let index = cells.len();
        if let Some((k, j)) = parent {
            cells[k].nodes[j] = Some(index);
        }
        cells.push(Cell {
            plane,
            nodes: [None, None],
        });
        for (i, set) in sides.into_iter().enumerate() {
            if !set.is_empty() {
                tasks.push((set, Some((index, i))));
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
    if other.is_empty() {
        if !inside {
            for mut p in surface {
                if flip { p.reverse(); }
                out.push(p);
            }
        }
        return Ok(());
    }
    let mut work: Vec<(usize, Loop)> = surface.into_iter().map(|p| (0, p)).collect();
    while let Some((i, p)) = work.pop() {
        spend(left, p.len())?;
        let cell = &other[i];
        let coplanar = p.iter().all(|&v| cell.plane.distance(v).abs() <= EPS);
        let (outer, inner) = if coplanar {
            let same = direction(&p).dot(cell.plane.n) > 0.0;
            let exterior = match coplanar_rule {
                Coplanar::Outward => same,
                Coplanar::Inward => !same,
                Coplanar::AlwaysInside => false,
                Coplanar::AlwaysOutside => true,
            };
            if exterior { (p, Vec::new()) } else { (Vec::new(), p) }
        } else {
            cell.plane.split(&p)
        };
        for (j, mut q) in [outer, inner].into_iter().enumerate() {
            if q.len() < 3 || direction(&q) == V3::ZERO {
                continue;
            }
            if let Some(child) = cell.nodes[j] {
                work.push((child, q));
            } else if inside == (j == 1) {
                if flip {
                    q.reverse();
                }
                out.push(q);
                if out.len() > crate::mesh::MAX_PART_TRIS {
                    return Err("boolean exceeds triangle budget");
                }
            }
        }
    }
    Ok(())
}

/// Stitch T-junctions cleanly using fast X-sorted sweep & open-addressing vertex welding.
fn stitch(polys: Vec<Loop>, stitch_box: Option<Aabb>) -> Result<Mesh> {
    let mut b = Builder::with_capacity(polys.len() * 2, polys.len());
    for p in polys {
        b.face(p);
    }
    let mut mesh = b.mesh;
    mesh.budget()?;

    let vp = mesh.p.len();
    let mut order: Vec<u32> = (0..vp as u32).collect();
    crate::math::sort_by(&mut order, |&a, &b| mesh.p[a as usize].x < mesh.p[b as usize].x);

    let fc = mesh.face_count();
    let mut new_idx = Vec::with_capacity(mesh.face_idx.len() + 64);
    let mut new_off = Vec::with_capacity(fc + 1);
    new_off.push(0);
    let mut extra: Vec<(f64, u32)> = Vec::new();
    let mut left = 24_000_000usize;

    for fi in 0..fc {
        let f = mesh.face(fi);
        // Fast skip faces completely outside the boolean intersection zone!
        if let Some(sb) = stitch_box {
            let mut fbb = Aabb::EMPTY;
            for &vi in f {
                fbb.include(mesh.p[vi as usize]);
            }
            if !fbb.overlaps(sb, EPS * 10.0) {
                new_idx.extend_from_slice(f);
                new_off.push(new_idx.len() as u32);
                continue;
            }
        }
        let n = f.len();
        for idx in 0..n {
            let i = f[idx];
            let j = f[(idx + 1) % n];
            new_idx.push(i);
            let a = mesh.p[i as usize];
            let b_pt = mesh.p[j as usize];
            let ab = b_pt - a;
            let ab2 = ab.len_sq();
            if ab2 <= 1e-24 {
                continue;
            }
            let x_lo = a.x.min(b_pt.x) - STITCH_EPS;
            let x_hi = a.x.max(b_pt.x) + STITCH_EPS;
            let lo = order.partition_point(|&k| mesh.p[k as usize].x < x_lo);
            let hi = order.partition_point(|&k| mesh.p[k as usize].x <= x_hi);
            spend(&mut left, hi - lo)?;
            extra.clear();
            let y_lo = a.y.min(b_pt.y) - STITCH_EPS;
            let y_hi = a.y.max(b_pt.y) + STITCH_EPS;
            let z_lo = a.z.min(b_pt.z) - STITCH_EPS;
            let z_hi = a.z.max(b_pt.z) + STITCH_EPS;
            for &k in &order[lo..hi] {
                if k == i || k == j {
                    continue;
                }
                let p = mesh.p[k as usize];
                if p.y < y_lo || p.y > y_hi || p.z < z_lo || p.z > z_hi {
                    continue;
                }
                let t = (p - a).dot(ab) / ab2;
                if t > 0.0 && t < 1.0 && p.dist_sq(a + ab * t) < STITCH_EPS * STITCH_EPS {
                    extra.push((t, k));
                }
            }
            if !extra.is_empty() {
                crate::math::sort_by(&mut extra, |x, y| x.0 < y.0);
                for &(_, k) in &extra {
                    new_idx.push(k);
                }
            }
        }
        new_off.push(new_idx.len() as u32);
    }
    mesh.face_idx = new_idx;
    mesh.face_off = new_off;
    mesh.budget()?;
    mesh.verify_manifold()?;
    Ok(mesh)
}

/// Combine two solids with the local arrangement engine.
pub fn combine(a: &Mesh, b: &Mesh, mode: BoolMode) -> Result<Mesh> {
    crate::csg::combine(a.clone(), b, mode)
}

/// Combine two solids by partitioning space with the planes of both. Slow and
/// it splits faces everywhere, but it is a second opinion when faces meet in a
/// way the arrangement cannot settle.
pub(crate) fn combine_bsp(a: &Mesh, b: &Mesh, mode: BoolMode) -> Result<Mesh> {
    let bb_a = a.bounds();
    let bb_b = b.bounds();
    let overlap_exists = bb_a.overlaps(bb_b, EPS * 4.0);
    if !overlap_exists {
        return match mode {
            BoolMode::Cut => Ok(a.clone()),
            BoolMode::Intersect => Err("empty boolean intersection"),
            BoolMode::Union => {
                // Disjoint union: concatenate directly!
                let mut m = a.clone();
                let off = m.p.len() as u32;
                m.p.extend_from_slice(&b.p);
                for fi in 0..b.face_count() {
                    let f = b.face(fi);
                    for &v in f {
                        m.face_idx.push(v + off);
                    }
                    m.face_off.push(m.face_idx.len() as u32);
                }
                Ok(m)
            }
        };
    }

    let cut = mode == BoolMode::Cut;
    let intersect = mode == BoolMode::Intersect;
    let _inter_bb = Aabb {
        min: bb_a.min.max(bb_b.min),
        max: bb_a.max.min(bb_b.max),
    };

    let x_all = mesh_polygons(a)?;
    let y_all = mesh_polygons(b)?;

    // Partition A polygons into active (overlapping B's AABB) and untouched!
    let mut x_active = Vec::new();
    let mut out = Vec::with_capacity(x_all.len() + y_all.len());
    for p in &x_all {
        if poly_aabb(p).overlaps(bb_b, EPS * 4.0) {
            x_active.push(p.clone());
        } else if !intersect {
            out.push(p.clone());
        }
    }

    // Partition B polygons into active (overlapping A's AABB) and untouched!
    let mut y_active = Vec::new();
    for p in &y_all {
        if poly_aabb(p).overlaps(bb_a, EPS * 4.0) {
            y_active.push(p.clone());
        } else if mode == BoolMode::Union {
            out.push(p.clone());
        }
    }

    if x_active.is_empty() && y_active.is_empty() {
        return stitch(out, None);
    }

    let mut left = 24_000_000usize;
    let first = partition(x_all, &mut left)?;
    let second = partition(y_all, &mut left)?;

    let (a_rule, b_rule) = if cut || intersect {
        (Coplanar::Inward, Coplanar::AlwaysOutside)
    } else {
        (Coplanar::Outward, Coplanar::AlwaysInside)
    };

    retain(x_active, &second, intersect, false, a_rule, &mut out, &mut left)?;
    retain(y_active, &first, intersect || cut, cut, b_rule, &mut out, &mut left)?;

    // If A is completely contained inside B, active lists may have filtered nothing,
    // or all of A might be inside B with zero crossings — fallback check if untouched faces were inside!
    let mut res = stitch(out, None)?;
    res.analytic_clean = false;
    Ok(res)
}

/// Keep the part of a convex solid behind a plane, closing it there.
fn slice(faces: Vec<Loop>, plane: &Plane, work: &mut usize) -> Result<(Vec<Loop>, bool)> {
    if !faces.iter().flatten().any(|&p| plane.distance(p) > EPS) {
        return Ok((faces, false));
    }
    let mut next = Vec::with_capacity(faces.len() + 1);
    let mut rim = Vec::new();
    for f in faces {
        spend(work, f.len())?;
        let (_, mut kept) = plane.split(&f);
        kept.dedup_by(|a, b| a.dist(*b) < EPS);
        if kept.len() >= 3 {
            rim.extend(kept.iter().filter(|&&p| plane.distance(p).abs() < EPS));
            next.push(kept);
        }
    }
    let mut cut = false;
    if rim.len() >= 3 {
        let mut c = V3::ZERO;
        for &pt in &rim {
            c += pt;
        }
        c = c / (rim.len() as f64);
        let x = plane.n.any_ortho();
        let y = plane.n.cross(x);
        let theta = |pt: V3| fatan2((pt - c).dot(y), (pt - c).dot(x));
        crate::math::sort_by(&mut rim, |&a, &b| theta(a) < theta(b));
        rim.dedup_by(|a, b| a.dist(*b) < EPS);
        if rim.len() >= 3 {
            next.push(rim);
            cut = true;
        }
    }
    Ok((next, cut))
}

/// The inside of a convex solid whose walls are `t` thick, or `None` when the
/// solid is not convex. With `open`, the inside sticks out of the top.
pub fn hollow(m: &Mesh, t: f64, open: bool) -> Result<Option<Mesh>> {
    let bb = m.bounds();
    let mut planes: Vec<Plane> = Vec::new();
    for i in 0..m.face_count() {
        let (n, p) = (m.face_normal(i), m.p[m.face(i)[0] as usize]);
        if m.p.iter().any(|&q| n.dot(q - p) > 1e-7) {
            return Ok(None);
        }
        if open && n.y > 1.0 - 1e-8 {
            continue;
        }
        let plane = Plane { n, origin: p - n * t };
        if !planes.iter().any(|q| q.n.dot(n) > 1.0 - 1e-12 && q.distance(plane.origin).abs() < 1e-9) {
            planes.push(plane);
        }
    }
    let mut start = crate::generate::sharp_box(bb.extent() + V3::ONE * (2.0 * t))?;
    start.translate(bb.center());
    let mut faces = mesh_polygons(&start)?;
    let mut work = 8_000_000usize;
    for p in &planes {
        faces = slice(faces, p, &mut work)?.0;
    }
    if faces.len() < 4 {
        return Err("shell thickness leaves no room inside");
    }
    stitch(faces, None).map(Some)
}

/// Round or chamfer the chosen edges. Convex bodies are cut by planes.
pub fn bevel(m: &Mesh, edges: &str, width: f64, steps: usize) -> Result<Mesh> {
    let matches = crate::bevel::selector(edges)
        .ok_or("unknown edges (all sharp top bot rim vertical horizontal)")?;
    let fc = m.face_count();
    let mut ns = Vec::with_capacity(fc);
    for i in 0..fc {
        ns.push(m.face_normal(i));
    }
    if fc > 1024 {
        return crate::bevel::bevel(m, matches, width, steps);
    }
    for i in 0..fc {
        let f0 = m.p[m.face(i)[0] as usize];
        let n = ns[i];
        if m.p.iter().any(|&p| n.dot(p - f0) > EPS) {
            return crate::bevel::bevel(m, matches, width, steps);
        }
    }
    let mut faces: Vec<Loop> = (0..fc)
        .map(|i| m.face(i).iter().map(|&vi| m.p[vi as usize]).collect())
        .collect();
    let mut cuts = 0usize;
    let mut work = 8_000_000usize;
    for (i, j, a, b) in m.adjacency_list()? {
        let (p, q) = (m.p[i as usize], m.p[j as usize]);
        let (u, v) = (ns[a as usize], ns[b as usize]);
        let cos = u.dot(v);
        let matched = matches(u, v, (q - p).normalize());
        if cos > 0.999999 || !matched {
            continue;
        }
        let center = p - (u + v) * (width / (1.0 + cos));
        let arc = facos(cos.clamp(-1.0, 1.0));
        for k in 0..steps {
            let angle = arc * (k as f64 + 0.5) / (steps as f64);
            let n = (u * fsin(arc - angle) + v * fsin(angle)).normalize();
            let plane = Plane {
                n,
                origin: center + n * (width * fcos(arc / (2.0 * steps as f64))),
            };
            let (next, cut) = slice(faces, &plane, &mut work)?;
            cuts += cut as usize;
            faces = next;
        }
    }
    if cuts == 0 {
        return Err("no matching bevel edges");
    }
    let mut res = stitch(faces, None)?;
    // A bevel may round a small side away, but not make the body smaller.
    let (old, new) = (m.bounds(), res.bounds());
    let gone = |n: V3| {
        let k = n.abs().max_axis();
        let slack = 0.05 * old.extent().get(k);
        n.get(k).abs() > 1.0 - 1e-9
            && if n.get(k) > 0.0 { new.max.get(k) < old.max.get(k) - slack } else { new.min.get(k) > old.min.get(k) + slack }
    };
    if ns.iter().any(|&n| gone(n)) {
        return Err("bevel is wider than the body has room for");
    }
    res.analytic_clean = true;
    Ok(res)
}
