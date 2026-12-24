//! Triangles: the basic shapes, grids, strands, solids and surface samples.
use crate::tape::fold;

pub type P3 = [f32; 3];
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geo {
    pub positions: Vec<P3>,
    pub normals: Vec<P3>,
    pub uvs: Vec<[f32; 2]>,
    pub triangles: Vec<[u32; 3]>,
    /// The strand or copy each vertex belongs to; empty when there is one.
    pub item: Vec<f32>,
}

pub fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn mul(a: P3, k: f32) -> P3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
pub fn dot(a: P3, b: P3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: P3, b: P3) -> P3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn unit(a: P3) -> P3 {
    let l = dot(a, a).sqrt();
    if l > 1e-20 { mul(a, 1. / l) } else { [0.; 3] }
}

/// Rotation (radians, about X then Y then Z), size and place, row-major 3x4.
pub fn matrix(at: P3, rot: P3, size: P3) -> [f32; 12] {
    let ((sx, cx), (sy, cy), (sz, cz)) = (rot[0].sin_cos(), rot[1].sin_cos(), rot[2].sin_cos());
    [
        cz * cy * size[0], (cz * sy * sx - sz * cx) * size[1], (cz * sy * cx + sz * sx) * size[2], at[0],
        sz * cy * size[0], (sz * sy * sx + cz * cx) * size[1], (sz * sy * cx - cz * sx) * size[2], at[1],
        -sy * size[0], cy * sx * size[1], cy * cx * size[2], at[2],
    ]
}
/// `b`, then `a`.
pub fn after(a: &[f32; 12], b: &[f32; 12]) -> [f32; 12] {
    std::array::from_fn(|k| {
        let (r, c) = (k / 4 * 4, k % 4);
        a[r] * b[c] + a[r + 1] * b[4 + c] + a[r + 2] * b[8 + c] + if c == 3 { a[r + 3] } else { 0. }
    })
}
/// Turns the shape's up (Y) toward `dir`.
pub fn aimed(at: P3, dir: P3, size: P3) -> [f32; 12] {
    let y = match unit(dir) {
        [0., 0., 0.] => [0., 1., 0.],
        d => d,
    };
    let x = unit(cross(y, if y[2].abs() < 0.9 { [0., 0., 1.] } else { [1., 0., 0.] }));
    let z = cross(x, y);
    [
        x[0] * size[0], y[0] * size[1], z[0] * size[2], at[0],
        x[1] * size[0], y[1] * size[1], z[1] * size[2], at[1],
        x[2] * size[0], y[2] * size[1], z[2] * size[2], at[2],
    ]
}
pub fn place(m: &[f32; 12], p: P3) -> P3 {
    [
        m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
        m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
        m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
    ]
}
/// Normals turn by the cofactors, which also holds for uneven sizes.
pub fn turn(m: &[f32; 12], n: P3) -> P3 {
    let c = |a: usize, b: usize| [m[a], m[a + 4], m[a + 8], m[b], m[b + 4], m[b + 8]];
    let k = |v: [f32; 6]| cross([v[0], v[1], v[2]], [v[3], v[4], v[5]]);
    let (x, y, z) = (k(c(1, 2)), k(c(2, 0)), k(c(0, 1)));
    let flip = if dot([m[0], m[4], m[8]], x) < 0. { -1. } else { 1. };
    unit(mul(add(add(mul(x, n[0]), mul(y, n[1])), mul(z, n[2])), flip))
}

impl Geo {
    pub fn vertex(&mut self, p: P3, n: P3, uv: [f32; 2]) -> u32 {
        self.positions.push(p);
        self.normals.push(n);
        self.uvs.push(uv);
        (self.positions.len() - 1) as u32
    }
    pub fn bounds(&self) -> Option<(P3, P3)> {
        let mut it = self.positions.iter();
        let first = *it.next()?;
        Some(it.fold((first, first), |(lo, hi), p| {
            (std::array::from_fn(|i| lo[i].min(p[i])), std::array::from_fn(|i| hi[i].max(p[i])))
        }))
    }
    pub fn moved(&self, m: &[f32; 12]) -> Geo {
        let mut out = self.clone();
        out.positions.iter_mut().for_each(|p| *p = place(m, *p));
        out.normals.iter_mut().for_each(|n| *n = turn(m, *n));
        out
    }
    /// Area-weighted corner normals, welding vertices that share a place.
    pub fn smooth(&mut self) {
        let mut sum = std::collections::HashMap::<[u32; 3], P3>::with_capacity(self.positions.len());
        let key = |p: P3| p.map(|v| (v + 0.).to_bits());
        let mut own = vec![[0f32; 3]; self.positions.len()];
        for t in &self.triangles {
            let [a, b, c] = t.map(|i| self.positions[i as usize]);
            let n = cross(sub(b, a), sub(c, a));
            for i in t {
                own[*i as usize] = add(own[*i as usize], n);
            }
        }
        for (p, n) in self.positions.iter().zip(&own) {
            let e = sum.entry(key(*p)).or_default();
            // Hard corners keep their own direction.
            *e = add(*e, *n);
        }
        for i in 0..self.positions.len() {
            let (mine, shared) = (unit(own[i]), unit(sum[&key(self.positions[i])]));
            self.normals[i] = if dot(mine, shared) > 0.7 { shared } else { mine };
        }
    }

    pub fn boxed(w: f32, h: f32, d: f32, r: f32, n: usize) -> Geo {
        let mut g = Geo::default();
        let half = [w / 2., h / 2., d / 2.];
        let r = r.clamp(0., half[0].min(half[1]).min(half[2]));
        // Each face is a grid; rounding pulls its rim onto the corner arcs.
        let steps = if r > 0. { 2 * n.clamp(2, 16) + 1 } else { n.max(1) };
        for axis in 0..3 {
            for side in [1f32, -1.] {
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let first = g.positions.len() as u32;
                let line = |k: usize, half: f32| {
                    if r > 0. {
                        let m = steps / 2;
                        let a = |q: f32| (q * std::f32::consts::FRAC_PI_4).tan();
                        if k <= m { -(half - r) - r * a(1. - k as f32 / m as f32) } else { half - r + r * a((k - m - 1) as f32 / m as f32) }
                    } else {
                        half * (2. * k as f32 / steps as f32 - 1.)
                    }
                };
                for j in 0..=steps {
                    for i in 0..=steps {
                        let mut p = [0.; 3];
                        p[axis] = side * half[axis];
                        p[u] = line(i, half[u]);
                        p[v] = line(j, half[v]);
                        let mut normal = [0.; 3];
                        normal[axis] = side;
                        if r > 0. {
                            let core: P3 = std::array::from_fn(|k| p[k].clamp(-(half[k] - r), half[k] - r));
                            normal = unit(sub(p, core));
                            p = add(core, mul(normal, r));
                        }
                        let s = if side > 0. { i as f32 } else { (steps - i) as f32 };
                        g.vertex(p, normal, [s / steps as f32, j as f32 / steps as f32]);
                    }
                }
                g.grid(first, steps + 1, steps + 1, side > 0.);
            }
        }
        g
    }
    fn grid(&mut self, first: u32, w: usize, h: usize, flip: bool) {
        for j in 0..h - 1 {
            for i in 0..w - 1 {
                let a = first + (j * w + i) as u32;
                let (b, c, d) = (a + 1, a + w as u32, a + w as u32 + 1);
                if flip {
                    self.triangles.extend([[a, b, d], [a, d, c]]);
                } else {
                    self.triangles.extend([[a, d, b], [a, c, d]]);
                }
            }
        }
    }
    /// Turn a profile of (radius, height, radial normal, height normal) about Y.
    pub fn turned(profile: &[[f32; 4]], sides: usize) -> Geo {
        let mut g = Geo::default();
        let rows = profile.len();
        for (j, [r, y, nr, ny]) in profile.iter().enumerate() {
            for i in 0..=sides {
                let u = i as f32 / sides as f32;
                let (s, c) = ((i % sides) as f32 / sides as f32 * std::f32::consts::TAU).sin_cos();
                g.vertex([r * s, *y, r * c], unit([nr * s, *ny, nr * c]), [u, j as f32 / (rows - 1).max(1) as f32]);
            }
        }
        g.grid(0, sides + 1, rows, true);
        let p = &g.positions;
        g.triangles = std::mem::take(&mut g.triangles)
            .into_iter()
            .filter(|t| {
                let [a, b, c] = t.map(|i| p[i as usize]);
                let n = cross(sub(b, a), sub(c, a));
                dot(n, n) > 0.
            })
            .collect();
        g
    }
    pub fn ball(r: f32, n: usize) -> Geo {
        let rows = (n / 2).max(4);
        let profile: Vec<_> = (0..=rows)
            .map(|j| {
                let a = std::f32::consts::PI * (j as f32 / rows as f32 - 0.5);
                let c = if j == 0 || j == rows { 0. } else { a.cos() };
                [r * c, r * a.sin(), a.cos(), a.sin()]
            })
            .collect();
        Geo::turned(&profile, n)
    }
    /// The plainest ball there is, for thousands of tiny ones.
    pub fn dot(r: f32) -> Geo {
        Geo::turned(&[[0., -r, 0., -1.], [r, 0., 1., 0.], [0., r, 0., 1.]], 4)
    }
    pub fn tapered(bottom: f32, top: f32, h: f32, sides: usize) -> Geo {
        let slope = (bottom - top) / h.max(1e-9);
        let y = h / 2.;
        Geo::turned(
            &[[0., -y, 0., -1.], [bottom, -y, 0., -1.], [bottom, -y, 1., slope], [top, y, 1., slope], [top, y, 0., 1.], [0., y, 0., 1.]],
            sides,
        )
    }
    pub fn capsule(r: f32, h: f32, n: usize) -> Geo {
        let k = (n / 4).max(3);
        let body = (h / 2. - r).max(0.);
        let mut profile = Vec::new();
        for (sign, from) in [(-1., -0.5f32), (1., 0.)] {
            for j in 0..=k {
                let a = std::f32::consts::PI * (from + 0.5 * j as f32 / k as f32);
                let end = (sign < 0. && j == 0) || (sign > 0. && j == k);
                profile.push([if end { 0. } else { r * a.cos() }, sign * body + r * a.sin(), a.cos(), a.sin()]);
            }
        }
        Geo::turned(&profile, n)
    }
    pub fn ring(big: f32, small: f32, n: usize) -> Geo {
        let k = (n / 2).max(6);
        let profile: Vec<_> = (0..=k)
            .map(|j| {
                let (s, c) = ((j % k) as f32 / k as f32 * std::f32::consts::TAU).sin_cos();
                [big + small * c, small * s, c, s]
            })
            .collect();
        Geo::turned(&profile, n)
    }
    /// Points of a turned outline, [radius, height], smoothed where it bends gently.
    pub fn lathe(points: &[[f32; 2]], sides: usize) -> Geo {
        let normal = |a: [f32; 2], b: [f32; 2]| {
            let (r, y) = (b[1] - a[1], a[0] - b[0]);
            let l = (r * r + y * y).sqrt().max(1e-20);
            [r / l, y / l]
        };
        let mut profile = Vec::new();
        for k in 0..points.len() {
            let before = (k > 0).then(|| normal(points[k - 1], points[k]));
            let after = (k + 1 < points.len()).then(|| normal(points[k], points[k + 1]));
            let p = points[k];
            match (before, after) {
                (Some(a), Some(b)) if a[0] * b[0] + a[1] * b[1] > 0.6 => profile.push([p[0], p[1], a[0] + b[0], a[1] + b[1]]),
                (a, b) => a.into_iter().chain(b).for_each(|n| profile.push([p[0], p[1], n[0], n[1]])),
            }
        }
        let mut g = Geo::turned(&profile, sides);
        let (mut volume, tri) = (0f64, &g.triangles);
        for t in tri {
            let [a, b, c] = t.map(|i| g.positions[i as usize]);
            volume += f64::from(dot(a, cross(b, c)));
        }
        if volume < 0. {
            g.triangles.iter_mut().for_each(|t| t.swap(1, 2));
            g.normals.iter_mut().for_each(|n| *n = mul(*n, -1.));
        }
        g
    }
    /// An outline in X and Y pushed `depth` along Z, corners kept hard.
    pub fn prism(points: &[[f32; 2]], depth: f32) -> Option<Geo> {
        let mut pts = points.to_vec();
        if pts.first() == pts.last() {
            pts.pop();
        }
        let area: f32 = (0..pts.len()).map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            a[0] * b[1] - a[1] * b[0]
        }).sum();
        if pts.len() < 3 || area == 0. {
            return None;
        }
        if area < 0. {
            pts.reverse();
        }
        let faces = ears(&pts)?;
        let mut g = Geo::default();
        for z in [depth / 2., -depth / 2.] {
            let first = g.positions.len() as u32;
            for p in &pts {
                g.vertex([p[0], p[1], z], [0., 0., z.signum()], *p);
            }
            for t in &faces {
                let [a, b, c] = t.map(|i| first + i as u32);
                g.triangles.push(if z > 0. { [a, b, c] } else { [a, c, b] });
            }
        }
        for i in 0..pts.len() {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            let n = unit([b[1] - a[1], a[0] - b[0], 0.]);
            let z = depth / 2.;
            let k = [([a[0], a[1], z], [0., 0.]), ([a[0], a[1], -z], [0., 1.]), ([b[0], b[1], -z], [1., 1.]), ([b[0], b[1], z], [1., 0.])]
                .map(|(p, uv)| g.vertex(p, n, uv));
            g.triangles.extend([[k[0], k[1], k[2]], [k[0], k[2], k[3]]]);
        }
        Some(g)
    }

    /// A sheet of `w` by `h` points, sealed where its opposite edges meet.
    pub fn sheet(points: &[f32], w: usize, h: usize) -> Geo {
        let mut g = Geo::default();
        g.positions = points.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
        g.uvs = (0..w * h).map(|k| [(k % w) as f32 / (w - 1).max(1) as f32, (k / w) as f32 / (h - 1).max(1) as f32]).collect();
        let at = |i: usize, j: usize| points_at(&g.positions, w, i, j);
        let (lo, hi) = g.bounds().unwrap_or_default();
        let near = dot(sub(hi, lo), sub(hi, lo)).sqrt() * 1e-4;
        let same = |a: P3, b: P3| dot(sub(a, b), sub(a, b)).sqrt() <= near;
        let round = w > 3 && (0..h).all(|j| same(at(0, j), at(w - 1, j)));
        let loops = h > 3 && (0..w).all(|i| same(at(i, 0), at(i, h - 1)));
        let around = |k: usize, n: usize, wrap: bool| -> (usize, usize) {
            if wrap && (k == 0 || k == n - 1) { (n - 2, 1) } else { (k.saturating_sub(1), (k + 1).min(n - 1)) }
        };
        let mut normals = vec![[0f32; 3]; w * h];
        rows(&mut normals, w, |j, row| {
            let (b, t) = around(j, h, loops);
            for (i, n) in row.iter_mut().enumerate() {
                let (l, r) = around(i, w, round);
                *n = unit(cross(sub(at(i, t), at(i, b)), sub(at(r, j), at(l, j))));
            }
        });
        // A pole has no direction of its own; borrow the row beside it.
        for (row, beside) in [(0, 1), (h - 1, h.saturating_sub(2))] {
            if h > 2 && (0..w).all(|i| same(at(i, row), at(0, row))) {
                let sum = (0..w - 1).fold([0.; 3], |s, i| add(s, normals[beside * w + i]));
                (0..w).for_each(|i| normals[row * w + i] = unit(sum));
            }
        }
        g.normals = normals;
        g.triangles.reserve(2 * w * h);
        g.grid(0, w, h, false);
        g
    }

    /// Tubes through `seg + 1` points each; `radius` is per point.
    pub fn strands(points: &[f32], radius: &[f32], count: usize, seg: usize, sides: usize) -> Geo {
        let rings = seg + 1;
        let per = rings * (sides + 1);
        let mut g = Geo {
            positions: vec![[0.; 3]; count * per],
            normals: vec![[0.; 3]; count * per],
            uvs: vec![[0.; 2]; count * per],
            triangles: vec![[0; 3]; count * seg * sides * 2],
            item: vec![0.; count * per],
        };
        let circle: Vec<_> = (0..=sides).map(|k| ((k % sides) as f32 / sides as f32 * std::f32::consts::TAU).sin_cos()).collect();
        let work = count * per;
        let cores = if work < 50_000 { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get().min(8)) };
        let each = count.div_ceil(cores).max(1);
        std::thread::scope(|scope| {
            let parts = g.positions.chunks_mut(each * per)
                .zip(g.normals.chunks_mut(each * per))
                .zip(g.uvs.chunks_mut(each * per))
                .zip(g.item.chunks_mut(each * per))
                .zip(g.triangles.chunks_mut((each * seg * sides * 2).max(1)));
            for (c, ((((ps, ns), us), items), ts)) in parts.enumerate() {
                let circle = &circle;
                let mut work = move || {
                    for k in 0..ps.len() / per {
                        let id = c * each + k;
                        let at = |j: usize| -> P3 { std::array::from_fn(|a| points[(id * rings + j) * 3 + a]) };
                        let mut axis = [0f32; 3];
                        for j in 0..rings {
                            let (lo, hi) = (j.saturating_sub(1), (j + 1).min(seg));
                            let along = unit(sub(at(hi), at(lo)));
                            axis = sub(axis, mul(along, dot(axis, along)));
                            if dot(axis, axis) < 1e-10 {
                                axis = cross(along, if along[1].abs() < 0.9 { [0., 1., 0.] } else { [1., 0., 0.] });
                            }
                            axis = unit(axis);
                            let other = cross(along, axis);
                            let r = radius[id * rings + j];
                            for (s, (sin, cos)) in circle.iter().enumerate() {
                                let v = k * per + j * (sides + 1) + s;
                                let n = add(mul(axis, *cos), mul(other, *sin));
                                ps[v] = add(at(j), mul(n, r));
                                ns[v] = n;
                                us[v] = [j as f32 / seg as f32, s as f32 / sides as f32];
                                items[v] = id as f32;
                                if j > 0 && s > 0 {
                                    let e = (id * per + j * (sides + 1) + s) as u32;
                                    let b = e - (sides + 1) as u32;
                                    let q = (k * seg * sides + (j - 1) * sides + s - 1) * 2;
                                    ts[q] = [b - 1, b, e];
                                    ts[q + 1] = [b - 1, e, e - 1];
                                }
                            }
                        }
                    }
                };
                if cores == 1 { work() } else { scope.spawn(work); }
            }
        });
        // A strand of no thickness draws nothing.
        if radius.iter().any(|r| *r <= 0.) {
            let p = &g.positions;
            g.triangles.retain(|t| {
                let [a, b, c] = t.map(|i| p[i as usize]);
                a != b && b != c && a != c
            });
        }
        g
    }

    /// The zero surface of a sampled field, by surface nets.
    pub fn net(field: &[f32], dims: [usize; 3], lo: P3, step: P3) -> Geo {
        let [nx, ny, nz] = dims;
        let at = |x: usize, y: usize, z: usize| field[(z * ny + y) * nx + x];
        let mut g = Geo::default();
        // Only two layers of cells are ever looked back at.
        let mut index = vec![u32::MAX; nx * ny * 2];
        const EDGES: [[usize; 2]; 12] = [[0, 1], [2, 3], [4, 5], [6, 7], [0, 2], [1, 3], [4, 6], [5, 7], [0, 4], [1, 5], [2, 6], [3, 7]];
        for z in 0..nz - 1 {
            index[(z & 1) * nx * ny..][..nx * ny].fill(u32::MAX);
            for y in 0..ny - 1 {
                for x in 0..nx - 1 {
                    let c: [f32; 8] = std::array::from_fn(|k| at(x + (k & 1), y + (k >> 1 & 1), z + (k >> 2)));
                    let mask = c.iter().enumerate().fold(0u32, |m, (k, v)| m | (u32::from(*v < 0.) << k));
                    if mask == 0 || mask == 255 {
                        continue;
                    }
                    let (mut sum, mut hits) = ([0f32; 3], 0.);
                    for [a, b] in EDGES {
                        if (mask >> a & 1) != (mask >> b & 1) {
                            let t = c[a] / (c[a] - c[b]);
                            for (axis, s) in sum.iter_mut().enumerate() {
                                let (p, q) = ((a >> axis & 1) as f32, (b >> axis & 1) as f32);
                                *s += p + (q - p) * t;
                            }
                            hits += 1.;
                        }
                    }
                    let p = [x as f32 + sum[0] / hits, y as f32 + sum[1] / hits, z as f32 + sum[2] / hits];
                    let id = g.vertex(std::array::from_fn(|k| lo[k] + p[k] * step[k]), [0., 1., 0.], [0., 0.]);
                    let cell = |x: usize, y: usize, z: usize| ((z & 1) * ny + y) * nx + x;
                    index[cell(x, y, z)] = id;
                    let inside = mask & 1 == 1;
                    // The three edges leaving this cell's first corner.
                    let sides = [(0usize, y > 0 && z > 0), (1, x > 0 && z > 0), (2, x > 0 && y > 0)];
                    for (axis, ok) in sides {
                        if !ok || (mask >> (1 << axis) & 1 == 1) == inside {
                            continue;
                        }
                        let q = match axis {
                            0 => [cell(x, y, z), cell(x, y - 1, z), cell(x, y - 1, z - 1), cell(x, y, z - 1)],
                            1 => [cell(x, y, z), cell(x, y, z - 1), cell(x - 1, y, z - 1), cell(x - 1, y, z)],
                            _ => [cell(x, y, z), cell(x - 1, y, z), cell(x - 1, y - 1, z), cell(x, y - 1, z)],
                        }.map(|k| index[k]);
                        if inside {
                            g.triangles.extend([[q[0], q[1], q[2]], [q[0], q[2], q[3]]]);
                        } else {
                            g.triangles.extend([[q[0], q[2], q[1]], [q[0], q[3], q[2]]]);
                        }
                    }
                }
            }
        }
        g
    }

    /// `n` places spread evenly by area: triangle, then two edge weights.
    pub fn spread(&self, n: usize) -> Vec<(u32, f32, f32)> {
        let mut total = 0f64;
        let edges: Vec<f64> = self.triangles.iter().map(|t| {
            let [a, b, c] = t.map(|i| self.positions[i as usize]);
            let x = cross(sub(b, a), sub(c, a));
            total += f64::from(dot(x, x).sqrt());
            total
        }).collect();
        if total <= 0. {
            return vec![];
        }
        (0..n).map(|i| {
            // Even steps along the area keep clumps and bald spots away.
            let r = |k: f32| f64::from(fold(crate::tape::Op::Hash, i as f32, k, 0.));
            let golden = (i as f64 * 0.618_033_988_749_894_9 + 0.5).fract();
            let t = edges.partition_point(|e| *e < golden * total).min(edges.len() - 1);
            let (u, v) = (r(91.).sqrt() as f32, r(92.) as f32);
            (t as u32, u * (1. - v), u * v)
        }).collect()
    }
    /// Place, normal and uv of each spread item, eight numbers a row.
    pub fn sampled(&self, spread: &[(u32, f32, f32)]) -> Vec<f32> {
        let mut out = Vec::with_capacity(spread.len() * 8);
        for (t, b, c) in spread {
            let Some(t) = self.triangles.get(*t as usize) else {
                out.extend([0.; 8]);
                continue;
            };
            let w = [1. - b - c, *b, *c];
            let blend = |v: &Vec<P3>| (0..3).fold([0.; 3], |s, k| add(s, mul(v[t[k] as usize], w[k])));
            let uv = (0..2).map(|a| (0..3).map(|k| self.uvs[t[k] as usize][a] * w[k]).sum::<f32>());
            out.extend(blend(&self.positions));
            out.extend(unit(blend(&self.normals)));
            out.extend(uv);
        }
        out
    }
    pub fn append(&mut self, other: &Geo) {
        let first = self.positions.len() as u32;
        self.positions.extend(&other.positions);
        self.normals.extend(&other.normals);
        self.uvs.extend(&other.uvs);
        self.item.extend(&other.item);
        self.triangles.extend(other.triangles.iter().map(|t| t.map(|i| i + first)));
    }
}
fn points_at(p: &[P3], w: usize, i: usize, j: usize) -> P3 {
    p[j * w + i]
}
/// Work on rows side by side when there are enough of them.
pub fn rows<T: Send>(out: &mut [T], stride: usize, work: impl Fn(usize, &mut [T]) + Sync) {
    if out.is_empty() {
        return;
    }
    let cores = if out.len() < 20_000 { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get().min(8)) };
    let each = (out.len() / stride).div_ceil(cores).max(1);
    std::thread::scope(|scope| {
        for (g, chunk) in out.chunks_mut(each * stride).enumerate() {
            let work = &work;
            let mut run = move || chunk.chunks_mut(stride).enumerate().for_each(|(j, row)| work(g * each + j, row));
            if cores == 1 { run() } else { scope.spawn(run); }
        }
    });
}
/// Triangles of a counter-clockwise outline.
fn ears(p: &[[f32; 2]]) -> Option<Vec<[usize; 3]>> {
    let turn = |a: usize, b: usize, c: usize| (p[b][0] - p[a][0]) * (p[c][1] - p[a][1]) - (p[b][1] - p[a][1]) * (p[c][0] - p[a][0]);
    let (mut left, mut out) = ((0..p.len()).collect::<Vec<_>>(), Vec::new());
    while left.len() > 3 {
        let n = left.len();
        let k = (0..n).find(|&k| {
            let (a, b, c) = (left[(k + n - 1) % n], left[k], left[(k + 1) % n]);
            turn(a, b, c) > 0. && !left.iter().any(|&q| {
                ![a, b, c].contains(&q) && turn(a, b, q) >= 0. && turn(b, c, q) >= 0. && turn(c, a, q) >= 0.
            })
        }).or_else(|| (0..n).find(|&k| turn(left[(k + n - 1) % n], left[k], left[(k + 1) % n]) >= 0.))?;
        out.push([left[(k + n - 1) % n], left[k], left[(k + 1) % n]]);
        left.remove(k);
    }
    out.push([left[0], left[1], left[2]]);
    Some(out)
}
