//! Where glass and polished metal are, for aiming photons at them.
//!
//! Only light that first meets such a surface can end up focused. Launched
//! at the scene as a whole, most photons land on something matte and are
//! dropped, which leaves too few to draw a sharp image of a lamp.
use super::{RtGeometry, RtPlacement};
use crate::math::{Vec3, v3};
use crate::scene::{GpuMaterial, GpuTri};

/// As many as the photon pass reads. Must match FOCUS_LIMIT in trace.wgsl.
const LIMIT: usize = 32;
/// Room for them behind the photon grid.
pub(super) const BYTES: u64 = LIMIT as u64 * 16;
/// Past this many separate parts, aim at the whole scene as before.
const MAX_PARTS: usize = 1 << 16;

#[derive(Clone, Copy, Debug)]
struct Sphere {
    at: Vec3,
    r: f32,
}

impl Sphere {
    fn cover(&mut self, other: Sphere) {
        let to = other.at - self.at;
        let away = to.length();
        if away + other.r <= self.r {
            return;
        }
        if away + self.r <= other.r {
            *self = other;
            return;
        }
        let r = 0.5 * (away + self.r + other.r);
        self.at = self.at + to * ((r - self.r) / away);
        self.r = r;
    }
}

/// Towards the edges and corners of a cube. With its three axes, no direction
/// is further from one of them than `1 / NEAREST` is as a cosine.
const SLANTED: [[f32; 3]; 10] = {
    let (e, c) = (std::f32::consts::FRAC_1_SQRT_2, 0.577_350_26);
    [[e, e, 0.], [e, -e, 0.], [e, 0., e], [e, 0., -e], [0., e, e], [0., e, -e], [c, c, c], [c, c, -c], [c, -c, c], [-c, c, c]]
};
const NEAREST: f32 = 1.1282;

/// The faces of one material within one mesh, in the mesh's own space.
struct Part {
    first: u32,
    material: u32,
    low: Vec3,
    high: Vec3,
    /// The extent along each of `SLANTED`, for what could focus light.
    slanted: Option<Box<[[f32; 2]; 10]>>,
}

impl Part {
    /// A ball fills its box badly, so measure in more directions than three.
    fn sphere(&self) -> Sphere {
        let at = (self.low + self.high) * 0.5;
        let half = (self.high - self.low) * 0.5;
        let corner = half.length();
        let Some(slanted) = &self.slanted else { return Sphere { at, r: corner } };
        let furthest = SLANTED.iter().zip(slanted.iter()).fold(half.x.max(half.y).max(half.z), |most, (d, [low, high])| {
            let middle = at.dot(v3(d[0], d[1], d[2]));
            most.max(high - middle).max(middle - low)
        });
        Sphere { at, r: corner.min(NEAREST * furthest) }
    }
}

#[derive(Default)]
pub(super) struct Focus {
    parts: Vec<Part>,
    /// The first triangle of every mesh, last one first.
    meshes: Vec<u32>,
    /// Where the parts of the current mesh begin.
    mesh: usize,
    triangles: u32,
    current: usize,
    /// Which materials focused light when the triangles came in.
    focusing: Vec<bool>,
    targets: Vec<Sphere>,
}

impl Focus {
    pub fn complete(&self) -> bool {
        self.parts.len() <= MAX_PARTS
    }
    pub fn keep(&mut self, old: &Self, was: u32, count: u32, materials: &[u32]) {
        let start = old.parts.partition_point(|p| p.first < was);
        for p in old.parts[start..].iter().take_while(|p| p.first < was + count) {
            self.parts.push(Part {
                first: self.triangles + p.first - was,
                material: materials[p.material as usize],
                slanted: p.slanted.clone(),
                ..*p
            });
        }
        self.triangles += count;
    }

    pub fn begin_triangles(&mut self, materials: &[GpuMaterial], geometries: &[RtGeometry]) {
        self.focusing = materials.iter().map(GpuMaterial::can_cast_caustics).collect();
        self.parts.clear();
        self.meshes = geometries.iter().map(|g| g.first_vertex / 3).collect();
        self.meshes.sort_unstable_by(|a, b| b.cmp(a));
        self.mesh = 0;
        self.triangles = 0;
        self.current = 0;
    }

    pub fn add_triangles(&mut self, tris: &[GpuTri], positions: &[[f32; 4]]) {
        for (t, p) in tris.iter().zip(positions.chunks_exact(3)) {
            let at = self.triangles;
            self.triangles += 1;
            while self.meshes.last().is_some_and(|&first| first <= at) {
                self.meshes.pop();
                self.mesh = self.parts.len();
            }
            if self.parts.len() > MAX_PARTS {
                continue;
            }
            let material = t.uv2m[2] as u32;
            let corners = [0, 1, 2].map(|k| v3(p[k][0], p[k][1], p[k][2]));
            if self.current < self.mesh || self.parts.get(self.current).is_none_or(|p| p.material != material) {
                self.current = (self.mesh..self.parts.len())
                    .find(|&i| self.parts[i].material == material)
                    .unwrap_or(self.parts.len());
                if self.current == self.parts.len() {
                    self.parts.push(Part {
                        first: at, material, low: corners[0], high: corners[0],
                        slanted: (self.focusing.get(material as usize) == Some(&true)).then(|| Box::new([[f32::MAX, f32::MIN]; 10])),
                    });
                }
            }
            let part = &mut self.parts[self.current];
            for q in corners {
                part.low = part.low.min(q);
                part.high = part.high.max(q);
                for (d, [low, high]) in SLANTED.iter().zip(part.slanted.iter_mut().flat_map(|s| s.iter_mut())) {
                    let along = q.x * d[0] + q.y * d[1] + q.z * d[2];
                    *low = low.min(along);
                    *high = high.max(along);
                }
            }
        }
    }

    /// The mesh whose first triangle is `first` now has these instead.
    pub fn replace_mesh(&mut self, first: u32, tris: &[GpuTri], positions: &[[f32; 4]]) {
        if self.parts.len() > MAX_PARTS {
            return;
        }
        let mut one = Self::default();
        one.begin_triangles(&[], &[RtGeometry { first_vertex: 0, vertex_count: 3 * tris.len() as u32 }]);
        one.focusing.clone_from(&self.focusing);
        one.add_triangles(tris, positions);
        for p in &mut one.parts {
            p.first += first;
        }
        let from = self.parts.partition_point(|p| p.first < first);
        let to = self.parts.partition_point(|p| p.first < first + tris.len() as u32);
        self.parts.splice(from..to, one.parts);
    }

    /// `placements` is empty for a scene in one piece.
    pub fn update(&mut self, materials: &[GpuMaterial], geometries: &[RtGeometry], placements: &[RtPlacement]) {
        self.targets.clear();
        let focuses: Vec<bool> = materials.iter().map(GpuMaterial::can_cast_caustics).collect();
        if !focuses.contains(&true) || self.parts.len() > MAX_PARTS {
            return;
        }
        let casts = |p: &&Part| focuses.get(p.material as usize) == Some(&true);
        if placements.is_empty() {
            self.targets.extend(self.parts.iter().filter(casts).map(Part::sphere));
        }
        for place in placements {
            let first = place.triangle_offset;
            let count = geometries[place.geometry].vertex_count / 3;
            let start = self.parts.partition_point(|p| p.first < first);
            let m = &place.transform;
            // No direction stretches further than all three axes together.
            let axes = [0, 1, 2].map(|c| v3(m[c], m[c + 4], m[c + 8]));
            let longest = axes.map(Vec3::length).into_iter().fold(0f32, f32::max);
            let square = (0..3).all(|i| axes[i].dot(axes[(i + 1) % 3]).abs() <= 1e-3 * longest * longest);
            let size = if square { longest } else { axes.map(|a| a.dot(a)).into_iter().sum::<f32>().sqrt() };
            for p in self.parts[start..].iter().take_while(|p| p.first < first + count).filter(casts) {
                let s = p.sphere();
                let row = |r: usize| m[r] * s.at.x + m[r + 1] * s.at.y + m[r + 2] * s.at.z + m[r + 3];
                self.targets.push(Sphere { at: v3(row(0), row(4), row(8)), r: s.r * size });
            }
        }
        // Slack for rounding, and for what the tracer rounds in turn.
        for t in &mut self.targets {
            t.r = t.r * 1.001 + 1e-6 * t.at.length();
        }
        self.targets.retain(|t| t.r > 0.);
        if self.targets.iter().any(|t| !(t.at.length() + t.r).is_finite()) {
            self.targets.clear();
        }
        if self.targets.len() > LIMIT {
            let mut groups = Vec::with_capacity(LIMIT);
            gather(&mut self.targets, LIMIT, &mut groups);
            self.targets = groups;
        }
    }

    /// The box around some triangles of one mesh, in its own space.
    pub fn bounds(&self, first: u32, count: u32) -> Option<(Vec3, Vec3)> {
        let start = self.parts.partition_point(|p| p.first < first);
        let parts = self.parts[start..].iter().take_while(|p| p.first < first + count).filter(|_| self.complete());
        parts.map(|p| (p.low, p.high)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }

    pub fn found(&self) -> bool {
        !self.targets.is_empty()
    }

    /// Centre and radius of each, and one over the sum of the radii.
    pub fn targets(&self) -> (Vec<[f32; 4]>, f32) {
        let rows = self.targets.iter().map(|t| [t.at.x, t.at.y, t.at.z, t.r]).collect();
        (rows, 1. / self.targets.iter().map(|t| t.r).sum::<f32>().max(1e-30))
    }
}

/// Cover neighbours with one sphere until at most `room` are left.
fn gather(all: &mut [Sphere], room: usize, out: &mut Vec<Sphere>) {
    if room == 1 || all.len() == 1 {
        let mut around = all[0];
        for &s in &all[1..] {
            around.cover(s);
        }
        out.push(around);
        return;
    }
    let along = |s: &Sphere, k: usize| [s.at.x, s.at.y, s.at.z][k];
    let spread = |k: usize| {
        let (low, high) = all.iter().fold((f32::MAX, f32::MIN), |(l, h), s| (l.min(along(s, k)), h.max(along(s, k))));
        high - low
    };
    let axis = (0..3).max_by(|&a, &b| spread(a).total_cmp(&spread(b))).unwrap();
    let half = all.len() / 2;
    all.select_nth_unstable_by(half, |a, b| along(a, axis).total_cmp(&along(b, axis)));
    let (left, right) = all.split_at_mut(half);
    gather(left, room / 2, out);
    gather(right, room - room / 2, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soup(points: &[[f32; 3]], material: f32) -> (Vec<GpuTri>, Vec<[f32; 4]>) {
        let mut t: GpuTri = bytemuck::Zeroable::zeroed();
        t.uv2m[2] = material;
        (vec![t; points.len() / 3], points.iter().map(|p| [p[0], p[1], p[2], 0.]).collect())
    }

    #[test]
    fn every_focusing_point_lies_inside_a_target() {
        let mut glass: GpuMaterial = bytemuck::Zeroable::zeroed();
        glass.base[3] = 1.;
        let mut matte = glass;
        matte.base[3] = 0.;
        let ball: Vec<[f32; 3]> = (0..300)
            .map(|i| {
                let (a, z) = (i as f32 * 2.4, 1. - 2. * (i as f32 + 0.5) / 300.);
                let s = (1. - z * z).sqrt();
                [3. + 2. * s * a.cos(), 2. * z, 2. * s * a.sin()]
            })
            .collect();
        let g = [RtGeometry { first_vertex: 0, vertex_count: 300 }, RtGeometry { first_vertex: 300, vertex_count: 300 }];
        let mut focus = Focus::default();
        focus.begin_triangles(&[matte, glass], &g);
        for material in [0., 1.] {
            let (t, p) = soup(&ball, material);
            focus.add_triangles(&t, &p);
        }
        for (count, stretch) in [(1, 1.), (7, 0.4), (500, 3.)] {
            let placements: Vec<_> = (0..count)
                .flat_map(|i| (0..2).map(move |geometry| (i as f32, geometry)))
                .map(|(i, geometry)| RtPlacement {
                    geometry,
                    transform: [0., -1., 0., 9. * i, stretch, 0., if i > 0. { 0.3 } else { 0. }, i.sin() * 40., 0., 0., 1., -i],
                    triangle_offset: 100 * geometry as u32,
                })
                .collect();
            focus.update(&[matte, glass], &g, &placements);
            let (targets, share) = focus.targets();
            assert!(!targets.is_empty() && targets.len() <= count.min(LIMIT), "{} targets for {count}", targets.len());
            assert!((targets.iter().map(|t| t[3]).sum::<f32>() * share - 1.).abs() < 1e-4);
            for place in placements.iter().filter(|p| p.geometry == 1) {
                let m = &place.transform;
                for q in &ball {
                    let row = |r: usize| m[r] * q[0] + m[r + 1] * q[1] + m[r + 2] * q[2] + m[r + 3];
                    let q = v3(row(0), row(4), row(8));
                    assert!(targets.iter().any(|t| (q - v3(t[0], t[1], t[2])).length() <= t[3]), "{q:?} is outside");
                }
            }
            if count == 1 {
                assert!(targets[0][3] < 2.3, "a ball of radius 2 needs {}", targets[0][3]);
            }
        }
        focus.update(&[matte, matte], &g, &[]);
        assert!(focus.targets().0.is_empty(), "nothing focuses light");
    }
}
