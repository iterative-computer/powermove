//! Keeping what stays when meshes come and go.
//!
//! A word appearing in a garden of a million triangles must not send the
//! garden again: that stops playback for a third of a second. What was there
//! is copied on the GPU to its new place, and keeps its structures.
use super::{RtGeometry, RtPlacement, named_pass, solids};
use crate::scene::{GpuMaterial, GpuTri};

/// More than this many triangles are not held twice, even for a moment.
const MOST_TRIANGLES: usize = 3_000_000;
const TRI_BYTES: u64 = std::mem::size_of::<GpuTri>() as u64;

/// Which meshes of the next upload are on the GPU already. The upload must be
/// of a scene whose other parts are those of the last one.
pub struct KeptMeshes {
    /// For each mesh, the one before that has the same triangles. None is
    /// there twice.
    pub from: Vec<Option<usize>>,
    /// The meshes of the last upload.
    pub old: Vec<RtGeometry>,
    /// The new number of each material they had.
    pub materials: Vec<u32>,
}

/// What the last upload left for it.
pub(super) struct Left {
    meshes: KeptMeshes,
    tris: wgpu::Buffer,
    positions: wgpu::Buffer,
    blas: Vec<Option<wgpu::Blas>>,
    parts: Vec<(solids::Split, [wgpu::Blas; 2])>,
}

impl Left {
    fn first(g: &RtGeometry) -> u32 {
        g.first_vertex / 3
    }
    /// The first triangle of mesh `index` before, of what it was, and how many.
    fn was(&self, geometries: &[RtGeometry], index: usize) -> Option<(u32, u32, u32)> {
        let old = &self.meshes.old[self.meshes.from[index]?];
        Some((Self::first(old), Self::first(&geometries[index]), old.vertex_count / 3))
    }
}

/// Whether the meshes fill the buffers one after another, and the kept ones
/// are as long as they were.
fn fits(kept: &KeptMeshes, geometries: &[RtGeometry], triangles: usize) -> bool {
    let mut end = 0;
    kept.from.len() == geometries.len()
        && geometries.iter().zip(&kept.from).all(|(g, from)| {
            let follows = g.first_vertex == end;
            end += g.vertex_count;
            follows && from.is_none_or(|old| kept.old[old].vertex_count == g.vertex_count)
        })
        && end as usize == 3 * triangles
}

/// Where the instances were, in the order they have now. One that is new has
/// not moved.
fn places_before(kept: &KeptMeshes, placements: &[RtPlacement], before: &[u32], worlds: &[[f32; 12]]) -> Vec<[f32; 12]> {
    if before.len() != worlds.len() {
        return Vec::new();
    }
    let mut of: Vec<std::collections::VecDeque<usize>> = vec![Default::default(); kept.old.len()];
    for (instance, &geometry) in before.iter().enumerate() {
        of[geometry as usize].push_back(instance);
    }
    placements
        .iter()
        .map(|p| kept.from[p.geometry].and_then(|old| of[old].pop_front()).map_or(p.transform, |i| worlds[i]))
        .collect()
}

impl super::Renderer {
    /// The next streamed upload may take these from the last one.
    pub fn keep_meshes(&mut self, kept: KeptMeshes) {
        self.kept_meshes = Some(kept);
    }

    /// Take what the next upload keeps, before the rest is let go.
    pub(super) fn take_kept(&mut self, geometries: &[RtGeometry], placements: &[RtPlacement], triangles: usize) -> Option<Left> {
        let meshes = self.kept_meshes.take()?;
        let copied = |b: &wgpu::Buffer| b.usage().contains(wgpu::BufferUsages::COPY_SRC);
        let rt = self.rt.as_mut()?;
        if self.scene_buffers.len() != 5
            || ![0, 4].iter().all(|&i| copied(&self.scene_buffers[i]))
            || triangles > MOST_TRIANGLES
            || rt.blas.len() != meshes.old.len()
            || !fits(&meshes, geometries, triangles)
            || !self.solids.complete() || !self.mirrors.complete() || !self.focus.complete()
        {
            return None;
        }
        self.previous_instance_worlds =
            places_before(&meshes, placements, &rt.instance_geometry, &self.previous_instance_worlds);
        Some(Left {
            tris: self.scene_buffers[0].clone(),
            positions: self.scene_buffers[4].clone(),
            blas: std::mem::take(&mut rt.blas).into_iter().map(Some).collect(),
            parts: std::mem::take(&mut rt.parts),
            meshes,
        })
    }

    /// Fill the new buffers: from the old ones, and with `fill` for the meshes
    /// that are new. Whether any of those has see-through corners.
    pub(super) fn copy_kept<F>(&mut self, left: &Left, materials: &[GpuMaterial], geometries: &[RtGeometry], tris: &wgpu::Buffer, positions: &wgpu::Buffer, mut fill: F) -> bool
    where
        F: FnMut(usize, &mut [[f32; 4]], &mut [GpuTri]) -> (usize, bool),
    {
        let mut enc = self.device.create_command_encoder(&Default::default());
        // Neighbours that moved together are copied together.
        let mut runs: Vec<(u32, u32, u32)> = Vec::new();
        for index in 0..geometries.len() {
            let Some((was, now, count)) = left.was(geometries, index) else { continue };
            match runs.last_mut() {
                Some((a, b, n)) if *a + *n == was && *b + *n == now => *n += count,
                _ => runs.push((was, now, count)),
            }
        }
        for &(was, now, count) in &runs {
            for (from, to, bytes) in [(&left.tris, tris, TRI_BYTES), (&left.positions, positions, 48)] {
                enc.copy_buffer_to_buffer(from, u64::from(was) * bytes, to, u64::from(now) * bytes, u64::from(count) * bytes);
            }
        }
        if left.meshes.materials.iter().enumerate().any(|(old, &new)| old as u32 != new) {
            self.renumber(&mut enc, tris, &left.meshes.materials);
        }
        // Writes go before what is submitted with them.
        self.queue.submit([enc.finish()]);
        let (solids, mirrors, focus) = (
            std::mem::take(&mut self.solids),
            std::mem::take(&mut self.mirrors),
            std::mem::take(&mut self.focus),
        );
        self.solids.begin_triangles();
        self.mirrors.begin_triangles(geometries);
        self.focus.begin_triangles(materials, geometries);
        const CHUNK: usize = 16_384;
        let (mut some, mut corners) = (Vec::new(), Vec::new());
        let mut alpha = false;
        for (index, g) in geometries.iter().enumerate() {
            if let Some((was, _, count)) = left.was(geometries, index) {
                self.solids.keep(&solids, was, count, &left.meshes.materials);
                self.mirrors.keep(&mirrors, was, count, &left.meshes.materials);
                self.focus.keep(&focus, was, count, &left.meshes.materials);
                continue;
            }
            let (mut at, end) = ((g.first_vertex / 3) as usize, ((g.first_vertex + g.vertex_count) / 3) as usize);
            while at < end {
                let n = (end - at).min(CHUNK);
                some.resize(n, bytemuck::Zeroable::zeroed());
                corners.resize(n * 3, [0f32; 4]);
                let (written, clear) = fill(at, &mut corners[..n * 3], &mut some[..n]);
                assert!(written > 0, "a new mesh lies within the stream");
                alpha |= clear;
                let (some, corners) = (&some[..written], &corners[..written * 3]);
                self.solids.add_triangles(some);
                self.mirrors.add_triangles(some, corners);
                self.focus.add_triangles(some, corners);
                self.queue.write_buffer(tris, at as u64 * TRI_BYTES, bytemuck::cast_slice(some));
                self.queue.write_buffer(positions, at as u64 * 48, bytemuck::cast_slice(corners));
                at += written;
            }
        }
        alpha
    }

    /// Every triangle names its material by number.
    fn renumber(&mut self, enc: &mut wgpu::CommandEncoder, tris: &wgpu::Buffer, materials: &[u32]) {
        let device = &self.device;
        let pipeline = self.renumber.get_or_insert_with(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("renumber materials"),
                source: wgpu::ShaderSource::Wgsl(
                    format!(
                        "@group(0) @binding(0) var<storage, read_write> tris: array<f32>;
                        @group(0) @binding(1) var<storage, read> numbers: array<u32>;
                        @compute @workgroup_size(256) fn main(@builtin(global_invocation_id) id: vec3u) {{
                            let at = id.x * {}u + {}u;
                            if at >= arrayLength(&tris) {{ return; }}
                            let old = u32(tris[at]);
                            if old < arrayLength(&numbers) {{ tris[at] = f32(numbers[old]); }}
                        }}",
                        TRI_BYTES / 4,
                        std::mem::offset_of!(GpuTri, uv2m) / 4 + 2,
                    )
                    .into(),
                ),
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("renumber materials"),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let numbers = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("material numbers"),
            size: (materials.len().max(1) * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&numbers, 0, bytemuck::cast_slice(materials));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("renumber materials"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: tris.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: numbers.as_entire_binding() },
            ],
        });
        let mut pass = enc.begin_compute_pass(&named_pass("renumber materials"));
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(((tris.size() / TRI_BYTES) as u32).div_ceil(256), 1, 1);
    }
}

impl Left {
    /// The structures of all meshes, of which only the new ones are built.
    pub(super) fn structures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        positions: &wgpu::Buffer,
        geometries: &[RtGeometry],
        splits: &[solids::Split],
    ) -> (Vec<wgpu::Blas>, Vec<(solids::Split, [wgpu::Blas; 2])>) {
        let new: Vec<_> = geometries.iter().zip(&self.meshes.from).filter(|(_, from)| from.is_none()).map(|(g, _)| g.clone()).collect();
        let mut built = super::Renderer::build_compacted_blases(device, queue, positions, &new, true, false).into_iter();
        let blas = self
            .meshes
            .from
            .iter()
            .map(|from| from.and_then(|old| self.blas[old].take()).or_else(|| built.next()).expect("one for each mesh"))
            .collect();
        // The halves of a mixed mesh hold for as long as it does.
        let mut parts: Vec<Option<(solids::Split, [wgpu::Blas; 2])>> = splits
            .iter()
            .map(|split| {
                let first = split.first();
                let index = geometries.partition_point(|g| Self::first(g) <= first).checked_sub(1)?;
                let (was, now, _) = self.was(geometries, index)?;
                let old = split.moved(now, was);
                let at = self.parts.iter().position(|(s, _)| *s == old)?;
                Some((split.clone(), self.parts.swap_remove(at).1))
            })
            .collect();
        let missing: Vec<_> = splits.iter().zip(&parts).filter(|(_, p)| p.is_none()).map(|(s, _)| s.clone()).collect();
        let mut made = super::Renderer::build_parts(device, queue, positions, &missing, false).into_iter();
        for part in parts.iter_mut().filter(|p| p.is_none()) {
            *part = made.next();
        }
        (blas, parts.into_iter().flatten().collect())
    }
}
