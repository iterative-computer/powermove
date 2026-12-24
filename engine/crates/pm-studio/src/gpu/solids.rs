//! Which instances block light completely.
//!
//! A shadow ray has to walk through glass, cutouts and objects that cast no
//! shadow one surface at a time. Nearly everything in a scene is solid, so
//! instances made only of solid materials carry their own ray mask: any hit on
//! them ends the shadow ray, and only the rest is walked.
//!
//! Shadow rays have instances of their own for that, so that one ray usually
//! has the answer: a hit on a marked instance is a shadow, and so is light
//! after a miss. A mesh can be nearly all solid too, like a laptop with a glass
//! lens: there its solid and its clear triangles are two such instances.
use std::ops::Range;

use super::{RtGeometry, RtPlacement};
use crate::scene::{GpuMaterial, GpuTri};

/// Instance masks. Must match the ray masks in gpu.rs's RT_WGSL.
pub(super) const SOLID: u8 = 1;
/// Something to walk through. It is its own shadow.
pub(super) const CLEAR: u8 = MIXED | CLEAR_SHADOW;
/// Walked like CLEAR, with its two parts beside it.
pub(super) const MIXED: u8 = 2;
/// Only for shadow rays: what is solid, and what is clear in a mixed instance.
pub(super) const SOLID_SHADOW: u8 = 4;
pub(super) const CLEAR_SHADOW: u8 = 8;
/// The custom data of SOLID_SHADOW. Others hold a triangle there, or 0.
pub(super) const BLOCKS: u32 = 0xff_ffff;

/// Smaller meshes are walked as quickly as they are tested in two parts.
const SPLIT_TRIANGLES: u32 = 512;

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

/// The triangles of a mixed mesh, as ranges over the whole scene's.
#[derive(Clone, Default, PartialEq, Debug)]
pub(super) struct Split {
    pub solid: Vec<Range<u32>>,
    pub clear: Vec<Range<u32>>,
}

#[derive(Default)]
pub(super) struct Solids {
    /// (first triangle, material), in triangle order.
    runs: Vec<(u32, u32)>,
    triangles: u32,
    overflow: bool,
    /// (first triangle, triangles) of each instance.
    spans: Vec<(u32, u32)>,
    /// One mesh without placements, which is not split.
    whole: bool,
    materials: Vec<Solidity>,
    /// The texture opacity that `masks` was derived from.
    layers: Vec<bool>,
    masks: Vec<u8>,
    splits: Vec<Split>,
    /// The split of each instance with MIXED for a mask.
    split_of: Vec<Option<usize>>,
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
        self.whole = placements.is_empty();
        self.spans = if self.whole {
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

    pub fn splits(&self) -> &[Split] {
        &self.splits
    }

    pub fn split_of(&self) -> &[Option<usize>] {
        &self.split_of
    }

    /// Whether texture opacity changed the masks or splits since the last update.
    pub fn refresh(&mut self, layers: &[bool]) -> bool {
        if self.layers == layers {
            return false;
        }
        let before = (self.masks.clone(), self.splits.clone());
        self.derive(layers);
        before.0 != self.masks || before.1 != self.splits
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
        let mut splits = Vec::new();
        (self.masks, self.split_of) = self
            .spans
            .iter()
            .map(|&span| {
                *known.entry(span).or_insert_with(|| {
                    let parts = self.split(span, &solid);
                    if parts.clear.is_empty() {
                        (if parts.solid.is_empty() { CLEAR } else { SOLID }, None)
                    } else if parts.solid.is_empty() || span.1 < SPLIT_TRIANGLES || self.whole {
                        (CLEAR, None)
                    } else {
                        splits.push(parts);
                        (MIXED, Some(splits.len() - 1))
                    }
                })
            })
            .unzip();
        self.splits = splits;
    }

    /// Both empty where the triangles are not known.
    fn split(&self, (first, count): (u32, u32), solid: &[bool]) -> Split {
        let mut parts = Split::default();
        if self.overflow || count == 0 || first.saturating_add(count) > self.triangles {
            return parts;
        }
        let end = first + count;
        let start = self.runs.partition_point(|r| r.0 <= first).saturating_sub(1);
        for (i, run) in self.runs.iter().enumerate().skip(start).take_while(|(_, r)| r.0 < end) {
            let next = self.runs.get(i + 1).map_or(end, |r| r.0.min(end));
            let list = if solid.get(run.1 as usize) == Some(&true) { &mut parts.solid } else { &mut parts.clear };
            match list.last_mut() {
                Some(last) if last.end == run.0 => last.end = next,
                _ => list.push(run.0.max(first)..next),
            }
        }
        parts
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
        assert!(!s.refresh(&[true, true]));
        assert!(s.refresh(&[true, false]));
        assert_eq!(s.masks(), [SOLID, CLEAR, CLEAR, CLEAR, SOLID]);
        assert!(s.splits().is_empty());
        // The whole scene as one mesh is as open as its most open part.
        s.update(&materials, &[], &[], &[true, true]);
        assert_eq!(s.masks(), [CLEAR]);
    }

    #[test]
    fn a_large_mesh_with_a_little_glass_is_split() {
        let mut solid: GpuMaterial = bytemuck::Zeroable::zeroed();
        solid.extra = [1.5, 1., 1., 0.];
        solid.policy[1] = 3.;
        solid.maps = [-1.; 4];
        solid.maps2 = [-1.; 4];
        let mut glass = solid;
        glass.spec[3] = 1.;
        let mut printed = solid;
        printed.maps[0] = 1.;
        let mut s = Solids::default();
        s.begin_triangles();
        s.add_triangles(&[0, 0].map(tri));
        for (material, count) in [(0, 500), (2, 100), (1, 10), (0, 200)] {
            s.add_triangles(&vec![tri(material); count]);
        }
        let geometries =
            [RtGeometry { first_vertex: 0, vertex_count: 6 }, RtGeometry { first_vertex: 6, vertex_count: 3 * 810 }];
        let placements: Vec<_> = [(1, 2), (0, 0), (1, 2)]
            .map(|(g, first)| RtPlacement { geometry: g, transform: [0.; 12], triangle_offset: first })
            .into();
        s.update(&[solid, glass, printed], &geometries, &placements, &[true, true]);
        assert_eq!(s.masks(), [MIXED, SOLID, MIXED]);
        assert_eq!(s.split_of(), [Some(0), None, Some(0)]);
        assert_eq!(s.splits(), [Split { solid: vec![2..602, 612..812], clear: vec![602..612] }]);
        // A hole in the printed part joins the glass.
        assert!(s.refresh(&[true, false]));
        assert_eq!(s.masks(), [MIXED, SOLID, MIXED]);
        assert_eq!(s.splits(), [Split { solid: vec![2..502, 612..812], clear: vec![502..612] }]);
    }
}
