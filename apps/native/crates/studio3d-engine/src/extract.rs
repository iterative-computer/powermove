//! Native scene boundary and two-level extraction, ported from Studio's
//! `extract.ts`/`blas.ts`. Evaluators own authored data; this cache owns only
//! derived geometry. Call on a worker, never on the UI thread.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::SceneExt;
use crate::bvh::{self, WideNode};
use crate::math::{Vec3, v3};
use crate::mesh::{Mesh, packed_corners};
use crate::scene::{GpuMaterial, GpuTri, Prepared, Scene};

pub use pm_render::scene3d::provider::SceneRequest;

/// Interface with the scene/core lane. No kernel mutations, JS or DOM calls.
pub trait SceneSource: Send + Sync {
    /// False cancels a superseded viewer refinement between GPU submissions.
    fn refine_progress(&self, _request: &SceneRequest, _progress: crate::status::RefineProgress) -> bool { true }
    /// Interactive fast viewport preview (Auto mode; never Full Quality, captures, or exports).
    fn is_interactive_preview(&self) -> bool { false }
    /// Any viewer preview (both Auto and Full Quality) that should cancel cleanly on user input.
    fn is_cancellable_preview(&self) -> bool { self.is_interactive_preview() }
    /// True cancels a superseded interactive preview without emitting refine_progress.
    fn preview_cancelled(&self, _request: &SceneRequest) -> bool { false }
    /// True when rendering a multi-frame video export sequence so Frame 0 uses
    /// the exact same video pipeline as Frames 1+.
    fn is_video_sequence(&self) -> bool { false }
    /// True for a small picture someone waits for, such as an agent's look at
    /// its edit. Haze, skin and fibers then take a video frame's paths, which
    /// resolve them as well several times faster.
    fn is_glance(&self) -> bool { false }
    /// False across a cut to another camera: neither the picture of the frame
    /// before nor the blur of this one reaches over it.
    fn same_shot(&self, _one: &SceneRequest, _other: &SceneRequest) -> bool { true }
    /// The 3D layers that are on at a time, from the top. Where these change, a
    /// video frame cannot be laid over the one beside it.
    fn layers_on(&self, _request: &SceneRequest) -> Vec<String> { vec![] }
    /// False while a viewer looks around the scene on its own (Viewport),
    /// rather than through the composition's camera.
    fn through_shot(&self, _request: &SceneRequest) -> bool { true }
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String>;
    /// The same scene while someone scrubs, looks around or plays it. Very
    /// fine shapes that are worked out anew for every picture may be coarser.
    /// `held` is what the last picture left on the GPU: a scene with the same
    /// meshes in the same order loads nothing, so one that something has just
    /// left may keep it, too small to be seen.
    fn moving_scene(&self, request: &SceneRequest, _held: &[MeshInstance]) -> Result<SceneInput, String> {
        self.scene(request)
    }
    /// Optional layer transforms before rounding for the GPU. They only hint
    /// which layers to guard when capturing light paths for moving objects.
    fn layer_motion_hints(&self, _request: &SceneRequest, _layers: &[String]) -> Vec<Option<[f64; 16]>> {
        Vec::new()
    }
    /// Optional composition-wide `TIMELINE_CAP_*` bitmask of runtime-guarded
    /// shader capabilities that may appear anywhere on the timeline, preventing
    /// synchronous mid-playback shader recompilation as layers enter and exit.
    fn timeline_cap_hints(&self, _request: &SceneRequest) -> u32 {
        0
    }
    /// Failed contributions omitted from this immutable scene, by timeline ID.
    fn layer_failures(&self, _request: &SceneRequest) -> Result<Vec<pm_render::LayerFailure>, String> { Ok(vec![]) }
    /// Optional saved/export policy. Legacy sources retain their authored sample
    /// count; native policy is resolved on the worker from the frozen document.
    fn final_quality(&self, _request: &SceneRequest) -> Result<Option<FinalQuality>, String> {
        Ok(None)
    }
    fn auxiliary_layers(&self, _request: &SceneRequest) -> Result<Vec<AuxiliaryLayer>, String> {
        Ok(vec![])
    }
}

/// Non-surface timeline layers still need a compositor answer. World owns the
/// visible environment; a surface may instead own the studio backdrop. At most
/// one output owns the void. Fog affects transport without drawing a proxy.
#[derive(Clone, Debug)]
pub struct AuxiliaryLayer {
    pub id: String,
    pub include_void: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FinalQuality {
    pub sampling: pm_studio::sampling::SamplingPolicy,
    pub min_samples: u32,
    pub max_samples: u32,
    pub noise_threshold: f32,
    pub max_bounces: u32,
    pub caustics: bool,
    pub denoise: bool,
    /// Off for a reference picture, which tests compare a video with.
    pub half_resolution_guides: bool,
    /// Has sampling bounds of its own instead of the usual ones.
    pub custom: bool,
    /// Shows what its rays found, which are many more. The export quality High.
    pub high: bool,
}
impl FinalQuality {
    /// A reference picture: retains full adaptive path tracing.
    pub fn unhurried(&self) -> bool {
        !self.half_resolution_guides
    }

    /// Authored custom quality or explicit high-sample / zero-threshold policy
    /// that must never downgrade to fixed-budget MetalFX or fast-adaptive shortcuts.
    pub fn strict_custom(&self) -> bool {
        // A custom preset with ordinary sample bounds (e.g. 8-32 spp) is a
        // budget, not a request for a reference render. Treating every custom
        // preset as strict sent whole video exports down the per-frame
        // adaptive path (30+ s a frame at 1080p).
        !self.high
            && (self.noise_threshold == 0.0
                || self.min_samples >= 32
                || (self.max_samples >= 256 && self.noise_threshold <= 0.03))
    }

    /// How many times Final's sampling an authored ceiling asks of a video
    /// frame, whose fixed passes do not count samples one by one.
    pub fn video_passes(&self) -> u32 {
        if self.custom { (self.max_samples / 128).clamp(1, 16) } else { 1 }
    }

    /// How many times the few rays of a preview a native video frame takes, a
    /// scene of this kind needing `least`. Finely textured things in many lamps
    /// gain from four, and little more from eight. Most shots need fewer, as
    /// refine.wgsl adds rays where they are missed.
    pub fn video_scale(&self, least: u32) -> u32 {
        (least * self.video_passes()).max(4)
    }

    pub fn validate(self) -> Result<Self, String> {
        if self.min_samples == 0
            || self.min_samples > self.max_samples
            || self.max_samples > 4096
            || !(1..=32).contains(&self.max_bounces)
            || !self.noise_threshold.is_finite()
            || !(0.0..=1.0).contains(&self.noise_threshold)
        {
            return Err("Invalid Studio render quality".into());
        }
        self.sampling.validate()?;
        Ok(self)
    }
}

/// Column-major affine object-to-world transform (the editor's matrix order).
#[derive(Clone, Copy, Debug)]
pub struct Transform(pub [f32; 16]);

impl Default for Transform {
    fn default() -> Self {
        Self([
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ])
    }
}

impl Transform {
    pub fn validate(self) -> Result<(),String> { self.rows().map(|_|()) }
    fn rows(self) -> Result<[[f32; 4]; 9], String> {
        let w = self.0;
        if !w.iter().all(|x| x.is_finite()) || [w[3], w[7], w[11], w[15]] != [0., 0., 0., 1.] {
            return Err("Studio requires a finite affine transform".into());
        }
        let a = v3(w[0], w[1], w[2]);
        let b = v3(w[4], w[5], w[6]);
        let c = v3(w[8], w[9], w[10]);
        let det = a.dot(b.cross(c));
        if det == 0. || !det.is_finite() {
            return Err("Studio refuses a singular instance transform".into());
        }
        let inv = [b.cross(c) / det, c.cross(a) / det, a.cross(b) / det];
        let t = v3(w[12], w[13], w[14]);
        let out = [
            inv[0].to4(-inv[0].dot(t)),
            inv[1].to4(-inv[1].dot(t)),
            inv[2].to4(-inv[2].dot(t)),
            [inv[0].x, inv[1].x, inv[2].x, 0.],
            [inv[0].y, inv[1].y, inv[2].y, 0.],
            [inv[0].z, inv[1].z, inv[2].z, 0.],
            [w[0], w[4], w[8], 0.],
            [w[1], w[5], w[9], 0.],
            [w[2], w[6], w[10], 0.],
        ];
        if !out.iter().flatten().all(|x| x.is_finite()) {
            return Err("Studio transform inverse overflow".into());
        }
        Ok(out)
    }

    pub fn point(self, p: Vec3) -> Vec3 {
        let w = self.0;
        v3(
            w[0] * p.x + w[4] * p.y + w[8] * p.z + w[12],
            w[1] * p.x + w[5] * p.y + w[9] * p.z + w[13],
            w[2] * p.x + w[6] * p.y + w[10] * p.z + w[14],
        )
    }
}

/// Immutable imported vertex data carried beside the shared engine mesh.
#[derive(Clone, Debug, Default)]
pub struct VertexAttributes {
    pub colors: Arc<Vec<[f32; 4]>>,
    pub secondary_uvs: Arc<Vec<[f32; 2]>>,
    pub flat_shading: bool,
    /// For a surface whose look is a program: each corner's place and packed
    /// facing (see [`VertexAttributes::facing`]) as the shape was made, and
    /// which copy it belongs to. Takes the room of the secondary UVs.
    pub rest: Arc<Vec<[f32; 4]>>,
    pub items: Arc<Vec<f32>>,
}
impl VertexAttributes {
    /// A direction as a whole number under 2^24, which every float holds.
    pub fn facing(n: Vec3) -> f32 {
        let sum = n.x.abs() + n.y.abs() + n.z.abs();
        if sum < 1e-12 || !sum.is_finite() {
            return Self::facing(crate::math::v3(0., 0., 1.));
        }
        let (mut x, mut y) = (n.x / sum, n.y / sum);
        if n.z < 0. {
            let side = |v: f32| if v >= 0. { 1. } else { -1. };
            (x, y) = ((1. - y.abs()) * side(x), (1. - x.abs()) * side(y));
        }
        let step = |v: f32| ((v * 0.5 + 0.5) * 4095.).round().clamp(0., 4095.);
        step(x) + 4096. * step(y)
    }

    fn digest(&self) -> [u64; 4] {
        let mut h = [0u64; 4];
        let mut hdr = [0u8; 17];
        hdr[0] = u8::from(self.flat_shading);
        hdr[1..9].copy_from_slice(&(self.colors.len() as u64).to_le_bytes());
        hdr[9..17].copy_from_slice(&(self.secondary_uvs.len() as u64).to_le_bytes());
        fold_digest(&mut h, digest_bytes(&hdr, 0x7661_7474_7268_6472));
        fold_digest(
            &mut h,
            digest_bytes(bytemuck::cast_slice(&self.colors), 0x7661_7474_7263_6f6c),
        );
        fold_digest(
            &mut h,
            digest_bytes(
                bytemuck::cast_slice(&self.secondary_uvs),
                0x7661_7474_7275_7632,
            ),
        );
        if !self.rest.is_empty() {
            fold_digest(&mut h, digest_bytes(bytemuck::cast_slice(&self.rest), 0x7661_7474_7265_7374));
            fold_digest(&mut h, digest_bytes(bytemuck::cast_slice(&self.items), 0x7661_7474_6974_656d));
        }
        h
    }

    fn same_bytes(&self, other: &Self) -> bool {
        self.flat_shading == other.flat_shading
            && bytemuck::cast_slice::<_, u8>(&self.colors)
                == bytemuck::cast_slice::<_, u8>(&other.colors)
            && bytemuck::cast_slice::<_, u8>(&self.secondary_uvs)
                == bytemuck::cast_slice::<_, u8>(&other.secondary_uvs)
            && bytemuck::cast_slice::<_, u8>(&self.rest) == bytemuck::cast_slice::<_, u8>(&other.rest)
            && bytemuck::cast_slice::<_, u8>(&self.items) == bytemuck::cast_slice::<_, u8>(&other.items)
    }

    /// Exact-byte interning preserves BLAS identity across snapshot replacement
    /// without retaining duplicate raw copies of vertex buffers in the cache key.
    pub fn shared(self) -> Result<Arc<Self>, String> {
        static CACHE: std::sync::OnceLock<
            std::sync::Mutex<HashMap<[u64; 4], Vec<std::sync::Weak<VertexAttributes>>>>,
        > = std::sync::OnceLock::new();
        let key = self.digest();
        let mut cache = CACHE
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| "Studio vertex attribute cache poisoned")?;
        if let Some(bucket) = cache.get_mut(&key) {
            bucket.retain(|w| w.strong_count() > 0);
            for weak in bucket.iter() {
                if let Some(value) = weak.upgrade()
                    && self.same_bytes(&value)
                {
                    return Ok(value);
                }
            }
        }
        // A large model can have a different color stream for every part.
        // Dropping a live bucket breaks BLAS identity on the next snapshot.
        // Sweep expired entries when the table is about to grow, keeping
        // the exact-byte check above for collisions.
        if cache.len() == cache.capacity() && cache.len() >= 512 {
            cache.retain(|_, bucket| {
                bucket.retain(|w| w.strong_count() > 0);
                !bucket.is_empty()
            });
        }
        let value = Arc::new(self);
        cache.entry(key).or_default().push(Arc::downgrade(&value));
        Ok(value)
    }
}

#[derive(Clone)]
pub struct MeshInstance {
    pub layer: String,
    /// Geometry is immutable; the same Arc reuses its BLAS after motion.
    pub mesh: Arc<Mesh>,
    pub attributes: Option<Arc<VertexAttributes>>,
    pub material: usize,
    /// Local face-material IDs map through this palette. None retains the
    /// engine's absolute scene-material IDs; empty face data uses `material`.
    pub material_palette: Option<Arc<Vec<usize>>>,
    /// Shadow-only objects remain in transport while primary camera rays skip them.
    pub primary_visible: bool,
    pub world: Transform,
}

/// Equal-sized sRGB RGBA8 map-array layers, already oriented to mesh UVs.
#[derive(Clone)]
pub struct TextureMaps {
    pub width: u32,
    pub height: u32,
    /// Shared with decoded images and the uploaded map identity. Equality
    /// still compares bytes when the allocations differ.
    pub layers: Vec<Arc<Vec<u8>>>,
}

impl TextureMaps {
    pub(crate) fn same_layout(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.layers.len() == other.layers.len()
    }

    pub(crate) fn same_layer(&self, other: &Self, index: usize) -> bool {
        let (a, b) = (&self.layers[index], &other.layers[index]);
        Arc::ptr_eq(a, b) || a == b
    }
}
impl PartialEq for TextureMaps {
    fn eq(&self, other: &Self) -> bool {
        self.same_layout(other) && (0..self.layers.len()).all(|i| self.same_layer(other, i))
    }
}
impl Eq for TextureMaps {}

/// Evaluated view values the original Rust prototype did not carry.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// Forward, right, up in world space, preserving authored camera roll.
    pub basis: Option<[Vec3; 3]>,
    pub ground: Option<Vec3>,
    pub floor_y: f32,
    /// Explicit backdrop opacity; None keeps prototype shadow-catcher policy.
    pub backdrop_opaque: Option<bool>,
    pub shadows: bool,
    pub ambient: Vec3,
    /// Half the vertical extent in scene units; None selects perspective.
    pub orthographic_span: Option<f32>,
    pub clip_planes: Option<[f32; 2]>,
    /// Blades, rotation radians, roundness, aspect; matches shared shader data.
    pub iris: [f32; 4],
}
impl Default for View {
    fn default() -> Self {
        Self {
            basis: None,
            ground: None,
            floor_y: 0.,
            backdrop_opaque: None,
            shadows: true,
            ambient: Vec3::ZERO,
            orthographic_span: None,
            clip_planes: None,
            iris: [0., 0., 0., 1.],
        }
    }
}

pub struct SceneInput {
    /// Camera, light, environment and backdrop values. Objects are ignored:
    /// geometry comes exclusively from `instances`.
    pub scene: Scene,
    pub instances: Vec<MeshInstance>,
    /// Full physical material records, including map indices and opacity.
    /// None uses the Scene's materials.
    pub materials: Option<Vec<GpuMaterial>>,
    pub maps: Option<TextureMaps>,
    pub view: View,
}

struct BlasData {
    positions: Vec<[f32; 4]>,
    tris: Vec<GpuTri>,
    nodes: Vec<WideNode>,
}

struct Blas {
    mesh: Arc<Mesh>,
    _attributes: Option<Arc<VertexAttributes>>,
    bounds: (Vec3, Vec3),
    tri_count: usize,
    pos_count: usize,
    node_count: usize,
    has_bvh: bool,
    data: Option<BlasData>,
}

struct WorldCache {
    lights: Vec<crate::scene::GpuLight>,
    key: Vec<u8>,
    shared: Option<Arc<[Vec3]>>,
    pixels_len: usize,
    pixels_digest: [u64; 4],
    header: [[f32; 4]; 6],
    len: usize,
    baked_pixels: Vec<Vec3>,
    tail: Option<Vec<[f32; 4]>>,
}

#[derive(Default)]
pub struct Extractor {
    cache: HashMap<(usize, usize), Blas>,
    world_cache: Option<WorldCache>,
    world_generation: u64,
    environment_generation: u64,
    pub builds: u64,
}

pub(crate) struct RtStreamJob {
    mesh: Arc<Mesh>,
    attributes: Option<Arc<VertexAttributes>>,
    material: usize,
    material_palette: Option<Arc<Vec<usize>>>,
    tri_offset: usize,
    tri_count: usize,
}

impl RtStreamJob {
    /// The same triangles would be written, but for where their corners are and
    /// what those carry. Counts, materials and places in the buffers all hold.
    fn same_slots(&self, other: &Self) -> bool {
        let palette = |j: &Self| j.material_palette.clone();
        self.tri_offset == other.tri_offset
            && self.tri_count == other.tri_count
            && self.material == other.material
            && palette(self) == palette(other)
            && self.same_faces(other)
    }

    /// Each triangle names the same one of the mesh's materials.
    fn same_faces(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.mesh, &other.mesh) || self.mesh.triangle_materials == other.mesh.triangle_materials
    }

    fn same_corners(&self, other: &Self) -> bool {
        fn same<T: bytemuck::Pod>(a: &[T], b: &[T]) -> bool {
            bytemuck::cast_slice::<_, u8>(a) == bytemuck::cast_slice::<_, u8>(b)
        }
        let (a, b) = (&self.mesh, &other.mesh);
        (Arc::ptr_eq(a, b)
            || (same(&a.positions, &b.positions)
                && same(&a.indices, &b.indices)
                && same(&a.normals, &b.normals)
                && same(&a.uvs, &b.uvs)
                && same(&a.colors, &b.colors)))
            && match (&self.attributes, &other.attributes) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.same_bytes(b),
                (None, None) => true,
                _ => false,
            }
    }
}

pub(crate) struct RtGeometryStream {
    jobs: Arc<Vec<RtStreamJob>>,
    total_tris: usize,
}

const STREAM_DIGEST_BLOCK: usize = 4096;

impl RtGeometryStream {
    /// Compute per-material triangle counts directly from job metadata in O(jobs)
    /// when meshes have uniform materials (avoiding a 244 MB full-scene scan).
    pub(crate) fn material_tri_counts(&self, mat_count: usize) -> Vec<u32> {
        let mut counts = vec![0u32; mat_count];
        for job in self.jobs.iter() {
            let mesh = &job.mesh;
            if mesh.triangle_materials.is_empty() {
                if let Some(c) = counts.get_mut(job.material) {
                    *c = c.saturating_add(job.tri_count as u32);
                }
            } else {
                let palette = job.material_palette.as_deref().map(Vec::as_slice);
                for &local in &mesh.triangle_materials[..job.tri_count] {
                    let idx = palette.map_or(local as usize, |p| p[local as usize]);
                    if let Some(c) = counts.get_mut(idx) {
                        *c = c.saturating_add(1);
                    }
                }
            }
        }
        counts
    }

    fn pack_block(
        &self,
        block_start: usize,
        block_len: usize,
        out_positions: &mut [[f32; 4]],
        out_tris: &mut [GpuTri],
        compute_digest: bool,
    ) -> ([u64; 4], bool) {
        const PACKED_WHITE: f32 = f32::from_bits(0xffff_ffff);
        // Locate first job overlapping block_start via binary search.
        let mut job_idx = self
            .jobs
            .partition_point(|j| j.tri_offset + j.tri_count <= block_start);
        let mut written = 0usize;
        let mut has_vertex_alpha = false;
        while written < block_len && job_idx < self.jobs.len() {
            let job = &self.jobs[job_idx];
            let local_start = (block_start + written).saturating_sub(job.tri_offset);
            let avail = job.tri_count.saturating_sub(local_start);
            let take = avail.min(block_len - written);
            let mesh = &job.mesh;
            let extra = job.attributes.as_deref();
            let default_mat = job.material as f32;
            let palette = job.material_palette.as_deref().map(Vec::as_slice);
            let has_face_mats = !mesh.triangle_materials.is_empty();
            let flat = extra.is_some_and(|a| a.flat_shading);
            let has_normals = !flat && mesh.normals.len() >= mesh.positions.len();
            let has_full_uvs = mesh.uvs.len() >= mesh.positions.len();
            let no_uvs = mesh.uvs.is_empty();
            let has_sec_uvs = extra.is_some_and(|a| !a.secondary_uvs.is_empty() || !a.rest.is_empty());
            let has_extra_colors = extra.is_some_and(|a| !a.colors.is_empty());
            let has_colors = !mesh.colors.is_empty() || has_extra_colors;

            if has_normals && !has_sec_uvs && !has_colors && (has_full_uvs || no_uvs) {
                let positions = &mesh.positions;
                let normals = &mesh.normals;
                let uvs = &mesh.uvs;
                let indices = &mesh.indices[local_start..local_start + take];
                if has_full_uvs && !has_face_mats {
                    for (k, &t) in indices.iter().enumerate() {
                        let (i0, i1, i2) = (t[0] as usize, t[1] as usize, t[2] as usize);
                        let p = [positions[i0], positions[i1], positions[i2]];
                        let uv = [uvs[i0], uvs[i1], uvs[i2]];
                        let tan = crate::packing::tangent(p, uv);
                        let dst = written + k;
                        out_positions[dst * 3..dst * 3 + 3].copy_from_slice(&packed_corners(p));
                        out_tris[dst] = GpuTri {
                            n: [
                                normals[i0].to4(PACKED_WHITE),
                                normals[i1].to4(PACKED_WHITE),
                                normals[i2].to4(PACKED_WHITE),
                            ],
                            uv01: [uv[0][0], uv[0][1], uv[1][0], uv[1][1]],
                            uv2m: [uv[2][0], uv[2][1], default_mat, 0.],
                            tangent: tan,
                            uv01_secondary: [uv[0][0], uv[0][1], uv[1][0], uv[1][1]],
                            uv2_secondary: [uv[2][0], uv[2][1], 0., 0.],
                            tangent_secondary: tan,
                        };
                    }
                } else {
                    for (k, &t) in indices.iter().enumerate() {
                        let face_index = local_start + k;
                        let mat_id = if !has_face_mats {
                            default_mat
                        } else {
                            let local = mesh.triangle_materials[face_index] as usize;
                            palette.map_or(local, |p| p[local]) as f32
                        };
                        let (i0, i1, i2) = (t[0] as usize, t[1] as usize, t[2] as usize);
                        let p = [positions[i0], positions[i1], positions[i2]];
                        let uv = if has_full_uvs {
                            [uvs[i0], uvs[i1], uvs[i2]]
                        } else {
                            [[0.; 2]; 3]
                        };
                        let tan = crate::packing::tangent(p, uv);
                        let dst = written + k;
                        out_positions[dst * 3..dst * 3 + 3].copy_from_slice(&packed_corners(p));
                        out_tris[dst] = GpuTri {
                            n: [
                                normals[i0].to4(PACKED_WHITE),
                                normals[i1].to4(PACKED_WHITE),
                                normals[i2].to4(PACKED_WHITE),
                            ],
                            uv01: [uv[0][0], uv[0][1], uv[1][0], uv[1][1]],
                            uv2m: [uv[2][0], uv[2][1], mat_id, 0.],
                            tangent: tan,
                            uv01_secondary: [uv[0][0], uv[0][1], uv[1][0], uv[1][1]],
                            uv2_secondary: [uv[2][0], uv[2][1], 0., 0.],
                            tangent_secondary: tan,
                        };
                    }
                }
            } else {
                for k in 0..take {
                    let face_index = local_start + k;
                    let t = mesh.indices[face_index];
                    let mat_id = if !has_face_mats {
                        default_mat
                    } else {
                        let local = mesh.triangle_materials[face_index] as usize;
                        palette.map_or(local, |p| p[local]) as f32
                    };
                    let (p, tri) = pack_triangle(mesh, extra, t, mat_id);
                    if has_extra_colors
                        && !has_vertex_alpha
                        && (((tri.n[0][3].to_bits() & tri.n[1][3].to_bits() & tri.n[2][3].to_bits()) >> 24) < 255)
                    {
                        has_vertex_alpha = true;
                    }
                    let dst = written + k;
                    out_positions[dst * 3..dst * 3 + 3].copy_from_slice(&packed_corners(p));
                    out_tris[dst] = tri;
                }
            }
            written += take;
            job_idx += 1;
        }
        let h = if compute_digest {
            let mut h = digest_bytes(
                bytemuck::cast_slice(&out_positions[..block_len * 3]),
                block_start as u64 ^ 1,
            );
            fold_digest(
                &mut h,
                digest_bytes(
                    bytemuck::cast_slice(&out_tris[..block_len]),
                    block_start as u64 ^ 2,
                ),
            );
            h
        } else {
            [0u64; 4]
        };
        (h, has_vertex_alpha)
    }

    /// Pack triangles `[tri_start .. tri_start + written)` directly into the
    /// provided staging slices in parallel across CPU cores, folding each
    /// fixed 4,096-tri block hash into `digest_acc` in deterministic order.
    /// Returns `(written, has_vertex_alpha)`.
    pub(crate) fn fill_range(
        &self,
        tri_start: usize,
        out_positions: &mut [[f32; 4]],
        out_tris: &mut [GpuTri],
        digest_acc: Option<&mut [u64; 4]>,
    ) -> (usize, bool) {
        let cap = out_tris.len().min(out_positions.len() / 3);
        let written = self.total_tris.saturating_sub(tri_start).min(cap);
        if written == 0 {
            return (0, false);
        }
        let compute_digest = digest_acc.is_some();
        let block_count = written.div_ceil(STREAM_DIGEST_BLOCK);
        let workers = if block_count >= 2 {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get().min(8))
                .min(block_count)
        } else {
            1
        };
        let mut results = vec![([0u64; 4], false); block_count];
        if workers <= 1 {
            for (bi, slot) in results.iter_mut().enumerate() {
                let rel = bi * STREAM_DIGEST_BLOCK;
                let len = (written - rel).min(STREAM_DIGEST_BLOCK);
                *slot = self.pack_block(
                    tri_start + rel,
                    len,
                    &mut out_positions[rel * 3..(rel + len) * 3],
                    &mut out_tris[rel..rel + len],
                    compute_digest,
                );
            }
        } else {
            let blocks_per_worker = block_count.div_ceil(workers);
            let faces_per_worker = blocks_per_worker * STREAM_DIGEST_BLOCK;
            std::thread::scope(|scope| {
                let mut pos_rest = &mut out_positions[..written * 3];
                let mut tri_rest = &mut out_tris[..written];
                let mut res_rest = &mut results[..];
                let mut rel_offset = 0usize;
                while rel_offset < written {
                    let take_faces = (written - rel_offset).min(faces_per_worker);
                    let take_blocks = take_faces.div_ceil(STREAM_DIGEST_BLOCK);
                    let (p_head, p_tail) = pos_rest.split_at_mut(take_faces * 3);
                    let (t_head, t_tail) = tri_rest.split_at_mut(take_faces);
                    let (r_head, r_tail) = res_rest.split_at_mut(take_blocks);
                    pos_rest = p_tail;
                    tri_rest = t_tail;
                    res_rest = r_tail;
                    let base = tri_start + rel_offset;
                    scope.spawn(move || {
                        for (bi, slot) in r_head.iter_mut().enumerate() {
                            let local = bi * STREAM_DIGEST_BLOCK;
                            let len = (take_faces - local).min(STREAM_DIGEST_BLOCK);
                            *slot = self.pack_block(
                                base + local,
                                len,
                                &mut p_head[local * 3..(local + len) * 3],
                                &mut t_head[local..local + len],
                                compute_digest,
                            );
                        }
                    });
                    rel_offset += take_faces;
                }
            });
        }
        let mut has_vertex_alpha = false;
        if let Some(acc) = digest_acc {
            for (h, alpha) in results {
                fold_digest(acc, h);
                has_vertex_alpha |= alpha;
            }
        } else {
            for (_, alpha) in results {
                has_vertex_alpha |= alpha;
            }
        }
        (written, has_vertex_alpha)
    }

    /// Compute the exact same deterministic 256-bit digest as `fill_range`
    /// using small per-thread scratch buffers (~750 KB/thread) with zero
    /// full-scene CPU allocation.
    pub(crate) fn compute_digest(&self) -> [u64; 4] {
        if self.total_tris == 0 {
            return [0u64; 4];
        }
        let block_count = self.total_tris.div_ceil(STREAM_DIGEST_BLOCK);
        let workers = if block_count >= 2 {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get().min(8))
                .min(block_count)
        } else {
            1
        };
        let mut hashes = vec![[0u64; 4]; block_count];
        if workers <= 1 {
            let mut pos_buf = vec![[0f32; 4]; STREAM_DIGEST_BLOCK * 3];
            let mut tri_buf: Vec<GpuTri> = vec![bytemuck::Zeroable::zeroed(); STREAM_DIGEST_BLOCK];
            for (bi, h_slot) in hashes.iter_mut().enumerate() {
                let start = bi * STREAM_DIGEST_BLOCK;
                let len = (self.total_tris - start).min(STREAM_DIGEST_BLOCK);
                *h_slot = self.pack_block(start, len, &mut pos_buf, &mut tri_buf, true).0;
            }
        } else {
            let chunk_blocks = block_count.div_ceil(workers);
            std::thread::scope(|scope| {
                for (wi, h_chunk) in hashes.chunks_mut(chunk_blocks).enumerate() {
                    let b0 = wi * chunk_blocks;
                    scope.spawn(move || {
                        let mut pos_buf = vec![[0f32; 4]; STREAM_DIGEST_BLOCK * 3];
                        let mut tri_buf: Vec<GpuTri> =
                            vec![bytemuck::Zeroable::zeroed(); STREAM_DIGEST_BLOCK];
                        for (bi, h_slot) in h_chunk.iter_mut().enumerate() {
                            let start = (b0 + bi) * STREAM_DIGEST_BLOCK;
                            let len = (self.total_tris - start).min(STREAM_DIGEST_BLOCK);
                            *h_slot = self.pack_block(start, len, &mut pos_buf, &mut tri_buf, true).0;
                        }
                    });
                }
            });
        }
        let mut acc = [0u64; 4];
        for h in hashes {
            fold_digest(&mut acc, h);
        }
        acc
    }
}

// glTF often splits one rigid object into many primitives by material.
// The material index already travels with each triangle. Adjacent, unshared
// primitives with identical instance data can occupy one contiguous BLAS.
fn same_placement(a: &MeshInstance, b: &MeshInstance) -> bool {
    a.layer == b.layer && a.primary_visible == b.primary_visible && a.world.0 == b.world.0
}

fn rigid_joins(parts: &[MeshInstance]) -> Vec<bool> {
    let mut shared = HashMap::with_capacity(parts.len());
    for p in parts {
        shared.entry(Arc::as_ptr(&p.mesh)).and_modify(|v| *v = true).or_insert(false);
    }
    parts.windows(2).map(|pair| {
        pair.iter().all(|p| !p.mesh.indices.is_empty() && !shared[&Arc::as_ptr(&p.mesh)])
            && same_placement(&pair[0], &pair[1])
    }).collect()
}

/// Note the numbers that the materials of `there` have in `here`, unless one of
/// them has another already.
fn renumber(materials: &mut [Option<u32>], here: &[RtStreamJob], there: &[RtStreamJob]) -> bool {
    let mut pairs = Vec::new();
    for (a, b) in here.iter().zip(there) {
        match (&a.material_palette, &b.material_palette) {
            _ if a.mesh.triangle_materials.is_empty() => pairs.push((b.material, a.material)),
            (Some(a), Some(b)) if a.len() == b.len() => pairs.extend(b.iter().copied().zip(a.iter().copied())),
            (None, None) => pairs.extend(a.mesh.triangle_materials.iter().map(|&m| (m as usize, m as usize))),
            _ => return false,
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    let agrees = pairs.windows(2).all(|p| p[0].0 != p[1].0)
        && pairs.iter().all(|&(old, new)| materials.get(old).is_some_and(|m| m.is_none_or(|m| m as usize == new)));
    if agrees {
        for (old, new) in pairs {
            materials[old] = Some(new as u32);
        }
    }
    agrees
}

/// More than this at once goes through the full upload, which is made for it.
const PATCH_TRIANGLES: usize = 400_000;

pub struct Extracted {
    pub(crate) rt_joins: Vec<bool>,
    pub(crate) world_generation: u64,
    pub(crate) environment_generation: u64,
    // Before per-mesh vertex color flags are applied.
    material_input: Vec<GpuMaterial>,
    pub(crate) tlas_capacity: usize,
    pub(crate) photon_bounds: Vec<[[f32;3];2]>,
    pub(crate) placement_order: Vec<u32>,
    pub(crate) position_count: usize,
    pub(crate) triangle_count: usize,
    pub(crate) blas_node_count: usize,
    pub(crate) sdata_len: usize,
    pub(crate) geometry_digest: [u64; 4],
    pub(crate) digest_ready: bool,
    pub(crate) rt_stream: Option<RtGeometryStream>,
    /// What fills the streamed buffers, in order. The meshes themselves are
    /// the scene's own: this keeps no copy of them.
    rt_jobs: Arc<Vec<RtStreamJob>>,
    pub prepared: Prepared,
    /// Stable first-appearance order; indices are exactly the shader's IDs.
    pub layers: Vec<String>,
    pub bounds: (Vec3, Vec3),
}

impl Extracted {
    pub(crate) fn accepts_placements(&self, parts: &[MeshInstance]) -> bool {
        self.rt_joins.is_empty() || (parts.len() == self.rt_joins.len() + 1
            && self.rt_joins.iter().zip(parts.windows(2))
                .all(|(&join, pair)| !join || same_placement(&pair[0], &pair[1])))
    }

    /// The meshes to write again over those of `old`, as indices into the
    /// geometries, when everything else keeps its place in the buffers. One
    /// moving cloth must not send the million triangles around it again.
    /// `None` when too much differs for that.
    pub(crate) fn patch_of(&self, old: &Self) -> Option<Vec<usize>> {
        let ranges = |e: &Self| -> Option<Vec<(u32, u32)>> {
            Some(e.prepared.instancing.as_ref()?.geometries.iter().map(|g| (g.first_vertex, g.vertex_count)).collect())
        };
        if self.rt_stream.is_none()
            || old.rt_jobs.is_empty()
            || self.triangle_count != old.triangle_count
            || self.position_count != old.position_count
            || self.rt_jobs.len() != old.rt_jobs.len()
            || ranges(self)? != ranges(old)?
            || !self.rt_jobs.iter().zip(old.rt_jobs.iter()).all(|(a, b)| a.same_slots(b))
        {
            return None;
        }
        let geometries = &self.prepared.instancing.as_ref()?.geometries;
        let mut dirty = Vec::new();
        let mut triangles = 0;
        for (job, _) in self.rt_jobs.iter().zip(old.rt_jobs.iter()).filter(|(a, b)| !a.same_corners(b)) {
            // Primitives joined into one geometry are written together.
            let index = geometries.partition_point(|g| g.first_vertex as usize <= job.tri_offset * 3).checked_sub(1)?;
            if dirty.last() != Some(&index) {
                dirty.push(index);
                triangles += geometries[index].vertex_count as usize / 3;
            }
        }
        (triangles <= PATCH_TRIANGLES).then_some(dirty)
    }

    /// The meshes of `old` that are here too, for when others came or went.
    /// `None` when most of it has to be written anyway.
    pub(crate) fn kept_from(&self, old: &Self) -> Option<pm_studio::gpu::KeptMeshes> {
        self.rt_stream.as_ref()?;
        let before = &old.prepared.instancing.as_ref()?.geometries;
        let now = &self.prepared.instancing.as_ref()?.geometries;
        // Primitives joined into one geometry are its triangles together.
        fn jobs<'a>(all: &'a [RtStreamJob], g: &pm_studio::gpu::RtGeometry) -> &'a [RtStreamJob] {
            let at = |vertex: u32| all.partition_point(|j| j.tri_offset * 3 < vertex as usize);
            &all[at(g.first_vertex)..at(g.first_vertex + g.vertex_count)]
        }
        let mut unclaimed: HashMap<Vec<usize>, Vec<usize>> = HashMap::new();
        let counts = |jobs: &[RtStreamJob]| jobs.iter().map(|j| j.tri_count).collect::<Vec<_>>();
        for (index, g) in before.iter().enumerate().rev() {
            unclaimed.entry(counts(jobs(&old.rt_jobs, g))).or_default().push(index);
        }
        let mut materials = vec![None; old.prepared.materials.len()];
        let mut written = 0;
        let mut from = Vec::with_capacity(now.len());
        for g in now {
            let here = jobs(&self.rt_jobs, g);
            let found = unclaimed.get_mut(&counts(here)).and_then(|list| {
                // The next one in order is nearly always it.
                let at = list.iter().rposition(|&index| {
                    let there = jobs(&old.rt_jobs, &before[index]);
                    here.iter().zip(there).all(|(a, b)| a.same_faces(b) && a.same_corners(b))
                        && renumber(&mut materials, here, there)
                })?;
                Some(list.remove(at))
            });
            if found.is_none() {
                written += g.vertex_count as usize / 3;
            }
            from.push(found);
        }
        (written <= PATCH_TRIANGLES && written * 2 <= self.triangle_count).then(|| pm_studio::gpu::KeptMeshes {
            from,
            old: before.clone(),
            materials: materials.iter().enumerate().map(|(i, m)| m.unwrap_or(i as u32)).collect(),
        })
    }

    /// Ensure `geometry_digest` is populated (computing from `rt_stream` if
    /// hardware-RT streaming deferred it).
    pub(crate) fn ensure_rt_digest(&mut self) {
        if !self.digest_ready
            && let Some(stream) = &self.rt_stream
        {
            self.geometry_digest = stream.compute_digest();
            self.digest_ready = true;
        }
    }

    /// Drop immutable CPU geometry buffers and streaming job handles after they
    /// have been uploaded to the GPU, retaining counts, TLAS prefix, materials,
    /// dynamic `sdata` + 6-row world header, and the 256-bit geometry digest.
    pub(crate) fn release_uploaded_geometry(&mut self) {
        self.prepared.positions = Vec::new();
        self.prepared.tris = Vec::new();
        self.rt_stream = None;
        if self.prepared.nodes.len() > self.tlas_capacity {
            self.prepared.nodes.truncate(self.tlas_capacity);
            self.prepared.nodes.shrink_to_fit();
        }
        let world_start = self.prepared.lights.len() * 4 + self.placement_order.len() * 9;
        let keep_sdata = (world_start + 6).min(self.prepared.sdata.len());
        if self.prepared.sdata.len() > keep_sdata {
            self.prepared.sdata.truncate(keep_sdata);
            self.prepared.sdata.shrink_to_fit();
        }
    }
}

#[inline]
fn mix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn digest_bytes(bytes: &[u8], seed: u64) -> [u64; 4] {
    let mut h0 = mix64(seed ^ 0x243f_6a88_85a3_08d3 ^ bytes.len() as u64);
    let mut h1 = mix64(seed ^ 0x1319_8a2e_0370_7344);
    let mut h2 = mix64(seed ^ 0xa409_3822_299f_31d0);
    let mut h3 = mix64(seed ^ 0x082e_fa98_ec4e_6c89);
    let mut chunks = bytes.chunks_exact(32);
    for c in &mut chunks {
        let w0 = u64::from_le_bytes(c[0..8].try_into().unwrap());
        let w1 = u64::from_le_bytes(c[8..16].try_into().unwrap());
        let w2 = u64::from_le_bytes(c[16..24].try_into().unwrap());
        let w3 = u64::from_le_bytes(c[24..32].try_into().unwrap());
        h0 = h0.wrapping_add(w0).rotate_left(27).wrapping_mul(0x9e37_79b1_85eb_ca87);
        h1 = h1.wrapping_add(w1).rotate_left(31).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
        h2 = h2.wrapping_add(w2).rotate_left(29).wrapping_mul(0x1656_67b1_9e37_79f9);
        h3 = h3.wrapping_add(w3).rotate_left(33).wrapping_mul(0x85eb_ca77_c2b2_ae63);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = [0u8; 32];
        tail[..rem.len()].copy_from_slice(rem);
        h0 = mix64(h0 ^ u64::from_le_bytes(tail[0..8].try_into().unwrap()));
        h1 = mix64(h1 ^ u64::from_le_bytes(tail[8..16].try_into().unwrap()));
        h2 = mix64(h2 ^ u64::from_le_bytes(tail[16..24].try_into().unwrap()));
        h3 = mix64(h3 ^ u64::from_le_bytes(tail[24..32].try_into().unwrap()));
    }
    [
        mix64(h0 ^ h2),
        mix64(h1 ^ h3),
        mix64(h2 ^ h0.rotate_left(17)),
        mix64(h3 ^ h1.rotate_left(19)),
    ]
}

fn fold_digest(acc: &mut [u64; 4], part: [u64; 4]) {
    acc[0] = mix64(acc[0] ^ part[0].wrapping_add(0x9e37_79b9_7f4a_7c15));
    acc[1] = mix64(acc[1] ^ part[1].wrapping_add(acc[0]));
    acc[2] = mix64(acc[2] ^ part[2].wrapping_add(acc[1]));
    acc[3] = mix64(acc[3] ^ part[3].wrapping_add(acc[2]));
}

fn validate_mesh_except_indices(mesh: &Mesh, extra: Option<&VertexAttributes>) -> Result<(), String> {
    if extra.is_some_and(|a| {
        (!a.colors.is_empty() && a.colors.len() != mesh.positions.len())
            || (!a.secondary_uvs.is_empty() && a.secondary_uvs.len() != mesh.positions.len())
            || (!a.rest.is_empty() && a.rest.len() != mesh.positions.len())
            || (!a.items.is_empty() && a.items.len() != a.rest.len())
            || a.rest.iter().flatten().chain(a.items.iter()).any(|v| !v.is_finite())
            || a.colors
                .iter()
                .flatten()
                .chain(a.secondary_uvs.iter().flatten())
                .any(|v| !v.is_finite())
    }) {
        return Err("Invalid Studio imported vertex attributes".into());
    }
    if mesh
        .positions
        .iter()
        .chain(&mesh.normals)
        .chain(&mesh.colors)
        .any(|p| ![p.x, p.y, p.z].iter().all(|x| x.is_finite()))
        || mesh.uvs.iter().flatten().any(|x| !x.is_finite())
    {
        return Err("non-finite Studio geometry".into());
    }
    if (!mesh.colors.is_empty() && mesh.colors.len() != mesh.positions.len())
        || (!mesh.triangle_materials.is_empty()
            && mesh.triangle_materials.len() != mesh.indices.len())
        || mesh.triangle_materials.iter().any(|&m| m >= 16_777_216)
    {
        return Err("Invalid Studio vertex colors or face materials".into());
    }
    Ok(())
}

pub fn validate_mesh(mesh: &Mesh, extra: Option<&VertexAttributes>) -> Result<(), String> {
    validate_mesh_except_indices(mesh, extra)?;
    if mesh.indices.iter().flatten().any(|&i|i as usize>=mesh.positions.len()) {
        return Err("Studio triangle index out of bounds".into());
    }
    Ok(())
}

fn pack_triangle(
    mesh: &Mesh,
    extra: Option<&VertexAttributes>,
    t: [u32; 3],
    material_id: f32,
) -> ([Vec3; 3], GpuTri) {
    let p = t.map(|i| mesh.positions[i as usize]);
    let face = (p[1] - p[0]).cross(p[2] - p[0]).normalize();
    let uv = t.map(|i| mesh.uvs.get(i as usize).copied().unwrap_or([0.; 2]));
    let secondary = t.map(|i| {
        extra
            .and_then(|a| a.secondary_uvs.get(i as usize))
            .copied()
            .unwrap_or_else(|| mesh.uvs.get(i as usize).copied().unwrap_or([0.; 2]))
    });
    let flat = extra.is_some_and(|a| a.flat_shading);
    let mut tri = GpuTri {
        n: t.map(|i| {
            let normal = if flat {
                face
            } else {
                mesh.normals.get(i as usize).copied().unwrap_or(face)
            };
            let color = extra
                .and_then(|a| a.colors.get(i as usize))
                .copied()
                .unwrap_or_else(|| mesh.colors.get(i as usize).map_or([1.; 4], |c| c.to4(1.)));
            let b = color.map(|v| (v.clamp(0., 1.) * 255.).round() as u32);
            normal.to4(f32::from_bits(b[0] | b[1] << 8 | b[2] << 16 | b[3] << 24))
        }),
        uv01: [uv[0][0], uv[0][1], uv[1][0], uv[1][1]],
        uv2m: [uv[2][0], uv[2][1], material_id, 0.],
        tangent: crate::packing::tangent(p, uv),
        uv01_secondary: [
            secondary[0][0],
            secondary[0][1],
            secondary[1][0],
            secondary[1][1],
        ],
        uv2_secondary: [secondary[2][0], secondary[2][1], 0., 0.],
        tangent_secondary: crate::packing::tangent(p, secondary),
    };
    if let Some(a) = extra.filter(|a| !a.rest.is_empty()) {
        [tri.uv01_secondary, tri.uv2_secondary, tri.tangent_secondary] = t.map(|i| a.rest[i as usize]);
        tri.uv2m[3] = a.items.get(t[0] as usize).copied().unwrap_or(0.);
    }
    (p, tri)
}

fn build(mesh: Arc<Mesh>, attributes: Option<Arc<VertexAttributes>>, build_bvh: bool) -> Result<Blas, String> {
    let extra = attributes.as_deref();
    let face_count = mesh.indices.len();
    if !build_bvh {
        validate_mesh_except_indices(&mesh, extra)?;
        // Fuse triangle index bounds check and tight vertex bounds into one pass
        // (hardware RT builds its own Metal BLAS).
        let pos_len = mesh.positions.len();
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for &t in &mesh.indices {
            for i in t {
                let idx = i as usize;
                if idx >= pos_len {
                    return Err("Studio triangle index out of bounds".into());
                }
                let v = mesh.positions[idx];
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        return Ok(Blas {
            mesh,
            _attributes: attributes,
            bounds: (lo, hi),
            tri_count: face_count,
            pos_count: face_count * 3,
            node_count: 0,
            has_bvh: false,
            data: None,
        });
    }
    validate_mesh(&mesh, extra)?;
    let mut corners = Vec::with_capacity(face_count);
    let mut raw = Vec::with_capacity(face_count);
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for (face_index, &t) in mesh.indices.iter().enumerate() {
        let local_mat = mesh
            .triangle_materials
            .get(face_index)
            .copied()
            .unwrap_or(0) as f32;
        let (p, tri) = pack_triangle(&mesh, extra, t, local_mat);
        for v in p {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        raw.push(tri);
        corners.push(p);
    }
    let (nodes, order) = bvh::build(&corners);
    let mut positions = Vec::with_capacity(face_count * 3);
    let mut tris = Vec::with_capacity(face_count);
    for &i in &order {
        let p = corners[i as usize];
        positions.extend(packed_corners(p));
        tris.push(raw[i as usize]);
    }
    let wide = bvh::widen(&nodes);
    let node_count = wide.len();
    Ok(Blas {
        mesh,
        _attributes: attributes,
        bounds: (lo, hi),
        tri_count: face_count,
        pos_count: face_count * 3,
        node_count,
        has_bvh: true,
        data: Some(BlasData {
            positions,
            tris,
            nodes: wide,
        }),
    })
}

impl Extractor {
    fn world_key<'a>(
        input: &'a SceneInput,
    ) -> (Vec<u8>, Option<&'a Arc<[Vec3]>>, &'a [u8]) {
        let world = &input.scene.world;
        let mut key = format!(
            "{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}",
            world.volume_grids.iter().map(|g| g.as_ref().map(|g| g.id)).collect::<Vec<_>>(),
            world.sky,
            world.atmosphere,
            world.volumes,
            world.volume_noise,
            world.light_link_masks,
            world.material_light_groups,
            world.adaptive
        )
        .into_bytes();
        key.extend_from_slice(bytemuck::cast_slice(&world.programs));
        if let Some(map) = &world.hdri {
            // Keep the dynamic header row out of the pixel data identity.
            key.extend_from_slice(format!("map:{:?}", (map.width, map.height)).as_bytes());
            if map.pixels.is_empty()
                && let Some(shared) = &map.shared_pixels
            {
                return (key, Some(shared.as_arc()), bytemuck::cast_slice(shared.as_arc()));
            }
            return (key, None, bytemuck::cast_slice(&map.pixels));
        }
        (key, None, &[])
    }

    fn same_lights(&self, lights: &[crate::scene::GpuLight]) -> bool {
        self.world_cache.as_ref().is_some_and(|w| {
            bytemuck::cast_slice::<_, u8>(&w.lights) == bytemuck::cast_slice::<_, u8>(lights)
        })
    }

    fn same_map_controls(&self, input: &SceneInput) -> bool {
        input.scene.world.hdri.as_ref().is_none_or(|map| {
            self.world_cache.as_ref().is_some_and(|w| {
                w.header[1].map(f32::to_bits) == map.packed_controls().map(f32::to_bits)
            })
        })
    }

    fn same_world_payload(&self, header: &[u8], shared: Option<&Arc<[Vec3]>>, pixels: &[u8]) -> bool {
        self.world_cache.as_ref().is_some_and(|w| {
            if let (Some(a), Some(b)) = (shared, &w.shared) {
                return w.key.as_slice() == header && (Arc::ptr_eq(a, b)
                    || pixels == bytemuck::cast_slice::<_, u8>(b.as_ref()));
            }
            if w.shared.is_some() {
                return false;
            }
            w.key.as_slice() == header
                && w.pixels_len == pixels.len()
                && w.pixels_digest == digest_bytes(pixels, 0x776f_726c_6470_6978)
        })
    }

    /// Borrow the streamable world upload (header + borrowed HDRI pixels +
    /// distribution/volumes/lights tail), repacking only the tail on demand if
    /// it was released after an earlier GPU upload.
    pub(crate) fn world_upload<'a>(
        &'a mut self,
        world: &'a crate::environment::World,
        lights: &[pm_studio::scene::GpuLight],
    ) -> pm_studio::gpu::WorldUpload<'a> {
        let cache = self.world_cache.as_mut().expect("world cache populated");
        if cache.tail.is_none() {
            let parts = world.pack_parts(lights);
            cache.len = parts.total_vec4s();
            cache.header = parts.header;
            cache.baked_pixels = parts.baked_pixels;
            cache.tail = Some(parts.tail);
        }
        let pixels = world
            .hdri
            .as_ref()
            .map_or(cache.baked_pixels.as_slice(), |m| m.pixel_slice());
        pm_studio::gpu::WorldUpload {
            header: cache.header,
            pixels,
            tail: cache.tail.as_deref().unwrap(),
        }
    }

    /// Free the packed CPU world tail (~32 MB for 2K HDRI CDF/alias table)
    /// once it is resident on the GPU, keeping its 96-byte header and cache key.
    pub(crate) fn release_world_pack(&mut self) {
        if let Some(cache) = &mut self.world_cache {
            cache.tail = None;
            cache.baked_pixels = Vec::new();
        }
    }

    // A revision alone is insufficient: animated lights and HDR pixels can
    // change under the same revision. Compare the borrowed pixels in place.
    pub(crate) fn same_shading(&self, input: &SceneInput, old: &Extracted) -> bool {
        let lights = input.scene.gpu_lights();
        let (key, shared, pixels) = Self::world_key(input);
        let generated;
        let materials = match &input.materials {
            Some(m) => m,
            None => { generated = input.scene.gpu_materials(); &generated }
        };
        old.world_generation == self.world_generation
            && bytemuck::cast_slice::<_,u8>(materials) == bytemuck::cast_slice::<_,u8>(&old.material_input)
            && self.same_lights(&lights)
            && self.same_map_controls(input)
            && self.same_world_payload(&key, shared, pixels)
    }

    pub fn extract(&mut self, input: &SceneInput) -> Result<Extracted, String> {
        self.assemble(input, None, true)
    }

    /// Hardware-RT extraction: skips CPU SAH BLAS BVH construction and streams
    /// geometry directly into flat GPU upload buffers in parallel across cores.
    pub(crate) fn extract_for_rt(&mut self, input: &SceneInput) -> Result<Extracted, String> {
        self.assemble(input, None, false)
    }

    // Only called for unchanged mesh bindings, materials, lights and world.
    // Rebuild the small placement tree in the same order as a fresh extract.
    pub(crate) fn refit(&mut self, input: &SceneInput, old: &mut Extracted) -> Result<(), String> {
        let build_bvh = old.blas_node_count > 0;
        *old = self.assemble(input, Some(old), build_bvh)?;
        Ok(())
    }

    fn assemble(
        &mut self,
        input: &SceneInput,
        retained: Option<&mut Extracted>,
        build_bvh: bool,
    ) -> Result<Extracted, String> {
        let mut layers = Vec::new();
        let mut ids = BTreeMap::new();
        // Refits preserve every mesh binding. On a fresh extraction, retire
        // old geometry in one pass, even for thousands of glTF primitives.
        let mut used = std::collections::HashSet::new();
        let mut boxes = Vec::with_capacity(input.instances.len());
        let mut transforms = Vec::with_capacity(input.instances.len());
        let mut materials = input
            .materials
            .clone()
            .unwrap_or_else(|| input.scene.gpu_materials());
        let material_input = materials.clone();
        let mut triangle_count = 0usize;
        let mut node_count = 0usize;
        let mut roots = Vec::with_capacity(input.instances.len());
        let mut uploaded = HashMap::new();
        let mut geometries: Vec<crate::gpu::RtGeometry> = Vec::new();
        let mut placement_inputs = Vec::with_capacity(input.instances.len());
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        // TLAS capacity is independent of the SAH tree's shape.
        let capacity = if build_bvh { input.instances.len() * 2 + 1 } else { 1 };

        // Pre-validate and build all uncached meshes in parallel across CPU cores.
        let mut pending: Vec<((usize, usize), Arc<Mesh>, Option<Arc<VertexAttributes>>)> = Vec::new();
        let mut pending_seen = std::collections::HashSet::new();
        for instance in &input.instances {
            if instance.mesh.indices.is_empty() {
                continue;
            }
            if instance.material >= materials.len() || instance.layer.is_empty() {
                return Err("Studio instance has no material or layer ID".into());
            }
            let key = (
                Arc::as_ptr(&instance.mesh) as usize,
                instance
                    .attributes
                    .as_ref()
                    .map_or(0, |a| Arc::as_ptr(a) as usize),
            );
            let need_build = match self.cache.get(&key) {
                Some(b) => build_bvh && !b.has_bvh,
                None => true,
            };
            if need_build && pending_seen.insert(key) {
                pending.push((key, instance.mesh.clone(), instance.attributes.clone()));
            }
        }
        // Reuse exactly the source's softbox/light encoding early so world
        // packing can overlap with parallel mesh validation/bounds on Frame 0.
        let lights = input.scene.gpu_lights();
        let (world_key, world_shared, world_pixels) = if retained.is_none() {
            Self::world_key(input)
        } else {
            (Vec::new(), None, &[][..])
        };
        // The upload includes light sampling data. Track environment changes
        // separately so a moving emitter can keep screen-space history while
        // still rebuilding the light distribution and invalidating GI.
        let environment_changed = retained.is_none()
            && !self.same_world_payload(&world_key, world_shared, world_pixels);
        let controls_changed = retained.is_none() && !self.same_map_controls(input);
        let lights_changed = retained.is_none() && !self.same_lights(&lights);
        // A light edit changes only the CDF/tree suffix, even when the
        // light count changes. Rebuild on demand if the GPU cannot reuse it.
        let row_edit = (lights_changed || controls_changed)
            && !environment_changed
            && !build_bvh
            && self.world_cache.as_ref().is_some_and(|cache| cache.header[0][2] > 0.);
        let need_world_pack = environment_changed || ((lights_changed || controls_changed) && !row_edit);
        let mut prepacked_world: Option<([[f32; 4]; 6], usize, Vec<Vec3>, Vec<[f32; 4]>)> = None;

        if pending.len() == 1 && !need_world_pack {
            let (key, mesh, attrs) = pending.pop().unwrap();
            let was_present = self.cache.contains_key(&key);
            self.cache.insert(key, build(mesh, attrs, build_bvh)?);
            if !was_present {
                self.builds += 1;
            }
        } else if !pending.is_empty() {
            let workers = std::thread::available_parallelism()
                .map_or(1, |n| n.get().min(8))
                .min(pending.len());
            let next = std::sync::atomic::AtomicUsize::new(0);
            let out: Vec<std::sync::Mutex<Option<Result<((usize, usize), Blas), String>>>> =
                (0..pending.len()).map(|_| std::sync::Mutex::new(None)).collect();
            let pending_ref = &pending;
            let out_ref = &out;
            let next_ref = &next;
            let lights_ref = &lights;
            std::thread::scope(|scope| {
                let world_handle = need_world_pack.then(|| {
                    scope.spawn(move || {
                        let parts = input.scene.world.pack_parts(lights_ref);
                        let len = parts.total_vec4s();
                        (parts.header, len, parts.baked_pixels, parts.tail)
                    })
                });
                for _ in 0..workers {
                    scope.spawn(move || loop {
                        let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if idx >= pending_ref.len() {
                            break;
                        }
                        let (key, ref mesh, ref attrs) = pending_ref[idx];
                        let res = build(mesh.clone(), attrs.clone(), build_bvh).map(|b| (key, b));
                        *out_ref[idx].lock().unwrap() = Some(res);
                    });
                }
                if let Some(h) = world_handle {
                    prepacked_world = Some(h.join().expect("world pack worker"));
                }
            });
            for slot in out {
                let (key, blas) = slot.into_inner().unwrap().unwrap()?;
                let was_present = self.cache.contains_key(&key);
                self.cache.insert(key, blas);
                if !was_present {
                    self.builds += 1;
                }
            }
        }

        // Track unique geometries to pack into flat buffers after exact sizes are known.
        struct UploadJob<'a> {
            key: (usize, usize),
            instance: &'a MeshInstance,
            tri_offset: usize,
            node_offset: u32,
        }
        let mut upload_jobs: Vec<UploadJob<'_>> = Vec::new();

        let rt_joins = if let Some(old) = retained.as_deref() {
            if !old.accepts_placements(&input.instances) {
                return Err("Rigid parts moved independently during refit".into());
            }
            old.rt_joins.clone()
        } else if !build_bvh {
            rigid_joins(&input.instances)
        } else {
            Vec::new()
        };
        for (index, instance) in input.instances.iter().enumerate() {
            if instance.mesh.indices.is_empty() {
                continue;
            }
            let binding = (
                (
                    Arc::as_ptr(&instance.mesh) as usize,
                    instance
                        .attributes
                        .as_ref()
                        .map_or(0, |a| Arc::as_ptr(a) as usize),
                ),
                instance.material,
                instance.material_palette.clone(),
            );
            if retained.is_none() && !uploaded.contains_key(&binding) {
                let face_material = |local: usize| -> Result<usize, String> {
                    let m = if instance.mesh.triangle_materials.is_empty() {
                        instance.material
                    } else if let Some(palette) = &instance.material_palette {
                        *palette
                            .get(local)
                            .ok_or("Studio face material has no palette entry")?
                    } else {
                        local
                    };
                    if m >= materials.len() || m >= 16_777_216 {
                        return Err("Studio face material out of bounds".into());
                    }
                    Ok(m)
                };
                let slots = instance
                    .mesh
                    .triangle_materials
                    .iter()
                    .copied()
                    .chain(
                        std::iter::once(0).filter(|_| instance.mesh.triangle_materials.is_empty()),
                    )
                    .map(face_material)
                    .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
                if !instance.mesh.colors.is_empty()
                    || instance
                        .attributes
                        .as_ref()
                        .is_some_and(|a| !a.colors.is_empty())
                {
                    for slot in slots {
                        materials[slot].policy[1] = (materials[slot].policy[1] as u32 | 16) as f32;
                    }
                }
            }
            let mut rows = instance.world.rows()?;
            let key = binding.0;
            if retained.is_none() {
                used.insert(key);
            }
            let b = &self.cache[&key];
            debug_assert!(Arc::ptr_eq(&b.mesh, &instance.mesh));
            let next = layers.len() as u32;
            let id = *ids.entry(instance.layer.clone()).or_insert_with(|| {
                layers.push(instance.layer.clone());
                next
            });
            if id >= 8_388_607 || instance.material >= 16_777_216 {
                return Err("Studio float ID capacity exceeded".into());
            }
            let (mut a, mut z) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for x in [b.bounds.0.x, b.bounds.1.x] {
                for y in [b.bounds.0.y, b.bounds.1.y] {
                    for z0 in [b.bounds.0.z, b.bounds.1.z] {
                        let p = instance.world.point(v3(x, y, z0));
                        if ![p.x, p.y, p.z].iter().all(|v| v.is_finite()) {
                            return Err("Studio world bounds overflow".into());
                        }
                        a = a.min(p);
                        z = z.max(p);
                    }
                }
            }
            lo = lo.min(a);
            hi = hi.max(z);
            if index > 0 && rt_joins.get(index - 1) == Some(&true) {
                let bounds: &mut [Vec3; 3] = boxes.last_mut().unwrap();
                bounds[0] = bounds[0].min(a);
                bounds[1] = bounds[1].max(z);
                bounds[2] = bounds[0];
                geometries.last_mut().unwrap().vertex_count += b.pos_count as u32;
                if retained.is_none() {
                    upload_jobs.push(UploadJob { key, instance, tri_offset: triangle_count, node_offset: 0 });
                }
                triangle_count += b.tri_count;
                continue;
            }
            boxes.push([a, z, a]);
            rows[4][3] = ((id + 1) * 2) as f32;
            rows[5][3] = f32::from(!instance.primary_visible);
            transforms.push(rows);
            if let Some(&(root, geometry_index, triangle_offset)) = uploaded.get(&binding) {
                placement_inputs.push((geometry_index, triangle_offset, instance.world));
                roots.push(root);
                continue;
            }
            let tri_offset = triangle_count as u32;
            let node_offset = (capacity + node_count) as u32;
            triangle_count += b.tri_count;
            node_count += if build_bvh { b.node_count } else { 0 };
            roots.push(node_offset);
            let geometry_index = geometries.len();
            geometries.push(crate::gpu::RtGeometry {
                first_vertex: tri_offset * 3,
                vertex_count: b.pos_count as u32,
            });
            placement_inputs.push((geometry_index, tri_offset, instance.world));
            uploaded.insert(binding, (node_offset, geometry_index, tri_offset));
            if retained.is_none() {
                upload_jobs.push(UploadJob {
                    key,
                    instance,
                    tri_offset: tri_offset as usize,
                    node_offset,
                });
            }
        }
        if retained.is_none() {
            self.cache.retain(|k, _| used.contains(k));
        }
        // Hardware builds its own top-level tree. A spatial sort on the host
        // can assign a moving object the previous pose of a different one.
        // Keep one root for photon bounds and stable input slots for motion.
        let (top, order) = if !build_bvh && !boxes.is_empty() {
            let (root, _) = bvh::build(&[[lo, hi, lo]]);
            (root, (0..boxes.len() as u32).collect())
        } else {
            bvh::build(&boxes)
        };
        let mut nodes = bvh::widen(&top);
        nodes.resize(capacity, WideNode::default());
        let mut sdata: Vec<_> = lights
            .iter()
            .flat_map(|l| [l.pos, l.u, l.v, l.radiance])
            .collect();
        let mut placements = Vec::with_capacity(order.len());
        for &i in &order {
            let (geometry, triangle_offset, transform) = placement_inputs[i as usize];
            let w = transform.0;
            placements.push(crate::gpu::RtPlacement {
                geometry,
                triangle_offset,
                transform: [
                    w[0], w[4], w[8], w[12], w[1], w[5], w[9], w[13], w[2], w[6], w[10], w[14],
                ],
            });
            let mut rows = transforms[i as usize];
            rows[3][3] = roots[i as usize] as f32;
            sdata.extend(rows);
        }
        let mut positions;
        let mut tris;
        let mut geometry_digest = [0u64; 4];
        let mut digest_ready = true;
        let mut rt_stream = None;
        let mut rt_jobs = Arc::default();
        let position_count = triangle_count * 3;
        let blas_node_count;
        let sdata_len;
        // The physical sky bake is independent of camera and object motion.
        // Retain its trailer until the exact world/light input changes.
        if let Some(old) = retained {
            // All fallible validation and transform work is complete. Keep
            // the BLAS and packed environment tails at their original offsets.
            let previous = &mut old.prepared;
            previous.nodes[..capacity].copy_from_slice(&nodes);
            previous.sdata[..sdata.len()].copy_from_slice(&sdata);
            nodes = std::mem::take(&mut previous.nodes);
            sdata = std::mem::take(&mut previous.sdata);
            positions = std::mem::take(&mut previous.positions);
            tris = std::mem::take(&mut previous.tris);
            materials = std::mem::take(&mut previous.materials);
            geometry_digest = old.geometry_digest;
            digest_ready = old.digest_ready;
            rt_jobs = old.rt_jobs.clone();
            blas_node_count = old.blas_node_count;
            sdata_len = old.sdata_len;
        } else {
            blas_node_count = node_count;
            if build_bvh {
                positions = Vec::with_capacity(position_count);
                tris = Vec::with_capacity(triangle_count);
                nodes.reserve(node_count);
                for job in &upload_jobs {
                    let b = &self.cache[&job.key];
                    let data = b.data.as_ref().expect("BVH build populates BlasData");
                    let pos_start = positions.len();
                    let tri_start = tris.len();
                    let node_start = nodes.len();
                    positions.extend_from_slice(&data.positions);
                    let palette = job.instance.material_palette.as_deref();
                    let default_mat = job.instance.material;
                    let no_face_mats = job.instance.mesh.triangle_materials.is_empty();
                    tris.extend(data.tris.iter().map(|t| {
                        let mut t = *t;
                        t.uv2m[2] = if no_face_mats {
                            default_mat
                        } else if let Some(palette) = palette {
                            palette[t.uv2m[2] as usize]
                        } else {
                            t.uv2m[2] as usize
                        } as f32;
                        t
                    }));
                    let node_offset = job.node_offset;
                    let tri_offset = job.tri_offset as u32;
                    nodes.extend(data.nodes.iter().map(|n| {
                        let mut n = *n;
                        for (link, count) in [(&mut n.left, n.lcount), (&mut n.right, n.rcount)] {
                            if count != u32::MAX {
                                *link += if count == 0 { node_offset } else { tri_offset };
                            }
                        }
                        n
                    }));
                    fold_digest(
                        &mut geometry_digest,
                        digest_bytes(bytemuck::cast_slice(&positions[pos_start..]), 1),
                    );
                    fold_digest(
                        &mut geometry_digest,
                        digest_bytes(bytemuck::cast_slice(&tris[tri_start..]), 2),
                    );
                    fold_digest(
                        &mut geometry_digest,
                        digest_bytes(bytemuck::cast_slice(&nodes[node_start..]), 3),
                    );
                }
            } else {
                // Hardware-RT streamed geometry: defer packing into chunked GPU
                // staging buffers during upload instead of allocating full-scene
                // CPU triangle/position vectors (~325 MB for 1.7M tris).
                positions = Vec::new();
                tris = Vec::new();
                digest_ready = triangle_count == 0;
                let jobs: Vec<_> = upload_jobs
                    .iter()
                    .map(|job| RtStreamJob {
                        mesh: job.instance.mesh.clone(),
                        attributes: job.instance.attributes.clone(),
                        material: job.instance.material,
                        material_palette: job.instance.material_palette.clone(),
                        tri_offset: job.tri_offset,
                        tri_count: self.cache[&job.key].tri_count,
                    })
                    .collect();
                rt_jobs = Arc::new(jobs);
                rt_stream = Some(RtGeometryStream {
                    jobs: rt_jobs.clone(),
                    total_tris: triangle_count,
                });
            }
            if row_edit {
                self.world_generation = self.world_generation.wrapping_add(1);
                let cache = self.world_cache.as_mut().unwrap();
                if let Some(map) = &input.scene.world.hdri {
                    cache.header[1] = map.packed_controls();
                }
                if lights_changed {
                    use pm_studio::environment::light_distribution_rows;
                    let start = cache.len - light_distribution_rows(cache.lights.len());
                    cache.len = start + light_distribution_rows(lights.len());
                    cache.header[4][3] = if lights.len() > 8 { (start + lights.len()) as f32 } else { 0. };
                    cache.lights.clone_from(&lights);
                    // Reconstruct the trailer on demand after a resize or rebuild.
                    cache.tail = None;
                }
            } else if need_world_pack {
                let (pixels_len, pixels_digest) = if world_shared.is_none() {
                    (
                        world_pixels.len(),
                        digest_bytes(world_pixels, 0x776f_726c_6470_6978),
                    )
                } else {
                    (0, [0; 4])
                };
                if environment_changed {
                    self.environment_generation = self.environment_generation.wrapping_add(1);
                }
                self.world_generation = self.world_generation.wrapping_add(1);
                let (header, len, baked_pixels, tail) = prepacked_world.unwrap_or_else(|| {
                    let parts = input.scene.world.pack_parts(&lights);
                    let len = parts.total_vec4s();
                    (parts.header, len, parts.baked_pixels, parts.tail)
                });
                self.world_cache = Some(WorldCache {
                    key: world_key,
                    lights: lights.clone(),
                    shared: world_shared.cloned(),
                    pixels_len,
                    pixels_digest,
                    header,
                    len,
                    baked_pixels,
                    tail: Some(tail),
                });
            }
            if build_bvh {
                let wu = self.world_upload(&input.scene.world, &lights);
                sdata.reserve(wu.header.len() + wu.pixels.len() + wu.tail.len());
                sdata.extend_from_slice(&wu.header);
                sdata.extend(wu.pixels.iter().map(|p| p.to4(0.)));
                sdata.extend_from_slice(wu.tail);
                sdata_len = sdata.len();
            } else {
                // Retain only the 6-row world header (96 B) in `prepared.sdata`;
                // the full trailer streams directly from `Extractor::world_upload`
                // into GPU `scene_buffers[3]` without duplicating ~64 MB on CPU.
                let cache = self.world_cache.as_ref().unwrap();
                sdata_len = sdata.len() + cache.len;
                sdata.extend_from_slice(&cache.header);
            }
        }
        if boxes.is_empty() {
            lo = Vec3::ZERO;
            hi = Vec3::ZERO;
        }
        Ok(Extracted {
            rt_joins,
            world_generation: self.world_generation,
            environment_generation: self.environment_generation,
            material_input,
            tlas_capacity: capacity,
            photon_bounds: if !build_bvh && pm_studio::gpu::photon_replay_enabled() {
                order.iter().map(|&i| {
                    let [lo, hi, _] = boxes[i as usize];
                    [[lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]]
                }).collect()
            } else { Vec::new() },
            placement_order: order,
            position_count,
            triangle_count,
            blas_node_count,
            sdata_len,
            geometry_digest,
            digest_ready,
            rt_stream,
            rt_jobs,
            prepared: Prepared {
                instancing: Some(pm_studio::geometry::Instancing {
                    geometries,
                    placements,
                    top_nodes: capacity,
                }),
                positions,
                tris,
                nodes,
                materials,
                lights,
                sdata,
            },
            layers,
            bounds: (lo, hi),
        })
    }
}
