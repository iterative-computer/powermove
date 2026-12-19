//! Which instances block light completely.
//!
//! A shadow ray has to walk through glass, cutouts and objects that cast no
//! shadow one surface at a time. Nearly everything in a scene is solid, so
//! instances made only of solid materials carry their own ray mask: any hit on
//! them ends the shadow ray, and only the rest is walked.
use super::{RtGeometry, RtPlacement};
use crate::scene::{GpuMaterial, GpuTri};

/// Ray masks. Must match SOLID and CLEAR in gpu.rs's ray queries.
pub(super) const SOLID: u8 = 1;
pub(super) const CLEAR: u8 = 2;

/// Meshes rarely interleave materials. Past this many changes along the
/// triangle list, every instance keeps the complete walk.
const MAX_RUNS: usize = 1 << 16;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Solidity {
    Always,
    Never,
    /// Solid while this texture layer holds no transparent texel.
    Layer(usize),
}

#[derive(Default)]
pub(super) struct Solids {
    /// (first triangle, material), in triangle order.
    runs: Vec<(u32, u32)>,
    triangles: u32,
    overflow: bool,
    /// (first triangle, triangles) of each instance.
    spans: Vec<(u32, u32)>,
    materials: Vec<Solidity>,
    /// The texture opacity that `masks` was derived from.
    layers: Vec<bool>,
    masks: Vec<u8>,
}

impl Solids {
    pub fn begin_triangles(&mut self) {
        self.runs.clear();
        self.triangles = 0;
        self.overflow = false;
    }

    pub fn add_triangles(&mut self, tris: &[GpuTri]) {
        for t in tris {
            let material = t.uv2m[2] as u32;
            if self.runs.last().is_none_or(|r| r.1 != material) && !self.overflow {
                if self.runs.len() == MAX_RUNS {
                    self.overflow = true;
                } else {
                    self.runs.push((self.triangles, material));
                }
            }
            self.triangles += 1;
        }
    }

    /// One mask per placement, or one for the whole scene without any.
    pub fn update(
        &mut self,
        materials: &[GpuMaterial],
        geometries: &[RtGeometry],
        placements: &[RtPlacement],
        layers: &[bool],
    ) {
        self.materials = materials.iter().map(solidity).collect();
        self.spans = if placements.is_empty() {
            vec![(0, self.triangles)]
        } else {
            placements
                .iter()
                .map(|p| (p.triangle_offset, geometries[p.geometry].vertex_count / 3))
                .collect()
        };
        self.derive(layers);
    }

    pub fn masks(&self) -> &[u8] {
        &self.masks
    }

    /// New masks when texture opacity changed since the last update.
    pub fn refresh(&mut self, layers: &[bool]) -> Option<&[u8]> {
        if self.layers == layers {
            return None;
        }
        let before = self.masks.clone();
        self.derive(layers);
        (before != self.masks).then_some(self.masks.as_slice())
    }

    fn derive(&mut self, layers: &[bool]) {
        self.layers = layers.to_vec();
        let solid: Vec<bool> = self
            .materials
            .iter()
            .map(|s| match *s {
                Solidity::Always => true,
                Solidity::Never => false,
                Solidity::Layer(i) => layers.get(i) == Some(&true),
            })
            .collect();
        // Copies of one mesh share their answer.
        let mut known = std::collections::HashMap::new();
        self.masks = self
            .spans
            .iter()
            .map(|&span| *known.entry(span).or_insert_with(|| self.mask(span, &solid)))
            .collect();
    }

    fn mask(&self, (first, count): (u32, u32), solid: &[bool]) -> u8 {
        if self.overflow || count == 0 || first.saturating_add(count) > self.triangles {
            return CLEAR;
        }
        let start = self.runs.partition_point(|r| r.0 <= first).saturating_sub(1);
        let all = self.runs[start..]
            .iter()
            .take_while(|r| r.0 < first + count)
            .all(|r| solid.get(r.1 as usize) == Some(&true));
        if all { SOLID } else { CLEAR }
    }
}

/// As opaque_shadow() in trace.wgsl decides for one hit, for every hit.
fn solidity(m: &GpuMaterial) -> Solidity {
    let flags = m.policy[1].max(0.) as u32;
    let casts = flags & 1 != 0;
    let vertex_alpha = flags & 16 != 0;
    let procedural = m.policy[3] > 0. && m.policy[3] != 8.;
    if !casts || vertex_alpha || procedural || !(m.extra[2] >= 1.) || m.spec[3] > 0. {
        return Solidity::Never;
    }
    let map = if m.imported[5][3] > 0.5 { m.physical_maps[0].info[0] } else { m.maps[0] };
    if map >= 0. { Solidity::Layer(map as usize) } else { Solidity::Always }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri(material: u32) -> GpuTri {
        let mut t: GpuTri = bytemuck::Zeroable::zeroed();
        t.uv2m[2] = material as f32;
        t
    }

    #[test]
    fn only_instances_made_of_solid_materials_stop_every_ray() {
        let mut solid: GpuMaterial = bytemuck::Zeroable::zeroed();
        solid.extra = [1.5, 1., 1., 0.];
        solid.policy[1] = 3.;
        solid.maps = [-1.; 4];
        solid.maps2 = [-1.; 4];
        let mut glass = solid;
        glass.spec[3] = 1.;
        let mut printed = solid;
        printed.maps[0] = 1.;
        let mut ghost = solid;
        ghost.policy[1] = 2.;
        let mut s = Solids::default();
        s.begin_triangles();
        // Four meshes of two triangles: solid, solid and glass, printed, ghost.
        s.add_triangles(&[0, 0, 0, 1, 2, 2, 3, 3].map(tri));
        let geometries: Vec<_> =
            (0..4).map(|i| RtGeometry { first_vertex: 6 * i, vertex_count: 6 }).collect();
        let placements: Vec<_> = [0, 1, 2, 3, 0]
            .map(|g| RtPlacement { geometry: g, transform: [0.; 12], triangle_offset: 2 * g as u32 })
            .into();
        let materials = [solid, glass, printed, ghost];
        s.update(&materials, &geometries, &placements, &[true, true]);
        assert_eq!(s.masks(), [SOLID, CLEAR, SOLID, CLEAR, SOLID]);
        // A hole in the printed texture opens that instance only.
        assert_eq!(s.refresh(&[true, true]), None);
        assert_eq!(s.refresh(&[true, false]).unwrap(), [SOLID, CLEAR, CLEAR, CLEAR, SOLID]);
        // The whole scene as one mesh is as open as its most open part.
        s.update(&materials, &[], &[], &[true, true]);
        assert_eq!(s.masks(), [CLEAR]);
    }
}
