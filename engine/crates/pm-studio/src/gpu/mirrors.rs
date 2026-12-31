//! Flat polished metal that shows lamps to the rest of the scene.
//!
//! Aiming at lamps in mirrors (`mirrored_lamps` in trace.wgsl) makes the
//! tracer slower even where no path meets one. Polished screws and trim are
//! common, and their reflections too small to see, so look for real mirrors.
use super::{RtGeometry, RtPlacement};
use crate::math::{Vec3, v3};
use crate::scene::{GpuMaterial, GpuTri};

/// Smallest side of a mirror that matters, for each unit of distance.
const SMALLEST: f32 = 0.03;
/// Past this many separate parts, take it that there is a mirror.
const MAX_PARTS: usize = 1 << 16;

/// The flat faces of one material within one mesh, in the mesh's own space.
struct Part {
    first: u32,
    material: u32,
    area: f32,
    low: Vec3,
    high: Vec3,
}

#[derive(Default)]
pub(super) struct Mirrors {
    parts: Vec<Part>,
    /// The first triangle of every mesh, last one first.
    meshes: Vec<u32>,
    triangles: u32,
    run: Option<u32>,
    /// (side, low, high) in the world.
    seen: Vec<(f32, Vec3, Vec3)>,
}

impl Mirrors {
    pub fn complete(&self) -> bool {
        self.parts.len() <= MAX_PARTS
    }
    pub fn keep(&mut self, old: &Self, was: u32, count: u32, materials: &[u32]) {
        let start = old.parts.partition_point(|p| p.first < was);
        for p in old.parts[start..].iter().take_while(|p| p.first < was + count) {
            self.parts.push(Part { first: self.triangles + p.first - was, material: materials[p.material as usize], ..*p });
        }
        self.triangles += count;
        self.run = None;
    }

    pub fn begin_triangles(&mut self, geometries: &[RtGeometry]) {
        self.parts.clear();
        self.meshes = geometries.iter().map(|g| g.first_vertex / 3).collect();
        self.meshes.sort_unstable_by(|a, b| b.cmp(a));
        self.triangles = 0;
        self.run = None;
    }

    pub fn add_triangles(&mut self, tris: &[GpuTri], positions: &[[f32; 4]]) {
        for (t, p) in tris.iter().zip(positions.chunks_exact(3)) {
            let at = self.triangles;
            self.triangles += 1;
            while self.meshes.last().is_some_and(|&first| first <= at) {
                self.meshes.pop();
                self.run = None;
            }
            let same = |a: usize| (0..3).all(|c| (t.n[0][c] - t.n[a][c]).abs() < 1e-3);
            if !same(1) || !same(2) || self.parts.len() > MAX_PARTS {
                continue;
            }
            let material = t.uv2m[2] as u32;
            if self.run != Some(material) {
                self.run = Some(material);
                self.parts.push(Part { first: at, material, area: 0., low: Vec3::splat(f32::MAX), high: Vec3::splat(f32::MIN) });
            }
            let part = self.parts.last_mut().unwrap();
            let [a, b, c] = [0, 1, 2].map(|k| v3(p[k][0], p[k][1], p[k][2]));
            part.area += 0.5 * (b - a).cross(c - a).length();
            for q in [a, b, c] {
                part.low = part.low.min(q);
                part.high = part.high.max(q);
            }
        }
    }

    /// The mesh whose first triangle is `first` now has these instead.
    pub fn replace_mesh(&mut self, first: u32, tris: &[GpuTri], positions: &[[f32; 4]]) {
        if self.parts.len() > MAX_PARTS {
            return;
        }
        let mut one = Self::default();
        one.begin_triangles(&[RtGeometry { first_vertex: 0, vertex_count: 3 * tris.len() as u32 }]);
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
        self.seen.clear();
        let polished: Vec<bool> = materials.iter().map(|m| m.base[3] >= 0.99 && m.spec[0] <= 0.04).collect();
        if !polished.contains(&true) {
            return;
        }
        if self.parts.len() > MAX_PARTS {
            self.seen.push((f32::MAX, Vec3::ZERO, Vec3::ZERO));
            return;
        }
        let shiny = |p: &&Part| polished.get(p.material as usize) == Some(&true);
        if placements.is_empty() {
            self.seen.extend(self.parts.iter().filter(shiny).map(|p| (p.area.sqrt(), p.low, p.high)));
            return;
        }
        for place in placements {
            let first = place.triangle_offset;
            let count = geometries[place.geometry].vertex_count / 3;
            let start = self.parts.partition_point(|p| p.first < first);
            let m = &place.transform;
            let size = (0..3)
                .map(|c| v3(m[c], m[c + 4], m[c + 8]).length())
                .fold(0f32, f32::max);
            for p in self.parts[start..].iter().take_while(|p| p.first < first + count).filter(shiny) {
                let (mut low, mut high) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
                for i in 0..8 {
                    let q = [
                        if i & 1 == 0 { p.low.x } else { p.high.x },
                        if i & 2 == 0 { p.low.y } else { p.high.y },
                        if i & 4 == 0 { p.low.z } else { p.high.z },
                    ];
                    let row = |r: usize| m[r] * q[0] + m[r + 1] * q[1] + m[r + 2] * q[2] + m[r + 3];
                    let q = v3(row(0), row(4), row(8));
                    low = low.min(q);
                    high = high.max(q);
                }
                self.seen.push((p.area.sqrt() * size, low, high));
            }
        }
    }

    /// Whether any is large enough, from this camera, to light what it faces.
    pub fn matter(&self, camera: Vec3) -> bool {
        self.seen.iter().any(|&(side, low, high)| {
            let away = (low - camera).max(camera - high).max(Vec3::ZERO);
            side > SMALLEST * away.length()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(material: f32, curved: bool) -> ([GpuTri; 2], [[f32; 4]; 6]) {
        let mut t: GpuTri = bytemuck::Zeroable::zeroed();
        t.n = [[0., 0., 1., 0.]; 3];
        if curved {
            t.n[1] = [0.1, 0., 0.995, 0.];
        }
        t.uv2m[2] = material;
        let c = [[0., 0., 0., 0.], [1., 0., 0., 0.], [1., 1., 0., 0.], [0., 1., 0., 0.]];
        ([t; 2], [c[0], c[1], c[2], c[0], c[2], c[3]])
    }

    #[test]
    fn only_flat_polished_metal_near_enough_matters() {
        let mut mirror: GpuMaterial = bytemuck::Zeroable::zeroed();
        mirror.base[3] = 1.;
        let mut matte = mirror;
        matte.spec[0] = 0.5;
        let g = [RtGeometry { first_vertex: 0, vertex_count: 6 }, RtGeometry { first_vertex: 6, vertex_count: 6 }];
        let place = |geometry: usize, scale: f32, x: f32| RtPlacement {
            geometry,
            transform: [scale, 0., 0., x, 0., scale, 0., 0., 0., 0., scale, 0.],
            triangle_offset: 2 * geometry as u32,
        };
        let check = |materials: [GpuMaterial; 2], curved, places: &[RtPlacement]| {
            let mut m = Mirrors::default();
            m.begin_triangles(&g);
            for i in 0..2 {
                let (t, p) = square(i as f32, curved);
                m.add_triangles(&t, &p);
            }
            m.update(&materials, &g, places);
            m.matter(v3(0., 0., 10.))
        };
        assert!(check([mirror, matte], false, &[place(0, 1., 0.)]));
        assert!(!check([mirror, matte], false, &[place(1, 1., 0.)]), "the other mesh is matte");
        assert!(check([matte, mirror], false, &[place(1, 1., 0.)]));
        assert!(!check([mirror, matte], true, &[place(0, 1., 0.)]), "curved");
        assert!(!check([mirror, matte], false, &[place(0, 0.1, 0.)]), "too small");
        assert!(!check([mirror, matte], false, &[place(0, 1., 1000.)]), "too far");
        assert!(check([mirror, matte], false, &[]), "a scene in one piece");
    }
}
