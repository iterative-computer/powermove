//! The GPU side: one path-tracing pipeline, resolve, denoise and pack.

use crate::scene::{Prepared, Scene};
use std::time::Instant;
use wgpu::util::DeviceExt;
mod resampling;
mod query;
mod edges;
mod convergence;
mod compact;
pub use query::SurfacePick;
#[cfg(all(feature="metalfx",target_os="macos"))]
mod metalfx;
#[cfg(all(feature="oidn",target_os="macos"))]
mod oidn_zero_copy;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    cam_pos: [f32; 4],
    cam_fwd: [f32; 4],
    cam_right: [f32; 4],
    cam_up: [f32; 4],
    backdrop: [f32; 4],
    env_zenith: [f32; 4],
    env_horizon: [f32; 4],
    dims: [u32; 4],
    counts: [u32; 4],
    opts: [u32; 4],
    ground: [f32; 4],
    /// Caustics: cell size, photons emitted so far, on (1), photons this pass.
    caustic: [f32; 4],
    /// Scene centre and radius (where sun photons aim).
    bounds: [f32; 4],
    iris: [f32; 4],
    ambient:[f32;4],
}

/// Hashed photon grid slots (8 words each); must match trace.wgsl.
const GRID_CELLS: u64 = 1 << 19;
/// Photons traced per sample batch when caustics are on.
const PHOTONS_PER_PASS: u32 = 1 << 18;

/// Hardware ray tracing: the shared tracer with its `intersect` replaced by a
/// Metal ray query against an acceleration structure built from the same
/// triangles (one instance, so the primitive index is the triangle index).
const RT_WGSL: &str = r#"
@group(1) @binding(0) var tlas: acceleration_structure;

fn intersect_from(ro: vec3f, rd: vec3f, minimum: f32, tmax: f32, any: bool) -> Hit {
  var h = Hit(tmax, -1, vec2f(0.0), 0u);
  if (arrayLength(&pos) < 3u || P.opts.z == 0u) { return h; }
  var rq: ray_query;
  var flags = RAY_FLAG_FORCE_OPAQUE;
  if (any) { flags |= RAY_FLAG_TERMINATE_ON_FIRST_HIT; }
  rayQueryInitialize(&rq, tlas, RayDesc(flags, 0xffu, minimum, tmax, ro, rd));
  rayQueryProceed(&rq);
  let x = rayQueryGetCommittedIntersection(&rq);
  if (x.kind != RAY_QUERY_INTERSECTION_TRIANGLE) { return h; }
  return Hit(x.t, i32(x.primitive_index + x.instance_custom_data), x.barycentrics, x.instance_index);
}
"#;

const TRACE_WGSL: &str = concat!(
    include_str!("shaders/trace.wgsl"),
    "\n",
    include_str!("shaders/droplets.wgsl"),
);

fn trace_source() -> String {
    // Native Live (opts.x == 1) and Instant Neural Export (opts.x == 2) use a
    // deterministic Halton(2, 3) sub-pixel frame jitter matching MetalFX.
    TRACE_WGSL.replacen(
        "    var jitter = rnd2();",
        "    var jitter = rnd2();\n    if (P.opts.x != 0u) {\n      let hk = (P.dims.z % 16u) + 1u;\n      var h2 = 0.0; var f2 = 0.5; var i2 = hk;\n      while (i2 > 0u) { h2 += f2 * f32(i2 & 1u); i2 >>= 1u; f2 *= 0.5; }\n      var h3 = 0.0; var f3 = 1.0 / 3.0; var i3 = hk;\n      while (i3 > 0u) { h3 += f3 * f32(i3 % 3u); i3 /= 3u; f3 *= 1.0 / 3.0; }\n      jitter = vec2f(h2, h3);\n    }",
        1,
    )
}
/// Hardware RT shader with dead software-BVH traversal stripped to reduce
/// Metal register pressure and compilation time.
fn rt_source() -> String {
    let mut base = trace_source();
    if let (Some(a), Some(b)) = (base.find("fn hit_tri("), base.find("fn box_t(")) {
        base.replace_range(a..b, "");
    }
    if let (Some(a), Some(b)) = (base.find("fn leaf("), base.find("fn intersect(")) {
        base.replace_range(a..b, "");
    }
    format!("enable wgpu_ray_query;\n{base}\n{RT_WGSL}")
}
fn rt_source_with_bvh() -> String {
    let base = trace_source().replacen("fn intersect_from(ro: vec3f", "fn intersect_bvh_from(ro: vec3f", 1);
    format!("enable wgpu_ray_query;\n{base}\n{RT_WGSL}")
}

/// SDR tone mapping and display transfer shared by the GPU output paths.
pub const DISPLAY_TONE_WGSL: &str = include_str!("shaders/display-tone.wgsl");

/// Where [`Renderer::present_to`] draws one layer: premultiplied display
/// color into `view` (a render attachment of `format`), only `layer`'s
/// pixels (`None`: every object), the backdrop where `include_void`, rows
/// bottom-up when `flip_y` (GL order, as the native engine's layers are).
pub struct PresentTarget<'a> {
    pub view: &'a wgpu::TextureView,
    pub format: wgpu::TextureFormat,
    pub layer: Option<u32>,
    pub include_void: bool,
    pub flip_y: bool,
}

/// Synchronous diagnostic wall times. Enable STUDIO_TIMINGS for a separate
/// guide-pass GPU completion; normal rendering does not add that barrier.
#[derive(Clone,Copy,Debug,Default,serde::Serialize)]
pub struct PipelineTimings {
    /// The shader can draw from prior indirect samples after host validation.
    /// Individual pixels still reject incompatible or occluded neighbors.
    pub gi_history_available: bool,
    pub sample_mean: Option<f64>,
    pub sample_p95: Option<u32>,
    pub sample_statistics_ms: f64,
    pub trace_ms:f64,
    /// Cold photon-map bootstrap, included in trace_ms, independent of pixels.
    pub photon_setup_ms:f64,
    /// Queued Live: trace_ms is submission time; guides_ms includes trace completion.
    pub trace_deferred:bool,
    /// Time spent checking global convergence, included in trace_ms.
    pub convergence_check_ms:f64,
    pub guides_ms:f64,
    pub guide_readback_ms:f64,
    pub denoise_ms:f64,
    /// True when MetalFX/guide times measure submission, not GPU completion.
    pub metalfx_deferred:bool,
    /// MetalFX host time; queued mode does not wait for completion.
    pub metalfx_ms:f64,
    /// Most recently completed MetalFX buffer in queued mode (possibly zero).
    /// Execution only; excludes host/scheduling waits.
    pub metalfx_gpu_ms:f64,
    /// Post/pack wall time. Texture-only packing is submitted, not CPU-waited.
    pub post_ms:f64,
}

/// present.wgsl (shared with the app): one layer's pixels into a texture.
struct Present {
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    pipelines: std::collections::HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
}

/// Pipelines and acceleration structures for hardware ray tracing.
/// Secondary pipelines (photons, aovs, resampled) and the full trace kernel
/// compile lazily on first use so cold startup only compiles what is dispatched.
struct AnisoSplit {
    layout: wgpu::BindGroupLayout,
    pl: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
    prepare_layout: wgpu::BindGroupLayout,
    prepare: wgpu::ComputePipeline,
    pipelines: std::collections::HashMap<(u32, u32), (wgpu::ComputePipeline, wgpu::ComputePipeline)>,
    queue_buf: wgpu::Buffer,
    indirect_buf: wgpu::Buffer,
    pixel_cap: u32,
    group: wgpu::BindGroup,
    prepare_group: wgpu::BindGroup,
}

struct Rt {
    layout: wgpu::BindGroupLayout,
    module: wgpu::ShaderModule,
    pl: wgpu::PipelineLayout,
    trace: Option<wgpu::ComputePipeline>,
    trace_specialized: std::collections::HashMap<(u32, u32), wgpu::ComputePipeline>,
    aniso_split: Option<AnisoSplit>,
    opaque_native: Option<wgpu::ComputePipeline>,
    #[cfg(all(feature = "oidn", target_os = "macos"))]
    guides_native: Option<wgpu::ComputePipeline>,
    aovs_src: Option<(wgpu::ShaderModule, wgpu::PipelineLayout)>,
    aovs: std::collections::HashMap<Option<u32>, wgpu::ComputePipeline>,
    resampled_src: Option<(wgpu::ShaderModule, wgpu::PipelineLayout)>,
    resampled: std::collections::HashMap<(bool, u32, u32, u32), wgpu::ComputePipeline>,
    photons: Option<wgpu::ComputePipeline>,
    group: Option<wgpu::BindGroup>,
    tlas: Option<wgpu::Tlas>,
    blas: Vec<wgpu::Blas>,
}

/// Lazily compiled post-processing pipelines (skipped when zero-copy OIDN/MetalFX runs).
struct PostPipelines {
    resolve: wgpu::ComputePipeline,
    compose: wgpu::ComputePipeline,
    dof: wgpu::ComputePipeline,
    atrous: wgpu::ComputePipeline,
    pack: wgpu::ComputePipeline,
    temporal: wgpu::ComputePipeline,
}

/// Lazily compiled software-BVH pipelines (skipped on hardware-RT Macs until requested).
struct SwPipelines {
    trace: wgpu::ComputePipeline,
    photons: wgpu::ComputePipeline,
    aovs: Option<wgpu::ComputePipeline>,
}

const CAP_VALID: u32 = 0x8000_0000;
const CAP_HIDDEN_PRIMARY: u32 = 1 << 1;
const CAP_HIDDEN_SECONDARY: u32 = 1 << 2;
const CAP_VOLUMES: u32 = 1 << 3;
const CAP_IMPORTED_MAPS: u32 = 1 << 4;
const CAP_PROCEDURAL: u32 = 1 << 5;
const CAP_THIN_FILM: u32 = 1 << 6;
// Any of these flags disqualifies the specialized native shadow pipeline.
const CAP_COMPLEX_SHADOWS: u32 = 1 << 7;
const CAP_ENVIRONMENT_MAP: u32 = 1 << 8;
/// Color texture present on at least one material; cleared dynamically when all
/// uploaded texture layers are verified to have alpha == 255.
const CAP_TEXTURE_COLOR_ALPHA: u32 = 1 << 9;
const CAP_SUBSURFACE: u32 = 1 << 10;
const CAP_SHEEN: u32 = 1 << 11;
const CAP_DROPLETS: u32 = 1 << 12;
const DISPATCH_CAPS: u32 = CAP_VALID | ((CAP_DROPLETS << 1) - 1);
// Compile-time-only specialization bits (never written into P.opts.y).
const SPEC_CAUSTICS: u32 = 1 << 13;
const SPEC_SHADOW_CATCHER: u32 = 1 << 14;
const SPEC_DOF: u32 = 1 << 15;
const SPEC_LIGHT_TREE: u32 = 1 << 16;
const SPEC_TRANSMISSION: u32 = 1 << 17;
const SPEC_ANISO: u32 = 1 << 18;
const SPEC_LEGACY_MAPS: u32 = 1 << 19;
const SPEC_ENV_TEX: u32 = 1 << 20;
const SPEC_IMPORTED_EXT_MAPS: u32 = 1 << 21;
const SPEC_IMPORTED_NORMALS: u32 = 1 << 22;
const SPEC_THIN_LEAF: u32 = 1 << 23;
const SPEC_VERTEX_COLOR: u32 = 1 << 24;
const SPEC_INSTANCE_COLOR: u32 = 1 << 25;
const SPEC_ALPHA_CUTOUT: u32 = 1 << 26;
const SPEC_CLEARCOAT: u32 = 1 << 27;
const SPEC_NON_PANEL_LIGHT: u32 = 1 << 28;

fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let unbiased = exp - 127;
    if unbiased > 15 {
        return sign | 0x7bff; // clamp to max finite f16
    }
    if unbiased < -14 {
        // The smallest half subnormal is 2^-24. Round ties to even
        // and avoid shifts wider than the source mantissa.
        if unbiased < -25 {
            return sign;
        }
        let shift = -1 - unbiased;
        let m = mant | 0x0080_0000;
        let bias = (1 << (shift - 1)) - 1 + ((m >> shift) & 1);
        return sign | (((m + bias) >> shift) as u16);
    }
    let h_exp = ((unbiased + 15) as u16) << 10;
    let round = mant + 0x0000_0fff + ((mant >> 13) & 1);
    if round >= 0x0080_0000 {
        let next = h_exp + 0x0400;
        if next >= 0x7c00 {
            return sign | 0x7bff;
        }
        return sign | next;
    }
    sign | h_exp | ((round >> 13) as u16)
}
// Per-dispatch flag. Only set when the host will actually run the guide pass.
const NATIVE_GUIDES: u32 = 1 << 13;
const PARAMS_RING_SLOTS: usize = 32;
const PARAMS_STRIDE: u64 = 256;

fn all_rgba_opaque(rgba: &[u8]) -> bool {
    let mut chunks = rgba.chunks_exact(16);
    for c in &mut chunks {
        if (c[3] & c[7] & c[11] & c[15]) != 255 {
            return false;
        }
    }
    chunks.remainder().chunks_exact(4).all(|p| p[3] == 255)
}

fn downsample_rgba2x_serial(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (nw, nh) = ((w / 2).max(1) as usize, (h / 2).max(1) as usize);
    let mut dst = vec![0u8; nw * nh * 4];
    let sw = w as usize;
    let sh = h as usize;
    let row_bytes = nw * 4;
    for (y, row) in dst.chunks_exact_mut(row_bytes).enumerate() {
        let sy = (y * 2).min(sh - 1);
        let sy1 = (sy + 1).min(sh - 1);
        let r0 = &src[sy * sw * 4..];
        let r1 = &src[sy1 * sw * 4..];
        for x in 0..nw {
            let sx = (x * 2).min(sw - 1) * 4;
            let sx1 = (x * 2 + 1).min(sw - 1) * 4;
            for c in 0..4 {
                let s = r0[sx + c] as u32 + r0[sx1 + c] as u32 + r1[sx + c] as u32 + r1[sx1 + c] as u32 + 2;
                row[x * 4 + c] = (s >> 2) as u8;
            }
        }
    }
    dst
}

fn downsample_rgba2x(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (nw, nh) = ((w / 2).max(1) as usize, (h / 2).max(1) as usize);
    if nw * nh < 65_536 {
        return downsample_rgba2x_serial(src, w, h);
    }
    let mut dst = vec![0u8; nw * nh * 4];
    let sw = w as usize;
    let sh = h as usize;
    let row_bytes = nw * 4;
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let chunk_rows = nh.div_ceil(workers).max(1);
    std::thread::scope(|scope| {
        for (gi, chunk) in dst.chunks_mut(chunk_rows * row_bytes).enumerate() {
            let y0 = gi * chunk_rows;
            scope.spawn(move || {
                for (dy, row) in chunk.chunks_exact_mut(row_bytes).enumerate() {
                    let y = y0 + dy;
                    let sy = (y * 2).min(sh - 1);
                    let sy1 = (sy + 1).min(sh - 1);
                    let r0 = &src[sy * sw * 4..];
                    let r1 = &src[sy1 * sw * 4..];
                    for x in 0..nw {
                        let sx = (x * 2).min(sw - 1) * 4;
                        let sx1 = (x * 2 + 1).min(sw - 1) * 4;
                        for c in 0..4 {
                            let s = r0[sx + c] as u32 + r0[sx1 + c] as u32 + r1[sx + c] as u32 + r1[sx1 + c] as u32 + 2;
                            row[x * 4 + c] = (s >> 2) as u8;
                        }
                    }
                }
            });
        }
    });
    dst
}

/// True when the scene has enough diffuse/rough geometry to benefit from
/// spatiotemporal ReSTIR GI without penalizing mostly metallic/glass studio
/// product shots on an open shadow-catcher backdrop.
fn compute_gi_eligible(scene: &Scene, prepared: &Prepared) -> bool {
    let mut counts = vec![0u32; prepared.materials.len()];
    for tri in &prepared.tris {
        let index = tri.uv2m[2] as usize;
        if let Some(c) = counts.get_mut(index) {
            *c += 1;
        }
    }
    compute_gi_eligible_from_counts(scene, &prepared.materials, &counts, prepared.tris.len())
}

fn compute_gi_eligible_from_counts(
    scene: &Scene,
    materials: &[crate::scene::GpuMaterial],
    material_tri_counts: &[u32],
    total_tris: usize,
) -> bool {
    // A sampled sky/HDRI miss uses an environment MIS weight that the
    // diffuse reservoir cannot reconstruct at the next shading point.
    // Reusing these paths under hard sun creates bright, persistent patches.
    if scene.world.sky.is_some() || scene.world.hdri.is_some() {
        return false;
    }
    if total_tris == 0 || materials.is_empty() {
        return false;
    }
    // Low-reflectance surfaces terminate quickly. Only pay the reservoir
    // traffic if the scene actually uses a bright diffuse bounce surface.
    let mut bright_diffuse = false;
    let mut gi_tris = 0usize;
    for (m, &count) in materials.iter().zip(material_tri_counts.iter()) {
        if count == 0 {
            continue;
        }
        let ok = m.base[3] < 0.25
            && m.spec[3] < 0.05
            && m.spec[0] >= 0.25
            && (m.policy[1] as u32 & 8) == 0
            && m.policy[3] != 4.0
            && m.policy[3] != 5.0;
        if ok {
            gi_tris += count as usize;
            if !bright_diffuse {
                let [r, g, b, _] = m.base;
                bright_diffuse = 0.2126 * r + 0.7152 * g + 0.0722 * b >= 0.6;
            }
        }
    }
    if !bright_diffuse {
        return false;
    }
    let ratio = gi_tris as f32 / total_tris as f32;
    if scene.shadow_catcher {
        ratio >= 0.50
    } else {
        ratio >= 0.15
    }
}

#[cfg(test)]
fn compute_scene_caps(prepared: &Prepared, light_count: u32, instance_count: u32) -> u32 {
    compute_scene_caps_cached(prepared, light_count, instance_count, None, None)
}

/// Pack an exact 21-bit physical-map presence/sharing mask into the unused
/// `imported[5][2]` slot (`physical3.z`) for imported glTF/USD materials so
/// `trace.wgsl::surface()` skips unused map slots, redundant ORM texture
/// fetches, secondary UV interpolation, and full-triangle tangent loads.
/// - bits 0..18: `physical_maps[slot].info[0] >= 0.0`
/// - bit 18: slot 3 (metallic) shares identical map+transform with slot 2 (roughness)
/// - bit 19: slot 5 (occlusion) shares identical map+transform with slot 2 (roughness)
/// - bit 20: at least one active physical map samples secondary UV (`info[1] > 0.5`)
pub(crate) fn pack_materials_for_gpu(
    materials: &[crate::scene::GpuMaterial],
) -> Vec<crate::scene::GpuMaterial> {
    let mut out = materials.to_vec();
    for m in &mut out {
        if m.imported[5][3] <= 0.5 {
            continue;
        }
        let mut mask = 0u32;
        for (slot, pm) in m.physical_maps.iter().enumerate() {
            if pm.info[0] >= 0.0 {
                mask |= 1u32 << slot;
                if pm.info[1] > 0.5 {
                    mask |= 1u32 << 20;
                }
            }
        }
        if (mask & (1u32 << 2)) != 0 {
            let rough = bytemuck::bytes_of(&m.physical_maps[2]);
            if (mask & (1u32 << 3)) != 0 && bytemuck::bytes_of(&m.physical_maps[3]) == rough {
                mask |= 1u32 << 18;
            }
            if (mask & (1u32 << 5)) != 0 && bytemuck::bytes_of(&m.physical_maps[5]) == rough {
                mask |= 1u32 << 19;
            }
        }
        // 21 bits fit exactly in IEEE-754 f32's 24-bit significand.
        m.imported[5][2] = mask as f32;
    }
    out
}

/// True only when an imported glTF/USD material actually uses physical texture
/// maps or non-default `m.imported` extensions (specular tint, sheen, thin-film,
/// iridescence, transmission/volume, anisotropy, or legacy maps). Plain glTF
/// PBR materials without textures or extensions are mathematically identical
/// with `CAP_IMPORTED_MAPS` disabled, eliminating 14+ per-hit `imported_texel`
/// metadata loads and full-triangle register spills in Metal.
fn material_needs_imported_caps(m: &crate::scene::GpuMaterial) -> bool {
    if m.imported[5][3] <= 0.5 {
        return false;
    }
    if m.physical_maps.iter().any(|pm| pm.info[0] >= 0.0) {
        return true;
    }
    if m.imported[0][0] != 1.0 || m.imported[0][1] != 1.0 || m.imported[0][2] != 1.0 {
        return true;
    }
    m.layers[0] > 0.0
        || m.layers[1] > 0.0
        || m.imported[1][3] > 0.0
        || m.spec[3] > 0.0
        || m.imported[3][0] > 0.0
        || m.extra[3] != 0.0
        || m.maps.iter().any(|&v| v >= 0.0)
        || m.maps2[..3].iter().any(|&v| v >= 0.0)
}

fn compute_aniso_tri_fraction(
    materials: &[crate::scene::GpuMaterial],
    counts: Option<&[u32]>,
    total_tris: usize,
) -> f32 {
    let (Some(counts), true) = (counts, total_tris > 0) else {
        return 1.0;
    };
    let aniso_tris: usize = materials
        .iter()
        .enumerate()
        .filter(|(_, m)| m.extra[3] != 0.0)
        .map(|(mi, _)| counts.get(mi).copied().unwrap_or(0) as usize)
        .sum();
    aniso_tris as f32 / total_tris as f32
}

fn compute_scene_caps_cached(
    prepared: &Prepared,
    light_count: u32,
    instance_count: u32,
    cached_vertex_alpha: Option<bool>,
    material_tri_counts: Option<&[u32]>,
) -> u32 {
    let mut caps = CAP_VALID;
    let inst_base = 4 * light_count as usize;
    // Match the actual uploaded light rows, even when an edit changes a
    // light's kind without changing the number of lights or the geometry.
    if prepared.sdata.get(..inst_base).is_none_or(|rows| {
        rows.chunks_exact(4).any(|light| light[0][3] != 0.0)
    }) {
        caps |= SPEC_NON_PANEL_LIGHT;
    }
    for i in 0..instance_count as usize {
        if let Some(row) = prepared.sdata.get(inst_base + 9 * i + 4)
            && ((row[3].max(0.0) as u32) & 1) != 0
        {
            caps |= SPEC_INSTANCE_COLOR;
        }
        if let Some(row) = prepared.sdata.get(inst_base + 9 * i + 5)
            && row[3] >= 0.5
        {
            caps |= CAP_HIDDEN_PRIMARY;
        }
    }
    let world_base = inst_base + 9 * instance_count as usize;
    if prepared.sdata.len() >= world_base + 6
        && prepared.sdata[world_base][0] == 735031.0
        && prepared.sdata[world_base][1] == 1.0
        && (prepared.sdata[world_base + 2][3] > 0.0 || prepared.sdata[world_base + 4][1] > 0.0)
    {
        caps |= CAP_VOLUMES;
    }
    if let Some(header) = prepared.sdata.get(world_base)
        && header[0] == 735031.0 && header[1] == 1.0 && header[2] * header[3] > 0.0
    {
        caps |= CAP_ENVIRONMENT_MAP;
    }
    let mut check_vertex_alpha = false;
    for (mi, m) in prepared.materials.iter().enumerate() {
        if let Some(counts) = material_tri_counts
            && counts.get(mi).copied().unwrap_or(1) == 0
        {
            continue;
        }
        let flags = m.policy[1] as u32;
        if (flags & 1) == 0 || m.extra[2] < 1.0 || m.spec[3] > 0.0 || m.policy[2] > 0.0 {
            caps |= CAP_COMPLEX_SHADOWS;
        }
        if m.extra[2] < 1.0 || m.policy[2] > 0.0 {
            caps |= SPEC_ALPHA_CUTOUT;
        }
        if (flags & 16) != 0 {
            caps |= SPEC_VERTEX_COLOR;
            check_vertex_alpha = true;
        }
        if m.maps[0] >= 0.0 || (m.imported[5][3] > 0.5 && m.physical_maps[0].info[0] >= 0.0) {
            caps |= CAP_TEXTURE_COLOR_ALPHA;
        }
        if (flags & 32) != 0 {
            caps |= CAP_HIDDEN_SECONDARY;
        }
        if material_needs_imported_caps(m) {
            caps |= CAP_IMPORTED_MAPS;
            if m.physical_maps[2..].iter().any(|pm| pm.info[0] >= 0.0)
                || m.physical_maps[..2]
                    .iter()
                    .any(|pm| pm.info[0] >= 0.0 && pm.info[1] > 0.5)
                || m.imported[1][3] > 0.0
            {
                caps |= SPEC_IMPORTED_EXT_MAPS;
            }
            if m.physical_maps[4].info[0] >= 0.0 || m.physical_maps[8].info[0] >= 0.0 {
                caps |= SPEC_IMPORTED_NORMALS;
            }
        }
        if m.layers[3] > 0.0 {
            caps |= CAP_DROPLETS;
        }
        if m.policy[3] > 0.0 {
            caps |= CAP_PROCEDURAL;
            if m.policy[3] == 4.0 || m.policy[3] == 5.0 {
                caps |= SPEC_THIN_LEAF;
            }
        }
        if m.spec[1] > 0.0 {
            caps |= SPEC_CLEARCOAT;
        }
        if m.layers[1] > 0.0 {
            caps |= CAP_THIN_FILM;
        }
        if m.emit[3] > 0.0 {
            caps |= CAP_SUBSURFACE;
        }
        if m.layers[0] > 0.0 {
            caps |= CAP_SHEEN;
        }
        if m.spec[3] * (1.0 - m.base[3]) > 0.0 {
            caps |= SPEC_TRANSMISSION;
        }
        if m.extra[3] != 0.0 {
            caps |= SPEC_ANISO;
        }
        if m.imported[5][3] <= 0.5
            && (m.maps.iter().any(|&v| v >= 0.0) || m.maps2[..3].iter().any(|&v| v >= 0.0))
        {
            caps |= SPEC_LEGACY_MAPS;
        }
    }
    if light_count > 8 {
        caps |= SPEC_LIGHT_TREE;
    }
    if check_vertex_alpha {
        let has_alpha = cached_vertex_alpha.unwrap_or_else(|| {
            prepared
                .tris
                .iter()
                .any(|t| t.n.iter().any(|n| (n[3].to_bits() >> 24) < 255))
        });
        if has_alpha {
            caps |= CAP_COMPLEX_SHADOWS | SPEC_ALPHA_CUTOUT;
        }
    }
    caps
}

// An instanced upload stores prototype-local vertices. Only the root of
// the top-level BVH describes the current world-space photon target.
fn photon_bounds(scene: &Prepared, instanced: bool) -> [f32; 4] {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    if let Some(root) = scene.nodes.first().filter(|_| instanced) {
        for (a, b, count) in [
            (root.lmin, root.lmax, root.lcount),
            (root.rmin, root.rmax, root.rcount),
        ] {
            if count == u32::MAX { continue; }
            for k in 0..3 {
                lo[k] = lo[k].min(a[k]);
                hi[k] = hi[k].max(b[k]);
            }
        }
    } else {
        for p in &scene.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    if lo[0] > hi[0] || (!instanced && scene.positions.is_empty()) {
        return [0., 0., 0., 3f32.sqrt()];
    }
    let centre = |k: usize| (lo[k] + hi[k]) * 0.5;
    let diagonal = ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2)
        + (hi[2] - lo[2]).powi(2)).sqrt();
    [centre(0), centre(1), centre(2), diagonal.max(1e-3) * 0.5]
}

#[cfg(test)]
mod native_shadow_tests {
    use super::*;

    #[test]
    fn panel_specialization_tracks_light_kind_edits() {
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap().prepare();
        let n = scene.lights.len() as u32;
        assert!(n > 1);
        let panels_only = |p: &Prepared| compute_scene_caps(p, n, 1) & SPEC_NON_PANEL_LIGHT == 0;
        assert!(panels_only(&scene));
        // Change only the last uploaded light, leaving count and materials fixed.
        let row = 4 * (n as usize - 1);
        for kind in [1., 2., 3., 99.] {
            scene.sdata[row][3] = kind;
            assert!(!panels_only(&scene));
        }
        scene.sdata[row][3] = 0.;
        assert!(panels_only(&scene));
    }

    #[test]
    fn neural_panel_reflections_match_general_lighting_through_glass() {
        let Ok(mut renderer) = Renderer::new(64, 48) else { return };
        if !renderer.hardware_rt { return; }
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.materials[1].transmission = 1.;
        scene.materials[1].base = crate::math::Vec3::splat(0.95);
        renderer.resampled_gi = false;
        renderer.set_scene(&scene, &scene.prepare());
        assert!(renderer.uses_hardware_rt());
        let mask = renderer.specialized_cap_mask(false).unwrap();
        assert_eq!(mask & SPEC_NON_PANEL_LIGHT, 0);
        assert_ne!(mask & SPEC_TRANSMISSION, 0);
        let render = |r: &mut Renderer| {
            r.frame = 0;
            r.trace_instant_neural(4, 6, 64, true);
            r.radiance()
        };
        let panels = render(&mut renderer);
        renderer.scene_caps |= SPEC_NON_PANEL_LIGHT;
        let general = render(&mut renderer);
        assert_eq!(panels.len(), general.len());
        assert!(general.chunks_exact(4).any(|p| p[0] > 0.1));
        for (a, b) in panels.iter().zip(general) {
            assert!((a - b).abs() <= 1e-4 * b.abs().max(1.), "panel {a} vs general {b}");
        }
    }

    #[test]
    fn neural_panel_weights_match_general_sampling_after_edits() {
        use crate::math::{Vec3, v3};
        use crate::scene::Softbox;

        let Ok(mut renderer) = Renderer::new(63, 47) else { return };
        if !renderer.hardware_rt { return; }
        renderer.resampled_gi = false;
        renderer.resampled_lighting = false;
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        for i in 0..4 {
            scene.lights.push(Softbox::aimed(
                Vec3::ZERO, 80. * i as f32, 18., 480., 120., 220., v3(1., 3., 2.),
            ));
        }
        // Exercise the last cache slot, a dark light, a back face and a
        // sheared panel. Repeat after moving and resizing the lit panel.
        assert_eq!(scene.lights.len(), 8);
        scene.lights[0].radiance = Vec3::ZERO;
        scene.lights[1].u = -scene.lights[1].u;
        let render = |r: &mut Renderer| {
            r.frame = 0;
            r.trace_instant_neural(6, 5, 64, true);
            r.linear_beauty()
        };
        for offset in [-80., 120.] {
            let panel = &mut scene.lights[7];
            panel.center.x += offset;
            panel.u = panel.u * 1.2 + panel.v * 0.25;
            renderer.set_scene(&scene, &scene.prepare());
            assert!(renderer.uses_hardware_rt());
            assert_eq!(renderer.specialized_cap_mask(false).unwrap() & SPEC_NON_PANEL_LIGHT, 0);
            let cached = render(&mut renderer);
            renderer.scene_caps |= SPEC_NON_PANEL_LIGHT;
            let general = render(&mut renderer);
            assert_eq!(cached.len(), general.len());
            assert!(general.chunks_exact(4).any(|p| p[1] > 0.1));
            for (a, b) in cached.iter().zip(general) {
                assert!((a - b).abs() <= 1e-4 * b.abs().max(1.), "cached {a} vs general {b}");
            }
        }
    }

    #[test]
    fn photon_target_tracks_world_bounds_without_moving_prototypes() {
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap().prepare();
        let local = photon_bounds(&scene, false);
        for x in [-500., 900.] {
            let root = &mut scene.nodes[0];
            root.lmin = [x - 3., -4., 0.];
            root.lmax = [x + 3., 4., 0.];
            root.lcount = 1;
            root.rcount = u32::MAX;
            assert_eq!(photon_bounds(&scene, true), [x, 0., 0., 5.]);
            assert_eq!(photon_bounds(&scene, false), local);
        }
    }

    #[test]
    fn environment_half_precision_handles_faint_values() {
        let unit = 2_f32.powi(-24);
        assert_eq!(f32_to_f16(2_f32.powi(-36)), 0);
        assert_eq!(f32_to_f16(unit * 0.5), 0);
        assert_eq!(f32_to_f16(unit * 0.75), 1);
        assert_eq!(f32_to_f16(unit * 1.5), 2);
        assert_eq!(f32_to_f16(unit * 2.5), 2);
        assert_eq!(f32_to_f16(unit * 1023.75), 1024);
        assert_eq!(f32_to_f16(1.0), 0x3c00);
    }

    #[test]
    fn pack_materials_encodes_exact_physical_map_mask_and_orm_sharing() {
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap().prepare();
        let mut base = scene.materials[0];
        let non_imported = pack_materials_for_gpu(&[base]);
        assert_eq!(non_imported[0].imported[5][2], 0.0);

        // Imported material with zero maps sets mask 0.
        base.imported[5][3] = 1.0;
        for pm in &mut base.physical_maps {
            pm.info[0] = -1.0;
        }
        let empty = pack_materials_for_gpu(&[base]);
        assert_eq!(empty[0].imported[5][2] as u32, 0);

        // Shared ORM texture across slots 2 (roughness), 3 (metallic), 5 (occlusion)
        // plus baseColor (slot 0) and a secondary-UV normal map (slot 4).
        let mut orm = crate::scene::GpuTextureMap::default();
        orm.info = [2.0, 0.0, 0.0, 0.0];
        orm.u = [1.0, 0.0, 0.0, 0.0];
        orm.v = [0.0, 1.0, 0.0, 0.0];
        base.physical_maps[0] = crate::scene::GpuTextureMap {
            info: [0.0, 0.0, 0.0, 0.0],
            u: [1.0, 0.0, 0.0, 0.0],
            v: [0.0, 1.0, 0.0, 0.0],
        };
        base.physical_maps[2] = orm;
        base.physical_maps[3] = orm;
        base.physical_maps[5] = orm;
        base.physical_maps[4] = crate::scene::GpuTextureMap {
            info: [3.0, 1.0, 0.0, 0.0],
            u: [1.0, 0.0, 0.0, 0.0],
            v: [0.0, 1.0, 0.0, 0.0],
        };
        let packed = pack_materials_for_gpu(&[base]);
        let mask = packed[0].imported[5][2] as u32;
        let expected = (1u32 << 0)
            | (1u32 << 2)
            | (1u32 << 3)
            | (1u32 << 4)
            | (1u32 << 5)
            | (1u32 << 18)
            | (1u32 << 19)
            | (1u32 << 20);
        assert_eq!(mask, expected);

        // Divergent metallic map transform clears the slot-3 ORM sharing bit only.
        base.physical_maps[3].info[0] = 4.0;
        let split = pack_materials_for_gpu(&[base]);
        assert_eq!(split[0].imported[5][2] as u32, expected & !(1u32 << 18));

        // Pure imported materials must not enable dead SPEC_LEGACY_MAPS.
        scene.materials.truncate(1);
        scene.materials[0] = base;
        scene.materials[0].maps[0] = 0.0;
        let imported_caps = compute_scene_caps_cached(&scene, scene.lights.len() as u32, 1, Some(false), None);
        assert_eq!(imported_caps & SPEC_LEGACY_MAPS, 0);
        scene.materials[0].imported[5][3] = 0.0;
        let legacy_caps = compute_scene_caps_cached(&scene, scene.lights.len() as u32, 1, Some(false), None);
        assert_ne!(legacy_caps & SPEC_LEGACY_MAPS, 0);
    }

    #[test]
    fn only_fully_opaque_casters_can_skip_shadow_materials() {
        let mut scene = crate::scene::preset("macbook", "starlight", 0.).unwrap().prepare();
        let lights = scene.lights.len() as u32;
        let caps = |s: &Prepared| compute_scene_caps(s, lights, 1) & DISPATCH_CAPS;
        assert_eq!(caps(&scene), CAP_VALID);
        let original = scene.materials[0];
        let edits: [fn(&mut crate::scene::GpuMaterial); 6] = [
            |m| m.extra[2] = 0.5,       // opacity
            |m| m.spec[3] = 1.,         // transmission
            |m| m.maps[0] = 0.,         // texture alpha
            |m| m.policy[1] = 6.,       // does not cast
            |m| m.imported[5][3] = 1.,  // physical texture set
            |m| m.policy[3] = 4.,       // procedural material
        ];
        for edit in edits {
            edit(&mut scene.materials[0]);
            assert_ne!(caps(&scene), CAP_VALID);
            scene.materials[0] = original;
        }
        // Vertex colors alone do not imply transparency. The alpha byte is
        // packed in the high bits, just as in the shader's unpack4x8unorm.
        scene.materials[0].policy[1] = 23.;
        assert_eq!(caps(&scene), CAP_VALID);
        scene.tris[0].n[0][3] = f32::from_bits(0x7fff_ffff);
        assert_ne!(caps(&scene) & CAP_COMPLEX_SHADOWS, 0);
        scene.materials[0] = original;
        let world = lights as usize * 4 + 9;
        scene.sdata[world][2..].copy_from_slice(&[128., 64.]);
        assert_ne!(caps(&scene) & CAP_ENVIRONMENT_MAP, 0);
        scene.sdata[world][2..].fill(0.);
        scene.sdata[world + 2][3] = 0.4;
        assert_ne!(caps(&scene) & CAP_VOLUMES, 0);
    }

    #[test]
    fn set_maps_layers_preserves_alpha_detection_and_mips() {
        let Ok(mut r) = Renderer::new(32, 32) else { return };
        let w = 64u32;
        let h = 64u32;
        let opaque_a = vec![255u8; (w * h * 4) as usize];
        let mut opaque_b = vec![255u8; (w * h * 4) as usize];
        opaque_b[0] = 64;
        r.set_maps_layers(&[opaque_a.as_slice(), opaque_b.as_slice()], w, h);
        assert!(r.maps_opaque);
        assert_eq!(r.screen.mip_level_count(), 4);
        assert_eq!(r.screen.depth_or_array_layers(), 2);

        let mut trans = vec![255u8; (w * h * 4) as usize];
        trans[3] = 128;
        r.set_maps_layers(&[opaque_a.as_slice(), trans.as_slice()], w, h);
        assert!(!r.maps_opaque);
    }

    #[test]
    fn compact_ebuf_promotes_lazily_and_resets_on_resize() {
        let Ok(mut r) = Renderer::new(32, 32) else { return };
        let pixels = 32u64 * 32u64;
        assert!(!r.ebuf_full);
        assert_eq!(r.ebuf.size(), pixels * 16);
        r.ensure_full_ebuf();
        assert!(r.ebuf_full);
        assert_eq!(r.ebuf.size(), pixels * 32 + 4096);
        r.resize(64, 32).unwrap();
        assert!(!r.ebuf_full);
        assert_eq!(r.ebuf.size(), 64 * 32 * 16);
    }
}

/// Guide images for the Final denoiser (aov.wgsl), bound as group 1 here;
/// the app binds them in group 0 beside the scene.
const AOV_WGSL: &str = concat!("@group(1) @binding(0) var<storage, read_write> aov: array<vec4f>;\n", include_str!("shaders/aov.wgsl"));
const ANISO_SPLIT_WGSL: &str = include_str!("shaders/aniso-split.wgsl");

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PostParams {
    dims: [u32; 4],
    k: [f32; 4],
    backdrop: [f32; 4],
    /// Current and previous cameras for Live's reprojection (unused here).
    cameras: [[f32; 4]; 8],
    /// Live DOF: [lens_radius, focus_dist, max_coc_px, enabled].
    dof: [f32; 4],
    /// Iris shape: [blades, rotation_rad, roundness, aspect].
    iris: [f32; 4],
}

/// One resident native acceleration structure per mesh.
#[derive(Clone, Debug)]
pub struct RtGeometry { pub first_vertex: u32, pub vertex_count: u32 }
/// Metal/wgpu row-major 3×4 object-to-world transform and global triangle offset.
#[derive(Clone, Debug)]
pub struct RtPlacement { pub geometry: usize, pub transform: [f32;12], pub triangle_offset: u32 }

/// Borrowed world trailer pieces for zero-copy HDRI pixel streaming into GPU
/// `scene_buffers[3]` without allocating an intermediate `[f32; 4]` pixel vec.
#[derive(Clone, Copy)]
pub struct WorldUpload<'a> {
    pub header: [[f32; 4]; 6],
    pub pixels: &'a [crate::math::Vec3],
    pub tail: &'a [[f32; 4]],
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub adapter: String,
    pub timings: PipelineTimings,
    pub sampling_policy: crate::sampling::SamplingPolicy,
    width: u32,
    height: u32,
    sw: Option<SwPipelines>,
    post: Option<PostPipelines>,
    aov_layout: wgpu::BindGroupLayout,
    aov: wgpu::Buffer,
    trace_layout: wgpu::BindGroupLayout,
    post_layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    params_staging: wgpu::Buffer,
    post_params: Vec<wgpu::Buffer>,
    accum: wgpu::Buffer,
    bgsum: wgpu::Buffer,
    gbuf: wgpu::Buffer,
    ebuf: wgpu::Buffer,
    ebuf_full: bool,
    pixel_filter: crate::film::PixelFilter,
    film_reset: bool,
    edge_classifier: Option<edges::Classifier>,
    convergence_probe: Option<convergence::Probe>,
    compaction: Option<compact::Compaction>,
    grid: wgpu::Buffer,
    display: [wgpu::Buffer; 2],
    packed: wgpu::Buffer,
    history: [wgpu::Buffer; 2],
    history_index: usize,
    history_valid: bool,
    previous_camera: [[f32;4];4],
    current_instance_worlds: Vec<[f32; 12]>,
    previous_instance_worlds: Vec<[f32; 12]>,
    /// Instant Neural mode (opts.x == 2): full Cycles BSDF + bounces + ReSTIR DI
    /// + Halton jitter fed into MetalFX Temporal Denoised Scaler.
    pub instant_neural: bool,
    /// Instant Cycles mode (opts.x == 3): native-res adaptive R2 QMC trace +
    /// inline multi-sample AA guides fed into zero-copy Metal GPU OIDN.
    pub instant_cycles: bool,
    readback: wgpu::Buffer,
    f32_readback: std::cell::RefCell<Option<(u64, wgpu::Buffer)>>,
    scene_caps: u32,
    aniso_tri_fraction: f32,
    has_vertex_alpha: bool,
    material_tri_counts: Vec<u32>,
    total_tris: usize,
    uploaded_world_generation: Option<u64>,
    maps_opaque: bool,
    screen: wgpu::Texture,
    sampler: wgpu::Sampler,
    env_tex: wgpu::Texture,
    env_sampler: wgpu::Sampler,
    env_tex_ready: bool,
    trace_group: Option<wgpu::BindGroup>,
    scene_buffers: Vec<wgpu::Buffer>,
    light_count: u32,
    instance_count: u32,
    output_layer: Option<u32>,
    output_all_objects: bool,
    output_include_void: bool,
    straight_output: bool,
    last_display: usize,
    seed_salt: u32,
    base: Params,
    exposure: f32,
    backdrop: [f32; 4],
    bounds: [f32; 4],
    /// Samples accumulated since the last reset.
    pub samples: u32,
    frame: u32,
    /// Live tier: cheaper floor shadows and primary-only mirror coats.
    pub live: bool,
    /// Conservative post-OIDN history for sequential Final export frames.
    pub quality_temporal: bool,
    /// Trace photons for caustics (glass or polished metal in the scene; not Live).
    pub caustics: bool,
    /// Per-render switch; capability detection stays attached to the scene.
    pub caustics_enabled: bool,
    /// Build a fixed photon estimate before camera sampling, so error stopping
    /// cannot freeze pixels at different stages of a filling map.
    pub precompute_caustics: bool,
    /// OIDN auxiliary ray budget (prefiltering still runs once per frame).
    pub guide_samples: u32,
    adaptive_enabled: bool,
    adaptive_floor: u32,
    pub budget_batch_samples: u32,
    shutter_guides: bool,
    /// Use hardware ray tracing when the GPU has it (Apple M3 and later
    /// accelerate it; M1/M2 run Metal's ray queries in software).
    pub hardware_rt: bool,
    rt: Option<Rt>,
    resampling:Option<resampling::Resampling>,
    query:Option<query::Query>,
    #[cfg(all(feature="metalfx",target_os="macos"))]
    metalfx:Option<metalfx::MetalFX>,
    #[cfg(all(feature="metalfx",target_os="macos"))]
    parked_fx:Option<metalfx::MetalFX>,
    #[cfg(all(feature="oidn",target_os="macos"))]
    oidn_zc:Option<oidn_zero_copy::ZeroCopyOidn>,
    pub metalfx_enabled:bool,
    pub last_surface:Option<u64>,
    pub resampled_lighting:bool,
    /// Spatiotemporal indirect-bounce reservoir reuse (ReSTIR GI) for eligible
    /// native interactive/motion paths. Refine/Final (`mode_opt == 0`) never use it.
    pub resampled_gi:bool,
    has_gi_surfaces: bool,
    photons_emitted: f32,
    photon_bounces: u32,
    photon_receiver: Option<(f32, bool)>,
    present: Option<Present>,
}

fn storage(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}
fn uniform(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

impl Renderer {
    #[cfg(not(all(feature="metalfx",target_os="macos")))]
    pub fn allocated_gpu_bytes(&self)->Option<u64>{None}
    pub fn new(width: u32, height: u32) -> Result<Renderer, String> {
        crate::validation::target_bytes(width,height,u64::MAX)?;
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::METAL;
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let rt_ok = adapter.features().contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY) && std::env::var_os("STUDIO_NO_RT").is_none();
        let have = adapter.limits();
        let mut limits = wgpu::Limits {
            max_storage_buffer_binding_size: have.max_storage_buffer_binding_size,
            max_buffer_size: have.max_buffer_size,
            max_storage_buffers_per_shader_stage: 12,
            max_storage_textures_per_shader_stage: have.max_storage_textures_per_shader_stage.min(8),
            max_texture_array_layers: have.max_texture_array_layers,
            ..wgpu::Limits::default()
        };
        if rt_ok {
            limits.max_blas_primitive_count = have.max_blas_primitive_count;
            limits.max_blas_geometry_count = have.max_blas_geometry_count;
            limits.max_tlas_instance_count = have.max_tlas_instance_count;
            limits.max_acceleration_structures_per_shader_stage = have.max_acceleration_structures_per_shader_stage.max(1);
            limits.max_buffers_and_acceleration_structures_per_shader_stage = have.max_buffers_and_acceleration_structures_per_shader_stage;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("pm-studio"),
            required_limits: limits,
            required_features: if rt_ok { wgpu::Features::EXPERIMENTAL_RAY_QUERY } else { wgpu::Features::empty() },
            // SAFETY: ray queries are wgpu's experimental feature; Studio only
            // traces opaque triangles through one instance, the tested path.
            experimental_features: if rt_ok { unsafe { wgpu::ExperimentalFeatures::enabled() } } else { wgpu::ExperimentalFeatures::disabled() },
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        Renderer::with_device(device, queue, adapter.get_info().name, rt_ok, width, height)
    }

    /// The device and queue Studio needs (see [`Renderer::new`]); `limits`
    /// for a host that creates its own device: at least 10 storage buffers
    /// per stage and the adapter's largest bindings.
    pub fn required_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
        let have = adapter.limits();
        wgpu::Limits {
            max_storage_buffer_binding_size: have.max_storage_buffer_binding_size,
            max_buffer_size: have.max_buffer_size,
            max_storage_buffers_per_shader_stage: have.max_storage_buffers_per_shader_stage.min(12),
            max_storage_textures_per_shader_stage: have.max_storage_textures_per_shader_stage.min(8),
            max_texture_array_layers: have.max_texture_array_layers,
            ..wgpu::Limits::default()
        }
    }

    /// Studio on a host's device (the native engine's): no hardware ray
    /// tracing unless the device was created with ray queries (`rt`).
    pub fn with_device(device: wgpu::Device, queue: wgpu::Queue, adapter: String, rt_ok: bool, width: u32, height: u32) -> Result<Renderer, String> {
        crate::validation::target_bytes(width,height,u64::from(device.limits().max_storage_buffer_binding_size))?;
        if device.limits().max_storage_buffers_per_shader_stage < 10 {
            return Err("Studio needs 10 storage buffers per shader stage".into());
        }
        let trace_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("studio trace"),
            entries: &[
                uniform(0),
                storage(1, true),
                storage(2, true),
                storage(3, true),
                storage(4, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 6, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                storage(7, false),
                storage(8, false),
                storage(9, false),
                storage(10, false),
                storage(11, true),
                storage(12, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 13,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 14, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let post_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("studio post"),
            entries: &[uniform(0), storage(1, true), storage(2, true), storage(3, true), storage(4, true), storage(5, false), storage(6, false), storage(7, true), storage(8, true), storage(9, false), storage(10, true)],
        });
        let resampling = rt_ok.then(|| resampling::Resampling::new(&device, width, height));
        let aov_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("studio aov"), entries: &[storage(0, false)] });
        let rt = rt_ok.then(|| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("studio rt"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::AccelerationStructure { vertex_return: false },
                    count: None,
                }],
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("trace rt"), source: wgpu::ShaderSource::Wgsl(rt_source().into()) });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("trace rt"), bind_group_layouts: &[Some(&trace_layout), Some(&layout)], immediate_size: 0 });
            Rt {
                layout, module, pl, trace: None, trace_specialized: std::collections::HashMap::new(), aniso_split: None, opaque_native: None,
                #[cfg(all(feature = "oidn", target_os = "macos"))]
                guides_native: None,
                aovs_src: None, aovs: std::collections::HashMap::new(), resampled_src: None, resampled: Default::default(),
                photons: None, group: None, tlas: None, blas: Vec::new(),
            }
        });
        // Software-BVH pipelines compile lazily on hardware-RT devices so cold
        // startup pays only for the primary RT shader.
        let sw = (!rt_ok).then(|| Self::compile_sw(&device, &trace_layout));

        let metalfx_ok=device.limits().max_storage_textures_per_shader_stage>=8;
        let pixels = (width * height) as u64;
        let buf = |label: &str, size: u64, usage: wgpu::BufferUsages| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false });
        let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
        let screen = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screen"),
            size: wgpu::Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let env_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("studio env hdri"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let env_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("studio env sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let mut r = Renderer {
            adapter,
            timings: Default::default(), sampling_policy: Default::default(),
            params: buf("params", std::mem::size_of::<Params>() as u64, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST),
            params_staging: buf("params staging", PARAMS_RING_SLOTS as u64 * PARAMS_STRIDE, wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST),
            post_params: (0..10).map(|_| buf("post params", std::mem::size_of::<PostParams>() as u64, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST)).collect(),
            accum: buf("accum", pixels * 16, rw),
            bgsum: buf("bgsum", pixels * 16, rw),
            gbuf: buf("gbuf", pixels * 16, rw),
            // Emission/luminance moments by default; expand lazily to include
            // RGB moments/edge flags and inverse film CDF for mode 0 / mode 3.
            ebuf: buf("ebuf", (pixels * 16).max(64), rw),
            ebuf_full: false,
            pixel_filter: Default::default(), film_reset: true, edge_classifier: None, convergence_probe: None, compaction: None,
            // Lazily allocate large auxiliary buffers (photon grid, AOV guides,
            // post-processing ping-pong, packed/readback) only when the active
            // render path actually uses them.
            grid: buf("photon grid", 64, rw),
            aov: buf("aov", 64, rw),
            display: [buf("display a", 64, rw), buf("display b", 64, rw)],
            packed: buf("packed", 64, rw),
            history: [buf("history a", 64, rw), buf("history b", 64, rw)],
            history_index: 0, history_valid: false, previous_camera: [[0.;4];4],
            current_instance_worlds: Vec::new(),
            previous_instance_worlds: Vec::new(),
            instant_neural: false,
            instant_cycles: false,
            readback: buf("readback", 64, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
            f32_readback: std::cell::RefCell::new(None),
            scene_caps: 0,
            aniso_tri_fraction: 1.0,
            has_vertex_alpha: false,
            material_tri_counts: Vec::new(),
            total_tris: 0,
            uploaded_world_generation: None,
            maps_opaque: false,
            device,
            queue,
            width,
            height,
            sw,
            post: None,
            aov_layout,
            trace_layout,
            post_layout,
            screen,
            sampler,
            env_tex,
            env_sampler,
            env_tex_ready: false,
            trace_group: None,
            scene_buffers: Vec::new(),
            light_count: 0,
            instance_count: 1,
            output_layer: None, output_all_objects: false, output_include_void: true, straight_output:false, last_display:0, seed_salt:0,
            base: bytemuck::Zeroable::zeroed(),
            exposure: 1.0,
            backdrop: [1.0; 4],
            bounds: [0.0, 0.0, 0.0, 1.0],
            samples: 0,
            frame: 0,
            live: false,
            quality_temporal: false,
            caustics: false,
            caustics_enabled: true,
            precompute_caustics: false,
            guide_samples: 64,
            adaptive_enabled: false,
            adaptive_floor: 0,
            budget_batch_samples: 4,
            shutter_guides: false,
            hardware_rt: true,
            rt,
            #[cfg(all(feature="metalfx",target_os="macos"))] metalfx:None,
            #[cfg(all(feature="metalfx",target_os="macos"))] parked_fx:None,
            #[cfg(all(feature="oidn",target_os="macos"))] oidn_zc:None,
            last_surface:None,
            metalfx_enabled:metalfx_ok&&cfg!(all(feature="metalfx",target_os="macos"))&&std::env::var_os("STUDIO_NO_METALFX").is_none(),
            query:None,
            resampling, resampled_lighting: std::env::var_os("STUDIO_NO_RIS").is_none(),
            resampled_gi: std::env::var_os("STUDIO_NO_RESTIR_GI").is_none(),
            has_gi_surfaces: false,
            photons_emitted: 0.0,
            photon_bounces: 0,
            photon_receiver: None,
            present: None,
        };
        r.set_pixel_filter(Default::default())?;
        Ok(r)
    }

    /// Resize image storage without rebuilding the device, shaders, scene or
    /// acceleration structures. Live's adaptive budget uses this between frames.
    pub fn resize(&mut self, width:u32, height:u32)->Result<bool,String> {
        crate::validation::target_bytes(width,height,u64::from(self.device.limits().max_storage_buffer_binding_size))?;
        if (width,height)==(self.width,self.height) {return Ok(false);}
        let pixels=u64::from(width)*u64::from(height);
        // Drop the bindings before replacing their buffers, so they cannot
        // keep a complete old target alive alongside the replacement.
        self.trace_group=None;
        let rw=wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_DST|wgpu::BufferUsages::COPY_SRC;
        let buffer=|label,size,usage|self.device.create_buffer(&wgpu::BufferDescriptor{label:Some(label),size,usage,mapped_at_creation:false});
        self.accum=buffer("accum",pixels*16,rw);
        self.bgsum=buffer("bgsum",pixels*16,rw);
        self.gbuf=buffer("gbuf",pixels*16,rw);
        self.ebuf=buffer("ebuf",(pixels*16).max(64),rw);
        self.ebuf_full=false;
        self.aov=buffer("aov",64,rw);
        self.display=[buffer("display a",64,rw),buffer("display b",64,rw)];
        self.packed=buffer("packed",64,rw);
        self.readback=buffer("readback",64,wgpu::BufferUsages::MAP_READ|wgpu::BufferUsages::COPY_DST);
        *self.f32_readback.borrow_mut()=None;
        self.history=[buffer("history a",64,rw),buffer("history b",64,rw)];
        self.width=width;self.height=height;self.samples=0;self.history_valid=false;self.history_index=0;
        if let Some(r) = self.resampling.as_mut() {
            r.shrink(&self.device);
        }
        self.invalidate_resampling();
        self.set_pixel_filter(self.pixel_filter)?;
        Ok(true)
    }

    pub(super) fn ensure_full_ebuf(&mut self) {
        let needed = u64::from(self.width) * u64::from(self.height) * 32 + 4096;
        if self.ebuf_full && self.ebuf.size() >= needed {
            return;
        }
        let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
        let next = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ebuf"),
            size: needed,
            usage: rw,
            mapped_at_creation: false,
        });
        let copy_bytes = self.ebuf.size().min(u64::from(self.width) * u64::from(self.height) * 16);
        if copy_bytes > 0 && self.samples > 0 {
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(&self.ebuf, 0, &next, 0, copy_bytes);
            self.queue.submit([enc.finish()]);
        }
        self.ebuf = next;
        self.ebuf_full = true;
        self.trace_group = None;
        if let Ok(table) = self.pixel_filter.quantiles() {
            self.queue.write_buffer(
                &self.ebuf,
                u64::from(self.width) * u64::from(self.height) * 32,
                bytemuck::cast_slice(&table),
            );
        }
    }

    /// Reconstruction belongs to linear path accumulation, before denoising and
    /// tone mapping. Changing the footprint retires the previous accumulation.
    pub fn set_pixel_filter(&mut self, filter: crate::film::PixelFilter) -> Result<(), String> {
        let table = filter.quantiles()?;
        if self.ebuf_full {
            self.queue.write_buffer(&self.ebuf, u64::from(self.width)*u64::from(self.height)*32,
                bytemuck::cast_slice(&table));
        }
        self.pixel_filter = filter;
        self.film_reset = true;
        self.invalidate_resampling();
        Ok(())
    }

    /// The display composition, sRGB RGBA8.
    pub fn set_screen(&mut self, rgba: &[u8], w: u32, h: u32) {
        self.photons_emitted = 0.;
        self.screen = self.device.create_texture_with_data(
            &self.queue,
            &wgpu::TextureDescriptor {
                label: Some("screen"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            rgba,
        );
        self.maps_opaque = all_rgba_opaque(rgba);
        self.base.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
        self.trace_group = None;
        self.invalidate_resampling();
    }

    fn ensure_photon_grid(&mut self) {
        let needed = GRID_CELLS * 32;
        if self.grid.size() < needed {
            let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
            self.grid = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("photon grid"),
                size: needed,
                usage: rw,
                mapped_at_creation: false,
            });
            self.trace_group = None;
        }
    }

    fn ensure_aov_buffer(&mut self) {
        let needed = u64::from(self.width) * u64::from(self.height) * 32;
        if self.aov.size() < needed {
            let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
            self.aov = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("aov"),
                size: needed.max(64),
                usage: rw,
                mapped_at_creation: false,
            });
        }
    }

    fn ensure_post_buffers(&mut self) {
        let pixels = u64::from(self.width) * u64::from(self.height);
        let disp_needed = (pixels * 16).max(64);
        let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
        if self.display[0].size() < disp_needed {
            self.display = [
                self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("display a"), size: disp_needed, usage: rw, mapped_at_creation: false }),
                self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("display b"), size: disp_needed, usage: rw, mapped_at_creation: false }),
            ];
        }
        self.ensure_packed_buffer();
    }

    pub(super) fn ensure_packed_buffer(&mut self) -> bool {
        let needed = (u64::from(self.width) * u64::from(self.height) * 4).max(64);
        if self.packed.size() < needed {
            let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
            self.packed = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("packed"),
                size: needed,
                usage: rw,
                mapped_at_creation: false,
            });
            return true;
        }
        false
    }

    pub(super) fn ensure_readback_buffer(&mut self) {
        let needed = (u64::from(self.width) * u64::from(self.height) * 4).max(64);
        if self.readback.size() < needed {
            self.readback = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("readback"),
                size: needed,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
    }

    pub fn uploaded_world_generation(&self) -> Option<u64> {
        self.uploaded_world_generation
    }

    fn create_buffer_from_slices_chunked(
        &self,
        label: &str,
        slices: &[&[u8]],
        extra: wgpu::BufferUsages,
    ) -> wgpu::Buffer {
        Self::create_buffer_from_slices_chunked_raw(&self.device, &self.queue, label, slices, extra)
    }

    fn create_buffer_from_slices_chunked_raw(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        slices: &[&[u8]],
        extra: wgpu::BufferUsages,
    ) -> wgpu::Buffer {
        const CHUNK_BYTES: usize = 4 * 1024 * 1024;
        let fallback = [0u8; std::mem::size_of::<crate::scene::GpuMaterial>()];
        let total: usize = slices.iter().map(|s| s.len()).sum();
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | extra;
        if total == 0 {
            return device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: &fallback,
                usage,
            });
        }
        if slices.len() == 1 && total <= CHUNK_BYTES {
            return device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: slices[0],
                usage,
            });
        }
        let size = (total as u64 + 3) & !3;
        let dst = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        });
        let stage_size = (total.min(CHUNK_BYTES) as u64 + 3) & !3;
        let slot_count = if total > CHUNK_BYTES { 2 } else { 1 };
        let stages: Vec<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicBool>)> = (0..slot_count)
            .map(|_| {
                (
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("studio upload chunk"),
                        size: stage_size,
                        usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::MAP_WRITE,
                        mapped_at_creation: true,
                    }),
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
                )
            })
            .collect();
        let mut slice_idx = 0usize;
        let mut slice_pos = 0usize;
        let mut dst_off = 0u64;
        let mut chunk_idx = 0usize;
        while (dst_off as usize) < total {
            let s = chunk_idx % slot_count;
            let chunk_len = (total - dst_off as usize).min(CHUNK_BYTES);
            let copy_len = (chunk_len as u64 + 3) & !3;
            while !stages[s].1.load(std::sync::atomic::Ordering::Acquire) {
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            }
            {
                let mut view = stages[s].0.slice(..copy_len).get_mapped_range_mut().expect("upload stage map");
                let mut filled = 0usize;
                while filled < chunk_len {
                    while slice_idx < slices.len() && slice_pos >= slices[slice_idx].len() {
                        slice_idx += 1;
                        slice_pos = 0;
                    }
                    let src = &slices[slice_idx][slice_pos..];
                    let take = src.len().min(chunk_len - filled);
                    view.slice(filled..filled + take).copy_from_slice(&src[..take]);
                    filled += take;
                    slice_pos += take;
                }
                if (copy_len as usize) > chunk_len {
                    view.slice(chunk_len..copy_len as usize).fill(0);
                }
            }
            stages[s].0.unmap();
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(&stages[s].0, 0, &dst, dst_off, copy_len);
            queue.submit([enc.finish()]);
            dst_off += chunk_len as u64;
            chunk_idx += 1;
            let remaining_after_next = total.saturating_sub(dst_off as usize + CHUNK_BYTES * (slot_count - 1));
            if remaining_after_next > 0 {
                stages[s].1.store(false, std::sync::atomic::Ordering::Release);
                let flag = stages[s].1.clone();
                stages[s].0.slice(..).map_async(wgpu::MapMode::Write, move |_| {
                    flag.store(true, std::sync::atomic::Ordering::Release);
                });
            }
        }
        drop(stages);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        dst
    }

    fn write_buffer_chunked(&self, dst: &wgpu::Buffer, dst_offset: u64, data: &[u8]) {
        const CHUNK_BYTES: usize = 4 * 1024 * 1024;
        if data.is_empty() {
            return;
        }
        if data.len() <= CHUNK_BYTES {
            self.queue.write_buffer(dst, dst_offset, data);
            return;
        }
        let stage = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("studio write chunk"),
            size: CHUNK_BYTES as u64,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: true,
        });
        let mut first = true;
        for (i, chunk) in data.chunks(CHUNK_BYTES).enumerate() {
            let copy_len = (chunk.len() as u64 + 3) & !3;
            if !first {
                let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let flag = done.clone();
                stage.slice(..copy_len).map_async(wgpu::MapMode::Write, move |_| {
                    flag.store(true, std::sync::atomic::Ordering::Release);
                });
                while !done.load(std::sync::atomic::Ordering::Acquire) {
                    let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
                }
            }
            first = false;
            {
                let mut view = stage.slice(..copy_len).get_mapped_range_mut().expect("write stage map");
                view.slice(..chunk.len()).copy_from_slice(chunk);
                if (copy_len as usize) > chunk.len() {
                    view.slice(chunk.len()..copy_len as usize).fill(0);
                }
            }
            stage.unmap();
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(&stage, 0, dst, dst_offset + (i * CHUNK_BYTES) as u64, copy_len);
            self.queue.submit([enc.finish()]);
        }
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    fn write_world_upload_into(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dst: &wgpu::Buffer,
        dynamic_prefix: &[[f32; 4]],
        upload: WorldUpload<'_>,
    ) {
        const CHUNK_ROWS: usize = (4 * 1024 * 1024) / 16;
        let total_rows = dynamic_prefix.len() + upload.header.len() + upload.pixels.len() + upload.tail.len();
        if total_rows == 0 {
            return;
        }
        let stage_rows = total_rows.min(CHUNK_ROWS);
        let slot_count = if total_rows > CHUNK_ROWS { 2 } else { 1 };
        let stages: Vec<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicBool>)> = (0..slot_count)
            .map(|_| {
                (
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("studio sdata stream chunk"),
                        size: (stage_rows * 16) as u64,
                        usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::MAP_WRITE,
                        mapped_at_creation: true,
                    }),
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
                )
            })
            .collect();

        // Logical row cursor across: 0=dynamic_prefix, 1=header, 2=pixels, 3=tail.
        let seg0_end = dynamic_prefix.len();
        let seg1_end = seg0_end + upload.header.len();
        let seg2_end = seg1_end + upload.pixels.len();
        let mut row_cursor = 0usize;
        let mut chunk_idx = 0usize;
        while row_cursor < total_rows {
            let s = chunk_idx % slot_count;
            let count = (total_rows - row_cursor).min(stage_rows);
            let byte_len = (count * 16) as u64;
            while !stages[s].1.load(std::sync::atomic::Ordering::Acquire) {
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            }
            {
                let mut view = stages[s]
                    .0
                    .slice(..byte_len)
                    .get_mapped_range_mut()
                    .expect("sdata stage map");
                let mut tmp = [[0.0f32; 4]; 1024];
                let mut written = 0usize;
                while written < count {
                    let abs = row_cursor + written;
                    let rem = count - written;
                    if abs < seg0_end {
                        let take = (seg0_end - abs).min(rem);
                        view.slice(written * 16..(written + take) * 16)
                            .copy_from_slice(bytemuck::cast_slice(&dynamic_prefix[abs..abs + take]));
                        written += take;
                    } else if abs < seg1_end {
                        let off = abs - seg0_end;
                        let take = (seg1_end - abs).min(rem);
                        view.slice(written * 16..(written + take) * 16)
                            .copy_from_slice(bytemuck::cast_slice(&upload.header[off..off + take]));
                        written += take;
                    } else if abs < seg2_end {
                        let off = abs - seg1_end;
                        let take = (seg2_end - abs).min(rem).min(tmp.len());
                        for (out, p) in tmp[..take].iter_mut().zip(&upload.pixels[off..off + take]) {
                            *out = p.to4(0.);
                        }
                        view.slice(written * 16..(written + take) * 16)
                            .copy_from_slice(bytemuck::cast_slice(&tmp[..take]));
                        written += take;
                    } else {
                        let off = abs - seg2_end;
                        let take = (total_rows - abs).min(rem);
                        view.slice(written * 16..(written + take) * 16)
                            .copy_from_slice(bytemuck::cast_slice(&upload.tail[off..off + take]));
                        written += take;
                    }
                }
            }
            stages[s].0.unmap();
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(&stages[s].0, 0, dst, (row_cursor * 16) as u64, byte_len);
            queue.submit([enc.finish()]);
            row_cursor += count;
            chunk_idx += 1;
            let remaining_after_next = total_rows.saturating_sub(row_cursor + stage_rows * (slot_count - 1));
            if remaining_after_next > 0 {
                stages[s].1.store(false, std::sync::atomic::Ordering::Release);
                let flag = stages[s].1.clone();
                stages[s].0.slice(..).map_async(wgpu::MapMode::Write, move |_| {
                    flag.store(true, std::sync::atomic::Ordering::Release);
                });
            }
        }
        drop(stages);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }

    fn create_sdata_buffer_streamed(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dynamic_prefix: &[[f32; 4]],
        upload: WorldUpload<'_>,
    ) -> wgpu::Buffer {
        let fallback_len = std::mem::size_of::<crate::scene::GpuMaterial>() as u64;
        let total_rows = dynamic_prefix.len() + upload.header.len() + upload.pixels.len() + upload.tail.len();
        let size = ((total_rows * 16) as u64).max(fallback_len);
        let dst = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene data"),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self::write_world_upload_into(device, queue, &dst, dynamic_prefix, upload);
        dst
    }

    fn upload_scene_buffers(&mut self, scene: &Scene, prepared: &Prepared) {
        self.photons_emitted = 0.;
        self.invalidate_resampling();
        self.uploaded_world_generation = None;
        // Release prior bindings, acceleration structures, and scene buffers
        // before allocating replacements so scene swaps do not double peak GPU memory.
        self.trace_group = None;
        if let Some(rt) = self.rt.as_mut() {
            rt.group = None;
            rt.tlas = None;
            rt.blas.clear();
        }
        self.scene_buffers.clear();
        let pos_extra = if self.rt.is_some() { wgpu::BufferUsages::BLAS_INPUT } else { wgpu::BufferUsages::empty() };
        self.history_valid = false;
        self.previous_instance_worlds.clear();
        self.current_instance_worlds = prepared.instancing.as_ref().map_or_else(
            || vec![[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.]],
            |i| i.placements.iter().map(|p| p.transform).collect(),
        );
        self.instance_count = prepared.instancing.as_ref().map_or(1, |i| i.placements.len() as u32);
        let packed_materials = pack_materials_for_gpu(&prepared.materials);
        self.scene_buffers = vec![
            self.create_buffer_from_slices_chunked("tris", &[bytemuck::cast_slice(&prepared.tris)], wgpu::BufferUsages::empty()),
            self.create_buffer_from_slices_chunked("nodes", &[bytemuck::cast_slice(&prepared.nodes)], wgpu::BufferUsages::empty()),
            self.create_buffer_from_slices_chunked("materials", &[bytemuck::cast_slice(&packed_materials)], wgpu::BufferUsages::empty()),
            self.create_buffer_from_slices_chunked("scene data", &[bytemuck::cast_slice(&prepared.sdata)], wgpu::BufferUsages::empty()),
            self.create_buffer_from_slices_chunked("positions", &[bytemuck::cast_slice(&prepared.positions)], pos_extra),
        ];
        // Cache immutable per-geometry summary once on upload so placement and
        // material updates never need to rescan millions of triangles (or retain
        // CPU copies of `prepared.tris` / `prepared.positions`).
        let mut counts = vec![0u32; prepared.materials.len()];
        let mut has_vertex_alpha = false;
        for tri in &prepared.tris {
            let index = tri.uv2m[2] as usize;
            if let Some(c) = counts.get_mut(index) {
                *c += 1;
            }
            if !has_vertex_alpha
                && (((tri.n[0][3].to_bits() & tri.n[1][3].to_bits() & tri.n[2][3].to_bits()) >> 24) < 255)
            {
                has_vertex_alpha = true;
            }
        }
        self.has_vertex_alpha = has_vertex_alpha;
        self.material_tri_counts = counts;
        self.total_tris = prepared.tris.len();
        self.light_count = prepared.lights.len() as u32;
        self.update_env_texture(prepared);
        self.bounds = photon_bounds(prepared, prepared.instancing.is_some());
        self.adaptive_floor = 0;
        self.set_camera(scene);
    }

    /// Streamed hardware-RT upload: packs and uploads triangles/positions directly
    /// into double-buffered mapped staging chunks (overlapping CPU packing with
    /// GPU blits) without allocating full-scene CPU geometry vectors, and streams
    /// the packed world trailer without copying it into `prepared.sdata`.
    #[allow(clippy::too_many_arguments)]
    pub fn set_instanced_scene_streamed<F>(
        &mut self,
        scene: &Scene,
        prepared: &Prepared,
        geometries: &[RtGeometry],
        placements: &[RtPlacement],
        top_nodes: usize,
        geometry_changed: bool,
        triangle_count: usize,
        position_count: usize,
        world_upload: Option<WorldUpload<'_>>,
        world_generation: u64,
        prewarm_metalfx: Option<(u32, u32, u32)>,
        material_tri_counts: Option<Vec<u32>>,
        mut fill_chunk: F,
    ) where
        F: FnMut(usize, &mut [[f32; 4]], &mut [crate::scene::GpuTri]) -> (usize, bool),
    {
        let need_upload = geometry_changed || self.scene_buffers.is_empty();
        let dynamic_len = prepared.lights.len() * 4 + placements.len() * 9;
        let dynamic_prefix = &prepared.sdata[..dynamic_len.min(prepared.sdata.len())];
        if need_upload {
            let t_upload_start = Instant::now();
            self.photons_emitted = 0.;
            self.invalidate_resampling();
            self.trace_group = None;
            if let Some(rt) = self.rt.as_mut() {
                rt.group = None;
                rt.tlas = None;
                rt.blas.clear();
            }
            self.scene_buffers.clear();
            self.history_valid = false;
            self.previous_instance_worlds.clear();
            self.current_instance_worlds = placements.iter().map(|p| p.transform).collect();
            self.instance_count = placements.len() as u32;

            let tri_stride = std::mem::size_of::<crate::scene::GpuTri>();
            let pos_stride = std::mem::size_of::<[f32; 4]>();
            let fallback_len = std::mem::size_of::<crate::scene::GpuMaterial>();
            let tri_bytes = ((triangle_count * tri_stride).max(fallback_len) as u64 + 3) & !3;
            let pos_bytes = ((position_count * pos_stride).max(fallback_len) as u64 + 3) & !3;
            let pos_extra = if self.rt.is_some() { wgpu::BufferUsages::BLAS_INPUT } else { wgpu::BufferUsages::empty() };
            let tris_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("tris"),
                size: tri_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let pos_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("positions"),
                size: pos_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | pos_extra,
                mapped_at_creation: false,
            });

            let need_counts = material_tri_counts
                .as_ref()
                .is_none_or(|c| c.len() != prepared.materials.len());
            let mut counts = material_tri_counts
                .filter(|c| c.len() == prepared.materials.len())
                .unwrap_or_else(|| vec![0u32; prepared.materials.len()]);
            let mut has_vertex_alpha = false;
            if triangle_count > 0 {
                const CHUNK_TRIS: usize = 16_384;
                let chunk_cap = triangle_count.min(CHUNK_TRIS);
                let slot_count = if triangle_count > CHUNK_TRIS { 2 } else { 1 };
                struct StageSlot {
                    tris: wgpu::Buffer,
                    pos: wgpu::Buffer,
                    ready: std::sync::Arc<std::sync::atomic::AtomicUsize>,
                }
                let slots: Vec<StageSlot> = (0..slot_count)
                    .map(|_| StageSlot {
                        tris: self.device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("studio stream tris stage"),
                            size: (chunk_cap * tri_stride) as u64,
                            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::MAP_WRITE,
                            mapped_at_creation: true,
                        }),
                        pos: self.device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("studio stream pos stage"),
                            size: (chunk_cap * 3 * pos_stride) as u64,
                            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::MAP_WRITE,
                            mapped_at_creation: true,
                        }),
                        ready: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(2)),
                    })
                    .collect();

                let mut cpu_tris: Vec<crate::scene::GpuTri> =
                    vec![bytemuck::Zeroable::zeroed(); chunk_cap];
                let mut cpu_pos: Vec<[f32; 4]> = vec![[0.0; 4]; chunk_cap * 3];

                let mut cursor = 0usize;
                let mut chunk_idx = 0usize;
                while cursor < triangle_count {
                    let s = chunk_idx % slot_count;
                    let n = (triangle_count - cursor).min(chunk_cap);
                    // Pack & scan in L2-cached CPU RAM while the previous GPU
                    // slot finishes blitting, then stream write-only into the
                    // mapped staging buffer.
                    let (written, chunk_alpha) = fill_chunk(cursor, &mut cpu_pos[..n * 3], &mut cpu_tris[..n]);
                    has_vertex_alpha |= chunk_alpha;
                    if need_counts {
                        for tri in &cpu_tris[..written] {
                            let index = tri.uv2m[2] as usize;
                            if let Some(c) = counts.get_mut(index) {
                                *c += 1;
                            }
                        }
                    }
                    let wt_bytes = (written * tri_stride) as u64;
                    let wp_bytes = (written * 3 * pos_stride) as u64;
                    while slots[s].ready.load(std::sync::atomic::Ordering::Acquire) < 2 {
                        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
                    }
                    {
                        let mut tv = slots[s].tris.slice(..wt_bytes).get_mapped_range_mut().expect("stream tris map");
                        let mut pv = slots[s].pos.slice(..wp_bytes).get_mapped_range_mut().expect("stream pos map");
                        tv.copy_from_slice(bytemuck::cast_slice(&cpu_tris[..written]));
                        pv.copy_from_slice(bytemuck::cast_slice(&cpu_pos[..written * 3]));
                    }
                    slots[s].tris.unmap();
                    slots[s].pos.unmap();
                    let mut enc = self.device.create_command_encoder(&Default::default());
                    enc.copy_buffer_to_buffer(&slots[s].tris, 0, &tris_buf, (cursor * tri_stride) as u64, wt_bytes);
                    enc.copy_buffer_to_buffer(&slots[s].pos, 0, &pos_buf, (cursor * 3 * pos_stride) as u64, wp_bytes);
                    self.queue.submit([enc.finish()]);
                    cursor += written;
                    chunk_idx += 1;
                    let remaining_after_next = triangle_count.saturating_sub(cursor + chunk_cap * (slot_count - 1));
                    if remaining_after_next > 0 {
                        slots[s].ready.store(0, std::sync::atomic::Ordering::Release);
                        let r1 = slots[s].ready.clone();
                        slots[s].tris.slice(..).map_async(wgpu::MapMode::Write, move |_| {
                            r1.fetch_add(1, std::sync::atomic::Ordering::Release);
                        });
                        let r2 = slots[s].ready.clone();
                        slots[s].pos.slice(..).map_async(wgpu::MapMode::Write, move |_| {
                            r2.fetch_add(1, std::sync::atomic::Ordering::Release);
                        });
                    }
                }
                drop(cpu_tris);
                drop(cpu_pos);
                drop(slots);
                // Reclaim staging buffers before Metal allocates BLAS build scratch.
                let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            }

            let t_after_stream = Instant::now();
            self.has_vertex_alpha = has_vertex_alpha;
            self.material_tri_counts = counts;
            self.total_tris = triangle_count;
            self.light_count = prepared.lights.len() as u32;
            if let Some(wu) = world_upload {
                self.update_env_texture_from_world_upload(wu);
            } else {
                self.update_env_texture(prepared);
            }
            let t_after_env = Instant::now();
            self.uploaded_world_generation = Some(world_generation);
            self.bounds = photon_bounds(prepared, top_nodes > 0);
            self.adaptive_floor = 0;
            self.set_camera(scene);
            let mat_counts = (self.material_tri_counts.len() == prepared.materials.len())
                .then_some(self.material_tri_counts.as_slice());
            self.scene_caps = compute_scene_caps_cached(
                prepared,
                self.light_count,
                self.instance_count,
                Some(self.has_vertex_alpha),
                mat_counts,
            );
            self.aniso_tri_fraction =
                compute_aniso_tri_fraction(&prepared.materials, mat_counts, self.total_tris);
            self.base.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
            self.caustics = prepared.materials.iter().any(|m| {
                m.spec[3] * (1. - m.base[3]) > 0.5 || (m.base[3] > 0.5 && m.spec[0] < 0.25)
            });
            if !self.caustics && self.grid.size() > 64 {
                let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
                self.grid = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("photon grid"),
                    size: 64,
                    usage: rw,
                    mapped_at_creation: false,
                });
                self.trace_group = None;
            }
            self.has_gi_surfaces = if self.material_tri_counts.len() == prepared.materials.len() {
                compute_gi_eligible_from_counts(
                    scene,
                    &prepared.materials,
                    &self.material_tri_counts,
                    self.total_tris,
                )
            } else {
                compute_gi_eligible(scene, prepared)
            };

            let nodes_buf = self.create_buffer_from_slices_chunked(
                "nodes",
                &[bytemuck::cast_slice(&prepared.nodes)],
                wgpu::BufferUsages::empty(),
            );
            let packed_materials = pack_materials_for_gpu(&prepared.materials);
            let mats_buf = self.create_buffer_from_slices_chunked(
                "materials",
                &[bytemuck::cast_slice(&packed_materials)],
                wgpu::BufferUsages::empty(),
            );

            // Overlap CPU/MetalFX initialization and specialized RT pipeline
            // compilation with GPU-bound `sdata` upload and BLAS/TLAS builds
            // (after CPU-heavy geometry streaming completes, avoiding P-core contention).
            let can_spec = (self.effective_scene_caps() & CAP_TEXTURE_COLOR_ALPHA) == 0;
            let spec_mask = can_spec
                .then(|| self.specialized_cap_mask(false))
                .flatten();
            let will_have_rt = self.hardware_rt
                && self.rt.is_some()
                && !geometries.is_empty()
                && !placements.is_empty();
            let prewarm_spec = prewarm_metalfx.and_then(|(_, _, mode_opt)| {
                let mask = spec_mask?;
                let rt = self.rt.as_ref()?;
                if will_have_rt && !rt.trace_specialized.contains_key(&(mask, mode_opt)) {
                    Some((mask, mode_opt))
                } else {
                    None
                }
            });
            let prewarm_aniso = prewarm_spec.filter(|&(mask, mode_opt)| {
                self.use_aniso_split(Some(mask)).is_some()
                    && self
                        .rt
                        .as_ref()
                        .and_then(|rt| rt.aniso_split.as_ref())
                        .is_none_or(|s| !s.pipelines.contains_key(&(mask, mode_opt)))
            });
            if prewarm_aniso.is_some() {
                self.ensure_aniso_split_base();
            }
            let prewarm_spec = if prewarm_aniso.is_some() { None } else { prewarm_spec };
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            let do_fx_prewarm = prewarm_metalfx.filter(|&(ow, oh, _)| {
                self.metalfx_enabled
                    && self
                        .metalfx
                        .as_ref()
                        .is_none_or(|f| f.output_size != (ow, oh) || f.ray_queries != will_have_rt)
            });

            let device = &self.device;
            let queue = &self.queue;
            let trace_layout = &self.trace_layout;
            let rt_ref = self.rt.as_ref();
            let (iw, ih) = (self.width, self.height);

            let (sdata_buf, built_rt, prebuilt_pipe, prebuilt_aniso, prebuilt_fx) = std::thread::scope(|scope| {
                let pipe_handle = prewarm_spec.map(|(mask, mode_opt)| {
                    let rt = rt_ref.unwrap();
                    scope.spawn(move || {
                        let t_pipe = Instant::now();
                        let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                            label: Some("main specialized"),
                            layout: Some(&rt.pl),
                            module: &rt.module,
                            entry_point: Some("main"),
                            compilation_options: wgpu::PipelineCompilationOptions {
                                constants: &[
                                    ("cap_mask", f64::from(mask)),
                                    ("trace_mode", f64::from(mode_opt)),
                                ],
                                ..Default::default()
                            },
                            cache: None,
                        });
                        if std::env::var_os("STUDIO_TIMINGS").is_some() {
                            eprintln!(
                                "STUDIO_RT_PIPE_COMPILE cap_mask=0x{mask:06x} mode={mode_opt} ms={:.2}",
                                t_pipe.elapsed().as_secs_f64() * 1000.0,
                            );
                        }
                        ((mask, mode_opt), pipe)
                    })
                });
                let aniso_handle = prewarm_aniso.map(|(mask, mode_opt)| {
                    let split = rt_ref.unwrap().aniso_split.as_ref().unwrap();
                    scope.spawn(move || {
                        ((mask, mode_opt), Self::compile_aniso_split_pair(device, &split.pl, &split.module, mask, mode_opt))
                    })
                });
                #[cfg(all(feature = "metalfx", target_os = "macos"))]
                let fx_handle = do_fx_prewarm.map(|(ow, oh, mode_opt)| {
                    let ray_layout = will_have_rt.then(|| &rt_ref.unwrap().layout);
                    let precompile_guides = spec_mask.map(|mask| (mask, mode_opt));
                    scope.spawn(move || {
                        metalfx::MetalFX::build_standalone(
                            device,
                            queue,
                            trace_layout,
                            ray_layout,
                            iw,
                            ih,
                            ow,
                            oh,
                            precompile_guides,
                        )
                    })
                });
                #[cfg(not(all(feature = "metalfx", target_os = "macos")))]
                let fx_handle: Option<std::thread::ScopedJoinHandle<'_, Result<(), String>>> = None;

                let t_sdata = Instant::now();
                let sdata_buf = if let Some(wu) = world_upload {
                    Self::create_sdata_buffer_streamed(device, queue, dynamic_prefix, wu)
                } else {
                    Self::create_buffer_from_slices_chunked_raw(
                        device,
                        queue,
                        "scene data",
                        &[bytemuck::cast_slice(&prepared.sdata)],
                        wgpu::BufferUsages::empty(),
                    )
                };
                let sdata_ms = t_sdata.elapsed().as_secs_f64() * 1000.0;
                let built_rt = if let Some(rt) = rt_ref
                    && !geometries.is_empty()
                    && !placements.is_empty()
                {
                    let blases = Self::build_compacted_blases(device, queue, &pos_buf, geometries);
                    let (tlas, group) =
                        Self::build_tlas_and_group(device, queue, &rt.layout, &blases, placements);
                    Some((blases, tlas, group))
                } else {
                    None
                };
                if std::env::var_os("STUDIO_TIMINGS").is_some() {
                    let active_mats = self.material_tri_counts.iter().filter(|&&c| c > 0).count();
                    eprintln!(
                        "STUDIO_UPLOAD_BREAKDOWN stream_ms={:.2} sdata_ms={sdata_ms:.2} env_tex_ms={:.2} mats={}/{} lights={} instances={} env_tex_ready={}",
                        t_after_stream.duration_since(t_upload_start).as_secs_f64() * 1000.0,
                        t_after_env.duration_since(t_after_stream).as_secs_f64() * 1000.0,
                        active_mats,
                        prepared.materials.len(),
                        self.light_count,
                        self.instance_count,
                        self.env_tex_ready,
                    );
                }
                let prebuilt_pipe = pipe_handle.and_then(|h| h.join().ok());
                let prebuilt_aniso = aniso_handle.and_then(|h| h.join().ok());
                let prebuilt_fx = fx_handle.and_then(|h| h.join().ok()).and_then(Result::ok);
                (sdata_buf, built_rt, prebuilt_pipe, prebuilt_aniso, prebuilt_fx)
            });

            self.scene_buffers = vec![tris_buf, nodes_buf, mats_buf, sdata_buf, pos_buf];
            if let Some(rt) = self.rt.as_mut() {
                if let Some((blases, tlas, group)) = built_rt {
                    rt.blas = blases;
                    rt.tlas = Some(tlas);
                    rt.group = Some(group);
                }
                if let Some((key, pipe)) = prebuilt_pipe {
                    if rt.trace_specialized.len() >= 24 {
                        rt.trace_specialized.clear();
                    }
                    rt.trace_specialized.insert(key, pipe);
                }
                if let Some((key, pair)) = prebuilt_aniso
                    && let Some(split) = rt.aniso_split.as_mut()
                {
                    if split.pipelines.len() >= 16 {
                        split.pipelines.clear();
                    }
                    split.pipelines.insert(key, pair);
                }
            }
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            if let Some(fx) = prebuilt_fx {
                self.metalfx = Some(fx);
            }
            #[cfg(not(all(feature = "metalfx", target_os = "macos")))]
            let _ = prebuilt_fx;
            return;
        } else {
            self.invalidate_resampling();
            self.photons_emitted = 0.;
            self.queue.write_buffer(&self.scene_buffers[1], 0, bytemuck::cast_slice(&prepared.nodes[..top_nodes]));
            let packed_materials = pack_materials_for_gpu(&prepared.materials);
            self.queue.write_buffer(&self.scene_buffers[2], 0, bytemuck::cast_slice(&packed_materials));
            if self.uploaded_world_generation != Some(world_generation) {
                if let Some(wu) = world_upload {
                    let needed = ((dynamic_prefix.len() + wu.header.len() + wu.pixels.len() + wu.tail.len()) * 16) as u64;
                    if self.scene_buffers[3].size() < needed {
                        self.scene_buffers[3] = Self::create_sdata_buffer_streamed(
                            &self.device,
                            &self.queue,
                            dynamic_prefix,
                            wu,
                        );
                        self.trace_group = None;
                    } else {
                        Self::write_world_upload_into(
                            &self.device,
                            &self.queue,
                            &self.scene_buffers[3],
                            dynamic_prefix,
                            wu,
                        );
                    }
                    self.light_count = prepared.lights.len() as u32;
                    self.update_env_texture_from_world_upload(wu);
                } else {
                    self.write_buffer_chunked(&self.scene_buffers[3], 0, bytemuck::cast_slice(&prepared.sdata));
                    self.light_count = prepared.lights.len() as u32;
                    self.update_env_texture(prepared);
                }
                self.uploaded_world_generation = Some(world_generation);
            } else {
                self.queue.write_buffer(&self.scene_buffers[3], 0, bytemuck::cast_slice(dynamic_prefix));
                self.light_count = prepared.lights.len() as u32;
            }
            self.bounds = photon_bounds(prepared, top_nodes > 0);
            self.adaptive_floor = 0;
            self.set_camera(scene);
        }
        self.apply_placements(scene, prepared, geometries, placements, need_upload);
    }

    /// Upload a scene (geometry, materials, lights, camera). Resets accumulation.
    pub fn set_scene(&mut self, scene: &Scene, prepared: &Prepared) {
        self.upload_scene_buffers(scene, prepared);
        let counts = (self.material_tri_counts.len() == prepared.materials.len()).then_some(self.material_tri_counts.as_slice());
        self.scene_caps = compute_scene_caps_cached(prepared, self.light_count, self.instance_count, Some(self.has_vertex_alpha), counts);
        self.aniso_tri_fraction = compute_aniso_tri_fraction(&prepared.materials, counts, self.total_tris);
        self.base.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
        if let Some(i) = &prepared.instancing {
            self.build_instanced_rt(&i.geometries, &i.placements, true);
        } else {
            self.build_rt(prepared.positions.len() as u32);
        }
        // Caustics only where something can focus light: glass or polished metal.
        self.caustics = prepared.materials.iter().any(|m| m.spec[3] * (1.0 - m.base[3]) > 0.5 || (m.base[3] > 0.5 && m.spec[0] < 0.25));
        if !self.caustics && self.grid.size() > 64 {
            let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
            self.grid = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("photon grid"),
                size: 64,
                usage: rw,
                mapped_at_creation: false,
            });
            self.trace_group = None;
        }
        self.has_gi_surfaces = compute_gi_eligible_from_counts(scene, &prepared.materials, &self.material_tri_counts, self.total_tris);
    }

    /// Native host upload. Geometry stays resident across camera/transform edits.
    /// `top_nodes` is the mutable TLAS prefix; BLAS nodes and triangles are immutable.
    pub fn set_instanced_scene(&mut self, scene: &Scene, prepared: &Prepared,
        geometries: &[RtGeometry], placements: &[RtPlacement], top_nodes: usize,
        geometry_changed: bool) {
        // This upload may change materials, lights or visibility without
        // changing their counts. Camera-only updates use set_camera instead.
        let need_upload = geometry_changed || self.scene_buffers.is_empty();
        if need_upload {
            self.upload_scene_buffers(scene, prepared);
            self.bounds = photon_bounds(prepared, top_nodes > 0);
            self.base.bounds = self.bounds;
        } else {
            self.invalidate_resampling();
            self.photons_emitted = 0.;
            self.queue.write_buffer(&self.scene_buffers[1], 0, bytemuck::cast_slice(&prepared.nodes[..top_nodes]));
            let packed_materials = pack_materials_for_gpu(&prepared.materials);
            self.queue.write_buffer(&self.scene_buffers[2], 0, bytemuck::cast_slice(&packed_materials));
            self.queue.write_buffer(&self.scene_buffers[3], 0, bytemuck::cast_slice(&prepared.sdata));
            self.light_count = prepared.lights.len() as u32;
            self.update_env_texture(prepared);
            self.bounds = photon_bounds(prepared, top_nodes > 0);
            self.adaptive_floor = 0;
            self.set_camera(scene);
        }
        self.apply_placements(scene, prepared, geometries, placements, need_upload);
    }

    /// Refresh only the mutable tree and instance rows. The caller must
    /// retain identical geometry, materials, lights and packed world data.
    pub fn update_instance_placements(&mut self, scene: &Scene, prepared: &Prepared) {
        let instances = prepared.instancing.as_ref().expect("instanced scene");
        let start = prepared.lights.len() * 4;
        let end = start + instances.placements.len() * 9;
        if self.scene_buffers.is_empty() || self.light_count as usize != prepared.lights.len()
            || self.instance_count as usize != instances.placements.len()
        {
            self.set_instanced_scene(scene, prepared, &instances.geometries,
                &instances.placements, instances.top_nodes, true);
            return;
        }
        self.invalidate_resampling();
        self.photons_emitted = 0.;
        self.queue.write_buffer(&self.scene_buffers[1], 0,
            bytemuck::cast_slice(&prepared.nodes[..instances.top_nodes]));
        if start < end {
            self.queue.write_buffer(&self.scene_buffers[3], (start * 16) as u64,
                bytemuck::cast_slice(&prepared.sdata[start..end]));
        }
        self.bounds = photon_bounds(prepared, instances.top_nodes > 0);
        self.set_camera(scene);
        self.apply_placements(scene, prepared, &instances.geometries, &instances.placements, false);
    }

    fn apply_placements(&mut self, scene: &Scene, prepared: &Prepared,
        geometries: &[RtGeometry], placements: &[RtPlacement], geometry_changed: bool) {
        self.instance_count = placements.len() as u32;
        if placements.len() != self.previous_instance_worlds.len() {
            self.previous_instance_worlds.clear();
        }
        self.current_instance_worlds = placements.iter().map(|p| p.transform).collect();
        let counts = (self.material_tri_counts.len() == prepared.materials.len()).then_some(self.material_tri_counts.as_slice());
        self.scene_caps = compute_scene_caps_cached(prepared, self.light_count, self.instance_count, Some(self.has_vertex_alpha), counts);
        self.aniso_tri_fraction = compute_aniso_tri_fraction(&prepared.materials, counts, self.total_tris);
        self.base.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
        self.caustics = prepared.materials.iter().any(|m| m.spec[3] * (1. - m.base[3]) > 0.5 || (m.base[3] > 0.5 && m.spec[0] < 0.25));
        self.has_gi_surfaces = if self.material_tri_counts.len() == prepared.materials.len() {
            compute_gi_eligible_from_counts(scene, &prepared.materials, &self.material_tri_counts, self.total_tris)
        } else {
            compute_gi_eligible(scene, prepared)
        };
        self.build_instanced_rt(geometries, placements, geometry_changed);
    }

    fn build_compacted_blases(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pos_buf: &wgpu::Buffer,
        geometries: &[RtGeometry],
    ) -> Vec<wgpu::Blas> {
        let sizes: Vec<_> = geometries
            .iter()
            .map(|g| wgpu::BlasTriangleGeometrySizeDescriptor {
                vertex_format: wgpu::VertexFormat::Float32x3,
                vertex_count: g.vertex_count,
                index_format: None,
                index_count: None,
                flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
            })
            .collect();
        let flags = wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
            | wgpu::AccelerationStructureFlags::ALLOW_COMPACTION;
        let t_blas = Instant::now();
        // Two-stage pipelined single-BLAS build + compact: each encoder builds
        // strictly one BLAS (avoiding Metal multi-BLAS compaction issues), while
        // overlapping compaction of BLAS `k-1` with GPU build of BLAS `k`. Huge
        // meshes (> 300k verts) flush the previous BLAS first so peak scratch
        // never increases.
        const LARGE_MESH_VERTS: u32 = 300_000;
        let mut compacted_blases = Vec::with_capacity(geometries.len());
        let mut pending: Option<(wgpu::Blas, std::sync::Arc<std::sync::atomic::AtomicBool>)> = None;
        let flush_pending = |pending: &mut Option<(wgpu::Blas, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
                             out: &mut Vec<wgpu::Blas>| {
            if let Some((blas, ready)) = pending.take() {
                while !ready.load(std::sync::atomic::Ordering::Acquire) {
                    let _ = device.poll(wgpu::PollType::wait_indefinitely());
                }
                if blas.ready_for_compaction() {
                    out.push(queue.compact_blas(&blas));
                } else {
                    out.push(blas);
                }
            }
        };
        for (size, g) in sizes.iter().zip(geometries.iter()) {
            if g.vertex_count > LARGE_MESH_VERTS {
                flush_pending(&mut pending, &mut compacted_blases);
            }
            let blas = device.create_blas(
                &wgpu::CreateBlasDescriptor {
                    label: Some("studio mesh blas"),
                    flags,
                    update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                },
                wgpu::BlasGeometrySizeDescriptors::Triangles {
                    descriptors: vec![size.clone()],
                },
            );
            let entry = wgpu::BlasBuildEntry {
                blas: &blas,
                geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                    size,
                    vertex_buffer: pos_buf,
                    first_vertex: g.first_vertex,
                    vertex_stride: 16,
                    index_buffer: None,
                    first_index: None,
                    transform_buffer: None,
                    transform_buffer_offset: None,
                }]),
            };
            let mut build = device.create_command_encoder(&Default::default());
            build.build_acceleration_structures([&entry], std::iter::empty::<&wgpu::Tlas>());
            queue.submit([build.finish()]);
            let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = ready.clone();
            blas.prepare_compaction_async(move |_| {
                flag.store(true, std::sync::atomic::Ordering::Release);
            });
            // Compact the previous BLAS while GPU builds the current one.
            flush_pending(&mut pending, &mut compacted_blases);
            pending = Some((blas, ready));
        }
        flush_pending(&mut pending, &mut compacted_blases);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!(
                "STUDIO_BLAS_TIMING count={} blas_ms={:.2}",
                compacted_blases.len(),
                t_blas.elapsed().as_secs_f64() * 1000.0,
            );
        }
        compacted_blases
    }

    fn build_tlas_and_group(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        blases: &[wgpu::Blas],
        placements: &[RtPlacement],
    ) -> (wgpu::Tlas, wgpu::BindGroup) {
        let mut tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: Some("studio instances"),
            max_instances: placements.len() as u32,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        });
        for (i, p) in placements.iter().enumerate() {
            tlas[i] = Some(wgpu::TlasInstance::new(
                &blases[p.geometry],
                p.transform,
                p.triangle_offset,
                0xff,
            ));
        }
        let mut enc = device.create_command_encoder(&Default::default());
        enc.build_acceleration_structures(std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(), [&tlas]);
        queue.submit([enc.finish()]);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("studio rt"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: tlas.as_binding(),
            }],
        });
        (tlas, group)
    }

    fn build_instanced_rt(&mut self, geometries: &[RtGeometry], placements: &[RtPlacement], rebuild: bool) {
        let Some(rt) = self.rt.as_mut() else { return };
        if geometries.is_empty() || placements.is_empty() { rt.group = None; return; }
        if rebuild || rt.blas.len() != geometries.len() {
            rt.group = None;
            rt.tlas = None;
            rt.blas.clear();
            rt.blas = Self::build_compacted_blases(&self.device, &self.queue, &self.scene_buffers[4], geometries);
        }
        let (tlas, group) = Self::build_tlas_and_group(&self.device, &self.queue, &rt.layout, &rt.blas, placements);
        rt.group = Some(group);
        rt.tlas = Some(tlas);
    }

    /// Update the already serialized camera basis, keeping the editor's camera roll.
    pub fn set_view(&mut self, camera: [[f32; 4]; 4], ground: [f32;4], shadows: bool, bounds: [f32;4]) {
        self.base.cam_pos = camera[0]; self.base.cam_fwd = camera[1];
        self.base.cam_right = camera[2]; self.base.cam_up = camera[3];
        self.base.ground = ground; self.base.opts[1] = u32::from(!shadows) | self.effective_scene_caps();
        self.set_scene_bounds(bounds);
        self.samples = 0;
    }

    pub fn set_ambient(&mut self,ambient:[f32;3]){self.base.ambient=[ambient[0],ambient[1],ambient[2],0.];self.samples=0;}
    pub fn set_iris(&mut self,iris:[f32;4]){self.base.iris=iris;self.samples=0;}

    /// Camera, backdrop and environment only (no geometry upload).
    pub fn set_camera(&mut self, scene: &Scene) {
        let c = &scene.camera;
        let (fwd,right,up)=c.basis();
        let tan_y = (c.fov.to_radians() * 0.5).tan();
        let aspect = self.width as f32 / self.height as f32;
        let lens_radius = c.aperture_radius(scene.meters_per_unit);
        let focus = c.focus.map(|f| (f - c.position).dot(fwd)).unwrap_or((c.target - c.position).length());
        self.base = Params {
            cam_pos: c.position.to4(lens_radius),
            cam_fwd: fwd.to4(focus),
            cam_right: right.to4(tan_y * aspect),
            cam_up: up.to4(tan_y),
            backdrop: scene.backdrop.to4(if scene.shadow_catcher { 1.0 } else { 0.0 }),
            env_zenith: scene.environment.0.to4(scene.exposure),
            env_horizon: scene.environment.1.to4(0.82),
            dims: [self.width, self.height, 0, 1],
            counts: [self.light_count, 6, 1, 0],
            opts: [0, self.effective_scene_caps(), 0, 0],
            ground: (scene.environment.1 * 0.5).to4(0.0),
            caustic: [0.0; 4],
            bounds: self.bounds,
            iris: [0.,0.,0.,1.],
            ambient:[0.;4],
        };
        self.exposure = scene.exposure;
        // Product scenes show their backdrop; the app's layers leave the void transparent.
        self.backdrop = scene.backdrop.to4(1.0);
        self.samples = 0;
    }

    /// Whether the GPU and wgpu offer ray queries.
    pub fn has_hardware_rt(&self) -> bool {
        self.rt.is_some()
    }

    /// Whether traces use hardware ray tracing (the GPU has it, it is on and
    /// the scene has geometry).
    pub fn uses_hardware_rt(&self) -> bool {
        self.hardware_rt && self.rt.as_ref().is_some_and(|rt| rt.group.is_some())
    }

    /// The acceleration structures over the scene's triangles (corners in
    /// `scene_buffers[4]`, 16 bytes apart).
    fn build_rt(&mut self, vertices: u32) {
        let Some(rt) = self.rt.as_mut() else { return };
        rt.group = None;
        rt.tlas = None;
        rt.blas.clear();
        if vertices < 3 {
            return;
        }
        let size = wgpu::BlasTriangleGeometrySizeDescriptor { vertex_format: wgpu::VertexFormat::Float32x3, vertex_count: vertices, index_format: None, index_count: None, flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE };
        let flags = wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
            | wgpu::AccelerationStructureFlags::ALLOW_COMPACTION;
        let blas = self.device.create_blas(
            &wgpu::CreateBlasDescriptor { label: Some("studio blas"), flags, update_mode: wgpu::AccelerationStructureUpdateMode::Build },
            wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: vec![size.clone()] },
        );
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.build_acceleration_structures(
            std::iter::once(&wgpu::BlasBuildEntry {
                blas: &blas,
                geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                    size: &size,
                    vertex_buffer: &self.scene_buffers[4],
                    first_vertex: 0,
                    vertex_stride: 16,
                    index_buffer: None,
                    first_index: None,
                    transform_buffer: None,
                    transform_buffer_offset: None,
                }]),
            }),
            std::iter::empty::<&wgpu::Tlas>(),
        );
        self.queue.submit([enc.finish()]);
        blas.prepare_compaction_async(|_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let blas = if blas.ready_for_compaction() {
            self.queue.compact_blas(&blas)
        } else {
            blas
        };
        let mut tlas = self.device.create_tlas(&wgpu::CreateTlasDescriptor { label: Some("studio tlas"), max_instances: 1, flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE, update_mode: wgpu::AccelerationStructureUpdateMode::Build });
        tlas[0] = Some(wgpu::TlasInstance::new(&blas, [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0], 0, 0xff));
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.build_acceleration_structures(std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(), std::iter::once(&tlas));
        self.queue.submit([enc.finish()]);
        rt.group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("studio rt"),
            layout: &rt.layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: tlas.as_binding() }],
        }));
        rt.tlas = Some(tlas);
        rt.blas = vec![blas];
    }

    fn update_env_texture(&mut self, prepared: &Prepared) {
        let world_base = 4 * self.light_count as usize + 9 * self.instance_count as usize;
        if world_base >= prepared.sdata.len() {
            self.env_tex_ready = false;
            return;
        }
        self.update_env_texture_from_world(&prepared.sdata[world_base..]);
    }

    fn update_env_texture_from_world_upload(&mut self, upload: WorldUpload<'_>) {
        if Self::update_env_texture_pixels(
            &self.device,
            &self.queue,
            &mut self.env_tex,
            &mut self.env_tex_ready,
            upload.header[0],
            upload.pixels,
            |p| [p.x, p.y, p.z],
        ) {
            self.trace_group = None;
        }
    }

    fn update_env_texture_from_world(&mut self, world: &[[f32; 4]]) {
        let Some(header) = world.first().copied() else {
            self.env_tex_ready = false;
            return;
        };
        let (w, h) = (header[2] as u32, header[3] as u32);
        let count = (w as usize).saturating_mul(h as usize);
        let pix_offset = world.get(1).map_or(6usize, |r| r[3] as usize);
        let pixels = if count > world.len().saturating_sub(pix_offset) {
            &[][..]
        } else {
            &world[pix_offset..pix_offset + count]
        };
        if Self::update_env_texture_pixels(
            &self.device,
            &self.queue,
            &mut self.env_tex,
            &mut self.env_tex_ready,
            header,
            pixels,
            |p| [p[0], p[1], p[2]],
        ) {
            self.trace_group = None;
        }
    }

    fn update_env_texture_pixels<T: Sync>(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        env_tex: &mut wgpu::Texture,
        env_tex_ready: &mut bool,
        header: [f32; 4],
        pixels: &[T],
        rgb: impl Fn(&T) -> [f32; 3] + Sync,
    ) -> bool {
        let shrink_to_1x1 = |env_tex: &mut wgpu::Texture| -> bool {
            if env_tex.width() > 1 || env_tex.height() > 1 {
                *env_tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("studio env hdri"),
                    size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                true
            } else {
                false
            }
        };
        if header[0] != 735031.0 || header[1] != 1.0 {
            *env_tex_ready = false;
            return shrink_to_1x1(env_tex);
        }
        let (w, h) = (header[2] as u32, header[3] as u32);
        let count = (w as usize).saturating_mul(h as usize);
        if w == 0 || h == 0 || w.max(h) > device.limits().max_texture_dimension_2d
            || pixels.len() < count
        {
            *env_tex_ready = false;
            return shrink_to_1x1(env_tex);
        }
        let pixels = &pixels[..count];
        if pixels.iter().any(|p| {
            let c = rgb(p);
            c[0] > 60000.0 || c[1] > 60000.0 || c[2] > 60000.0
        }) {
            *env_tex_ready = false;
            return shrink_to_1x1(env_tex);
        }
        let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let mut replaced = false;
        if env_tex.width() != w || env_tex.height() != h {
            *env_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("studio env hdri"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            replaced = true;
        }
        // Stream f32->f16 conversion and upload in bounded row strips (~4 MB
        // scratch + staging instead of 16 MB CPU + 16 MB GPU staging at 2K).
        let strip_rows = ((512 * 1024) / (w as usize).max(1)).clamp(1, h as usize);
        let mut halfs = vec![0u16; (w as usize) * strip_rows * 4];
        let workers = if count >= 65_536 {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
        } else {
            1
        };
        let mut y = 0usize;
        while y < h as usize {
            let rows = (h as usize - y).min(strip_rows);
            let n = rows * w as usize;
            let src = &pixels[y * w as usize..y * w as usize + n];
            let dst_slice = &mut halfs[..n * 4];
            if workers <= 1 || n < 32_768 {
                for (p, dst) in src.iter().zip(dst_slice.chunks_exact_mut(4)) {
                    let c = rgb(p);
                    dst[0] = f32_to_f16(c[0]);
                    dst[1] = f32_to_f16(c[1]);
                    dst[2] = f32_to_f16(c[2]);
                    dst[3] = 0x3c00u16;
                }
            } else {
                let chunk = n.div_ceil(workers).max(1);
                let rgb_ref = &rgb;
                std::thread::scope(|scope| {
                    for (src_chunk, dst_chunk) in src.chunks(chunk).zip(dst_slice.chunks_mut(chunk * 4)) {
                        scope.spawn(move || {
                            for (p, dst) in src_chunk.iter().zip(dst_chunk.chunks_exact_mut(4)) {
                                let c = rgb_ref(p);
                                dst[0] = f32_to_f16(c[0]);
                                dst[1] = f32_to_f16(c[1]);
                                dst[2] = f32_to_f16(c[2]);
                                dst[3] = 0x3c00u16;
                            }
                        });
                    }
                });
            }
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: env_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: y as u32, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(dst_slice),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 8),
                    rows_per_image: Some(rows as u32),
                },
                wgpu::Extent3d { width: w, height: rows as u32, depth_or_array_layers: 1 },
            );
            if strip_rows < h as usize {
                queue.submit([]);
            }
            y += rows;
        }
        *env_tex_ready = true;
        replaced
    }

    fn trace_group(&mut self) -> &wgpu::BindGroup {
        if self.trace_group.is_none() {
            let view = self.screen.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
            let env_view = self.env_tex.create_view(&Default::default());
            let b = &self.scene_buffers;
            self.trace_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("trace"),
                layout: &self.trace_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: b[0].as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: b[1].as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: b[2].as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 4, resource: b[3].as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 7, resource: self.accum.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 8, resource: self.bgsum.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 9, resource: self.gbuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 10, resource: self.ebuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 11, resource: b[4].as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 12, resource: self.grid.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 13, resource: wgpu::BindingResource::TextureView(&env_view) },
                    wgpu::BindGroupEntry { binding: 14, resource: wgpu::BindingResource::Sampler(&self.env_sampler) },
                ],
            }));
        }
        self.trace_group.as_ref().unwrap()
    }

    fn compile_sw(device: &wgpu::Device, trace_layout: &wgpu::BindGroupLayout) -> SwPipelines {
        let trace_src = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("trace.wgsl"),
            source: wgpu::ShaderSource::Wgsl(trace_source().into()),
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("trace sw"),
            bind_group_layouts: &[Some(trace_layout)],
            immediate_size: 0,
        });
        let make = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl),
                module: &trace_src,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        SwPipelines { trace: make("main"), photons: make("photons"), aovs: None }
    }

    fn ensure_sw(&mut self) {
        if self.sw.is_none() {
            self.sw = Some(Self::compile_sw(&self.device, &self.trace_layout));
        }
    }

    fn effective_scene_caps(&self) -> u32 {
        let base = self.scene_caps & DISPATCH_CAPS;
        if self.maps_opaque {
            base & !CAP_TEXTURE_COLOR_ALPHA
        } else {
            base
        }
    }

    fn specialized_cap_mask(&self, photons: bool) -> Option<u32> {
        let base = self.effective_scene_caps();
        if (base & CAP_VALID) == 0 {
            return None;
        }
        let mut mask = (base & !CAP_VALID)
            | (self.scene_caps
                & (SPEC_LIGHT_TREE
                    | SPEC_TRANSMISSION
                    | SPEC_ANISO
                    | SPEC_LEGACY_MAPS
                    | SPEC_IMPORTED_EXT_MAPS
                    | SPEC_IMPORTED_NORMALS
                    | SPEC_THIN_LEAF
                    | SPEC_VERTEX_COLOR
                    | SPEC_INSTANCE_COLOR
                    | SPEC_ALPHA_CUTOUT
                    | SPEC_CLEARCOAT
                    | SPEC_NON_PANEL_LIGHT));
        if (base & CAP_TEXTURE_COLOR_ALPHA) != 0 {
            mask |= SPEC_ALPHA_CUTOUT;
        }
        if photons {
            mask |= SPEC_CAUSTICS;
        }
        if self.has_shadow_catcher() {
            mask |= SPEC_SHADOW_CATCHER;
        }
        if self.base.cam_pos[3] > 0.0 {
            mask |= SPEC_DOF;
        }
        if self.env_tex_ready {
            mask |= SPEC_ENV_TEX;
        }
        Some(mask)
    }

    fn ensure_post(&mut self) {
        if self.post.is_some() {
            return;
        }
        let device = &self.device;
        let layout = &self.post_layout;
        let pipeline = |module: &wgpu::ShaderModule, entry: &str| {
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(entry), bind_group_layouts: &[Some(layout)], immediate_size: 0 });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl),
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let post_src = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post.wgsl"),
            source: wgpu::ShaderSource::Wgsl(format!("{DISPLAY_TONE_WGSL}\n{}", include_str!("shaders/post.wgsl")).into()),
        });
        self.post = Some(PostPipelines {
            resolve: pipeline(&post_src, "resolve"),
            compose: pipeline(&post_src, "compose"),
            dof: pipeline(&post_src, "dof"),
            atrous: pipeline(&post_src, "atrous"),
            pack: pipeline(&post_src, "pack"),
            temporal: pipeline(&post_src, "temporal"),
        });
    }

    fn can_trace_opaque_native(&self) -> bool {
        self.uses_hardware_rt() && self.effective_scene_caps() == CAP_VALID && self.light_count <= 8
    }

    fn use_native_guides(&self) -> bool {
        // Only the Metal OIDN path dispatches the separate guide pass.
        // Other builds need inline lighting even with hardware ray queries.
        if !cfg!(all(feature = "oidn", target_os = "macos")) {
            return false;
        }
        // Droplet normals are evaluated in both passes. Other procedural
        // materials and transparency still need the inline primary guides.
        if !self.uses_hardware_rt() || self.light_count > 8 {
            return false;
        }
        let caps = self.effective_scene_caps();
        if self.base.cam_pos[3] > 0. {
            return caps & !CAP_DROPLETS == CAP_VALID;
        }
        caps == CAP_VALID && self.base.backdrop[3] == 0. && self.base.opts[3] == 0
            && self.light_count >= 3
    }

    fn ensure_rt_trace(&mut self) {
        let Some(rt) = self.rt.as_mut() else { return };
        if rt.trace.is_none() {
            rt.trace = Some(self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("main"),
                layout: Some(&rt.pl),
                module: &rt.module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            }));
        }
    }

    fn use_aniso_split(&self, specialize_mask: Option<u32>) -> Option<u32> {
        let mask = specialize_mask?;
        if (mask & SPEC_ANISO) != 0
            && self.total_tris > 0
            && self.aniso_tri_fraction < 0.25
            && std::env::var_os("STUDIO_NO_ANISO_SPLIT").is_none()
        {
            Some(mask)
        } else {
            None
        }
    }

    fn make_aniso_split_groups(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        prepare_layout: &wgpu::BindGroupLayout,
        queue_buf: &wgpu::Buffer,
        indirect_buf: &wgpu::Buffer,
    ) -> (wgpu::BindGroup, wgpu::BindGroup) {
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("aniso split"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: queue_buf.as_entire_binding(),
            }],
        });
        let prepare_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("aniso split prepare"),
            layout: prepare_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: queue_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: indirect_buf.as_entire_binding() },
            ],
        });
        (group, prepare_group)
    }

    fn ensure_aniso_split_base(&mut self) {
        let Some(rt) = self.rt.as_mut() else { return };
        let needed = (self.width * self.height).max(1);
        if let Some(split) = rt.aniso_split.as_mut() {
            if needed > split.pixel_cap {
                split.queue_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("aniso split queue"),
                    size: 4 + u64::from(needed) * 4,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                split.pixel_cap = needed;
                let (group, prepare_group) = Self::make_aniso_split_groups(
                    &self.device,
                    &split.layout,
                    &split.prepare_layout,
                    &split.queue_buf,
                    &split.indirect_buf,
                );
                split.group = group;
                split.prepare_group = prepare_group;
            }
            return;
        }
        let rw_entry = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("aniso split"),
            entries: &[rw_entry(0, false)],
        });
        let pl = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("aniso split"),
            bind_group_layouts: &[Some(&self.trace_layout), Some(&rt.layout), Some(&layout)],
            immediate_size: 0,
        });
        let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("trace rt aniso split"),
            source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", rt_source(), ANISO_SPLIT_WGSL).into()),
        });
        let prepare_layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("aniso split prepare"),
            entries: &[rw_entry(0, true), rw_entry(1, false)],
        });
        let prepare_pl = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("aniso split prepare"),
            bind_group_layouts: &[Some(&prepare_layout)],
            immediate_size: 0,
        });
        let prepare_mod = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("aniso split prepare"),
            source: wgpu::ShaderSource::Wgsl(
                "@group(0) @binding(0) var<storage, read> q: array<u32>;\n\
                 @group(0) @binding(1) var<storage, read_write> ind: array<u32>;\n\
                 @compute @workgroup_size(1) fn main() {\n\
                   ind[0] = (q[0] + 63u) / 64u;\n\
                   ind[1] = 1u;\n\
                   ind[2] = 1u;\n\
                 }\n"
                    .into(),
            ),
        });
        let prepare = self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("aniso split prepare"),
            layout: Some(&prepare_pl),
            module: &prepare_mod,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let queue_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("aniso split queue"),
            size: 4 + u64::from(needed) * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let indirect_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("aniso split indirect"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
            mapped_at_creation: false,
        });
        let (group, prepare_group) = Self::make_aniso_split_groups(
            &self.device,
            &layout,
            &prepare_layout,
            &queue_buf,
            &indirect_buf,
        );
        rt.aniso_split = Some(AnisoSplit {
            layout,
            pl,
            module,
            prepare_layout,
            prepare,
            pipelines: std::collections::HashMap::new(),
            queue_buf,
            indirect_buf,
            pixel_cap: needed,
            group,
            prepare_group,
        });
    }

    fn compile_aniso_split_pair(
        device: &wgpu::Device,
        pl: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        mask: u32,
        mode_opt: u32,
    ) -> (wgpu::ComputePipeline, wgpu::ComputePipeline) {
        let t_pipe = Instant::now();
        let mask_no_aniso = mask & !SPEC_ANISO;
        let (pass1, pass2) = std::thread::scope(|scope| {
            let h1 = scope.spawn(|| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("main aniso pass1"),
                    layout: Some(pl),
                    module,
                    entry_point: Some("main_aniso_pass1"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[
                            ("cap_mask", f64::from(mask_no_aniso)),
                            ("trace_mode", f64::from(mode_opt)),
                            ("defer_aniso", 1.0),
                        ],
                        ..Default::default()
                    },
                    cache: None,
                })
            });
            let pass2 = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("main aniso pass2"),
                layout: Some(pl),
                module,
                entry_point: Some("main_aniso_pass2"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[
                        ("cap_mask", f64::from(mask)),
                        ("trace_mode", f64::from(mode_opt)),
                        ("defer_aniso", 0.0),
                    ],
                    ..Default::default()
                },
                cache: None,
            });
            (h1.join().expect("aniso pass1 compile"), pass2)
        });
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!(
                "STUDIO_RT_ANISO_SPLIT_COMPILE cap_mask=0x{mask:06x} mode={mode_opt} ms={:.2}",
                t_pipe.elapsed().as_secs_f64() * 1000.0,
            );
        }
        (pass1, pass2)
    }

    fn ensure_aniso_split_pipelines(&mut self, mask: u32, mode_opt: u32) {
        self.ensure_aniso_split_base();
        let Some(rt) = self.rt.as_mut() else { return };
        let Some(split) = rt.aniso_split.as_mut() else { return };
        let key = (mask, mode_opt);
        if split.pipelines.contains_key(&key) {
            return;
        }
        if split.pipelines.len() >= 16 {
            split.pipelines.clear();
        }
        let pair = Self::compile_aniso_split_pair(&self.device, &split.pl, &split.module, mask, mode_opt);
        split.pipelines.insert(key, pair);
    }

    fn encode_aniso_split_passes(
        enc: &mut wgpu::CommandEncoder,
        rt: &Rt,
        group: &wgpu::BindGroup,
        w: u32,
        h: u32,
        mask: u32,
        mode_opt: u32,
    ) {
        let split = rt.aniso_split.as_ref().unwrap();
        let (pass1, pass2) = &split.pipelines[&(mask, mode_opt)];
        enc.clear_buffer(&split.queue_buf, 0, Some(4));
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pass1);
            pass.set_bind_group(0, group, &[]);
            pass.set_bind_group(1, rt.group.as_ref(), &[]);
            pass.set_bind_group(2, &split.group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&split.prepare);
            pass.set_bind_group(0, &split.prepare_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pass2);
            pass.set_bind_group(0, group, &[]);
            pass.set_bind_group(1, rt.group.as_ref(), &[]);
            pass.set_bind_group(2, &split.group, &[]);
            pass.dispatch_workgroups_indirect(&split.indirect_buf, 0);
        }
    }

    fn ensure_rt_trace_specialized(&mut self, caps_mask: u32, mode_opt: u32) {
        let Some(rt) = self.rt.as_mut() else { return };
        let key = (caps_mask, mode_opt);
        if rt.trace_specialized.contains_key(&key) {
            return;
        }
        if rt.trace_specialized.len() >= 24 {
            rt.trace_specialized.clear();
        }
        let t_pipe = Instant::now();
        let pipe = self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("main specialized"),
            layout: Some(&rt.pl),
            module: &rt.module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[
                    ("cap_mask", f64::from(caps_mask)),
                    ("trace_mode", f64::from(mode_opt)),
                ],
                ..Default::default()
            },
            cache: None,
        });
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!(
                "STUDIO_RT_PIPE_COMPILE cap_mask=0x{caps_mask:06x} mode={mode_opt} ms={:.2}",
                t_pipe.elapsed().as_secs_f64() * 1000.0,
            );
        }
        rt.trace_specialized.insert(key, pipe);
    }

    fn ensure_opaque_native(&mut self) {
        let Some(rt) = self.rt.as_mut() else { return };
        if rt.opaque_native.is_none() {
            rt.opaque_native = Some(self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("studio native opaque shadows"),
                layout: Some(&rt.pl),
                module: &rt.module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("opaque_native", 1.0)],
                    ..Default::default()
                },
                cache: None,
            }));
        }
    }

    #[cfg(all(feature = "oidn", target_os = "macos"))]
    pub(super) fn encode_guides_native(&mut self, enc: &mut wgpu::CommandEncoder, samples: u32) {
        if self.rt.is_none() { return; }
        {
            let rt = self.rt.as_mut().unwrap();
            if rt.guides_native.is_none() {
                let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("guides-native.wgsl"),
                    source: wgpu::ShaderSource::Wgsl(concat!(
                        include_str!("shaders/guides-native.wgsl"),
                        "\n",
                        include_str!("shaders/droplets.wgsl"),
                    ).into()),
                });
                rt.guides_native = Some(self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("guides_native"),
                    layout: Some(&rt.pl),
                    module: &module,
                    entry_point: Some("guides_native"),
                    compilation_options: Default::default(),
                    cache: None,
                }));
            }
        }
        let (w, h) = (self.width, self.height);
        let mut p = self.base;
        p.dims = [w, h, self.frame, samples];
        p.counts = [self.light_count, 0, 1, 0];
        p.opts = [3, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let group = self.trace_group().clone();
        let rt = self.rt.as_ref().unwrap();
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(rt.guides_native.as_ref().unwrap());
        pass.set_bind_group(0, &group, &[]);
        pass.set_bind_group(1, rt.group.as_ref(), &[]);
        pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
    }

    fn ensure_rt_photons(&mut self) {
        if let Some(rt) = self.rt.as_mut()
            && rt.photons.is_none()
        {
            rt.photons = Some(self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("photons"),
                layout: Some(&rt.pl),
                module: &rt.module,
                entry_point: Some("photons"),
                compilation_options: Default::default(),
                cache: None,
            }));
        }
    }

    fn ensure_rt_resampled(&mut self, key: (bool, u32, u32, u32)) {
        let (Some(rt), Some(resampling)) = (self.rt.as_mut(), self.resampling.as_ref()) else {
            return;
        };
        if rt.resampled_src.is_none() {
            let ris_src = resampling::source(&rt_source());
            let ris_module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("trace reservoirs"),
                source: wgpu::ShaderSource::Wgsl(ris_src.into()),
            });
            let ris_layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("trace reservoirs"),
                bind_group_layouts: &[Some(&self.trace_layout), Some(&rt.layout), Some(&resampling.layout)],
                immediate_size: 0,
            });
            rt.resampled_src = Some((ris_module, ris_layout));
        }
        let (ris_module, ris_layout) = rt.resampled_src.as_ref().unwrap();
        // Use the same material specialization for reused and fresh lighting.
        // Otherwise every live bounce still runs the full general shader.
        let (opaque_native, mask, mode_opt, flags) = key;
        if rt.resampled.contains_key(&key) {
            return;
        }
        if rt.resampled.len() >= 16 {
            rt.resampled.clear();
        }
        let pipe = self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("trace reservoirs"),
            layout: Some(ris_layout),
            module: ris_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[
                    ("opaque_native", f64::from(u8::from(opaque_native))),
                    ("cap_mask", f64::from(mask)),
                    ("trace_mode", f64::from(mode_opt)),
                    ("reservoir_flags", f64::from(flags)),
                ],
                ..Default::default()
            },
            cache: None,
        });
        rt.resampled.insert(key, pipe);
    }

    fn ensure_aovs(&mut self, use_rt: bool) {
        if use_rt {
            let cap_mask = self.specialized_cap_mask(false);
            let Some(rt) = self.rt.as_mut() else { return };
            let (module, layout) = rt.aovs_src.get_or_insert_with(|| {
                let guide_source = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("aovs rt"),
                    source: wgpu::ShaderSource::Wgsl(
                        format!("{}\n{}", rt_source(), AOV_WGSL.replacen("@group(1)", "@group(2)", 1)).into(),
                    ),
                });
                let guide_layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("aovs rt"),
                    bind_group_layouts: &[Some(&self.trace_layout), Some(&rt.layout), Some(&self.aov_layout)],
                    immediate_size: 0,
                });
                (guide_source, guide_layout)
            });
            if !rt.aovs.contains_key(&cap_mask) {
                if rt.aovs.len() >= 16 {
                    rt.aovs.clear();
                }
                let constants = cap_mask.map(|mask| [("cap_mask", f64::from(mask)), ("trace_mode", 0.0)]);
                let pipe = self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("aovs rt"),
                    layout: Some(layout),
                    module,
                    entry_point: Some("aovs"),
                    compilation_options: match &constants {
                        Some(c) => wgpu::PipelineCompilationOptions {
                            constants: c,
                            ..Default::default()
                        },
                        None => Default::default(),
                    },
                    cache: None,
                });
                rt.aovs.insert(cap_mask, pipe);
            }
        } else {
            self.ensure_sw();
            let sw = self.sw.as_mut().unwrap();
            if sw.aovs.is_none() {
                let aov_src = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("aov"),
                    source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", TRACE_WGSL, AOV_WGSL).into()),
                });
                let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("aovs"),
                    bind_group_layouts: &[Some(&self.trace_layout), Some(&self.aov_layout)],
                    immediate_size: 0,
                });
                sw.aovs = Some(self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("aovs"),
                    layout: Some(&layout),
                    module: &aov_src,
                    entry_point: Some("aovs"),
                    compilation_options: Default::default(),
                    cache: None,
                }));
            }
        }
    }

    fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    /// Override the packed world's adaptive policy for a quality request. This
    /// also covers the Electron binary upload path, which bypasses Scene.world.
    pub fn set_adaptive_sampling(&mut self, settings: crate::environment::AdaptiveSampling) {
        self.set_adaptive_sampling_with_floor(settings, false);
    }
    /// Saved quality owns its floor; legacy callers retain the caustic safety floor.
    pub fn set_adaptive_sampling_with_floor(&mut self, settings: crate::environment::AdaptiveSampling, explicit_floor: bool) {
        self.adaptive_enabled = settings.enabled;
        self.adaptive_floor = if settings.enabled { settings.min_samples } else { 0 };
        let row = 4 * self.light_count as u64 + 9 * self.instance_count as u64 + 5;
        if self.scene_buffers[3].size() >= (row + 1) * 16 {
            let values = [if settings.enabled {if explicit_floor {2.} else {1.}} else {0.}, settings.min_samples as f32, settings.relative_error, settings.absolute_error];
            self.queue.write_buffer(&self.scene_buffers[3], row * 16, bytemuck::cast_slice(&values));
        }
    }

    /// Trace `spp` samples per pixel with up to `bounces` bounces; `reset`
    /// starts a new accumulation. Returns GPU wall time in ms.
    pub fn trace(&mut self, spp: u32, bounces: u32, reset: bool, clamp: u32) -> f64 {
        self.trace_interruptible(spp,bounces,reset,clamp,&||false)
    }
    /// Refine may yield to new input between the existing four-sample GPU
    /// submissions. Uninterrupted sampling order and Final output are identical.
    pub fn trace_interruptible(&mut self,spp:u32,bounces:u32,reset:bool,clamp:u32,cancelled:&dyn Fn()->bool)->f64 {
        self.trace_budgeted_interruptible(spp, bounces, reset, clamp, 0, 0, cancelled)
    }
    /// The tracing deadline is checked between submissions. The sample minimum
    /// controls error stopping; the deadline can preempt it.
    /// No extra image buffers or GPU allocations are needed for adaptive work.
    pub fn trace_budgeted_interruptible(&mut self, spp:u32, bounces:u32, reset:bool, clamp:u32, min_samples:u32, budget_ms:u64, cancelled:&dyn Fn()->bool)->f64 {
        self.trace_impl(spp,bounces,reset,clamp,min_samples,budget_ms,cancelled,true,None)
    }
    /// Reports completed GPU sample batches. Returning false yields to newer input.
    pub fn trace_with_progress(&mut self,spp:u32,bounces:u32,reset:bool,clamp:u32,progress:&dyn Fn(u32,u32)->bool)->f64 {
        self.trace_impl(spp,bounces,reset,clamp,0,0,&||false,true,Some(progress))
    }
    /// Queue one Live sample without a CPU completion barrier. Subsequent wgpu
    /// work is ordered on the same queue. MetalFX waits after its guide pass,
    /// before borrowing those textures on its external Metal queue. CPU image
    /// reads retain their own completion barrier. Returns submission wall time.
    pub fn queue_live_trace(&mut self, bounces:u32, clamp:u32)->Result<f64,String> {
        if !self.live {return Err("Queued tracing requires Live mode".into());}
        Ok(self.trace_impl(1,bounces,true,clamp,0,0,&||false,false,None))
    }
    /// Full Cycles-BSDF instant neural trace (opts.x == 2): runs ReSTIR DI +
    /// Halton sub-pixel jitter + full bounces + caustics, queued directly for
    /// MetalFX Temporal Denoised Scaler without CPU stalls.
    pub fn trace_instant_neural(&mut self, spp: u32, bounces: u32, clamp: u32, wait: bool) -> f64 {
        let prev_live = self.live;
        let prev_instant = self.instant_neural;
        self.live = false;
        self.instant_neural = true;
        let ms = self.trace_impl(spp.max(1), bounces, true, clamp, 0, 0, &|| false, wait, None);
        self.live = prev_live;
        self.instant_neural = prev_instant;
        ms
    }
    /// Encode a single-batch trace directly into a caller's command encoder so
    /// MetalFX guide generation can follow in the same command buffer submission.
    /// Returns `false` if the request requires photon emission, multiple steps,
    /// or per-step diagnostics (caller should fall back to `trace_impl`).
    pub(super) fn encode_single_trace_pass(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        spp: u32,
        bounces: u32,
        clamp: u32,
    ) -> Option<(u32, bool, bool)> {
        if spp == 0 || spp > 4 || std::env::var_os("STUDIO_TRACE_STEPS").is_some() {
            return None;
        }
        let photons = self.caustics && self.caustics_enabled && !self.live && self.light_count > 0;
        if photons {
            return None;
        }
        let use_rt = self.uses_hardware_rt();
        if !use_rt {
            return None;
        }
        let film_reset = std::mem::take(&mut self.film_reset);
        let _ = film_reset;
        self.timings = Default::default();
        let (w, h) = (self.width, self.height);
        let start = Instant::now();
        let receiver = (self.base.ground[3], self.has_shadow_catcher());
        if self.photon_bounces != bounces || self.photon_receiver != Some(receiver) {
            self.photons_emitted = 0.;
            self.photon_bounces = bounces;
            self.photon_receiver = Some(receiver);
        }
        let mode_opt: u32 = if self.live { 1 } else if self.instant_cycles { 3 } else if self.instant_neural { 2 } else { 0 };
        if mode_opt == 0 {
            return None;
        }
        if mode_opt == 3 {
            self.ensure_full_ebuf();
        }
        let opaque_native = self.instant_cycles && !self.live && self.can_trace_opaque_native();
        let native_guides = mode_opt == 3 && self.use_native_guides();
        let want_di = ((self.live && self.light_count > 1)
            || ((self.instant_neural || self.instant_cycles) && self.light_count > 8))
            && self.resampled_lighting;
        let want_gi = self.resampled_gi
            && self.has_gi_surfaces
            && (self.effective_scene_caps() & CAP_VOLUMES) == 0
            && bounces >= 1;
        let (use_di_reservoirs, use_gi_reservoirs) = if (want_di || want_gi) && self.can_allocate_reservoirs(want_di, want_gi) {
            (want_di, want_gi)
        } else if want_di && self.can_allocate_reservoirs(true, false) {
            (true, false)
        } else {
            (false, false)
        };
        let use_reservoirs = use_di_reservoirs || use_gi_reservoirs;
        let specialize_mask = self.specialized_cap_mask(false);
        let aniso_split_mask = (!use_reservoirs && !opaque_native)
            .then(|| self.use_aniso_split(specialize_mask))
            .flatten();
        let flags = u32::from(use_di_reservoirs) | (u32::from(use_gi_reservoirs) << 1);
        let reservoir_key = (opaque_native, specialize_mask.unwrap_or(u32::MAX), mode_opt, flags);
        if use_reservoirs {
            self.ensure_rt_resampled(reservoir_key);
        } else if opaque_native {
            self.ensure_opaque_native();
        } else if let Some(mask) = aniso_split_mask {
            self.ensure_aniso_split_pipelines(mask, mode_opt);
        } else if let Some(mask) = specialize_mask {
            self.ensure_rt_trace_specialized(mask, mode_opt);
        } else {
            self.ensure_rt_trace();
        }
        self.frame = self.frame.wrapping_add(1);
        let mut p = self.base;
        p.dims = [w, h, self.frame, spp];
        p.ambient[3] = 0.;
        p.counts = [self.light_count, bounces, 1, clamp];
        p.opts = [mode_opt, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
        if native_guides {
            p.opts[1] |= NATIVE_GUIDES;
        }
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let group = self.trace_group().clone();
        let reservoirs = use_reservoirs.then(|| self.reservoir_group(mode_opt, use_di_reservoirs, use_gi_reservoirs));
        if let Some(mask) = aniso_split_mask {
            let rt = self.rt.as_ref().unwrap();
            Self::encode_aniso_split_passes(enc, rt, &group, w, h, mask, mode_opt);
        } else {
            let mut pass = enc.begin_compute_pass(&Default::default());
            let rt = self.rt.as_ref().unwrap();
            if let Some(res_group) = &reservoirs {
                pass.set_pipeline(&rt.resampled[&reservoir_key]);
                pass.set_bind_group(2, res_group, &[]);
            } else if opaque_native {
                pass.set_pipeline(rt.opaque_native.as_ref().unwrap());
            } else if let Some(mask) = specialize_mask {
                pass.set_pipeline(rt.trace_specialized.get(&(mask, mode_opt)).unwrap());
            } else {
                pass.set_pipeline(rt.trace.as_ref().unwrap());
            }
            pass.set_bind_group(1, rt.group.as_ref(), &[]);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        self.samples = spp;
        self.timings.trace_ms = start.elapsed().as_secs_f64() * 1000.;
        self.timings.trace_deferred = true;
        Some((mode_opt, use_di_reservoirs, use_gi_reservoirs))
    }

    fn trace_impl(&mut self, spp:u32, bounces:u32, reset:bool, clamp:u32, min_samples:u32, budget_ms:u64, cancelled:&dyn Fn()->bool, wait:bool, progress:Option<&dyn Fn(u32,u32)->bool>)->f64 {
        // Before the configured floor every pixel is active. Skip building
        // a full-screen index list and probing the GPU for convergence.
        let min_samples = min_samples.max(self.adaptive_floor);
        let film_reset = std::mem::take(&mut self.film_reset);
        let reset = reset || film_reset;
        self.timings = Default::default();
        let (w, h) = (self.width, self.height);
        let start = Instant::now();
        let step_timings=std::env::var_os("STUDIO_TRACE_STEPS").is_some();
        if reset {
            if !self.live && !self.instant_neural { self.frame = self.seed_salt.wrapping_mul(4099); }
            if !self.precompute_caustics { self.photons_emitted = 0.0; }
        }
        // Compare the final authored floor, after camera and view overrides.
        // Camera-only movement must retain a stationary photon map.
        let receiver = (self.base.ground[3], self.has_shadow_catcher());
        if self.photon_bounces != bounces || self.photon_receiver != Some(receiver) {
            self.photons_emitted = 0.;
            self.photon_bounces = bounces;
            self.photon_receiver = Some(receiver);
        }
        let photons = self.caustics && self.caustics_enabled && !self.live && self.light_count > 0;
        let use_rt = self.uses_hardware_rt();
        if !use_rt { self.ensure_sw(); }
        if photons {
            self.ensure_photon_grid();
            if use_rt { self.ensure_rt_photons(); }
        }
        let mode_opt: u32 = if self.live { 1 } else if self.instant_cycles { 3 } else if self.instant_neural { 2 } else { 0 };
        if mode_opt == 0 || mode_opt == 3 {
            self.ensure_full_ebuf();
        }
        let opaque_native = self.instant_cycles && !self.live && self.can_trace_opaque_native();
        let native_guides = mode_opt == 3 && self.use_native_guides();
        // Small light rigs (<= 8 lights) stratify every emitter directly in trace.wgsl
        // for noise-free shadows and speculars; skip DI reservoir traffic for zero or one Live emitter.
        // ReSTIR GI applies to eligible native interactive/motion modes when bounces >= 1.
        let want_di = ((self.live && self.light_count > 1)
            || ((self.instant_neural || self.instant_cycles) && self.light_count > 8))
            && self.resampled_lighting
            && use_rt;
        let want_gi = mode_opt != 0
            && self.resampled_gi
            && self.has_gi_surfaces
            && (self.effective_scene_caps() & CAP_VOLUMES) == 0
            && use_rt
            && bounces >= 1;
        let (use_di_reservoirs, use_gi_reservoirs) = if (want_di || want_gi) && self.can_allocate_reservoirs(want_di, want_gi) {
            (want_di, want_gi)
        } else if want_di && self.can_allocate_reservoirs(true, false) {
            (true, false)
        } else {
            (false, false)
        };
        let use_reservoirs = use_di_reservoirs || use_gi_reservoirs;
        let specialize_mask = self.specialized_cap_mask(photons);
        let aniso_split_mask = (!use_reservoirs && !opaque_native && use_rt)
            .then(|| self.use_aniso_split(specialize_mask))
            .flatten();
        // Discard unused DI/GI code, including its private state, at compile time.
        let flags = u32::from(use_di_reservoirs) | (u32::from(use_gi_reservoirs) << 1);
        let reservoir_key = (opaque_native, specialize_mask.unwrap_or(u32::MAX), mode_opt, flags);
        if use_reservoirs {
            self.ensure_rt_resampled(reservoir_key);
        } else if opaque_native {
            self.ensure_opaque_native();
        } else if use_rt {
            if let Some(mask) = aniso_split_mask {
                self.ensure_aniso_split_pipelines(mask, mode_opt);
            } else if let Some(mask) = specialize_mask {
                self.ensure_rt_trace_specialized(mask, mode_opt);
            } else {
                self.ensure_rt_trace();
            }
        }
        let batch_chunk: usize = if progress.is_some() || budget_ms > 0 || step_timings || self.live || self.instant_neural || self.instant_cycles || (photons && !self.precompute_caustics) {
            1
        } else {
            8.min(PARAMS_RING_SLOTS)
        };
        let params_size = std::mem::size_of::<Params>() as u64;
        let mut left = spp;
        let mut first = true;
        let mut staged = [0u8; PARAMS_RING_SLOTS * PARAMS_STRIDE as usize];

        while left > 0 {
            let step_start=step_timings.then(Instant::now);
            if cancelled() || progress.is_some_and(|p|!p(spp-left,spp)){break;}
            if !first && budget_ms > 0 && start.elapsed().as_millis() >= budget_ms as u128 { break; }

            // Handle photon map emission before this chunk if needed.
            if photons && (!self.precompute_caustics || self.photons_emitted == 0.) {
                let photon_start=Instant::now();
                let mut enc = self.device.create_command_encoder(&Default::default());
                if reset && first || self.photons_emitted == 0. {
                    enc.clear_buffer(&self.grid, 0, None);
                }
                let photon_count = if self.precompute_caustics { PHOTONS_PER_PASS * 64 } else if reset && first { PHOTONS_PER_PASS * 4 } else { PHOTONS_PER_PASS };
                let mut p = self.base;
                p.dims = [w, h, if self.precompute_caustics { 1 } else { self.frame.wrapping_add(1) }, 4];
                p.ambient[3]=if self.live {0.}else{self.sampling_policy.packed() as f32};
                p.counts = [self.light_count, bounces, if reset && first { 1 } else { 0 }, clamp];
                p.opts = [mode_opt, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
                p.caustic = [self.bounds[3] / 160.0, self.photons_emitted, if self.precompute_caustics { 2. } else { 1. }, photon_count as f32];
                self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
                let group = self.trace_group().clone();
                {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    if use_rt {
                        let rt = self.rt.as_ref().unwrap();
                        pass.set_pipeline(rt.photons.as_ref().unwrap());
                        pass.set_bind_group(1, rt.group.as_ref(), &[]);
                    } else {
                        pass.set_pipeline(&self.sw.as_ref().unwrap().photons);
                    }
                    pass.set_bind_group(0, &group, &[]);
                    pass.dispatch_workgroups(photon_count.div_ceil(64).min(4096), photon_count.div_ceil(64 * 4096), 1);
                }
                self.queue.submit([enc.finish()]);
                if self.precompute_caustics {
                    self.wait();
                    self.timings.photon_setup_ms+=photon_start.elapsed().as_secs_f64()*1000.;
                }
                self.photons_emitted += photon_count as f32;
            }

            // Build 1..=batch_chunk steps in this submission.
            // Stop the chunk right after the very first step when adaptive edge
            // classification is needed, so edges are classified before compacting.
            let max_steps = if first && mode_opt == 0 && self.adaptive_enabled && reset {
                1
            } else {
                batch_chunk
            };
            let mut steps: Vec<(u32, bool, bool)> = Vec::with_capacity(max_steps);
            let mut chunk_samples = 0u32;
            for slot in 0..max_steps {
                if left == 0 { break; }
                let n = left.min(if budget_ms > 0 { self.budget_batch_samples.clamp(1, 4) } else { 4 });
                self.frame = self.frame.wrapping_add(1);
                let mut p = self.base;
                p.dims = [w, h, self.frame, n];
                p.ambient[3] = if mode_opt != 0 { 0. } else { self.sampling_policy.packed() as f32 };
                p.counts = [self.light_count, bounces, if reset && first && slot == 0 { 1 } else { 0 }, clamp];
                p.opts = [mode_opt, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
                if native_guides {
                    p.opts[1] |= NATIVE_GUIDES;
                }
                if photons {
                    p.caustic = [self.bounds[3] / 160., self.photons_emitted, if self.precompute_caustics { 2. } else { 1. }, 0.];
                }
                let off = slot * PARAMS_STRIDE as usize;
                staged[off..off + params_size as usize].copy_from_slice(bytemuck::bytes_of(&p));
                let cur_samples = if reset && first && slot == 0 { 0 } else { self.samples + chunk_samples };
                let use_compact = mode_opt == 0 && self.adaptive_enabled && !(reset && first && slot == 0) && cur_samples >= min_samples.max(4);
                let run_compact = use_compact;
                steps.push((n, use_compact, run_compact));
                chunk_samples += n;
                left -= n;
                // Stop chunk at multiples of 32 for optional early-exit check.
                let after = cur_samples + n;
                if self.adaptive_enabled && after >= min_samples && after % 32 == 0 {
                    break;
                }
            }
            if steps.len() == 1 {
                self.queue.write_buffer(&self.params, 0, &staged[..params_size as usize]);
            } else {
                self.queue.write_buffer(&self.params_staging, 0, &staged[..steps.len() * PARAMS_STRIDE as usize]);
            }

            let group = self.trace_group().clone();
            let reservoirs = use_reservoirs.then(|| self.reservoir_group(mode_opt, use_di_reservoirs, use_gi_reservoirs));
            let mut enc = self.device.create_command_encoder(&Default::default());
            for (slot, &(_n, use_compact, run_compact)) in steps.iter().enumerate() {
                if steps.len() > 1 {
                    enc.copy_buffer_to_buffer(&self.params_staging, slot as u64 * PARAMS_STRIDE, &self.params, 0, params_size);
                }
                if use_compact {
                    self.encode_compact_step(&mut enc, &group, run_compact, specialize_mask);
                } else if let Some(mask) = aniso_split_mask {
                    let rt = self.rt.as_ref().unwrap();
                    Self::encode_aniso_split_passes(&mut enc, rt, &group, w, h, mask, mode_opt);
                } else {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    if use_rt {
                        let rt = self.rt.as_ref().unwrap();
                        if let Some(res_group) = &reservoirs {
                            pass.set_pipeline(&rt.resampled[&reservoir_key]);
                            pass.set_bind_group(2, res_group, &[]);
                        } else if opaque_native {
                            pass.set_pipeline(rt.opaque_native.as_ref().unwrap());
                        } else if let Some(mask) = specialize_mask {
                            pass.set_pipeline(rt.trace_specialized.get(&(mask, mode_opt)).unwrap());
                        } else {
                            pass.set_pipeline(rt.trace.as_ref().unwrap());
                        }
                        pass.set_bind_group(1, rt.group.as_ref(), &[]);
                    } else {
                        pass.set_pipeline(&self.sw.as_ref().unwrap().trace);
                    }
                    pass.set_bind_group(0, &group, &[]);
                    pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
                }
            }
            self.queue.submit([enc.finish()]);
            // Only wait when interactive cancellation/progress/timing needs it,
            // or at the very end when `wait == true` (never stall mid-trace!).
            let need_mid_wait = step_timings || progress.is_some() || budget_ms > 0;
            if need_mid_wait { self.wait(); }
            if let Some(start)=step_start {
                eprintln!("STUDIO_TRACE_STEP {}",serde_json::json!({"first_sample":spp-left-chunk_samples,"end_sample":spp-left,"target":spp,"ms":start.elapsed().as_secs_f64()*1000.}));
            }
            if use_reservoirs { self.finish_reservoir_step(mode_opt, use_di_reservoirs, use_gi_reservoirs); }
            if reset && first {
                self.samples = 0;
            }
            self.samples += chunk_samples;
            if mode_opt == 0 && self.adaptive_enabled && reset && first {
                self.classify_edges();
            }
            first = false;
            if mode_opt == 0 && self.adaptive_enabled && self.samples >= min_samples && self.samples % 32 == 0 && left > 0 {
                let probe=Instant::now();let maximum=self.max_sample_count();
                self.timings.convergence_check_ms+=probe.elapsed().as_secs_f64()*1000.;
                if maximum <= self.samples-4 {break;}
            }
        }
        if wait && !(step_timings || progress.is_some() || budget_ms > 0) {
            self.wait();
        }
        if let Some(progress)=progress { let _=progress(spp-left,spp); }
        let elapsed=start.elapsed().as_secs_f64()*1000.;
        self.timings.trace_ms=elapsed;
        if !self.live && self.samples>0 && std::env::var_os("STUDIO_SAMPLE_COUNTS").is_some() {
            let start=Instant::now();let counts=self.sample_counts();
            let mut hist=vec![0usize;4097];let mut sum=0.;
            for n in counts.iter().copied(){sum+=f64::from(n);hist[(n as usize).min(4096)]+=1;}
            let mut total=0;let mut p95=0;
            for (n,count) in hist.iter().enumerate(){total+=count;if total*100>=counts.len()*95 {p95=n as u32;break;}}
            self.timings.sample_mean=Some(sum/counts.len().max(1) as f64);
            self.timings.sample_p95=Some(p95);
            self.timings.sample_statistics_ms=start.elapsed().as_secs_f64()*1000.;
        }
        self.timings.trace_deferred=!wait && !step_timings;
        if !self.live && self.samples>0 && std::env::var_os("STUDIO_TRACE_OBJECTS").is_some() {
            let start=Instant::now();let counts=self.sample_counts();let ids=self.first_hit_ids();
            let mut objects=std::collections::BTreeMap::<u32,(usize,f64,usize)>::new();
            for (&count,id) in counts.iter().zip(ids) {
                let row=objects.entry(id).or_default();row.0+=1;row.1+=f64::from(count);row.2+=usize::from(count>=spp as f32);
            }
            let objects:Vec<_>=objects.into_iter().map(|(id,(pixels,sum,ceiling_pixels))|serde_json::json!({"id":id,"pixels":pixels,"mean_samples":sum/pixels as f64,"at_ceiling":ceiling_pixels})).collect();
            eprintln!("STUDIO_TRACE_OBJECTS {}",serde_json::json!({"objects":objects,"profile_ms":start.elapsed().as_secs_f64()*1000.,"target":spp}));
        }
        elapsed
    }

    fn post_group(&self, slot: usize, src: usize, dst: usize) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post"),
            layout: &self.post_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.post_params[slot].as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.accum.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.bgsum.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: self.gbuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: self.display[src].as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: self.display[dst].as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: self.packed.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 7, resource: self.ebuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 8, resource: self.history[self.history_index].as_entire_binding() },
                wgpu::BindGroupEntry { binding: 9, resource: self.history[1-self.history_index].as_entire_binding() },
                wgpu::BindGroupEntry { binding: 10, resource: self.aov.as_entire_binding() },
            ],
        })
    }

    /// Resolve the accumulation to display RGBA8, denoising with `passes`
    /// à-trous iterations (0 for Refine/Final). Returns (pixels, ms).
    pub fn finish(&mut self, passes: u32) -> (Vec<u8>, f64) {
        self.post(passes, true, None, None)
    }

    /// The void (where no object is hit): the backdrop color when `Some`
    /// (display-referred sRGB), transparent when `None`.
    pub fn set_void(&mut self, backdrop: Option<[f32; 3]>) {
        self.backdrop = match backdrop {
            Some(c) => [c[0], c[1], c[2], 1.0],
            None => [0.0, 0.0, 0.0, 0.0],
        };
    }

    /// Resolve and compose the accumulation (with `passes` à-trous
    /// iterations, 0 for Refine/Final), then draw one layer into a texture
    /// (see [`PresentTarget`]). Returns ms.
    pub fn present_to(&mut self, passes: u32, target: PresentTarget<'_>) -> f64 {
        self.ensure_present(target.format);
        self.post(passes, false, None, Some(target)).1
    }

    /// Resolve/filter once on the worker, retaining the composed image on GPU.
    /// All per-layer presentations can then share this result without repeating
    /// stochastic guide passes or OIDN. Denoiser errors reach the caller.
    pub fn prepare_frame(&mut self, passes: u32,
        denoise: Option<&dyn Fn(&mut [f32], &mut [f32], &[f32], &[f32]) -> Result<(), String>>,
    ) -> Result<f64, String> {
        let failure = std::cell::RefCell::new(None);
        let filter = |color: &mut [f32], shade: &mut [f32], albedo: &[f32], normal: &[f32]| {
            let result = denoise.unwrap()(color, shade, albedo, normal);
            if let Err(error) = &result { *failure.borrow_mut() = Some(error.clone()); }
            result
        };
        let ms = self.post(passes, false, denoise.map(|_| &filter as &dyn Fn(&mut [f32], &mut [f32], &[f32], &[f32]) -> Result<(), String>), None).1;
        if let Some(error) = failure.into_inner() { return Err(error); }
        Ok(ms)
    }

    /// Present a previously prepared image into the host's shared-device target.
    /// No readback, path tracing, denoising or history advancement occurs here.
    pub fn present_frame(&mut self, target: PresentTarget<'_>) {
        self.ensure_post_buffers();
        self.ensure_present(target.format);
        let present = self.present.as_ref().unwrap();
        let flags = u32::from(target.flip_y) | (u32::from(target.include_void) << 1);
        self.queue.write_buffer(&present.params, 0, bytemuck::cast_slice(&[self.width, self.height, target.layer.map_or(0, |l|l+1), flags]));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Studio prepared presentation"), layout: &present.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: present.params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.display[self.last_display].as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.gbuf.as_entire_binding() },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Studio prepared layer"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target.view, depth_slice: None, resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })], ..Default::default()
            });
            pass.set_pipeline(&present.pipelines[&target.format]);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3,0..1);
        }
        self.queue.submit([encoder.finish()]);
    }

    fn ensure_present(&mut self, format: wgpu::TextureFormat) {
        let device = &self.device;
        let present = self.present.get_or_insert_with(|| {
            let entry = |binding: u32, ty: wgpu::BufferBindingType| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("studio present"),
                entries: &[entry(0, wgpu::BufferBindingType::Uniform), entry(1, wgpu::BufferBindingType::Storage { read_only: true }), entry(2, wgpu::BufferBindingType::Storage { read_only: true })],
            });
            let params = device.create_buffer(&wgpu::BufferDescriptor { label: Some("present params"), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            Present { layout, params, pipelines: Default::default() }
        });
        if present.pipelines.contains_key(&format) {
            return;
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("present.wgsl"), source: wgpu::ShaderSource::Wgsl(include_str!("shaders/present.wgsl").into()) });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("present"), bind_group_layouts: &[Some(&present.layout)], immediate_size: 0 });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(format.into())] }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        present.pipelines.insert(format, pipeline);
    }

    /// Final with a learned denoiser: the resolved image, guided by path-following
    /// albedo and normals, goes through `denoise` (color, albedo, normal; RGBA
    /// f32, RGB read) before it is composed. The backdrop's shadow-catcher
    /// shading is denoised the same way. Returns (pixels, ms).
    pub fn finish_with(&mut self, denoise: &dyn Fn(&mut [f32], &[f32], &[f32]) -> Result<(), String>) -> (Vec<u8>, f64) {
        self.finish_with_layers(&|color, shade, albedo, normal| {
            denoise(color, albedo, normal)?;
            denoise(shade, albedo, normal)
        })
    }

    /// Denoise both noisy layers together so auxiliary prefiltering is shared.
    pub fn finish_with_layers(&mut self, denoise: &dyn Fn(&mut [f32], &mut [f32], &[f32], &[f32]) -> Result<(), String>) -> (Vec<u8>, f64) {
        self.post(0, true, Some(denoise), None)
    }

    /// Whether the current view includes the noisy studio floor.
    pub fn has_shadow_catcher(&self)->bool{self.base.backdrop[3]>0.}

    /// Actual per-pixel counts (adaptive rendering may stop before the ceiling).
    pub fn sample_counts(&self)->Vec<f32> {self.read_f32(&self.accum,u64::from(self.width)*u64::from(self.height)*16).chunks_exact(4).map(|p|p[3]).collect()}

    /// Diagnostic scene-linear beauty, including directly seen emission.
    /// RGB is premultiplied by coverage; alpha excludes the display-only void
    /// and shadow catcher. Unlike `radiance`, this is suitable for EXR export.
    pub fn linear_beauty(&self) -> Vec<f32> {
        let bytes = u64::from(self.width) * u64::from(self.height) * 16;
        let accum = self.read_f32(&self.accum, bytes);
        let emission = self.read_f32(&self.ebuf, bytes);
        let background = self.read_f32(&self.bgsum, bytes);
        accum.chunks_exact(4).zip(emission.chunks_exact(4)).zip(background.chunks_exact(4))
            .flat_map(|((a, e), b)| {
                let n = a[3].max(1.0);
                [(a[0]+e[0])/n, (a[1]+e[1])/n, (a[2]+e[2])/n, (1.0-b[3]/n).clamp(0.0,1.0)]
            }).collect()
    }

    /// Diagnostic first-hit object/layer IDs (zero is the void), not coverage.
    /// With depth of field these are the nearest sampled hits, not an ID pass
    /// that can be used to composite antialiased silhouettes.
    pub fn first_hit_ids(&self) -> Vec<u32> {
        self.read_f32(&self.gbuf, u64::from(self.width)*u64::from(self.height)*16)
            .chunks_exact(4).map(|p| p[2] as u32).collect()
    }

    /// Linear scene radiance before exposure and tone mapping.
    pub fn radiance(&mut self) -> Vec<f32> {
        self.ensure_post();
        self.ensure_post_buffers();
        let (w, h) = (self.width, self.height);
        let params = PostParams { dims: [w, h, 1, 0], k: [self.exposure, 1.6, self.output_layer.map_or(0.,|l|(l+1) as f32), (u32::from(self.output_include_void) | (u32::from(self.straight_output) << 1) | ((self.base.opts[3]&1)<<2) | (u32::from(self.quality_temporal)<<3) | (u32::from(self.base.backdrop[3]>0.)<<4)) as f32], backdrop: self.backdrop, cameras: [[0.0; 4]; 8], dof: [0.0; 4], iris: self.base.iris };
        self.queue.write_buffer(&self.post_params[0], 0, bytemuck::bytes_of(&params));
        let group = self.post_group(0, 1, 0);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.post.as_ref().unwrap().resolve);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        self.queue.submit([enc.finish()]);
        self.read_f32(&self.display[0], (w * h) as u64 * 16)
    }

    fn read_f32(&self, buffer: &wgpu::Buffer, bytes: u64) -> Vec<f32> {
        let mut slot = self.f32_readback.borrow_mut();
        let need_new = slot.as_ref().is_none_or(|(cap, _)| *cap < bytes);
        if need_new {
            let rb = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("f32 readback"),
                size: bytes.max(64),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            *slot = Some((bytes.max(64), rb));
        }
        let rb = &slot.as_ref().unwrap().1;
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(buffer, 0, rb, 0, bytes);
        self.queue.submit([enc.finish()]);
        let slice = rb.slice(..bytes);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.wait();
        let out = bytemuck::cast_slice(&slice.get_mapped_range().expect("mapped readback")).to_vec();
        rb.unmap();
        out
    }

    /// GPU time of resolve + denoise + compose + pack alone (what a viewer
    /// frame costs; it presents the result instead of reading it back).
    pub fn post_only(&mut self, passes: u32) -> f64 {
        self.post(passes, false, None, None).1
    }

    fn encode_guides(&self, enc:&mut wgpu::CommandEncoder, shutter:Option<u32>) {
        let use_rt = self.uses_hardware_rt();
        let (w,h)=(self.width,self.height);let groups=(w.div_ceil(8),h.div_ceil(8));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("aov"),
            layout: &self.aov_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: self.aov.as_entire_binding() }],
        });
        let mut p = self.base;
        p.dims = [w, h, 0, 1];
        p.caustic[3] = -(self.guide_samples.clamp(1, 64) as f32);
        p.opts = [0, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
        p.counts = [self.light_count, 6, if shutter.is_some() {2} else {1}, 64];
        p.dims[2]=shutter.unwrap_or(0);
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let trace_group = self.trace_group.clone().expect("traced before finishing");
        let aov_mask = self.specialized_cap_mask(false);
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_bind_group(0, &trace_group, &[]);
            if use_rt {
                let rt = self.rt.as_ref().unwrap();
                pass.set_pipeline(&rt.aovs[&aov_mask]);
                pass.set_bind_group(1, rt.group.as_ref(), &[]);
                pass.set_bind_group(2, &group, &[]);
            } else {
                pass.set_pipeline(self.sw.as_ref().unwrap().aovs.as_ref().unwrap());
                pass.set_bind_group(1, &group, &[]);
            }
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        }
    }
    pub fn begin_shutter(&mut self, first:bool, previous_samples:u32, salt:u32) {
        if first {self.shutter_guides=false;}
        self.samples=previous_samples;self.frame=salt.wrapping_mul(4099);self.seed_salt=salt;
    }
    pub fn end_shutter(&mut self) {self.shutter_guides=false;}
    pub fn accumulate_shutter_guides(&mut self,index:u32) {
        self.ensure_aovs(self.uses_hardware_rt());
        self.ensure_aov_buffer();
        let mut enc=self.device.create_command_encoder(&Default::default());
        self.encode_guides(&mut enc,Some(index));self.queue.submit([enc.finish()]);self.wait();self.shutter_guides=true;
    }

    #[allow(clippy::type_complexity)]
    fn post(&mut self, passes: u32, readback: bool, denoise: Option<&dyn Fn(&mut [f32], &mut [f32], &[f32], &[f32]) -> Result<(), String>>, present: Option<PresentTarget<'_>>) -> (Vec<u8>, f64) {
        let start = Instant::now();
        self.ensure_post();
        self.ensure_post_buffers();
        if readback {
            self.ensure_readback_buffer();
        }
        if denoise.is_some() && !self.shutter_guides {
            self.ensure_aovs(self.uses_hardware_rt());
            self.ensure_aov_buffer();
        }
        let mut timings=PipelineTimings {gi_history_available:self.timings.gi_history_available,sample_mean:self.timings.sample_mean,sample_p95:self.timings.sample_p95,sample_statistics_ms:self.timings.sample_statistics_ms,trace_ms:self.timings.trace_ms,photon_setup_ms:self.timings.photon_setup_ms,trace_deferred:self.timings.trace_deferred,convergence_check_ms:self.timings.convergence_check_ms,..Default::default()};
        let (w, h) = (self.width, self.height);
        if (self.live || self.quality_temporal) && self.history[0].size()<u64::from(w)*u64::from(h)*32 {
            self.history=std::array::from_fn(|_|self.device.create_buffer(&wgpu::BufferDescriptor{label:Some("live history"),size:u64::from(w)*u64::from(h)*32,usage:wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_DST,mapped_at_creation:false}));self.history_valid=false;
        }
        let groups = (w.div_ceil(8), h.div_ceil(8));
        let mut enc = self.device.create_command_encoder(&Default::default());
        let mut slot = 0;
        let live_dof = self.live && self.base.cam_pos[3] > 0.0 && (self.base.opts[3] & 1) == 0;
        let max_coc_px = (h as f32 * 0.03).clamp(16.0, 36.0);
        let dof_vec = if live_dof {
            [self.base.cam_pos[3], self.base.cam_fwd[3], max_coc_px, 1.0]
        } else {
            [0.0; 4]
        };
        let run = |enc: &mut wgpu::CommandEncoder, pipe: &wgpu::ComputePipeline, src: usize, dst: usize, step: u32, slot: &mut usize| {
            let params = PostParams { dims: [w, h, step, u32::from(self.history_valid)], k: [self.exposure, 1.6, self.output_layer.map_or(0.,|l|(l+1) as f32), (u32::from(self.output_include_void) | (u32::from(self.straight_output) << 1) | ((self.base.opts[3]&1)<<2) | (u32::from(self.quality_temporal)<<3) | (u32::from(self.base.backdrop[3]>0.)<<4)) as f32], backdrop: self.backdrop, cameras: [[self.base.cam_pos[0],self.base.cam_pos[1],self.base.cam_pos[2],self.base.ground[3]],self.base.cam_fwd,self.base.cam_right,self.base.cam_up,self.previous_camera[0],self.previous_camera[1],self.previous_camera[2],self.previous_camera[3]], dof: dof_vec, iris: self.base.iris };
            self.queue.write_buffer(&self.post_params[*slot], 0, bytemuck::bytes_of(&params));
            let group = self.post_group(*slot, src, dst);
            *slot += 1;
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        };
        // resolve → display[0]; à-trous ping-pongs; compose; pack.
        run(&mut enc, &self.post.as_ref().unwrap().resolve, 1, 0, 1, &mut slot);
        if let Some(denoise) = denoise {
            let guide_start=Instant::now();
            // Guides, then read back, denoise on the CPU and upload the result.
            if !self.shutter_guides {self.encode_guides(&mut enc,None);}
            self.queue.submit([std::mem::replace(&mut enc, self.device.create_command_encoder(&Default::default())).finish()]);
            if std::env::var_os("STUDIO_TIMINGS").is_some() {self.wait();}
            timings.guides_ms=guide_start.elapsed().as_secs_f64()*1000.;
            let read_start=Instant::now();
            let pixels = (w * h) as usize;
            let mut color = self.read_f32(&self.display[0], pixels as u64 * 16);
            let aov = self.read_f32(&self.aov, pixels as u64 * 32);
            let (mut albedo, mut normal) = (vec![0f32; pixels * 4], vec![0f32; pixels * 4]);
            let mut shade = vec![0f32; pixels * 4];
            let row_width=w as usize;
            let catcher_albedo=self.base.env_horizon[3];
            let opaque_backdrop=self.base.backdrop[3]>0.;
            crate::parallel::rows(&mut albedo,row_width*4,|y,row| {
                for (x,pixel) in row.chunks_exact_mut(4).enumerate() {
                    let i=y*row_width+x;
                    for c in 0..3 { pixel[c]=aov[i*8+c]*aov[i*8+3]; }
                    // The catcher is a diffuse receiver, rather than black
                    // artwork: keep its albedo guide through caustic denoising.
                    if opaque_backdrop && aov[i*8+3]==0. && aov[i*8+5]>0.9 {pixel[..3].fill(catcher_albedo);}
                }
            });
            crate::parallel::rows(&mut normal,row_width*4,|y,row| {
                for (x,pixel) in row.chunks_exact_mut(4).enumerate() {
                    let i=y*row_width+x;pixel.copy_from_slice(&aov[i*8+4..i*8+8]);
                }
            });
            crate::parallel::rows(&mut shade,row_width*4,|y,row| {
                for (x,pixel) in row.chunks_exact_mut(4).enumerate() {pixel[..3].fill(color[(y*row_width+x)*4+3]);}
            });
            let has_catcher = self.has_shadow_catcher();
            let aov_mask = has_catcher.then(|| {
                aov.chunks_exact(8).map(|p| p[3] > 0. || p[5] > 0.).collect::<Vec<bool>>()
            });
            drop(aov);
            timings.guide_readback_ms=read_start.elapsed().as_secs_f64()*1000.;
            let denoise_start=Instant::now();
            if let Err(e) = denoise(&mut color, &mut shade, &albedo, &normal) {
                eprintln!("denoise failed, keeping the noisy frame: {e}");
            } else {
                // Empty sky has exact unit catcher shading. Only a receiver's
                // alpha is replaced by the filtered shade; RGB stays untouched.
                if let Some(mask) = &aov_mask {
                    crate::parallel::rows(&mut color,row_width*4,|y,row| {
                        for (x,pixel) in row.chunks_exact_mut(4).enumerate() {
                            let i=y*row_width+x;
                            if mask[i] {pixel[3]=shade[i*4];}
                        }
                    });
                }
                self.queue.write_buffer(&self.display[0], 0, bytemuck::cast_slice(&color));
            }
            timings.denoise_ms=denoise_start.elapsed().as_secs_f64()*1000.;
        }
        let mut cur = 0;
        if self.live || self.quality_temporal {
            run(&mut enc, &self.post.as_ref().unwrap().temporal, cur, 1-cur, 1, &mut slot);
            cur = 1-cur;
        }
        for i in 0..passes.min(5) {
            run(&mut enc, &self.post.as_ref().unwrap().atrous, cur, 1 - cur, 1 << i, &mut slot);
            cur = 1 - cur;
        }
        run(&mut enc, &self.post.as_ref().unwrap().compose, cur, 1 - cur, 1, &mut slot);
        cur = 1 - cur;
        if live_dof {
            run(&mut enc, &self.post.as_ref().unwrap().dof, cur, 1 - cur, 1, &mut slot);
            cur = 1 - cur;
        }
        if let (Some(t), Some(p)) = (present, self.present.as_ref()) {
            let flags = u32::from(t.flip_y) | (u32::from(t.include_void) << 1);
            self.queue.write_buffer(&p.params, 0, bytemuck::cast_slice(&[w, h, t.layer.map_or(0, |l| l + 1), flags]));
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("present"),
                layout: &p.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: p.params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: self.display[cur].as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: self.gbuf.as_entire_binding() },
                ],
            });
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("studio present"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: t.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&p.pipelines[&t.format]);
                pass.set_bind_group(0, &group, &[]);
                pass.draw(0..3, 0..1);
            }
            self.queue.submit([enc.finish()]);
            self.wait();
            self.last_display=cur;
            self.advance_history();
            timings.post_ms=start.elapsed().as_secs_f64()*1000.;
            self.timings=timings;
            return (Vec::new(), timings.post_ms);
        }
        run(&mut enc, &self.post.as_ref().unwrap().pack, cur, 1 - cur, 1, &mut slot);
        if !readback {
            self.queue.submit([enc.finish()]);
            self.wait();
            self.last_display=cur;
            self.advance_history();
            timings.post_ms=start.elapsed().as_secs_f64()*1000.;
            self.timings=timings;
            return (Vec::new(), timings.post_ms);
        }
        let readback_bytes = (w * h * 4) as u64;
        enc.copy_buffer_to_buffer(&self.packed, 0, &self.readback, 0, readback_bytes);
        self.queue.submit([enc.finish()]);
        let slice = self.readback.slice(..readback_bytes);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.wait();
        let gpu_ms = start.elapsed().as_secs_f64() * 1000.0;
        let pixels = slice.get_mapped_range().expect("mapped readback").to_vec();
        self.readback.unmap();
        self.last_display=cur;
        self.advance_history();
        timings.post_ms=gpu_ms;
        self.timings=timings;
        (pixels, gpu_ms)
    }

    /// Repack a different layer from the same finished trace (no tracing/denoising).
    pub fn frame_pixels(&mut self) -> (Vec<u8>,f64) {
        let start=Instant::now();let(w,h)=(self.width,self.height);
        self.ensure_post();
        self.ensure_post_buffers();
        self.ensure_readback_buffer();
        let params=PostParams { dims:[w,h,1,0], k:[self.exposure,1.6,self.output_layer.map_or(0.,|l|(l+1) as f32),(u32::from(self.output_include_void)|(u32::from(self.straight_output)<<1)) as f32],backdrop:self.backdrop,cameras:[[0.;4];8],dof:[0.;4],iris:self.base.iris };
        self.queue.write_buffer(&self.post_params[0],0,bytemuck::bytes_of(&params));
        let group=self.post_group(0,self.last_display,1-self.last_display);
        let mut enc=self.device.create_command_encoder(&Default::default());
        {let mut pass=enc.begin_compute_pass(&Default::default());pass.set_pipeline(&self.post.as_ref().unwrap().pack);pass.set_bind_group(0,&group,&[]);pass.dispatch_workgroups(w.div_ceil(8),h.div_ceil(8),1);}
        let readback_bytes = (w * h * 4) as u64;
        enc.copy_buffer_to_buffer(&self.packed,0,&self.readback,0,readback_bytes);self.queue.submit([enc.finish()]);
        let slice=self.readback.slice(..readback_bytes);slice.map_async(wgpu::MapMode::Read,|_|{});self.wait();let bytes=slice.get_mapped_range().expect("mapped native frame").to_vec();self.readback.unmap();
        (bytes,start.elapsed().as_secs_f64()*1000.)
    }
    pub fn set_scene_bounds(&mut self,bounds:[f32;4]){if self.bounds!=bounds {self.photons_emitted=0.;}self.bounds=bounds;self.base.bounds=bounds;}
    pub fn set_precomputed_caustics(&mut self, enabled:bool) {if self.precompute_caustics!=enabled {self.photons_emitted=0.;}self.precompute_caustics=enabled;}
    pub fn set_projection(&mut self, orthographic:bool) {self.base.opts[3]=u32::from(orthographic);}
    pub fn set_clip_planes(&mut self,near:Option<f32>,far:Option<f32>) {
        if let (Some(near),Some(far))=(near,far) {
            if near.is_finite()&&far.is_finite()&&near>=0.&&far>near {
                self.base.opts[3]|=0x80000000|(near.to_bits()&0x7ffffffe);
                self.base.backdrop[3]=far*if self.base.backdrop[3]>0.{1.}else{-1.};
            }
        }
    }
    pub fn set_time_seed(&mut self, salt:u32) {self.seed_salt=salt;}
    pub fn set_straight_output(&mut self, on:bool) {self.straight_output=on;}

    fn advance_history(&mut self) {
        if self.live || self.quality_temporal || self.instant_neural {
            self.history_index = 1 - self.history_index;
            self.history_valid = true;
            self.previous_camera = [self.base.cam_pos, self.base.cam_fwd, self.base.cam_right, self.base.cam_up];
            self.previous_instance_worlds.clone_from(&self.current_instance_worlds);
        } else {
            self.history_valid = false;
        }
    }
    pub fn set_output_mask(&mut self, layer: Option<u32>, include_void: bool) {
        self.output_layer = layer;
        self.output_all_objects = false;
        self.output_include_void = include_void;
    }
    /// Output every traced object layer in one combined pass, including the
    /// void/backdrop pixels only when `include_void` is true.
    pub fn set_output_all_objects(&mut self, include_void: bool) {
        self.output_layer = None;
        self.output_all_objects = true;
        self.output_include_void = include_void;
    }
    pub fn invalidate_history(&mut self) { self.history_valid=false; self.invalidate_resampling(); }

    /// Stream texture-array layers directly to GPU without flattening all
    /// layers into a single CPU buffer or full-array staging allocation.
    pub fn set_maps_layers<T: AsRef<[u8]> + Sync>(&mut self, layers: &[T], width: u32, height: u32) {
        self.photons_emitted = 0.;
        let layer_count = layers.len() as u32;
        if layer_count == 0 {
            self.set_screen(&[0; 4], 1, 1);
            return;
        }
        let mips = if width >= 64 && height >= 64 && width % 8 == 0 && height % 8 == 0 { 4u32 } else { 1u32 };
        // Release old texture before allocating the replacement to avoid doubling GPU RAM.
        self.trace_group = None;
        self.screen = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("studio material maps"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: layer_count },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let opaque = std::sync::atomic::AtomicBool::new(true);
        let layer_bytes = (width as usize) * (height as usize) * 4;
        if mips > 1 && layers.len() > 1 {
            // Process in bounded batches so transient mip + wgpu staging stays
            // small (~16-20 MB) while saturating CPU cores across layers.
            let batch_size = std::thread::available_parallelism()
                .map_or(1, |n| n.get().min(4))
                .min(layers.len());
            for batch_start in (0..layers.len()).step_by(batch_size) {
                let batch = &layers[batch_start..(batch_start + batch_size).min(layers.len())];
                let batch_mips: Vec<Vec<(u32, u32, Vec<u8>)>> = std::thread::scope(|scope| {
                    let opaque_ref = &opaque;
                    let handles: Vec<_> = batch
                        .iter()
                        .map(|layer| {
                            let src = &layer.as_ref()[..layer_bytes];
                            scope.spawn(move || {
                                if opaque_ref.load(std::sync::atomic::Ordering::Relaxed)
                                    && !all_rgba_opaque(src)
                                {
                                    opaque_ref.store(false, std::sync::atomic::Ordering::Relaxed);
                                }
                                let mut levels = Vec::with_capacity((mips - 1) as usize);
                                let mut cur = downsample_rgba2x_serial(src, width, height);
                                let mut cw = (width / 2).max(1);
                                let mut ch = (height / 2).max(1);
                                for mip in 1..mips {
                                    if mip + 1 < mips {
                                        let next = downsample_rgba2x_serial(&cur, cw, ch);
                                        levels.push((cw, ch, cur));
                                        cur = next;
                                        cw = (cw / 2).max(1);
                                        ch = (ch / 2).max(1);
                                    } else {
                                        levels.push((cw, ch, cur));
                                        break;
                                    }
                                }
                                levels
                            })
                        })
                        .collect();
                    handles.into_iter().map(|h| h.join().expect("mip worker")).collect()
                });
                for (offset, (layer, levels)) in batch.iter().zip(batch_mips).enumerate() {
                    let l = (batch_start + offset) as u32;
                    let src = &layer.as_ref()[..layer_bytes];
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.screen,
                            mip_level: 0,
                            origin: wgpu::Origin3d { x: 0, y: 0, z: l },
                            aspect: wgpu::TextureAspect::All,
                        },
                        src,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(width * 4),
                            rows_per_image: Some(height),
                        },
                        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    );
                    for (idx, (cw, ch, data)) in levels.into_iter().enumerate() {
                        self.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &self.screen,
                                mip_level: (idx + 1) as u32,
                                origin: wgpu::Origin3d { x: 0, y: 0, z: l },
                                aspect: wgpu::TextureAspect::All,
                            },
                            &data,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(cw * 4),
                                rows_per_image: Some(ch),
                            },
                            wgpu::Extent3d { width: cw, height: ch, depth_or_array_layers: 1 },
                        );
                    }
                }
                self.queue.submit([]);
            }
        } else {
            for (l, layer) in layers.iter().enumerate() {
                let src = &layer.as_ref()[..layer_bytes];
                if opaque.load(std::sync::atomic::Ordering::Relaxed) && !all_rgba_opaque(src) {
                    opaque.store(false, std::sync::atomic::Ordering::Relaxed);
                }
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.screen,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: 0, y: 0, z: l as u32 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    src,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: Some(height),
                    },
                    wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                );
                if mips > 1 {
                    let mut cur = downsample_rgba2x(src, width, height);
                    let (mut cw, mut ch) = ((width / 2).max(1), (height / 2).max(1));
                    for mip in 1..mips {
                        self.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &self.screen,
                                mip_level: mip,
                                origin: wgpu::Origin3d { x: 0, y: 0, z: l as u32 },
                                aspect: wgpu::TextureAspect::All,
                            },
                            &cur,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(cw * 4),
                                rows_per_image: Some(ch),
                            },
                            wgpu::Extent3d { width: cw, height: ch, depth_or_array_layers: 1 },
                        );
                        if mip + 1 < mips {
                            cur = downsample_rgba2x(&cur, cw, ch);
                            cw = (cw / 2).max(1);
                            ch = (ch / 2).max(1);
                        }
                    }
                }
            }
        }
        self.maps_opaque = opaque.into_inner();
        self.base.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
        self.samples = 0;
        self.history_valid = false;
        self.invalidate_resampling();
    }

    /// Texture-array data uses the same layer indices as Rust GpuMaterial.maps.
    pub fn set_maps(&mut self, rgba:&[u8], width:u32, height:u32, layers:u32) {
        let layer_bytes = (width as usize) * (height as usize) * 4;
        if layers == 0 || layer_bytes == 0 || rgba.len() < layer_bytes * layers as usize {
            self.set_screen(&[0; 4], 1, 1);
            return;
        }
        let slices: Vec<&[u8]> = (0..layers as usize)
            .map(|l| &rgba[l * layer_bytes..(l + 1) * layer_bytes])
            .collect();
        self.set_maps_layers(&slices, width, height);
    }
    pub fn update_map(&mut self, rgba:&[u8], width:u32, height:u32, layer:u32) {
        self.photons_emitted=0.;
        self.queue.write_texture(wgpu::TexelCopyTextureInfo{texture:&self.screen,mip_level:0,origin:wgpu::Origin3d{x:0,y:0,z:layer},aspect:wgpu::TextureAspect::All},
            rgba,wgpu::TexelCopyBufferLayout{offset:0,bytes_per_row:Some(width*4),rows_per_image:Some(height)},wgpu::Extent3d{width,height,depth_or_array_layers:1});
        let mips = self.screen.mip_level_count();
        if mips > 1 {
            let mut cur = downsample_rgba2x(rgba, width, height);
            let (mut cw, mut ch) = ((width / 2).max(1), (height / 2).max(1));
            for mip in 1..mips {
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: &self.screen, mip_level: mip, origin: wgpu::Origin3d { x: 0, y: 0, z: layer }, aspect: wgpu::TextureAspect::All },
                    &cur,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(cw * 4), rows_per_image: Some(ch) },
                    wgpu::Extent3d { width: cw, height: ch, depth_or_array_layers: 1 },
                );
                if mip + 1 < mips {
                    cur = downsample_rgba2x(&cur, cw, ch);
                    cw = (cw / 2).max(1);
                    ch = (ch / 2).max(1);
                }
            }
        }
        if !all_rgba_opaque(rgba) {
            self.maps_opaque = false;
            self.base.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
        }
        self.samples=0;self.history_valid=false;self.invalidate_resampling();
    }

    /// Diagnostic: compare hardware and portable first-hit intersections.
    pub fn probe(&mut self, x:f32,y:f32)->Vec<f32> {
        let output=self.device.create_buffer(&wgpu::BufferDescriptor{label:Some("probe"),size:64,usage:wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_SRC,mapped_at_creation:false});
        let layout=self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor{label:Some("probe"),entries:&[storage(0,false)]});
        let rt=self.uses_hardware_rt();
        let base=if rt {rt_source_with_bvh()}else {TRACE_WGSL.to_string()};
        let kernel=format!(r#"
@group(2) @binding(0) var<storage,read_write> probe_out:array<vec4f>;
@compute @workgroup_size(1)
fn probe_main() {{
 seed=1u;let r=camera_ray(vec2f({x},{y}));let a=intersect(r[0],r[1],BIG,false);
 let b={portable}(r[0],r[1],ray_epsilon(),BIG,false);
 probe_out[0]=vec4f(a.t,f32(a.tri),f32(a.inst),0.);
 probe_out[1]=vec4f(b.t,f32(b.tri),f32(b.inst),0.);
 if(a.tri>=0){{let sf=surface(r[0],r[1],a);probe_out[2]=vec4f(sf.m.base.xyz,sf.m.spec.w);}}
 if(b.tri>=0){{let sf=surface(r[0],r[1],b);probe_out[3]=vec4f(sf.m.base.xyz,sf.m.spec.w);}}
}}
"#,portable=if rt {"intersect_bvh_from"}else{"intersect_from"});
        let module=self.device.create_shader_module(wgpu::ShaderModuleDescriptor{label:Some("probe"),source:wgpu::ShaderSource::Wgsl(format!("{base}\n{kernel}").into())});
        let empty=self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor{label:None,entries:&[]});
        let ray_layout=if rt {&self.rt.as_ref().unwrap().layout}else{&empty};
        let pipeline=self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor{label:Some("probe"),layout:Some(&self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor{label:None,bind_group_layouts:&[Some(&self.trace_layout),Some(ray_layout),Some(&layout)],immediate_size:0})),module:&module,entry_point:Some("probe_main"),compilation_options:Default::default(),cache:None});
        let group=self.device.create_bind_group(&wgpu::BindGroupDescriptor{label:None,layout:&layout,entries:&[wgpu::BindGroupEntry{binding:0,resource:output.as_entire_binding()}]});
        let mut p=self.base;p.dims=[self.width,self.height,1,1];p.opts[2]=self.instance_count;
        self.queue.write_buffer(&self.params,0,bytemuck::bytes_of(&p));
        let g=self.trace_group().clone();let mut enc=self.device.create_command_encoder(&Default::default());
        {let mut pass=enc.begin_compute_pass(&Default::default());pass.set_pipeline(&pipeline);pass.set_bind_group(0,&g,&[]);if rt {pass.set_bind_group(1,self.rt.as_ref().unwrap().group.as_ref(),&[]);}else{let g=self.device.create_bind_group(&wgpu::BindGroupDescriptor{label:None,layout:&empty,entries:&[]});pass.set_bind_group(1,&g,&[]);}pass.set_bind_group(2,&group,&[]);pass.dispatch_workgroups(1,1,1);}
        self.queue.submit([enc.finish()]);self.read_f32(&output,64)
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The device Studio renders on (its own, or the host's).
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }
}

/// Write RGBA8 pixels as an sRGB PNG.
pub fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    writer.write_image_data(rgba).map_err(std::io::Error::other)?;
    Ok(())
}
