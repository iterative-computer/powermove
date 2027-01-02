//! The GPU side: one path-tracing pipeline, resolve, denoise and pack.

use crate::scene::{Prepared, Scene};
use std::time::Instant;
use wgpu::util::DeviceExt;
mod resampling;
mod query;
mod edges;
mod convergence;
mod compact;
mod programs;
pub use programs::THREAD as PROGRAM_THREAD;
mod emitters;
mod glow;
mod glow_aim;
mod photon_replay;
mod share;
mod solids;
#[cfg(feature = "oidn")]
mod floor_light;
#[cfg(feature = "oidn")]
mod frame_doubt;
mod focus;
#[cfg(all(feature = "metalfx", target_os = "macos"))]
mod ink;
#[cfg(all(feature = "metalfx", target_os = "macos"))]
mod outline;
mod kept;
pub use kept::KeptMeshes;
mod mirrors;
#[cfg(any(feature = "oidn", all(feature = "metalfx", target_os = "macos")))]
mod motion;
#[cfg(feature = "oidn")]
mod window;
#[cfg(feature = "oidn")]
pub use window::FilmGuide;
mod pass_times;
#[cfg_attr(not(all(feature = "metalfx", target_os = "macos")), allow(dead_code))]
mod caustic_watch;
pub use caustic_watch::Cadence;

fn photon_replay_setting() -> Option<std::ffi::OsString> {
    std::env::var_os("STUDIO_PHOTON_REPLAY")
}
/// Reuse undisturbed light paths between exported frames. `STUDIO_PHOTON_REPLAY=0`
/// traces every path of every frame instead.
pub fn photon_replay_enabled() -> bool {
    photon_replay_setting().as_deref() != Some(std::ffi::OsStr::new("0"))
}
/// Playback traces a short map in less time than an occasional capture takes,
/// and a steady pace matters more there than the average. `1` reuses paths anyway.
pub fn photon_replay_in_previews() -> bool {
    photon_replay_setting().as_deref() == Some(std::ffi::OsStr::new("1"))
}
pub use query::SurfacePick;
#[cfg(all(feature="metalfx",target_os="macos"))]
mod metalfx;
#[cfg(feature = "oidn")]
mod oidn_zero_copy;
#[cfg(feature = "oidn")]
mod surface_grain;
#[cfg(feature = "oidn")]
pub use oidn_zero_copy::AdaptiveConfig;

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
    // World-space half-extents around bounds.xyz. Zero w disables culling.
    extent: [f32; 4],
    /// See [`Apart::words`].
    apart: [u32; 4],
    /// Where a dispatch begins: the first row of pixels for [`Area::Rows`], then
    /// the first place in the list for [`Area::Tiles`].
    part: [u32; 4],
}

/// The layers of a scene that are drawn as a picture of their own, to be laid
/// over the others: what the camera does not see of the rest. They go on
/// lighting, shading and mirroring as ever.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Apart {
    /// Bit by bit, the layers drawn over this picture. The camera sees through
    /// them to what they will hide.
    pub above: u64,
    /// Those drawn under it: where one stands in front, it cuts this picture.
    pub below: u64,
    /// The sky belongs to one of the others.
    pub without_sky: bool,
}
impl Apart {
    /// How many layers there may be.
    pub const LAYERS: usize = 63;
    fn words(self) -> [u32; 4] {
        [self.above as u32, (self.above >> 32) as u32, self.below as u32,
            (self.below >> 32) as u32 | u32::from(self.without_sky) << 31]
    }
}

/// Hashed photon grid slots (8 words each); must match trace.wgsl.
const GRID_CELLS: u64 = 1 << 19;
const CELL_BYTES: u64 = GRID_CELLS * 32;
// Keep the membership filter with the cells during clears and replay.
const FILTER_WORDS: u64 = GRID_CELLS * 2;
// See floor_index in trace.wgsl. One RGBA32F texel per floor grid cell.
const FLOOR_CACHE_BYTES: u64 = (1024 * 1024 + 512 * 512 + 256 * 256) * 16;
const PHOTON_GRID_BYTES: u64 = CELL_BYTES + FILTER_WORDS * 4;
/// Scene uploads larger than this stream through staging buffers of this size.
const UPLOAD_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// Photons traced per sample batch when caustics are on.
const PHOTONS_PER_PASS: u32 = 1 << 18;
/// Photons per submission, so that slower Macs stay well under the GPU
/// watchdog and a large map can be cancelled part-way.
const PHOTON_CHUNK: u32 = PHOTONS_PER_PASS * 8;
/// The most triangles a moving picture uploads without waiting to save memory.
const BRIEF_TRIANGLES: usize = 2_500_000;
/// How much of the photon map to trace for a frame that plays once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PhotonBudget {
    #[default]
    Complete,
    /// An eighth. Any less turns focused light visibly grainy in close-ups.
    Preview,
    /// A sixteenth, for scenes too large to play otherwise.
    Lean,
    /// A sixty-fourth, for interactive playback frames that are temporally
    /// reconstructed and guarded by the caustic visibility watch.
    Playback,
}

impl PhotonBudget {
    fn divisor(self) -> u32 {
        match self {
            Self::Complete => 1,
            Self::Preview => 8,
            Self::Lean => 16,
            Self::Playback => 64,
        }
    }
}
struct LightMotion {
    boxes: Vec<[[f32; 3]; 2]>,
    layers: Vec<bool>,
    lights: Vec<bool>,
}

/// Hardware ray tracing: the shared tracer with its `intersect` replaced by a
/// Metal ray query against an acceleration structure built from the same
/// triangles (one instance, so the primitive index is the triangle index).
const RT_WGSL: &str = r#"
@group(1) @binding(0) var tlas: acceleration_structure;

// The instance masks in gpu/solids.rs that each kind of ray meets.
const SCENE = 3u;
const CLEAR = 2u;
const SOLID_SHADOW = 4u;
const SHADOW = 12u;
const INK = 16u;
const BLOCKS = 0xffffffu;

fn intersect_from(ro: vec3f, rd: vec3f, minimum: f32, tmax: f32, any: bool) -> Hit {
  return intersect_masked(ro, rd, minimum, tmax, any, SCENE);
}
fn between(ro: vec3f, rd: vec3f, tmax: f32) -> u32 {
  var rq: ray_query;
  rayQueryInitialize(&rq, tlas, RayDesc(RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_TERMINATE_ON_FIRST_HIT, SHADOW, ray_epsilon(), tmax, ro, rd));
  rayQueryProceed(&rq);
  let x = rayQueryGetCommittedIntersection(&rq);
  if (x.kind != RAY_QUERY_INTERSECTION_TRIANGLE) { return NOTHING; }
  if (x.instance_custom_data == BLOCKS) { return SOMETHING_SOLID; }
  // Clear, but perhaps with something solid behind it.
  if (intersect_masked(ro, rd, ray_epsilon(), tmax, true, SOLID_SHADOW).tri >= 0) { return SOMETHING_SOLID; }
  return ONLY_CLEAR;
}
fn intersect_clear(ro: vec3f, rd: vec3f, tmax: f32) -> Hit {
  return intersect_masked(ro, rd, ray_epsilon(), tmax, false, CLEAR);
}
fn intersect_masked(ro: vec3f, rd: vec3f, minimum: f32, tmax: f32, any: bool, mask: u32) -> Hit {
  var h = Hit(tmax, -1, vec2f(0.0), 0u);
  if (arrayLength(&pos) < 3u || P.opts.z == 0u) { return h; }
  var rq: ray_query;
  let flags = RAY_FLAG_FORCE_OPAQUE | select(0u, RAY_FLAG_TERMINATE_ON_FIRST_HIT, any);
  rayQueryInitialize(&rq, tlas, RayDesc(flags, mask, minimum, tmax, ro, rd));
  rayQueryProceed(&rq);
  let x = rayQueryGetCommittedIntersection(&rq);
  if (x.kind != RAY_QUERY_INTERSECTION_TRIANGLE) { return h; }
  return Hit(x.t, i32(x.primitive_index + x.instance_custom_data), x.barycentrics, x.instance_index);
}
"#;

/// A kernel of Studio's own. Every read stays inside its buffer, as in any shader
/// wgpu makes. Two guards are left out: the one that counts a loop's turns, and
/// the one that asks whether each ray query was begun and stepped. Without the
/// second, Metal traces a ray with one intersector call
/// (`third_party/naga/POWERMOVE.md`).
fn own_kernel(device: &wgpu::Device, desc: wgpu::ShaderModuleDescriptor) -> wgpu::ShaderModule {
    unguarded_kernel(device, desc, false)
}

/// The same, but its rays stay queries with their guard. With intersector calls,
/// Metal's build of the preview's guides found nothing in the first few blocks of
/// every picture, where no ray is even traced.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
fn own_query_kernel(device: &wgpu::Device, desc: wgpu::ShaderModuleDescriptor) -> wgpu::ShaderModule {
    unguarded_kernel(device, desc, true)
}

fn unguarded_kernel(device: &wgpu::Device, mut desc: wgpu::ShaderModuleDescriptor, queries: bool) -> wgpu::ShaderModule {
    if let wgpu::ShaderSource::Wgsl(source) = desc.source {
        desc.source = wgpu::ShaderSource::Wgsl(rays_for(device, source));
    }
    let mut checks = wgpu::ShaderRuntimeChecks::checked();
    checks.force_loop_bounding = false;
    checks.ray_query_initialization_tracking = queries;
    // SAFETY: only Studio's fixed sources come here. Their loops all end, and
    // every ray query is begun and stepped before it is read.
    unsafe { device.create_shader_module_trusted(desc, checks) }
}

/// A source whose rays AMD's driver on Linux (Mesa's RADV, to 26.3 at least) can
/// make a program of without dying now and then. It frees what begins a query and
/// then looks at it while it writes the step after it; by then another thread may
/// have that memory. It only looks when it met the beginning before the step, so
/// there the step stands first, in a loop that comes to it in its second turn.
fn rays_for<'a>(device: &wgpu::Device, source: std::borrow::Cow<'a, str>) -> std::borrow::Cow<'a, str> {
    let info = device.adapter_info();
    if info.vendor == AMD && info.backend == wgpu::Backend::Vulkan { amd_rays(&source).into() } else { source }
}
const AMD: u32 = 0x1002;

fn amd_rays(source: &str) -> String {
    const BEGIN: &str = "  rayQueryInitialize(&rq, tlas, ";
    const STEP: &str = ");\n  rayQueryProceed(&rq);\n  let ";
    const READ: &str = " = rayQueryGetCommittedIntersection(&rq);\n";
    let mut parts = source.split(BEGIN);
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (ray, rest) = part.split_once(STEP).expect("a ray query is stepped once, where it begins");
        let (hit, rest) = rest.split_once(READ).expect("and read there");
        out += &format!(
            "  var {hit}: RayIntersection;
  var begun = false;
  loop {{
    if (begun) {{
      rayQueryProceed(&rq);
      {hit} = rayQueryGetCommittedIntersection(&rq);
      break;
    }}
    rayQueryInitialize(&rq, tlas, {ray});
    begun = true;
  }}
{rest}"
        );
    }
    out
}

const TRACE_WGSL: &str = concat!(
    include_str!("shaders/share-order.wgsl"),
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
    with_ray_queries(base)
}
/// The tracer with what only the hardware path has: queries and the
/// sampling of glowing meshes.
fn with_ray_queries(mut base: String) -> String {
    let start = base.find("// BEGIN SHADOW HOOKS").expect("shadow hooks");
    let end = base.find("// END SHADOW HOOKS").expect("shadow hooks");
    base.replace_range(start..end, "");
    let start = base.find("// BEGIN GLOW HOOKS").expect("glow hooks");
    let end = base.find("// END GLOW HOOKS").expect("glow hooks");
    base.replace_range(start..end, include_str!("shaders/glow.wgsl"));
    format!("enable wgpu_ray_query;\n{base}\n{RT_WGSL}")
}
fn rt_source_with_bvh() -> String {
    with_ray_queries(trace_source().replacen("fn intersect_from(ro: vec3f", "fn intersect_bvh_from(ro: vec3f", 1))
}

/// SDR tone mapping and display transfer shared by the GPU output paths.
pub const DISPLAY_TONE_WGSL: &str = include_str!("shaders/display-tone.wgsl");

/// Where [`Renderer::present_to`] draws one layer: premultiplied display
/// color into `view` (a render attachment of `format`), only `layer`'s
/// pixels (`None`: every object), the backdrop where `include_void`, rows
/// bottom-up when `flip_y` (GL order, as the native engine's layers are). A view
/// larger than the trace gets it enlarged.
pub struct PresentTarget<'a> {
    pub view: &'a wgpu::TextureView,
    pub format: wgpu::TextureFormat,
    pub layer: Option<u32>,
    pub include_void: bool,
    pub flip_y: bool,
}

impl PresentTarget<'_> {
    /// The uniform of present.wgsl for a trace of this size.
    fn settings(&self, width: u32, height: u32) -> [u32; 8] {
        let flags = u32::from(self.flip_y) | (u32::from(self.include_void) << 1);
        let size = self.view.texture().size();
        [width, height, self.layer.map_or(0, |l| l + 1), flags, size.width, size.height, 0, 0]
    }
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
    /// Photon-map setup included in trace_ms. Queued replay reports submission
    /// time only. Calibration always waits for the full map.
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
    /// Whether the latest MetalFX resolve could use its preceding pass.
    /// During a cold frame that pass can belong to the same frame's warmup.
    pub metalfx_history_available: bool,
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

/// The compacted pass brushed metal is traced in, and its queue.
struct AnisoSplit {
    layout: wgpu::BindGroupLayout,
    pl: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
    prepare_layout: wgpu::BindGroupLayout,
    prepare: wgpu::ComputePipeline,
    pipelines: std::collections::HashMap<(u32, u32, u32), (wgpu::ComputePipeline, wgpu::ComputePipeline)>,
    queue_buf: wgpu::Buffer,
    indirect_buf: wgpu::Buffer,
    pixel_cap: u32,
    group: wgpu::BindGroup,
    prepare_group: wgpu::BindGroup,
}

/// Pipelines and acceleration structures for hardware ray tracing.
/// Secondary pipelines (photons, aovs, resampled) and the full trace kernel
/// compile lazily on first use so cold startup only compiles what is dispatched.
struct Rt {
    floor_cache: Option<wgpu::ComputePipeline>,
    layout: wgpu::BindGroupLayout,
    module: wgpu::ShaderModule,
    pl: wgpu::PipelineLayout,
    trace: Option<wgpu::ComputePipeline>,
    trace_specialized: std::collections::HashMap<(u32, u32, u32), wgpu::ComputePipeline>,
    aniso_split: Option<AnisoSplit>,
    /// Without and with lamps in mirrors (`SPEC2_MIRRORS`).
    opaque_native: [Option<wgpu::ComputePipeline>; 2],
    #[cfg(feature = "oidn")]
    /// By what they draw: see [`Guides`].
    guides_native: [Option<wgpu::ComputePipeline>; 3],
    aovs_src: Option<(wgpu::ShaderModule, wgpu::PipelineLayout)>,
    aovs: std::collections::HashMap<Option<u32>, wgpu::ComputePipeline>,
    resampled_src: Option<(wgpu::ShaderModule, wgpu::PipelineLayout)>,
    resampled: std::collections::HashMap<(bool, u32, u32, u32, u32), wgpu::ComputePipeline>,
    photons: std::collections::HashMap<Option<u32>, wgpu::ComputePipeline>,
    /// Being made on other threads ([`programs`]).
    ahead: Vec<programs::Ahead>,
    group: Option<wgpu::BindGroup>,
    tlas: Option<wgpu::Tlas>,
    blas: Vec<wgpu::Blas>,
    /// What each of `Solids::splits` was built into: its solid and clear parts.
    parts: Vec<(solids::Split, [wgpu::Blas; 2])>,
    // The instance retains its transform, mask and custom index, but wgpu
    // keeps the referenced BLAS private. Retain just that missing index.
    instance_geometry: Vec<u32>,
}

/// How one request is traced: the pipeline and the constants that select it.
struct TraceKernel {
    mode_opt: u32,
    use_rt: bool,
    opaque_native: bool,
    native_guides: bool,
    mask: Option<u32>,
    /// Brushed metal runs in a compacted pass of its own.
    aniso_split: Option<u32>,
    caps2: u32,
    di: bool,
    gi: bool,
    glow_add: Option<wgpu::ComputePipeline>,
    /// The mask and caps of the kernel for tiles that need not aim at glowing
    /// meshes. See glow_aim.rs.
    lean: Option<(u32, u32)>,
}

impl TraceKernel {
    fn uses_reservoirs(&self) -> bool {
        self.di || self.gi
    }

    /// Discard unused DI/GI code, including its private state, at compile time.
    fn reservoir_key(&self) -> (bool, u32, u32, u32, u32) {
        let flags = u32::from(self.di) | (u32::from(self.gi) << 1);
        (self.opaque_native, self.mask.unwrap_or(u32::MAX), self.caps2, self.mode_opt, flags)
    }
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

/// What guides-native.wgsl draws.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Guides {
    All,
    /// Only the light seen directly.
    Light,
    /// Only how much of each pixel is covered.
    Cover,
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
// Only the temporal guide pipeline needs this specialization. Every potential
// occluder must be double-sided so that the first intersection is visible.
const SPEC_MAPPED_EMISSION: u32 = 1 << 29;
// Keep the usual all-shadow-casting rig free of per-ray visibility overrides.
const SPEC_SHADOWLESS_LIGHT: u32 = 1 << 30;
/// Sample glowing meshes directly (glow.wgsl). CAP_VALID never reaches a
/// specialized mask, so the same bit is free there.
const SPEC_GLOW: u32 = 1 << 31;
/// Capability bits whose presence in a specialized pipeline changes shader
/// semantics or ray budget unconditionally; cached superset pipelines must
/// match these bits exactly. All other capability bits are runtime-guarded
/// in WGSL and can safely reuse a cached superset pipeline.
pub(crate) const SPEC_EXACT_BITS: u32 = CAP_VOLUMES
    | CAP_ENVIRONMENT_MAP
    | SPEC_SHADOW_CATCHER
    | SPEC_TRANSMISSION
    | SPEC_ENV_TEX
    | SPEC_INSTANCE_COLOR
    | SPEC_ALPHA_CUTOUT
    | SPEC_MAPPED_EMISSION
    | SPEC_GLOW;

/// Runtime-guarded specialization bits that a timeline host may pre-enable
/// across a composition so layers entering/exiting never trigger synchronous
/// mid-playback Metal shader recompilation.
pub const TIMELINE_CAP_CAUSTICS: u32 = SPEC_CAUSTICS;
pub const TIMELINE_CAP_LEGACY_MAPS: u32 = SPEC_LEGACY_MAPS;
pub const TIMELINE_CAP_IMPORTED_EXT_MAPS: u32 = SPEC_IMPORTED_EXT_MAPS;
pub const TIMELINE_CAP_IMPORTED_NORMALS: u32 = SPEC_IMPORTED_NORMALS;
pub const TIMELINE_CAP_CLEARCOAT: u32 = SPEC_CLEARCOAT;
const TIMELINE_CAP_ALLOWED: u32 = TIMELINE_CAP_CAUSTICS
    | TIMELINE_CAP_LEGACY_MAPS
    | TIMELINE_CAP_IMPORTED_EXT_MAPS
    | TIMELINE_CAP_IMPORTED_NORMALS
    | TIMELINE_CAP_CLEARCOAT;

impl Rt {
    fn find_specialized_trace(&self, mask: u32, caps2: u32, mode_opt: u32) -> Option<u32> {
        if self.trace_specialized.contains_key(&(mask, caps2, mode_opt)) {
            return Some(mask);
        }
        self.trace_specialized
            .keys()
            .filter(|&&(cached, c2, mode)| {
                mode == mode_opt
                    && c2 == caps2
                    && (cached & mask) == mask
                    && (cached & SPEC_EXACT_BITS) == (mask & SPEC_EXACT_BITS)
            })
            .map(|&(cached, _, _)| cached)
            .min_by_key(|cached| cached.count_ones())
    }

    fn find_specialized_photons(&self, mask: Option<u32>) -> Option<Option<u32>> {
        if self.photons.contains_key(&mask) {
            return Some(mask);
        }
        let target = mask?;
        self.photons
            .keys()
            .filter_map(|&cached| {
                let c = cached?;
                ((c & target) == target
                    && (c & SPEC_EXACT_BITS) == (target & SPEC_EXACT_BITS))
                    .then_some(c)
            })
            .min_by_key(|c| c.count_ones())
            .map(Some)
    }
}
// Secondary compile-time specialization bits (passed via override `cap_mask2`).
const SPEC2_HAIR: u32 = 1 << 0;
const SPEC2_BEAD_BLAST: u32 = 1 << 1;
const SPEC2_HETERO_VOL: u32 = 1 << 2;
const SPEC2_LIGHT_LINKS: u32 = 1 << 3;
const SPEC2_GLOW_INLINE: u32 = 1 << 4;
const SPEC2_GLOW_CROWD: u32 = 1 << 5;
const SPEC2_GLOW_HAZE: u32 = 1 << 6;
const SPEC2_GLOWS: u32 = SPEC2_GLOW_INLINE | SPEC2_GLOW_CROWD | SPEC2_GLOW_HAZE;
/// Flat mirrors and lamps to see in them (`mirrored_lamps`, gpu/mirrors.rs).
const SPEC2_MIRRORS: u32 = 1 << 7;
// Guiding depends on this dispatch's actual sample budget and photon map,
// not just scene contents. Include it in the pipeline cache key.
const SPEC2_PATH_GUIDING: u32 = 1 << 8;
// A disabled bit proves that every caster blocks a direct ray when
// caustics are active. Unclassified pipelines default to all bits on.
const SPEC2_FILTERED_SHADOWS: u32 = 1 << 9;
// Disabled when the scene has no instanced transforms (every vertex and normal
// is already in world space with unit scale).
const SPEC2_TRANSFORMED_INSTANCES: u32 = 1 << 10;
/// The floor's light is stored ahead of the frame (gpu/floor_light.rs).
const SPEC2_STORED_FLOOR: u32 = 1 << 11;
/// Patterns, skies and shading run as programs where they are seen.
const SPEC2_LOOKS: u32 = 1 << 12;
/// Something glows brighter than white: count what of a pixel lies on it. See
/// count_rim() in trace.wgsl.
const SPEC2_GLOW_RIMS: u32 = 1 << 13;
/// All that a kernel needs to aim at glowing meshes.
const SPEC2_GLOW_ANY: u32 = SPEC2_GLOW_INLINE | SPEC2_GLOW_CROWD | SPEC2_GLOW_HAZE | SPEC2_GLOW_RIMS;

/// Rays a pixel a frame takes beyond the `done` it has had, on average, if each
/// gets this `share` of its wish. `more`: see [`Renderer::ask_for_rays`].
#[cfg(feature = "oidn")]
fn extra_rays(more: &[f64], done: u32, most: u32, share: f64) -> f64 {
    more.iter().enumerate().map(|(k, n)| {
        let wish = f64::from(done) * 2f64.powi(k as i32) * std::f64::consts::SQRT_2;
        (n - more.get(k + 1).unwrap_or(&0.)) * ((wish * share).min(f64::from(most)) - f64::from(done)).max(0.)
    }).sum()
}

/// The share of its wish each pixel can have for the frame to take no more than
/// `left` rays a pixel. They then still go where they help the most.
#[cfg(feature = "oidn")]
fn fit_rays(more: &[f64], done: u32, most: u32, left: f64) -> f32 {
    if extra_rays(more, done, most, 1.) <= left { return 1.; }
    let (mut low, mut high) = (0f64, 1f64);
    for _ in 0..20 {
        let middle = (low + high) / 2.;
        if extra_rays(more, done, most, middle) > left { high = middle; } else { low = middle; }
    }
    low.max(1e-4) as f32
}

fn final_shadow_mask(mask: u32, caps2: u32, mode: u32, mapped: bool) -> u32 {
    if mode == 0 && mapped && mask & CAP_TEXTURE_COLOR_ALPHA == 0
        && caps2 & (SPEC2_HAIR | SPEC2_FILTERED_SHADOWS) == 0
    {
        mask & !CAP_COMPLEX_SHADOWS
    } else {
        mask
    }
}

fn compute_scene_caps2(scene: &Scene, prepared: &Prepared) -> u32 {
    let mut caps2 = 0u32;
    for m in &prepared.materials {
        let proc = m.policy[3] as u32;
        // Only plain, unmapped glass safely above the shader's 0.5
        // threshold qualifies. Keep the fallback near the f32 boundary.
        let flags = m.policy[1] as u32;
        let hard_glass = m.spec[3] * (1. - m.base[3]) > 0.50001
            && proc == 0 && m.imported[5][3] <= 0.5
            && m.maps[2] < 0. && m.maps2[1] < 0.;
        if flags & 1 == 0 || flags & 16 != 0 || m.extra[2] < 1. || m.policy[2] > 0.
            || proc == 7 || (m.spec[3] > 0. && !hard_glass)
        {
            caps2 |= SPEC2_FILTERED_SHADOWS;
        }
        if proc == 7 {
            caps2 |= SPEC2_HAIR;
        } else if proc == 8 {
            caps2 |= SPEC2_BEAD_BLAST;
        }
        if m.imported[5][3] <= 0.5 && (m.imported[1][0] > 0. || m.imported[1][1] > 0.) {
            caps2 |= SPEC2_LOOKS;
        }
    }
    if scene.world.hdri.as_ref().is_some_and(|m| m.program > 0) {
        caps2 |= SPEC2_LOOKS;
    }
    if scene.world.volume_noise.iter().any(|n| {
        (n.noise_scale > 0.0 && n.noise_amp > 0.0) || n.edge_softness > 0.0 || n.emission > 0.0
    }) || scene.world.volume_grids.iter().any(Option::is_some)
    {
        caps2 |= SPEC2_HETERO_VOL;
    }
    if !prepared.lights.is_empty()
        && scene.world.light_link_masks.iter().any(|&m| (m & 0x00ff_ffff) != 0)
    {
        caps2 |= SPEC2_LIGHT_LINKS;
    }
    if prepared.instancing.is_some() {
        caps2 |= SPEC2_TRANSFORMED_INSTANCES;
    }
    caps2
}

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
const EMITTER_BOUNDS: u32 = 1 << 14;
const LEAN_PATHS: u32 = 1 << 15;
const PATH_GUIDING: u32 = 1 << 16;
#[cfg_attr(not(feature = "oidn"), allow(dead_code))]
pub(super) const FAST_ADAPTIVE: u32 = 1 << 17;
/// See [`Renderer::rays_mean`]. For a High still of a room that asks for too much.
pub const HIGH_MEAN: f32 = 768.;
/// See [`Renderer::rays_free`]. By its first 32, a living room under lamps asks for 1270
/// and a classroom for 2060, for which it took longer than ten minutes.
pub const HIGH_FREE: f32 = 1600.;
/// Each frame looks at places of its own within a pixel. See frame_shift().
const OWN_PLACES: u32 = 1 << 18;
/// A finished still: light goes as deep into glass as in a video's frames.
const DEEP_GLASS: u32 = 1 << 19;
/// See has_its_share() in compact.wgsl.
const WHOLE_PATHS: u32 = 1 << 21;
const GUIDE_GRID_BYTES: u64 = 16384 * 16 * 4;
/// The largest rig trace.wgsl weighs in full at a visible surface.
const RIG_LIGHTS: u32 = 32;
const PARAMS_RING_SLOTS: usize = 32;
const PARAMS_STRIDE: u64 = 512;
const _: () = assert!(std::mem::size_of::<Params>() as u64 <= PARAMS_STRIDE);

/// What of the picture a tracing pass draws.
#[derive(Clone, Copy)]
enum Area<'a> {
    All,
    /// The tiles that refine.wgsl listed: its count, then the indirect arguments.
    Listed(&'a wgpu::Buffer),
    /// This many rows of tiles, from the one in [`Params::part`] on.
    Rows(u32),
    /// This many of the tiles that refine.wgsl listed, from the one in
    /// [`Params::part`] on.
    Tiles(u32),
}

fn dispatch_tiles(pass: &mut wgpu::ComputePass<'_>, w: u32, h: u32, area: Area<'_>) {
    match area {
        Area::All => pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1),
        Area::Listed(args) => pass.dispatch_workgroups_indirect(args, 4),
        Area::Rows(rows) => pass.dispatch_workgroups(w.div_ceil(8), rows, 1),
        Area::Tiles(tiles) => pass.dispatch_workgroups(tiles, 1, 1),
    }
}

fn all_rgba_opaque(rgba: &[u8]) -> bool {
    // Check 16 pixels per branch. A single clear alpha bit in any group
    // survives the AND, while the mask discards all three color channels.
    const ALPHA: u128 = 0xff00_0000_ff00_0000_ff00_0000_ff00_0000;
    let mut chunks = rgba.chunks_exact(64);
    for chunk in &mut chunks {
        let mut bits = u128::MAX;
        for group in chunk.chunks_exact(16) {
            bits &= u128::from_le_bytes(group.try_into().unwrap());
        }
        if bits & ALPHA != ALPHA {
            return false;
        }
    }
    chunks.remainder().chunks_exact(4).all(|p| p[3] == 255)
}

// Leave small levels on the calling thread. Each additional worker should
// process at least half a MiB of output to amortize its startup.
const DOWNSAMPLE_PARALLEL_MIN_PIXELS: usize = 2 * MIP_PIXELS_PER_WORKER;
const MIP_PIXELS_PER_WORKER: usize = 131_072;

#[inline]
fn mip_channel(top: &[u8], bottom: &[u8], c: usize) -> u8 {
    let sum = top[c] as u16 + top[c + 4] as u16 + bottom[c] as u16 + bottom[c + 4] as u16;
    ((sum + 2) >> 2) as u8
}

fn mip_rows(src: &[u8], w: usize, dst: &mut [u8]) {
    for (rows, row) in src.chunks_exact(w * 8).zip(dst.chunks_exact_mut(w / 2 * 4)) {
        // An odd final column is skipped in each row, never paired across rows.
        let (a, b) = rows.split_at(w * 4);
        // Filter four RGBA outputs at once, then handle any remaining pixel pairs.
        let (top, top_tail) = a.as_chunks::<32>();
        let (bottom, bottom_tail) = b.as_chunks::<32>();
        let (groups, tail) = row.as_chunks_mut::<16>();
        for ((u, v), px) in top.iter().zip(bottom).zip(groups) {
            *px = std::array::from_fn(|i| {
                let c = i / 4 * 8 + i % 4;
                mip_channel(u, v, c)
            });
        }
        let top = top_tail.as_chunks::<8>().0;
        let bottom = bottom_tail.as_chunks::<8>().0;
        for ((u, v), px) in top.iter().zip(bottom).zip(tail.as_chunks_mut::<4>().0) {
            *px = std::array::from_fn(|c| mip_channel(u, v, c));
        }
    }
}

fn downsample_rgba2x_serial(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut dst = vec![0u8; (w / 2).max(1) as usize * (h / 2).max(1) as usize * 4];
    if w == 1 && h == 1 {
        dst.copy_from_slice(&src[..4]);
    } else if w == 1 || h == 1 {
        // Duplicating the sole row or column reduces to a rounded pair average.
        for (pair, px) in src
            .as_chunks::<8>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<4>().0)
        {
            for c in 0..4 {
                px[c] = ((pair[c] as u16 + pair[c + 4] as u16 + 1) >> 1) as u8;
            }
        }
    } else {
        mip_rows(src, w as usize, &mut dst);
    }
    dst
}

fn downsample_rgba2x(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (nw, nh) = ((w / 2) as usize, (h / 2) as usize);
    if nw * nh < DOWNSAMPLE_PARALLEL_MIN_PIXELS || nh < 2 {
        return downsample_rgba2x_serial(src, w, h);
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get().min(8))
        .min(nw * nh / MIP_PIXELS_PER_WORKER);
    let rows = nh.div_ceil(workers);
    let mut dst = vec![0u8; nw * nh * 4];
    let (first, rest) = dst.split_at_mut(rows * nw * 4);
    std::thread::scope(|scope| {
        for (i, stripe) in rest.chunks_mut(rows * nw * 4).enumerate() {
            let start = (i + 1) * rows * w as usize * 8;
            scope.spawn(move || mip_rows(&src[start..], w as usize, stripe));
        }
        mip_rows(src, w as usize, first);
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
            && m.policy[3] != 5.0
            && m.policy[3] != 7.0;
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
    compute_scene_caps_cached(prepared, light_count, instance_count, None, None, &mut Vec::new())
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
    coverage_layers: &mut Vec<usize>,
) -> u32 {
    coverage_layers.clear();
    let mut caps = CAP_VALID;
    let inst_base = 4 * light_count as usize;
    // Match the actual uploaded light rows, even when an edit changes a
    // light's kind without changing the number of lights or the geometry.
    if let Some(rows) = prepared.sdata.get(..inst_base) {
        for light in rows.chunks_exact(4) {
            if light[0][3] != 0. {
                caps |= SPEC_NON_PANEL_LIGHT;
            }
            if light[1][3] < 0. {
                caps |= SPEC_SHADOWLESS_LIGHT;
            }
        }
    } else {
        caps |= SPEC_NON_PANEL_LIGHT | SPEC_SHADOWLESS_LIGHT;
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
        && prepared.sdata[world_base][1] >= 1.0
        && (prepared.sdata[world_base + 2][3] > 0.0 || prepared.sdata[world_base + 4][1] > 0.0)
    {
        caps |= CAP_VOLUMES;
    }
    if let Some(header) = prepared.sdata.get(world_base)
        && header[0] == 735031.0 && header[1] >= 1.0 && header[2] * header[3] > 0.0
    {
        caps |= CAP_ENVIRONMENT_MAP;
    }
    let mut check_vertex_alpha = false;
    let mut all_two_sided = true;
    for (mi, m) in prepared.materials.iter().enumerate() {
        if let Some(counts) = material_tri_counts
            && counts.get(mi).copied().unwrap_or(1) == 0
        {
            continue;
        }
        let flags = m.policy[1] as u32;
        all_two_sided &= flags & 4 != 0;
        if m.imported[5][3] > 0.5
            && m.physical_maps[1].info[0] >= 0.
            && m.emit[..3].iter().any(|&v| v > 0.)
            && m.spec[1] == 0.
            && m.layers[0] == 0.
            && flags & 16 == 0
        {
            caps |= SPEC_MAPPED_EMISSION;
        }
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
        // Only the base-color slot contributes texture alpha to coverage.
        // The alpha channel of e.g. a normal or emissive map is unrelated.
        // Track both bindings conservatively if a material mirrors glTF data.
        let physical = m.physical_maps[0].info[0];
        if m.maps[0] >= 0.0 {
            coverage_layers.push(m.maps[0] as usize);
        }
        if m.imported[5][3] > 0.5 && physical >= 0.0 && physical != m.maps[0] {
            coverage_layers.push(physical as usize);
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
            if m.policy[3] == 7.0 {
                caps |= SPEC_ANISO;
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
        if m.max_transmission() > 0.0 {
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
    if !coverage_layers.is_empty() {
        coverage_layers.sort_unstable();
        coverage_layers.dedup();
        caps |= CAP_TEXTURE_COLOR_ALPHA;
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
    if !all_two_sided {
        caps &= !SPEC_MAPPED_EMISSION;
    }
    caps
}

// An instanced upload stores prototype-local vertices. Only the root of
// the top-level BVH describes the current world-space photon target.
// Derive the photon target and the conservative shadow box in one scan.
// Instanced scenes require a world-space root, never prototype bounds.
fn scene_bounds(scene: &Prepared, instanced: bool) -> ([f32; 4], [f32; 4]) {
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
        return ([0., 0., 0., 3f32.sqrt()], [0.; 4]);
    }
    let centre = |k: usize| (lo[k] + hi[k]) * 0.5;
    let diagonal = ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2)
        + (hi[2] - lo[2]).powi(2)).sqrt();
    let target = [centre(0), centre(1), centre(2), diagonal.max(1e-3) * 0.5];
    let half = |i: usize| (hi[i] - target[i]).max(target[i] - lo[i]);
    let extent = if (instanced && scene.nodes.is_empty()) || !target.iter().all(|v| v.is_finite()) {
        [0.; 4]
    } else {
        [half(0), half(1), half(2), 1.]
    };
    (target, extent)
}

#[cfg(test)]
mod amd_rays_tests {
    /// Every source that asks for a ray can be written the way AMD's driver
    /// needs it, with the step of each query before its beginning.
    #[test]
    fn every_ray_is_stepped_before_it_begins() {
        for source in [
            super::rt_source(),
            super::rt_source_with_bvh(),
            include_str!("shaders/guides-native.wgsl").into(),
            include_str!("shaders/window-guide.wgsl").into(),
            include_str!("shaders/oidn-motion.wgsl").into(),
        ] {
            let count = |source: &str, what: &str| source.matches(what).count();
            let rays = count(&source, "rayQueryInitialize(");
            let written = super::amd_rays(&source);
            assert!(rays > 0);
            assert_eq!(count(&source, "rayQueryProceed("), rays);
            for what in ["rayQueryInitialize(", "rayQueryProceed(", "rayQueryGetCommittedIntersection("] {
                assert_eq!(count(&written, what), rays);
            }
            for ray in written.split("  loop {\n    if (begun) {\n").skip(1) {
                assert!(ray.find("rayQueryProceed(") < ray.find("rayQueryInitialize("));
            }
            assert_eq!(count(&written, "  loop {\n    if (begun) {\n"), rays);
        }
        assert_eq!(super::amd_rays("fn nothing() {}"), "fn nothing() {}");
    }
}

#[cfg(test)]
mod native_shadow_tests {
    use super::*;

    #[test]
    fn streamed_map_stays_fixed_across_light_tree_edits_and_respects_device_limits() {
        use crate::environment::light_distribution_rows;
        let pixels = [crate::math::Vec3::ZERO; 8];
        let mut layout = None;
        for n in [0, 1, 7, 8, 9, 32] {
            let prefix = n * 4 + 9;
            let mut header = [[0.; 4]; 6];
            header[1][3] = 6.;
            // 8 pixels, 8 sampling rows and one volume (4 rows per volume).
            header[4] = [22., 1., 26., if n > 8 { (26 + n) as f32 } else { 0. }];
            let tail = vec![[0.; 4]; 12 + light_distribution_rows(n)];
            let mut upload = WorldUpload { header, pixels: &pixels, tail: &tail };
            let compact = upload.stream_rows(prefix);
            assert_eq!(upload.reserve_lights(prefix, n, compact), compact);
            assert_eq!(upload.header, header);

            let reserved = upload.reserve_lights(prefix, n, usize::MAX);
            let offsets = upload.header[4];
            let absolute = (prefix + upload.header[1][3] as usize,
                prefix + offsets[0] as usize, prefix + offsets[2] as usize, reserved);
            assert_eq!(*layout.get_or_insert(absolute), absolute);
            assert_eq!(absolute.1, absolute.0 + 16);
            assert_eq!(absolute.2, absolute.1 + 4);
            assert_eq!(reserved, absolute.2 + light_distribution_rows(32));
            assert_eq!(offsets[3], if n > 8 { offsets[2] + n as f32 } else { 0. });
        }
    }

    #[test]
    fn queued_world_edits_overwrite_prefix_header_and_tail_in_order() {
        let Ok(r) = Renderer::new(16, 16) else { return };
        let dst = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16 * 12,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        for value in [1., 2., 3.] {
            let upload = WorldUpload {
                header: [[value * 2.; 4]; 6],
                pixels: &[],
                tail: &[[value * 3.; 4]; 3],
            };
            Renderer::write_world_upload_into(
                &r.device, &r.queue, &dst, &[[value; 4]; 3], upload,
            );
        }
        assert_eq!(r.read_f32(&dst, 16 * 12), [&[3.; 12][..], &[6.; 24], &[9.; 12]].concat());
    }

    #[test]
    fn large_scene_uploads_arrive_whole_across_staging_buffers() {
        let Ok(r) = Renderer::new(16, 16) else { return };
        for len in [UPLOAD_CHUNK_BYTES, UPLOAD_CHUNK_BYTES + 4, UPLOAD_CHUNK_BYTES * 3 + 20] {
            let data: Vec<u32> = (0..len as u32 / 4).map(|i| i.wrapping_mul(2654435761) >> 9).collect();
            let dst = Renderer::create_scene_buffer(
                &r.device, &r.queue, "test", bytemuck::cast_slice(&data), wgpu::BufferUsages::COPY_SRC,
            );
            let bits = |r: &Renderer| r.read_f32(&dst, len as u64).iter().map(|v| v.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&r), data);
            let edited: Vec<u32> = data.iter().map(|v| v ^ 1).collect();
            r.write_buffer_chunked(&dst, bytemuck::cast_slice(&edited));
            assert_eq!(bits(&r), edited);
        }
    }

    /// Out of focus, a screen is as noisy as anything else the lens spreads.
    #[test]
    fn a_still_filters_the_light_of_a_blurred_screen() {
        use crate::{math::{Vec3, v3}, scene::{Camera, Material, Object}};
        let Ok(mut r) = Renderer::new(16, 16) else { return };
        let mut mesh = crate::mesh::Mesh::default();
        mesh.positions = [(-9., -9.), (9., -9.), (9., 9.), (-9., 9.)].map(|(x, y)| v3(x, y, 0.)).into();
        mesh.normals = vec![v3(0., 0., 1.); 4];
        mesh.uvs = vec![[0.5; 2]; 4];
        mesh.indices = vec![[0, 1, 2], [0, 2, 3]];
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.meters_per_unit = 1.;
        scene.shadow_catcher = false;
        scene.lights.clear();
        scene.world = Default::default();
        scene.environment = (Vec3::ZERO, Vec3::ZERO);
        scene.materials = vec![Material::dielectric(Vec3::ZERO, 1.)];
        scene.materials[0].emission = Vec3::splat(0.5);
        scene.objects = vec![Object { mesh, material: 0 }];
        // What the denoiser gets to see of it, and what it does not.
        let mut light = |focus: f32| {
            scene.camera = Camera::lens(v3(0., 0., 3.), Vec3::ZERO, 50., 0.1);
            scene.camera.focus = Some(v3(0., 0., 3. - focus));
            r.set_scene(&scene, &scene.prepare());
            r.trace(16, 1, true, 64);
            let bytes = 16 * 16 * 16;
            [&r.accum, &r.ebuf].map(|b| r.read_f32(b, bytes)[4 * 136] / 16.)
        };
        let [seen, kept] = light(3.);
        assert!(seen < 1e-3 && (kept - 0.5).abs() < 0.05, "in focus: {seen} and {kept}");
        let [seen, kept] = light(1.);
        assert!(kept < 1e-3 && (seen - 0.5).abs() < 0.05, "out of focus: {seen} and {kept}");
    }

    /// Shadow rays meet the solid and the clear triangles of one mesh apart.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_mesh_shades_only_behind_its_solid_part() {
        use crate::{math::{Vec3, v3}, scene::{Camera, GpuLight, Material, Object}, scatter::Instance};
        let Ok(mut r) = Renderer::new(32, 32) else { return };
        // A sheet of squares, large enough to be split.
        let sheet = |z: f32, squares: u32, material| {
            let mut mesh = crate::mesh::Mesh::default();
            for y in 0..=squares {
                for x in 0..=squares {
                    let at = |i: u32| 18. * i as f32 / squares as f32 - 9.;
                    mesh.positions.push(v3(at(x), at(y), z));
                    mesh.normals.push(v3(0., 0., 1.));
                    mesh.uvs.push([0.5; 2]);
                }
            }
            for y in 0..squares {
                for x in 0..squares {
                    let i = y * (squares + 1) + x;
                    mesh.indices.push([i, i + 1, i + squares + 2]);
                    mesh.indices.push([i, i + squares + 2, i + squares + 1]);
                }
            }
            Object { mesh, material }
        };
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.camera = Camera::lens(v3(0., 0., 3.), Vec3::ZERO, 50., 0.);
        scene.shadow_catcher = false;
        scene.lights.clear();
        scene.world = Default::default();
        scene.environment = (Vec3::ZERO, Vec3::ZERO);
        scene.extra_lights = vec![GpuLight::sun(v3(0., 0., 1.), 0.01, Vec3::splat(3000.))];
        scene.materials = vec![Material::dielectric(Vec3::splat(0.7), 1.); 3];
        // The second hangs behind the camera, between the wall and the sun.
        scene.objects = vec![sheet(0., 1, 0), sheet(5., 24, 1)];
        scene.instances = (0..2).map(|object| Instance { object, ..Default::default() }).collect();
        let mut prepared = scene.prepare();
        prepared.materials[2].maps[0] = 0.;
        // Its right half is printed.
        for i in 0..prepared.tris.len() {
            let x: f32 = prepared.positions[3 * i..3 * i + 3].iter().map(|p| p[0]).sum();
            if prepared.tris[i].uv2m[2] == 1. && x > 0. { prepared.tris[i].uv2m[2] = 2.; }
        }
        r.set_maps_layers(&[&[255u8; 4]], 1, 1);
        let i = prepared.instancing.as_ref().unwrap();
        r.set_instanced_scene(&scene, &prepared, &i.geometries, &i.placements, i.top_nodes, true);
        if !r.uses_hardware_rt() { return; }
        r.caustics = false;
        let mut wall = |alpha: u8| {
            r.update_map(&[255, 255, 255, alpha], 1, 1, 0);
            r.trace(4, 1, true, 64);
            let light = r.linear_beauty();
            let parts = r.rt.as_ref().unwrap().parts.len();
            ([6, 25].map(|x| light[(16 * 32 + x) * 4]), parts)
        };
        let ([left, right], parts) = wall(255);
        assert!(left < 1e-3 && right < 1e-3 && parts == 0, "solid: {left} {right}, {parts} split");
        let ([left, right], parts) = wall(0);
        assert!(left < 1e-3 && right > 0.05 && parts == 1, "half clear: {left} {right}, {parts} split");
        let ([left, right], parts) = wall(255);
        assert!(left < 1e-3 && right < 1e-3 && parts == 0, "solid again: {left} {right}, {parts} split");
    }

    #[test]
    fn triangles_without_area_leave_no_holes_beside_them() {
        // Metal loses some triangles that lie next to one without area in the
        // list, as at the poles of a sphere or where a bevel ends in a point.
        use crate::{math::{Vec3, v3}, scatter::Instance, scene::{Camera, Material, Object}};
        let Ok(mut r) = Renderer::new(256, 256) else { return };
        if !r.hardware_rt { return; }
        const CELLS: u32 = 24;
        let mut random = 1u32;
        let mut pick = |n: u32| {
            random = random.wrapping_mul(747796405).wrapping_add(2891336453);
            (random >> 16) % n
        };
        // Squares of four triangles around a point, and empty ones among them.
        let mut mesh = crate::mesh::Mesh::default();
        for cell in 0..CELLS * CELLS {
            let at = |x: f32, y: f32| v3((cell % CELLS) as f32 + x, (cell / CELLS) as f32 + y, 0.) * (4. / CELLS as f32) - v3(2., 2., 0.);
            let base = mesh.positions.len() as u32;
            for (x, y) in [(0.5, 0.5), (0., 0.), (1., 0.), (1., 1.), (0., 1.)] {
                mesh.positions.push(at(x, y));
                mesh.normals.push(v3(0., 0., 1.));
                mesh.uvs.push([0.5; 2]);
            }
            for side in 0..4 {
                let turned = |[a, b, c]: [u32; 3], by| [[a, b, c], [b, c, a], [c, a, b]][by as usize].map(|i| base + i);
                let (near, far) = (1 + side, 1 + (side + 1) % 4);
                for _ in 0..pick(3) {
                    let empty = [[0, far, 0], [near, near, 0], [0, 0, far], [near, far, far]][pick(4) as usize];
                    mesh.indices.push(turned(empty, pick(3)));
                }
                mesh.indices.push(turned([0, near, far], pick(3)));
            }
        }
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.camera = Camera::lens(v3(0., 0., 3.), Vec3::ZERO, 50., 0.);
        scene.shadow_catcher = false;
        scene.lights.clear();
        scene.world = Default::default();
        scene.environment = (Vec3::splat(1.), Vec3::splat(1.));
        scene.materials = vec![Material::dielectric(Vec3::splat(0.7), 1.)];
        scene.objects = vec![Object { mesh, material: 0 }];
        for placed in [false, true] {
            if placed { scene.instances = vec![Instance::default()]; }
            let prepared = scene.prepare();
            match &prepared.instancing {
                Some(i) => r.set_instanced_scene(&scene, &prepared, &i.geometries, &i.placements, i.top_nodes, true),
                None => r.set_scene(&scene, &prepared),
            }
            assert!(r.uses_hardware_rt());
            r.trace(1, 1, true, 64);
            let dark = r.linear_beauty().chunks_exact(4).filter(|c| c[0] < 0.2).count();
            assert!(dark == 0, "{dark} of 65536 pixels show a hole (placed: {placed})");
        }
    }

    #[test]
    fn lighting_edits_reuse_only_identical_acceleration_inputs() {
        let Ok(mut r) = Renderer::new(64, 48) else { return };
        if !r.hardware_rt { return; }
        let mut s = crate::scene::preset("hero", "blue", 0.).unwrap();
        s.instances = (0..s.objects.len())
            .map(|object| crate::scatter::Instance { object, ..Default::default() })
            .collect();
        let group = |r: &Renderer| r.rt.as_ref().unwrap().group.clone().unwrap();
        let upload = |r: &mut Renderer, s: &Scene, rebuild| {
            let p = s.prepare();
            let i = p.instancing.as_ref().unwrap();
            r.set_instanced_scene(s, &p, &i.geometries, &i.placements, i.top_nodes, rebuild);
            r.trace(2, 3, true, 64);
            r.radiance()
        };
        let before = upload(&mut r, &s, true);
        let original = group(&r);
        for light in &mut s.lights {
            light.radiance = light.radiance * 0.25;
        }
        let edited = upload(&mut r, &s, false);
        assert_eq!(original, group(&r));
        assert_ne!(before, edited);
        assert_eq!(edited, upload(&mut r, &s, true));
        assert_ne!(original, group(&r));
        let rebuilt = group(&r);
        s.instances[0].position.x += 3.;
        let moved = upload(&mut r, &s, false);
        assert_ne!(rebuilt, group(&r));
        assert_eq!(moved, upload(&mut r, &s, true));

        let mut p = s.prepare();
        let i = p.instancing.as_mut().unwrap();
        let before = group(&r);
        i.placements[0].triangle_offset ^= 1;
        r.build_instanced_rt(&i.geometries, &i.placements, false);
        assert_ne!(before, group(&r));
        if i.geometries.len() > 1 {
            let before = group(&r);
            i.placements[0].geometry = (i.placements[0].geometry + 1) % i.geometries.len();
            r.build_instanced_rt(&i.geometries, &i.placements, false);
            assert_ne!(before, group(&r));
        }
    }

    #[test]
    fn neural_glossy_edges_keep_the_requested_exposure_weights() {
        use crate::{
            math::Vec3,
            mesh,
            scene::{Camera, Material, Object},
        };
        let Ok(mut r) = Renderer::new(80, 64) else {
            return;
        };
        r.resampled_gi = false;
        r.resampled_lighting = false;
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.shadow_catcher = false;
        scene.camera = Camera::lens(crate::math::v3(0., 0., 5.), Vec3::ZERO, 32., 0.);
        scene.materials = vec![Material::metal(Vec3::splat(0.9), 0.35)];
        scene.objects = vec![Object {
            mesh: mesh::sphere(Vec3::ZERO, 1., 24, 48),
            material: 0,
        }];
        scene.materials[0].emission = Vec3::splat(0.125);
        scene.lights.clear();
        scene.environment = (Vec3::splat(0.5), Vec3::splat(0.5));
        r.set_scene(&scene, &scene.prepare());
        let render = |r: &mut Renderer, frame, rays| {
            r.frame = frame;
            r.trace_instant_neural(rays, 3, 64, true);
            (r.linear_beauty(), r.sample_counts())
        };
        // A metallic hit takes at least four paths even for a two-ray batch.
        // Those paths all share one subpixel position, so the second jitter
        // still accounts for one third of a six-ray exposure.
        let mut edges = 0;
        for samples in [5u32, 6, 7, 8, 9, 10, 13] {
            let mut expected = vec![0.; 80 * 64 * 4];
            let mut counts = vec![0.; 80 * 64];
            for batch in 0..samples.div_ceil(4) {
                let requested = (samples - 4 * batch).min(4);
                let (single, rays) = render(&mut r, batch, requested);
                for (i, &n) in rays.iter().enumerate() {
                    let alpha = 4 * i + 3;
                    if batch > 0
                        && n > requested as f32
                        && single[alpha] > 0.
                        && expected[alpha] == 0.
                    {
                        edges += 1;
                    }
                    counts[i] += n;
                }
                for (sum, channel) in expected.iter_mut().zip(single) {
                    *sum += channel * (requested as f32 / samples as f32);
                }
            }
            let (actual, rays) = render(&mut r, 0, samples);
            assert!(
                rays == counts,
                "sample counts changed for {samples} samples"
            );
            let mut err = [0.0_f32; 4];
            for (i, (&a, &b)) in actual.iter().zip(&expected).enumerate() {
                assert!(a.is_finite() && b.is_finite());
                err[i % 4] = err[i % 4].max((a - b).abs());
            }
            assert!(
                err.iter().all(|&delta| delta < 1e-5),
                "{samples} samples, RGBA errors {err:?}"
            );
        }
        assert!(
            edges > 0,
            "expected a silhouette crossing a jitter position"
        );
    }

    #[test]
    fn disabling_the_floor_matches_an_unreachable_plane_and_restores_shadows() {
        let Ok(mut r) = Renderer::new(64, 48) else { return };
        if !r.hardware_rt { return; }
        r.resampled_gi = false;
        r.resampled_lighting = false;
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        r.set_scene(&scene, &scene.prepare());
        let render = |r: &mut Renderer| {
            r.frame = 0;
            r.trace_instant_neural(4, 5, 64, true);
            r.radiance()
        };
        let floor = render(&mut r);
        // The analytic floor is one-sided. Moving it above all ray origins
        // keeps the full shader enabled while making the floor unreachable.
        r.base.ground[3] = 1e6;
        assert_ne!(r.specialized_cap_mask(false).unwrap() & SPEC_SHADOW_CATCHER, 0);
        let unreachable = render(&mut r);
        scene.shadow_catcher = false;
        r.set_camera(&scene);
        assert_eq!(r.specialized_cap_mask(false).unwrap() & SPEC_SHADOW_CATCHER, 0);
        let off = render(&mut r);
        assert!(off.chunks_exact(4).any(|p| p[0] > 0.1));
        let same = |a: &[f32], b: &[f32]| {
            a.len() == b.len() && a.chunks_exact(4).zip(b.chunks_exact(4)).all(|(x, y)| {
                (0..3).all(|i| (x[i] - y[i]).abs() <= 1e-4 * y[i].abs().max(1.))
            })
        };
        assert!(same(&off, &unreachable));
        assert!(!same(&off, &floor));
        scene.shadow_catcher = true;
        r.set_camera(&scene);
        assert!(same(&floor, &render(&mut r)));
    }

    #[test]
    fn mapped_emission_needs_an_active_texture_and_two_sided_occluders() {
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap().prepare();
        for m in &mut scene.materials {
            m.policy[1] = 7.;
            m.imported[5][3] = 0.;
        }
        let n = scene.lights.len() as u32;
        let eligible = |p: &Prepared| compute_scene_caps(p, n, 1) & SPEC_MAPPED_EMISSION != 0;
        let m = &mut scene.materials[0];
        m.emit = [1., 0., 0., 0.];
        m.imported[5][3] = 1.;
        m.spec[1] = 0.;
        m.layers[0] = 0.;
        m.physical_maps[1].info[0] = -1.;
        assert!(!eligible(&scene));
        scene.materials[0].physical_maps[1].info[0] = 0.;
        assert!(eligible(&scene));
        scene.materials[1].policy[1] = 3.;
        assert!(!eligible(&scene));
        scene.materials[1].policy[1] = 7.;
        scene.materials[0].spec[1] = 0.3;
        assert!(!eligible(&scene));
        scene.materials[0].spec[1] = 0.;
        assert!(eligible(&scene));
    }

    #[test]
    fn final_shadow_specialization_requires_an_active_map_and_solid_coverage() {
        let glass = CAP_COMPLEX_SHADOWS | SPEC_TRANSMISSION | SPEC_CAUSTICS;
        assert_eq!(final_shadow_mask(glass, 0, 0, true), glass & !CAP_COMPLEX_SHADOWS);
        assert_eq!(final_shadow_mask(glass, 0, 0, false), glass);
        for mode in 1..=3 {
            assert_eq!(final_shadow_mask(glass, 0, mode, true), glass);
        }
        for caps in [SPEC2_HAIR, SPEC2_FILTERED_SHADOWS] {
            assert_eq!(final_shadow_mask(glass, caps, 0, true), glass);
        }
        let textured = glass | CAP_TEXTURE_COLOR_ALPHA;
        assert_eq!(final_shadow_mask(textured, 0, 0, true), textured);
    }

    #[test]
    fn only_plain_strong_glass_allows_binary_caustic_shadows() {
        let scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        let mut p = scene.prepare();
        p.materials.truncate(1);
        let filtered = |p: &Prepared| compute_scene_caps2(&scene, p) & SPEC2_FILTERED_SHADOWS != 0;
        let m = &mut p.materials[0];
        m.base[3] = 0.;
        m.spec[3] = 1.;
        m.extra[2] = 1.;
        m.policy[1..].copy_from_slice(&[7., 0., 0.]);
        m.imported[5][3] = 0.;
        m.maps[2] = -1.;
        m.maps2[1] = -1.;
        assert!(!filtered(&p));
        p.materials[0].spec[3] = 0.5;
        assert!(filtered(&p));
        p.materials[0].spec[3] = 1.;
        p.materials[0].maps[2] = 0.;
        assert!(filtered(&p));
        p.materials[0].maps[2] = -1.;
        p.materials[0].imported[5][3] = 1.;
        assert!(filtered(&p));
        p.materials[0].imported[5][3] = 0.;
        p.materials[0].extra[2] = 0.8;
        assert!(filtered(&p));
        p.materials[0].extra[2] = 1.;
        p.materials[0].policy[1] = 6.;
        assert!(filtered(&p));
    }

    #[test]
    fn mapped_metallic_factors_keep_transmission_specialized() {
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap().prepare();
        scene.materials.truncate(1);
        let check = |s: &Prepared| compute_scene_caps(s, 0, 1) & SPEC_TRANSMISSION != 0;
        let m = &mut scene.materials[0];
        m.base[3] = 1.;
        m.spec[3] = 1.;
        m.policy[3] = 0.;
        m.imported[5][3] = 0.;
        m.maps[2] = -1.;
        m.maps2[0] = -1.;
        m.maps2[1] = -1.;
        assert!(!check(&scene));
        scene.materials[0].maps[2] = 0.;
        assert!(check(&scene));
        scene.materials[0].maps2[0] = 1.; // A separate roughness map disables legacy ORM.
        assert!(!check(&scene));
        scene.materials[0].maps2[1] = 2.;
        assert!(check(&scene));
        scene.materials[0].imported[5][3] = 1.;
        scene.materials[0].physical_maps[3].info[0] = -1.;
        assert!(!check(&scene));
        scene.materials[0].physical_maps[3].info[0] = 0.;
        assert!(check(&scene));
        scene.materials[0].spec[0] = 0.45;
        assert!(scene.materials[0].can_cast_caustics());
        scene.materials[0].spec[3] = 0.5;
        assert!(!scene.materials[0].can_cast_caustics());
        assert!(check(&scene));
        scene.materials[0].physical_maps[3].info[0] = -1.;
        scene.materials[0].policy[3] = 1.;
        assert!(check(&scene));
        scene.materials[0].spec[3] = 0.;
        assert!(!check(&scene));
    }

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
        let shadowless = |p: &Prepared| compute_scene_caps(p, n, 1) & SPEC_SHADOWLESS_LIGHT != 0;
        assert!(!shadowless(&scene));
        scene.sdata[row + 1][3] *= -1.;
        assert!(shadowless(&scene));
        assert!(panels_only(&scene));
        scene.sdata[row + 1][3] *= -1.;
        assert!(!shadowless(&scene));
    }

    #[test]
    fn native_opaque_matches_dynamic_trace_after_lighting_and_lens_edits() {
        use crate::math::{Vec3, v3};
        use crate::scene::GpuLight;

        let Ok(mut r) = Renderer::new(63, 47) else { return };
        if !r.hardware_rt { return; }
        r.instant_cycles = true;
        r.resampled_gi = false;
        r.resampled_lighting = false;
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        let rt = r.rt.as_ref().unwrap();
        let dynamic = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("dynamic opaque control"),
            layout: Some(&rt.pl),
            module: &rt.module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                // The scenes here have no mirrors and nothing guides their paths.
                // Unused code for those may still round a ray the other way.
                constants: &[("opaque_native", 1.0), ("cap_mask2", f64::from(!(SPEC2_MIRRORS | SPEC2_PATH_GUIDING)))],
                ..Default::default()
            },
            cache: None,
        });
        let render = |r: &mut Renderer| {
            r.frame = 0;
            r.trace(1, 5, true, 64);
            (r.linear_beauty(), r.sample_counts())
        };
        for edit in 0..2 {
            if edit == 1 {
                scene.shadow_catcher = false;
                scene.camera = crate::scene::preset("macro", "blue", 0.).unwrap().camera;
                scene.extra_lights.push(GpuLight::sun(v3(0.3, 1., 0.4), 0.1, Vec3::splat(10.)));
            }
            r.set_scene(&scene, &scene.prepare());
            assert!(r.can_trace_opaque_native());
            r.caustics_enabled = false;
            let (actual, counts) = render(&mut r);
            let shared = r.rt.as_mut().unwrap().opaque_native[0].replace(dynamic.clone()).unwrap();
            let (reference, reference_counts) = render(&mut r);
            r.rt.as_mut().unwrap().opaque_native[0] = Some(shared);
            // The weights are sums too: the last bit may round the other way.
            assert_eq!(counts.len(), reference_counts.len());
            for (a, b) in counts.iter().zip(&reference_counts) {
                assert!((a - b).abs() <= 1e-6, "edit {edit}: weight {a} vs {b}");
            }
            assert!(reference.chunks_exact(4).any(|p| p[0] > 0.1));
            for (a, b) in actual.iter().zip(reference) {
                assert!((a - b).abs() <= 1e-4 * b.abs().max(1.), "edit {edit}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn film_sobol_matches_every_direction_number() {
        let Ok(r) = Renderer::new(8, 4) else { return };
        // Both transforms are XOR-linear. Comparing their 32 basis vectors
        // covers every u32, including scrambled high indices for the lamps.
        let source = r#"
@compute @workgroup_size(32)
fn directions(@builtin(local_invocation_index) i: u32) {
  let value = sobol_y(1u << i);
  accum[i] = vec4f(f32(value >> 16u), f32(value & 65535u), 0., 0.);
}
"#;
        let module = own_kernel(&r.device, wgpu::ShaderModuleDescriptor {
            label: Some("Sobol directions"),
            source: wgpu::ShaderSource::Wgsl(format!("{TRACE_WGSL}\n{source}").into()),
        });
        let pipeline = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None, layout: None, module: &module, entry_point: Some("directions"),
            compilation_options: Default::default(), cache: None,
        });
        let group = r.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None, layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 7, resource: r.accum.as_entire_binding() }],
        });
        let mut encoder = r.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        r.queue.submit([encoder.finish()]);
        let mut direction = 0x8000_0000u32;
        for pair in r.read_f32(&r.accum, 32 * 16).chunks_exact(4) {
            assert_eq!(((pair[0] as u32) << 16) | pair[1] as u32, direction);
            direction ^= direction >> 1;
        }
    }

    #[test]
    fn photon_read_view_preserves_colliding_cells_and_dense_floor_deposits() {
        let Ok(mut r) = Renderer::new(4, 4) else { return };
        r.ensure_photon_grid();
        r.ensure_film_storage(FLOOR_CACHE_BYTES);
        // Force a collision chain without relying on the hash of any one
        // scene. The two passes use the same layouts as emission and tracing.
        let source = r#"
const TEST_CELL = vec3i(-9, 3, 41);
// With the old quadratic search and tag 955123, blocking the first
// slot for ALIAS_B redirected its light to ALIAS_A's slot.
const ALIAS_A = vec3i(-643, -962, 856);
const ALIAS_B = vec3i(-168, 94, 923);
const ZERO_HASH = vec3i(-34, 540, 1522);
// The two mesh cells have the same full hash, as do the two floor cells.
const MESH_A = vec3i(-30, -25, 58);
const MESH_B = vec3i(-152, -2, 80);
const FLOOR_A = vec3i(414, 0, 332);
const FLOOR_B = vec3i(-142, 0, -298);
@compute @workgroup_size(1)
fn seed_grid() {
  if (cell_hash(ZERO_HASH, 1, 0u) != 0u || photon_key(ZERO_HASH, 1, 0u) == 0u) { return; }
  let b = cell_hash(ALIAS_B, 1, 0u);
  atomicStore(&grid[photon_slot(b, 0u) * 8u + 3u], photon_key(ALIAS_B, 1, 0u) ^ 2u);
  let first = claim_cell(ALIAS_A, 1, 0u);
  let second = claim_cell(ALIAS_B, 1, 0u);
  let zero = claim_cell(ZERO_HASH, 1, 0u);
  if (first == second || min(min(first, second), zero) < 0) { return; }
  let mesh_a = claim_cell(MESH_A, 0, 0u);
  let mesh_b = claim_cell(MESH_B, 0, 0u);
  let floor_a = claim_cell(FLOOR_A, 2, 0u);
  let floor_b = claim_cell(FLOOR_B, 2, 0u);
  if (min(min(mesh_a, mesh_b), min(floor_a, floor_b)) < 0) { return; }
  atomicStore(&grid[u32(mesh_a)], 11u);
  atomicStore(&grid[u32(mesh_b)], 12u);
  atomicStore(&grid[u32(floor_a)], 13u);
  atomicStore(&grid[u32(floor_b)], 14u);
  let h = cell_hash(TEST_CELL, 1, 0u);
  for (var k = 0u; k + 1u < PHOTON_PROBES; k++) {
    atomicStore(&grid[photon_slot(h, k) * 8u + 3u], photon_key(TEST_CELL, 1, 0u) ^ 2u);
  }
  let i = u32(claim_cell(TEST_CELL, 1, 0u));
  for (var lane = 0u; lane < 8u; lane++) {
    if (lane != 3u) { atomicStore(&grid[i + lane], lane + 1u); }
  }
}
@compute @workgroup_size(1)
fn read_grid() {
  let first = find_cell(ALIAS_A, 1, 0u);
  let second = find_cell(ALIAS_B, 1, 0u);
  if (first < 0 || second < 0 || first == second || find_cell(ZERO_HASH, 1, 0u) < 0) { return; }
  let slot = find_cell(TEST_CELL, 1, 0u);
  if (slot < 0) { return; }
  let cell = load_photon_cell(u32(slot));
  accum[0] = vec4f(vec3f(cell.power_key.xyz), f32(find_cell(TEST_CELL, 0, 0u)));
  accum[1] = vec4f(cell.count_moment);
  let slots = vec4i(find_cell(MESH_A, 0, 0u), find_cell(MESH_B, 0, 0u),
                    find_cell(FLOOR_A, 2, 0u), find_cell(FLOOR_B, 2, 0u));
  if (any(slots < vec4i(0))) { return; }
  let s = vec4u(slots);
  accum[2] = vec4f(vec4u(load_photon_cell(s.x).power_key.x, load_photon_cell(s.y).power_key.x,
                         load_photon_cell(s.z).power_key.x, load_photon_cell(s.w).power_key.x));
}
// Exercise both mesh levels across column boundaries and the origin.
// The stencil must retain every tap of the original sloped-plane search.
@compute @workgroup_size(8, 8)
fn seed_mesh(@builtin(global_invocation_id) gid: vec3u) {
  for (var z = -8; z < 8; z++) {
    let cell = vec3i(vec2i(gid.xy) - vec2i(8), z);
    brick_mark(cell, 0, 0u);
    brick_mark(cell, 1, 0u);
  }
  // Sparse deposits exercise both guards of a 16-cell column on each
  // axis, including the 1023 to 0 wrap in the packed photon key.
  let i = gid.y * 16u + gid.x;
  let axis = i % 3u;
  let d = i32(i / 2u) * 16 - 1024;
  let cell = vec3i(vec2i(gid.xy) + vec2i(100), d - i32(i & 1u));
  let world = select(select(cell, cell.xzy, axis == 1u), cell.zyx, axis == 0u);
  brick_mark(world, i32((i >> 1u) & 1u), 0u);
}
@compute @workgroup_size(8, 8)
fn verify_mesh(@builtin(global_invocation_id) gid: vec3u) {
  let u = gid.y * 16u + gid.x;
  let point = vec3f(vec2f(gid.xy % 8u) - 3.75, f32(u % 5u) - 1.5);
  let slope = vec2f(gid.xy) * (2. / 15.) - 1.;
  let group = u + 1u;
  let g = pcg(group) & 0x3fffffffu;
  let linked_cell = vec3i(vec3u(g, g >> 10u, g >> 20u) & vec3u(1023u));
  let d = i32(u / 2u) * 16 - 1024;
  let neighbour = vec3i(vec2i(gid.xy) + vec2i(100), d - 1 + i32(u & 1u));
  let mask = column_mask(bitcast<vec3u>(neighbour), u % 3u, i32((u >> 1u) & 1u));
  if (mesh_candidates(point, slope, u % 3u, i32(u % 2u)) != 0x7ffffffu ||
      (mask & select(4u, 1u, (u & 1u) != 0u)) == 0u ||
      any(mesh_coords(linked_cell, group) != mesh_coords(vec3i(0), 0u))) {
    atomicAdd(&grid[0], 1u);
  }
}
@compute @workgroup_size(1)
fn mesh_errors() {
  accum[3].x = f32(atomicLoad(&grid[0]));
}
// Fill half the table from concurrent workgroups. Give every deposit a
// unique ID so that a dropped cell cannot be hidden by a duplicate.
@compute @workgroup_size(8, 8)
fn seed_floor(@builtin(global_invocation_id) g: vec3u) {
  let cell = vec3i(i32(g.x) - 256, 0, i32(g.y) - 256);
  let i = claim_cell(cell, 2, 0u);
  if (i >= 0) { atomicStore(&grid[u32(i) + 4u], g.y * 512u + g.x + 1u); }
}
// Checking the deposited words alone wouldn't catch false negatives in
// the membership filter. Read every ID through the camera lookup too.
@compute @workgroup_size(8, 8)
fn verify_floor(@builtin(global_invocation_id) g: vec3u) {
  let cell = vec3i(i32(g.x) - 256, 0, i32(g.y) - 256);
  let slot = find_cell(cell, 2, 0u);
  let id = g.y * 512u + g.x + 1u;
  if (slot < 0 || atomicLoad(&grid[u32(slot) * 8u + 4u]) != id ||
      ebuf[floor_index(cell.xz, 0)].w != f32(id)) {
    // The seed pass leaves the flux words unused.
    atomicAdd(&grid[0], 1u);
  }
}
"#;
        let module = own_kernel(&r.device, wgpu::ShaderModuleDescriptor {
            label: Some("photon grid round trip"),
            source: wgpu::ShaderSource::Wgsl(format!("{TRACE_WGSL}\n{source}").into()),
        });
        let mut encoder = r.device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&r.grid, 0, None);
        for entry in ["seed_grid", "read_grid", "seed_mesh", "verify_mesh", "mesh_errors", "seed_floor", "cache_floor", "verify_floor"] {
            let pipeline = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
            let mut entries = vec![wgpu::BindGroupEntry {
                binding: 12,
                resource: r.grid.as_entire_binding(),
            }];
            if matches!(entry, "cache_floor" | "verify_floor") {
                entries.push(wgpu::BindGroupEntry { binding: 10, resource: r.ebuf.as_entire_binding() });
            }
            if matches!(entry, "read_grid" | "mesh_errors") {
                entries.push(wgpu::BindGroupEntry {
                    binding: 7,
                    resource: r.accum.as_entire_binding(),
                });
            }
            let group = r.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(entry),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            });
            if matches!(entry, "seed_floor" | "seed_mesh") {
                encoder.clear_buffer(&r.grid, 0, None);
            }
            let groups = if entry.ends_with("_floor") { 64 } else if entry.ends_with("_mesh") { 2 } else { 1 };
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            if entry == "cache_floor" {
                pass.dispatch_workgroups(128, 128, 3);
            } else {
                pass.dispatch_workgroups(groups, groups, 1);
            }
        }
        r.queue.submit([encoder.finish()]);
        let values = r.read_f32(&r.accum, 64);
        assert_eq!(values[12], 0., "photon filter lost a mesh tap");
        assert_eq!(values[..8], [1., 2., 3., -1., 5., 6., 7., 8.]);
        assert_eq!(values[8..12], [11., 12., 13., 14.], "distinct photon cells shared a slot");
        let floor = r.read_f32(&r.grid, CELL_BYTES);
        assert_eq!(floor[0].to_bits(), 0, "photon filter hid deposited cells");
        let mut seen = vec![false; 512 * 512];
        for id in floor.chunks_exact(8).map(|c| c[4].to_bits()).filter(|&id| id != 0) {
            let present = &mut seen[(id - 1) as usize];
            assert!(!*present, "duplicate floor deposit {id}");
            *present = true;
        }
        assert_eq!(seen.iter().filter(|&&v| !v).count(), 0, "missing floor deposits");
    }

    #[test]
    fn guiding_is_specialized_per_trace_without_changing_mirror_or_glow_flags() {
        let Ok(mut r) = Renderer::new(48, 32) else { return };
        let scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        r.set_scene(&scene, &scene.prepare());
        if !r.uses_hardware_rt() { return; }
        let plain = r.prepare_trace(0, false, 4, false);
        let guided = r.prepare_trace(0, false, 4, true);
        let again = r.prepare_trace(0, false, 4, false);
        assert_eq!(plain.caps2, again.caps2);
        assert_eq!(plain.caps2 ^ guided.caps2, SPEC2_PATH_GUIDING);
        assert_eq!(SPEC2_PATH_GUIDING & (SPEC2_MIRRORS | SPEC2_GLOW_HAZE | SPEC2_GLOW_CROWD), 0);
        assert_eq!(r.trace_params(&plain, 4, 4, 64, true, false).opts[1] & PATH_GUIDING, 0);
        assert_ne!(r.trace_params(&guided, 4, 4, 64, true, false).opts[1] & PATH_GUIDING, 0);
    }

    #[test]
    fn temporal_photon_energy_matches_general_after_light_kind_changes() {
        use crate::math::{Vec3, v3};
        use crate::scene::GpuLight;

        let Ok(mut r) = Renderer::new(48, 32) else { return };
        if !r.hardware_rt { return; }
        let scene = crate::scene::preset("caustics", "blue", 0.).unwrap();
        let mut prepared = scene.prepare();
        let panel = prepared.lights[0];
        let bulb = GpuLight::sphere(v3(-40., 190., 10.), 12., Vec3::splat(50.));
        let energy = |r: &mut Renderer| {
            r.frame = 0;
            r.trace_instant_neural(1, 4, 64, true);
            let cells = r.read_f32(&r.grid, CELL_BYTES);
            let mut sum = [0f64; 3];
            for cell in cells.chunks_exact(8) {
                for i in 0..3 {
                    sum[i] += f64::from(cell[i]);
                }
            }
            sum
        };
        for (light, non_panel) in [(panel, false), (bulb, true), (panel, false)] {
            prepared.lights[0] = light;
            prepared.sdata[..4].copy_from_slice(bytemuck::cast_slice(&[light]));
            r.set_scene(&scene, &prepared);
            let key = r.specialized_cap_mask(true);
            assert_eq!(key.unwrap() & SPEC_NON_PANEL_LIGHT != 0, non_panel);
            let actual = energy(&mut r);
            // Compare with the same paths and seeds using the unspecialized
            // pipeline. Keep the regular camera trace untouched.
            r.ensure_rt_photons(None);
            let pipelines = &mut r.rt.as_mut().unwrap().photons;
            let specialized = pipelines.insert(key, pipelines[&None].clone()).unwrap();
            let expected = energy(&mut r);
            r.rt.as_mut().unwrap().photons.insert(key, specialized);
            for (a, b) in actual.into_iter().zip(expected) {
                assert!(b > 0. && (a - b).abs() < 0.001 * b, "{a} vs {b}");
            }
        }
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
        let local = scene_bounds(&scene, false);
        for x in [-500., 900.] {
            let root = &mut scene.nodes[0];
            root.lmin = [x - 3., -4., 0.];
            root.lmax = [x + 3., 4., 0.];
            root.lcount = 1;
            root.rcount = u32::MAX;
            assert_eq!(scene_bounds(&scene, true), ([x, 0., 0., 5.], [3., 4., 0., 1.]));
            assert_eq!(scene_bounds(&scene, false), local);
        }
    }

    #[test]
    fn catcher_shadow_culling_matches_full_traversal_and_drops_untrusted_bounds() {
        let mut r = Renderer::new(96, 80).unwrap();
        r.caustics_enabled = false;
        let mut s = crate::scene::preset("hero", "blue", 0.).unwrap();
        s.shadow_catcher = true;
        let p = s.prepare();
        for hardware in [false, true] {
            r.hardware_rt = hardware;
            r.set_scene(&s, &p);
            let extent = r.base.extent;
            assert_eq!(extent[3], 1.);
            for dx in [0., 3.] {
                s.camera.position.x += dx;
                r.set_camera(&s);
                assert_eq!(r.base.extent, extent);
                r.trace(16, 6, true, 64);
                let culled = r.finish(0).0;
                r.base.extent = [0.; 4];
                r.trace(16, 6, true, 64);
                let reference = r.finish(0).0;
                assert_eq!(culled, reference);
                r.base.extent = extent;
            }
            r.set_placement_bounds(&p, 0);
            assert_eq!(r.base.extent[3], 0.);
            r.set_scene(&s, &p);
            r.set_scene_bounds([5., 3., 9., 0.25]);
            assert_eq!(r.base.extent[3], 0.);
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
        let imported_caps = compute_scene_caps_cached(&scene, scene.lights.len() as u32, 1, Some(false), None, &mut Vec::new());
        assert_eq!(imported_caps & SPEC_LEGACY_MAPS, 0);
        scene.materials[0].imported[5][3] = 0.0;
        let legacy_caps = compute_scene_caps_cached(&scene, scene.lights.len() as u32, 1, Some(false), None, &mut Vec::new());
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
    fn rgba_mips_match_rounded_box_filter_across_rows_and_worker_stripes() {
        for (w, h) in [
            (1usize, 1usize),
            (1, 17),
            (23, 1),
            (3, 2),
            (7, 5),
            (8, 8),
            (15, 11),
            (1539, 1025),
        ] {
            let src: Vec<u8> = (0..w * h * 4)
                .map(|i| ((i * 137) ^ (i >> 3) ^ (i >> 8)) as u8)
                .collect();
            let mut expected = Vec::new();
            for y in 0..(h / 2).max(1) {
                for x in 0..(w / 2).max(1) {
                    for c in 0..4 {
                        let at = |dx: usize, dy: usize| {
                            src[((2 * y + dy).min(h - 1) * w + (2 * x + dx).min(w - 1)) * 4 + c] as u32
                        };
                        expected.push(((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8);
                    }
                }
            }
            for filter in [downsample_rgba2x_serial, downsample_rgba2x] {
                let result = filter(&src, w as u32, h as u32);
                assert!(result == expected, "mip mismatch at {w}x{h}");
            }
        }
    }

    #[test]
    fn opaque_scan_checks_every_alpha_lane_and_tail() {
        for count in [0, 1, 15, 16, 17, 31, 32, 33] {
            let mut pixels = [0, 137, 42, 255].repeat(count);
            assert!(all_rgba_opaque(&pixels));
            for i in (3..pixels.len()).step_by(4) {
                pixels[i] = 254;
                assert!(!all_rgba_opaque(&pixels), "missed byte {i} of {count} pixels");
                pixels[i] = 255;
            }
        }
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
        assert_eq!(r.opaque_layers, [true, true]);
        assert_eq!(r.screen.mip_level_count(), 4);
        assert_eq!(r.screen.depth_or_array_layers(), 2);

        let mut trans = vec![255u8; (w * h * 4) as usize];
        trans[3] = 128;
        r.set_maps_layers(&[opaque_a.as_slice(), trans.as_slice()], w, h);
        assert_eq!(r.opaque_layers, [true, false]);
    }

    /// Video on a sheet can turn clear between two frames of one scene, with
    /// nothing but its pixels uploaded.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_texture_that_turns_clear_stops_casting_a_shadow_in_every_path() {
        use crate::{math::{Vec3, v3}, scene::{Camera, GpuLight, Material, Object}};
        let Ok(mut r) = Renderer::new(16, 16) else { return };
        let sheet = |z: f32, material| {
            let mut mesh = crate::mesh::Mesh::default();
            mesh.positions = [(-9., -9.), (9., -9.), (9., 9.), (-9., 9.)].map(|(x, y)| v3(x, y, z)).into();
            mesh.normals = vec![v3(0., 0., 1.); 4];
            mesh.uvs = vec![[0.5; 2]; 4];
            mesh.indices = vec![[0, 1, 2], [0, 2, 3]];
            Object { mesh, material }
        };
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.camera = Camera::lens(v3(0., 0., 3.), Vec3::ZERO, 50., 0.);
        scene.shadow_catcher = false;
        scene.lights.clear();
        scene.world = Default::default();
        scene.environment = (Vec3::ZERO, Vec3::ZERO);
        scene.extra_lights = vec![GpuLight::sun(v3(0., 0., 1.), 0.01, Vec3::splat(3000.))];
        scene.materials = vec![Material::dielectric(Vec3::splat(0.7), 1.); 2];
        // The sheet hangs behind the camera, between the wall and the sun.
        scene.objects = vec![sheet(0., 0), sheet(5., 1)];
        let mut prepared = scene.prepare();
        prepared.materials[1].maps[0] = 0.;
        type Path = fn(&mut Renderer);
        let mut paths: Vec<(&str, Path)> = vec![("trace", |r| { r.trace(4, 1, true, 64); })];
        #[cfg(feature = "metalfx")]
        paths.push(("encoded", |r| {
            r.instant_neural = true;
            let mut enc = r.device.create_command_encoder(&Default::default());
            assert!(r.encode_single_trace_pass(&mut enc, 4, 1, 64).is_some());
            r.queue.submit([enc.finish()]);
            r.instant_neural = false;
        }));
        #[cfg(feature = "oidn")]
        paths.push(("adaptive", |r| {
            r.trace_adaptive_variable(AdaptiveConfig {
                min_samples: 4, max_samples: 4, relative_error: 0., absolute_error: 0.,
                budget_ms: 60_000, fast_adaptive: false,
            }, 1, 64, false, None).unwrap();
        }));
        for (name, path) in paths {
            r.set_maps_layers(&[&[255u8; 4]], 1, 1);
            r.set_scene(&scene, &prepared);
            if !r.uses_hardware_rt() { return; }
            r.caustics = false;
            let wall = |r: &Renderer| r.linear_beauty()[(8 * 16 + 8) * 4];
            path(&mut r);
            assert!(wall(&r) < 1e-3, "{name}: the solid sheet lets light through");
            r.update_map(&[255, 255, 255, 0], 1, 1, 0);
            path(&mut r);
            assert!(wall(&r) > 0.05, "{name}: the clear sheet still casts a shadow");
        }
    }

    /// Its model still loads, or is missing. The software tracer would draw it
    /// too, after most of a minute of compiling.
    #[test]
    fn an_empty_scene_needs_no_software_tracer() {
        let Ok(mut r) = Renderer::new(16, 16) else { return };
        let full = crate::scene::preset("hero", "blue", 0.).unwrap();
        let mut empty = crate::scene::preset("hero", "blue", 0.).unwrap();
        empty.objects.clear();
        empty.shadow_catcher = false;
        let (filled, nothing) = (full.prepare(), empty.prepare());
        r.set_scene(&full, &filled);
        if !r.uses_hardware_rt() { return; }
        let light = |r: &Renderer| r.linear_beauty().chunks(4).map(|p| p[0] + p[1] + p[2]).sum::<f32>();
        // Its model comes, goes and comes back.
        for round in 0..2 {
            r.set_scene(&empty, &nothing);
            r.trace(4, 1, true, 64);
            assert_eq!(light(&r), 0., "round {round}: an empty scene shows something");
            r.set_scene(&full, &filled);
            r.trace(4, 1, true, 64);
            assert!(light(&r) > 0., "round {round}: the model is missing");
        }
        assert!(r.sw.is_none(), "the software tracer was compiled");
    }

    #[test]
    fn coverage_follows_base_color_bindings_and_animated_layer_updates() {
        let Ok(mut r) = Renderer::new(32, 32) else { return };
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap().prepare();
        scene.materials.truncate(1);
        let m = &mut scene.materials[0];
        m.maps[0] = 0.;
        m.maps[1] = 1.;
        m.extra[2] = 1.;
        m.policy[2] = 0.;
        let solid = [255u8; 64];
        let mut mask = solid;
        mask[3] = 0;
        r.set_maps_layers(&[&solid, &mask, &solid], 4, 4);
        let bind = |r: &mut Renderer, p: &Prepared, counts: &[u32]| {
            r.scene_caps = compute_scene_caps_cached(
                p, p.lights.len() as u32, 0, Some(false), Some(counts), &mut r.coverage_layers,
            );
        };
        let has_alpha = |r: &Renderer| r.effective_scene_caps() & CAP_TEXTURE_COLOR_ALPHA != 0;
        bind(&mut r, &scene, &[1]);
        assert!(!has_alpha(&r), "a transparent emissive map is irrelevant");
        r.update_map(&mask[..4], 1, 1, 0);
        assert!(has_alpha(&r));
        assert_ne!(r.specialized_cap_mask(false).unwrap() & SPEC_ALPHA_CUTOUT, 0);
        r.update_map(&solid, 4, 4, 0);
        assert!(!has_alpha(&r));

        // A material edit may retarget an existing texture without any image upload.
        let m = &mut scene.materials[0];
        m.imported[5][3] = 1.;
        m.maps[0] = -1.;
        m.physical_maps[0].info[0] = 1.;
        bind(&mut r, &scene, &[1]);
        assert!(has_alpha(&r));
        bind(&mut r, &scene, &[0]);
        assert!(!has_alpha(&r));
        assert!(r.coverage_layers.is_empty());
        let previous = scene.materials.clone();
        scene.materials[0].physical_maps[0].info[0] = 2.;
        assert!(r.coverage_binding_changed(&previous, &scene.materials));
        assert!(!r.coverage_binding_changed(&previous, &previous));
        let mut threshold = previous.clone();
        threshold[0].policy[2] = 0.8;
        assert!(r.coverage_binding_changed(&previous, &threshold));
        let opaque = scene.materials.clone();
        scene.materials[0].policy[2] = 0.8;
        assert!(!r.coverage_binding_changed(&opaque, &scene.materials));
        scene.materials[0].policy[2] = 0.;
        bind(&mut r, &scene, &[1]);
        assert!(!has_alpha(&r));
        r.set_maps_layers(&[&solid], 4, 4);
        assert!(has_alpha(&r), "a missing layer must stay conservative");
    }

    #[test]
    fn replacing_last_transparent_map_restores_the_fresh_render_path() {
        let Ok(mut r) = Renderer::new(32, 32) else { return; };
        // A changing texture must only disable the opaque specialization
        // while at least one of its layers actually contains transparency.
        r.scene_caps = CAP_VALID | CAP_TEXTURE_COLOR_ALPHA;
        for size in [7u32, 64] {
            let solid = vec![255u8; (size * size * 4) as usize];
            let mut mask = solid.clone();
            *mask.last_mut().unwrap() = 0;
            let replace = |r: &mut Renderer, layer, bytes: &[u8]| {
                r.update_map(bytes, size, size, layer);
                r.effective_scene_caps()
            };
            r.set_maps_layers(&[&solid, &solid, &solid], size, size);
            let fresh = r.effective_scene_caps();
            assert_eq!(fresh, CAP_VALID);
            r.set_maps_layers(&[&mask, &solid, &mask], size, size);
            assert_ne!(replace(&mut r, 0, &solid), fresh);
            assert_ne!(replace(&mut r, 0, &solid), fresh);
            if size == 7 {
                r.update_map(&solid[..4], 1, 1, 2);
                assert_ne!(r.effective_scene_caps(), fresh);
            }
            assert_eq!(replace(&mut r, 2, &solid), fresh);
            assert_ne!(replace(&mut r, 1, &mask), fresh);
            assert_ne!(replace(&mut r, 2, &solid), fresh);
            assert_eq!(replace(&mut r, 1, &solid), fresh);
            assert_eq!(r.base.opts[1] & CAP_TEXTURE_COLOR_ALPHA, 0);
        }
        r.set_screen(&[0; 4], 1, 1);
        assert_ne!(r.effective_scene_caps() & CAP_TEXTURE_COLOR_ALPHA, 0);
        r.update_map(&[255; 4], 1, 1, 0);
        assert_eq!(r.effective_scene_caps(), CAP_VALID);
    }

    #[test]
    fn compact_ebuf_promotes_lazily_and_resets_on_resize() {
        let Ok(mut r) = Renderer::new(32, 32) else { return };
        let pixels = 32u64 * 32u64;
        assert!(!r.ebuf_full);
        assert_eq!(r.ebuf.size(), pixels * 16);
        r.ensure_full_ebuf();
        assert!(r.ebuf_full);
        // Two planes, the film table, then 4 × 4 tiles and their count, and
        // 2 × 2 blocks that aim at glowing meshes.
        assert_eq!(r.ebuf.size(), pixels * 32 + 4096 + (17 + 4) * 16);
        r.resize(64, 32).unwrap();
        assert!(!r.ebuf_full);
        assert_eq!(r.ebuf.size(), 64 * 32 * 16);
    }

    #[test]
    fn specialized_superset_matching_and_timeline_hints() {
        let exact = SPEC_EXACT_BITS;
        let is_compat = |cached: u32, req: u32| {
            (cached & req) == req && (cached & exact) == (req & exact)
        };
        let full = CAP_IMPORTED_MAPS
            | CAP_COMPLEX_SHADOWS
            | SPEC_SHADOWLESS_LIGHT
            | SPEC_CAUSTICS
            | SPEC_LEGACY_MAPS
            | SPEC_IMPORTED_EXT_MAPS
            | SPEC_IMPORTED_NORMALS
            | SPEC_CLEARCOAT;
        // Runtime-guarded subsets safely reuse the superset pipeline.
        assert!(is_compat(full, CAP_IMPORTED_MAPS | CAP_COMPLEX_SHADOWS | SPEC_SHADOWLESS_LIGHT));
        assert!(is_compat(full, CAP_IMPORTED_MAPS | SPEC_LEGACY_MAPS));
        assert!(is_compat(full, CAP_IMPORTED_MAPS));
        // Missing a required bit cannot match.
        assert!(!is_compat(CAP_IMPORTED_MAPS, CAP_IMPORTED_MAPS | SPEC_CAUSTICS));
        // Semantic / exact bits must match on both sides.
        assert!(!is_compat(full | SPEC_TRANSMISSION, full));
        assert!(!is_compat(full | SPEC_SHADOW_CATCHER, full));
        assert!(!is_compat(full | CAP_ENVIRONMENT_MAP, full));
        assert!(!is_compat(full | SPEC_ALPHA_CUTOUT, full));

        // Timeline hints only allow runtime-guarded bits and ignore exact bits.
        let Ok(mut r) = Renderer::new(32, 32) else { return };
        r.scene_caps = CAP_VALID | CAP_IMPORTED_MAPS;
        r.set_timeline_cap_hints(
            TIMELINE_CAP_CAUSTICS
                | TIMELINE_CAP_LEGACY_MAPS
                | TIMELINE_CAP_IMPORTED_EXT_MAPS
                | TIMELINE_CAP_IMPORTED_NORMALS
                | TIMELINE_CAP_CLEARCOAT
                | SPEC_TRANSMISSION
                | SPEC_SHADOW_CATCHER,
        );
        let mask = r.specialized_cap_mask(false).unwrap();
        assert_ne!(mask & SPEC_CAUSTICS, 0);
        assert_ne!(mask & SPEC_LEGACY_MAPS, 0);
        assert_ne!(mask & SPEC_IMPORTED_EXT_MAPS, 0);
        assert_ne!(mask & SPEC_IMPORTED_NORMALS, 0);
        assert_ne!(mask & SPEC_CLEARCOAT, 0);
        assert_eq!(mask & SPEC_TRANSMISSION, 0);
        assert_eq!(mask & SPEC_SHADOW_CATCHER, 0);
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

// Keep the map and its alias table at a fixed address as the light prefix
// grows and shrinks. Only GPU uploads have padding. The CPU scene, software
// BVH and saved world all keep the original contiguous layout.
fn offset_world_header(header: &mut [[f32; 4]; 6], gap: usize) {
    header[1][3] += gap as f32;
    header[4][0] += gap as f32;
    header[4][2] += gap as f32;
    if header[4][3] != 0. {
        header[4][3] += gap as f32;
    }
    if header[0][1] > 1. {
        header[0][1] += gap as f32;
    }
}

impl WorldUpload<'_> {
    fn gap(&self) -> usize {
        if self.pixels.is_empty() { 0 } else { (self.header[1][3] as usize).saturating_sub(6) }
    }

    fn stream_rows(&self, prefix: usize) -> usize {
        prefix + self.header.len() + self.gap() + self.pixels.len() + self.tail.len()
    }

    fn reserve_lights(&mut self, prefix: usize, count: usize, limit: usize) -> usize {
        use crate::environment::light_distribution_rows;
        let rows = self.stream_rows(prefix);
        if self.pixels.is_empty() {
            return rows;
        }
        // At most 270 KB for 32 lights. Fall back to the compact layout
        // near the binding limit or beyond exact f32 world offsets.
        let capacity = 32.max(count);
        let gap = (capacity - count) * 4;
        let reserved = rows + gap + light_distribution_rows(capacity) - light_distribution_rows(count);
        if reserved > limit.min(1 << 24) {
            return rows;
        }
        offset_world_header(&mut self.header, gap);
        reserved
    }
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
    emitters: emitters::Emitters,
    glow: glow::Glow,
    photon_replay: Option<Box<photon_replay::Replay>>,
    /// Keep light paths from frame to frame. Set before the scene upload.
    pub reuse_photon_paths: bool,
    /// Set just before an upload in which only lights and placements moved.
    light_motion: Option<LightMotion>,
    /// Trace one path per pixel while history does the averaging, in playback
    /// and export. Glossy and glass surfaces otherwise ask for up to six.
    pub lean_paths: bool,
    share: Option<share::Share>,
    /// Average noisy highlights closer to linear light in the temporal
    /// denoiser. Rare bright reflections keep more of their energy. They
    /// also fade more slowly, so moving lights in playback leave it off.
    pub preserve_highlights: bool,
    /// Enable export-only pre-MetalFX firefly clamping, continuous reactive
    /// shift detection, and post-MetalFX temporal stabilization. Disabled on
    /// all interactive viewport tiers (orbit, scrub, playback, still refine).
    pub export_filter: bool,
    /// Trace fewer caustic paths into a map that lasts one preview frame.
    pub(crate) photon_budget: PhotonBudget,
    /// The current map holds a preview share of its launches.
    pub(crate) coarse_photons: bool,
    grid: wgpu::Buffer,
    display: [wgpu::Buffer; 2],
    packed: wgpu::Buffer,
    history: [wgpu::Buffer; 2],
    history_index: usize,
    history_valid: bool,
    previous_camera: [[f32;4];4],
    current_instance_worlds: Vec<[f32; 12]>,
    kept_meshes: Option<KeptMeshes>,
    /// Streamed uploads that kept nothing of the last one.
    pub whole_uploads: u64,
    renumber: Option<wgpu::ComputePipeline>,
    previous_instance_worlds: Vec<[f32; 12]>,
    /// Instant Neural mode (opts.x == 2): full Cycles BSDF + bounces + ReSTIR DI
    /// + Halton jitter fed into MetalFX Temporal Denoised Scaler.
    pub instant_neural: bool,
    /// Instant Cycles mode (opts.x == 3): native-res adaptive R2 QMC trace +
    /// inline multi-sample AA guides fed into zero-copy Metal GPU OIDN.
    pub instant_cycles: bool,
    /// Trace noisy detail in native frames twice. See refine.wgsl.
    pub refine: bool,
    /// Total sample budget for fine detail, including the first pass.
    pub detail_samples: u32,
    /// The next native trace leaves each pixel's uncertainty in the film.
    note_doubt: bool,
    /// The moment being traced and how many the frame's exposure has. See
    /// `exposure()` in trace.wgsl.
    moment: Option<(u32, u32)>,
    /// [`Self::split_background`] is to follow an adaptive frame.
    pub keep_first_hits: bool,
    first_hits: Option<wgpu::Buffer>,
    /// How many times High has gone through the moments of this frame's exposure,
    /// and the pixels that still want rays.
    whole_round: u32,
    whole_active: u32,
    /// Photons in the map its last traced moment left.
    #[cfg(feature = "oidn")]
    exposure_photons: f32,
    /// Bounces, clamp and caustic map of the native trace that did, for
    /// refine_native() to continue.
    refine_noted: Option<(u32, u32, u32, bool)>,
    /// The film still has the doubt of its pixels beside their coverage.
    doubt_in_film: bool,
    readback: wgpu::Buffer,
    f32_readback: std::cell::RefCell<Option<(u64, wgpu::Buffer)>>,
    scene_caps: u32,
    /// Some material came with an imported model.
    imported_models: bool,
    scene_caps2: u32,
    timeline_cap_hints: u32,
    aniso_tri_fraction: f32,
    has_vertex_alpha: bool,
    /// Some material lets part of what is behind it through, whatever its pictures do.
    see_through: bool,
    material_tri_counts: Vec<u32>,
    solids: solids::Solids,
    mirrors: mirrors::Mirrors,
    focus: focus::Focus,
    #[cfg(feature = "oidn")]
    floor_light: floor_light::FloorLight,
    /// Let exports solve the studio floor's light once per frame. See
    /// floor_light.rs. Off, every ray works it out by itself.
    pub store_floor_light: bool,
    total_tris: usize,
    uploaded_world_generation: Option<u64>,
    streamed_map_row: Option<usize>,
    // Keep one flag per layer so partial uploads can restore opaque tracing.
    opaque_layers: Vec<bool>,
    coverage_layers: Vec<usize>,
    screen: wgpu::Texture,
    sampler: wgpu::Sampler,
    env_tex: wgpu::Texture,
    env_sampler: wgpu::Sampler,
    env_tex_ready: bool,
    env_rotation: f32,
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
    /// Completed Native dispatches since the last reset (for running-mean accumulation across reset=false continuations).
    native_steps: u32,
    /// Set for a picture that gives way to newer input: how much of it to have
    /// the GPU draw at once. What is queued can no longer be stopped.
    parts: Option<compact::Parts>,
    #[cfg(feature = "oidn")]
    frame_doubt: Option<frame_doubt::Pass>,
    /// Rays the moments of this frame each take besides the ones asked for.
    more_rays: u32,
    /// Whether a frame of this shot asked for more. See `reset_export_temporal`.
    noisy_shot: bool,
    // Trace helpers restore caller settings before deferred MetalFX resolves.
    // Keep the mode that actually produced the current accumulation.
    last_trace_mode: u32,
    frame: u32,
    /// Live tier: cheaper floor shadows and primary-only mirror coats.
    pub live: bool,
    /// Conservative post-OIDN history for sequential Final export frames.
    pub quality_temporal: bool,
    /// Stabilise consecutive native (OIDN) video export frames with
    /// reprojected history. See shaders/oidn-temporal.wgsl.
    pub export_temporal: bool,
    /// This video frame is averaged with the ones on either side of it later,
    /// so it keeps a [`FilmGuide`] and takes nothing from those before it.
    pub centred: bool,
    /// Show what a frame's rays found, and of the denoised picture only that it
    /// has no grain. For High, whose rays are many. See traced.wgsl.
    pub whole_paths: bool,
    /// Then a pixel gets as many rays as one of them moves it, in levels of the
    /// finished picture, times this.
    pub rays_per_level: f32,
    /// The most rays a pixel of such a frame gets on average, or 0 for as many as
    /// it asks for. In a room that bounced light fills, every pixel would ask for
    /// all there are. The takes of a still share them. Not on the studio floor.
    pub rays_mean: f32,
    /// A frame that asks for no more than this on average gets it all the same.
    pub rays_free: f32,
    /// Whether a still that `rays_mean` holds back is better off with one take.
    pub one_if_held: bool,
    /// How much of the last frame its first rays left noisy. See frame_doubt.rs.
    noisy_part: f32,
    /// The part of those that fits this frame's budget. See `fit_rays`.
    rays_share: f32,
    /// How many pictures of this same instant are averaged. They share the extra
    /// rays that one would get by itself.
    pub takes: u32,
    #[cfg(feature = "oidn")]
    film_guide: Option<FilmGuide>,
    #[cfg(feature = "oidn")]
    window: Option<window::Window>,
    /// Trace photons for caustics (glass or polished metal in the scene; not Live).
    pub caustics: bool,
    sharp_caustics: bool,
    /// Per-render switch; capability detection stays attached to the scene.
    pub caustics_enabled: bool,
    /// Let a long moving shot drop its caustic map while nobody can see it.
    /// See caustic_watch.rs.
    pub watch_caustics: Option<Cadence>,
    /// Keep an active caustic_watch probe/verdict across a history reset
    /// caused by an adaptive resolution step or dropped-frame gap (not a cut).
    pub keep_caustic_watch: bool,
    caustic_watch: caustic_watch::Watch,
    glow_aim: glow_aim::Aim,
    /// Build a fixed photon estimate before camera sampling, so error stopping
    /// cannot freeze pixels at different stages of a filling map.
    pub precompute_caustics: bool,
    /// OIDN auxiliary ray budget (prefiltering still runs once per frame).
    pub guide_samples: u32,
    adaptive_enabled: bool,
    adaptive_floor: u32,
    scene_adaptive: crate::environment::AdaptiveSampling,
    /// Haze lies before everything, and no cloud or fire of its own shape.
    even_haze: bool,
    last_adaptive: Option<(crate::environment::AdaptiveSampling, bool)>,
    pub budget_batch_samples: u32,
    shutter_guides: bool,
    #[cfg(feature = "oidn")]
    grain: Option<surface_grain::SurfaceGrain>,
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
    #[cfg(all(feature="metalfx",feature="oidn",target_os="macos"))]
    settling:Option<metalfx::Settling>,
    #[cfg(feature = "oidn")]
    oidn_shared: [Option<crate::denoise::SharedBuffer>; 3],
    #[cfg(feature = "oidn")]
    aov_shared: Option<crate::denoise::SharedBuffer>,
    #[cfg(feature = "oidn")]
    oidn_zc:Option<oidn_zero_copy::ZeroCopyOidn>,
    #[cfg(feature = "oidn")]
    oidn_zc_failed: bool,
    #[cfg(feature = "oidn")]
    pub last_zc_oidn_timings: Option<crate::oidn::FilterTimings>,
    pub metalfx_enabled:bool,
    /// Set before the first frame for pixel comparisons across independent
    /// renderers. Interactive sessions use the interim scaler during startup.
    pub synchronous_metalfx_init: bool,
    /// Supersample what glows in plain sight: lamps, signs, lit windows. For
    /// delivery. At preview sizes it costs a third of a frame.
    pub resolve_emissive_maps: bool,
    /// A playing viewer, which may switch between a view with a lens and one
    /// without: have the pipelines of both.
    pub other_lens_ahead: bool,
    #[cfg(all(feature = "metalfx", target_os = "macos"))]
    other_lens: metalfx::OtherLens,
    /// The picture is moving, by hand or because it plays. Rather than stop
    /// it for the seconds a new pipeline takes, trace with the nearest one
    /// until that is there, and wait for the GPU as little as possible.
    pub moving: bool,
    /// The last upload was for a moving picture too, so the next one will
    /// likely be replaced as soon.
    short_lived: bool,
    #[cfg(all(feature = "metalfx", target_os = "macos"))]
    stand_in: metalfx::StandIn,
    #[cfg(all(feature = "metalfx", target_os = "macos"))]
    ink: ink::Ink,
    #[cfg(all(feature = "metalfx", target_os = "macos"))]
    outline: outline::Outline,
    pub last_surface:Option<u64>,
    /// See [`Renderer::release_at_rest`].
    film_released: bool,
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

/// The scene, the film, the photon map, glowing meshes and one pass's own.
const STORAGE_BUFFERS: u32 = 16;

fn rt_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, tlas: &wgpu::Tlas, glow: &glow::Glow) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("studio rt"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: tlas.as_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: glow.buffer.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: glow.memory.as_entire_binding() },
        ],
    })
}

fn storage(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}
/// Names a compute pass in Instruments and Xcode's GPU captures.
fn named_pass(label: &'static str) -> wgpu::ComputePassDescriptor<'static> {
    wgpu::ComputePassDescriptor { label: Some(label), timestamp_writes: pass_times::writes(label) }
}
fn uniform(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

/// Where adapters come from: as pm-gpu's `instance`, which this crate does
/// not depend on. Off the Mac the process keeps its first one, because
/// NVIDIA's Vulkan driver crashes when it is unloaded under another thread.
fn instance() -> wgpu::Instance {
    let new = || {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::METAL | wgpu::Backends::VULKAN;
        wgpu::Instance::new(desc)
    };
    if cfg!(target_os = "macos") {
        return new();
    }
    static KEPT: std::sync::OnceLock<wgpu::Instance> = std::sync::OnceLock::new();
    KEPT.get_or_init(new).clone()
}

impl Renderer {
    #[cfg(not(all(feature="metalfx",target_os="macos")))]
    pub fn allocated_gpu_bytes(&self)->Option<u64>{None}
    #[cfg(not(all(feature="metalfx",target_os="macos")))]
    pub fn release_spare_scaler(&mut self) {}
    #[cfg(not(all(feature="metalfx",target_os="macos")))]
    pub fn holds_spare_scaler(&self) -> bool { false }
    pub fn new(width: u32, height: u32) -> Result<Renderer, String> {
        crate::validation::target_bytes(width,height,u64::MAX)?;
        let adapter = pollster::block_on(instance().request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let rt_ok = adapter.features().contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY) && std::env::var_os("STUDIO_NO_RT").is_none();
        let have = adapter.limits();
        let mut limits = wgpu::Limits {
            max_storage_buffer_binding_size: have.max_storage_buffer_binding_size,
            max_buffer_size: have.max_buffer_size,
            max_storage_buffers_per_shader_stage: have.max_storage_buffers_per_shader_stage.min(STORAGE_BUFFERS),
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
            required_features: (adapter.features() & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD))
                | if rt_ok { wgpu::Features::EXPERIMENTAL_RAY_QUERY } else { wgpu::Features::empty() },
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
            max_storage_buffers_per_shader_stage: have.max_storage_buffers_per_shader_stage.min(STORAGE_BUFFERS),
            max_storage_textures_per_shader_stage: have.max_storage_textures_per_shader_stage.min(8),
            max_texture_array_layers: have.max_texture_array_layers,
            ..wgpu::Limits::default()
        }
    }

    /// Studio on a host's device (the native engine's): no hardware ray
    /// tracing unless the device was created with ray queries (`rt`).
    pub fn with_device(device: wgpu::Device, queue: wgpu::Queue, adapter: String, rt_ok: bool, width: u32, height: u32) -> Result<Renderer, String> {
        crate::validation::target_bytes(width,height,u64::from(device.limits().max_storage_buffer_binding_size))?;
        pass_times::begin(&device, &queue);
        let rt_ok = rt_ok && device.limits().max_storage_buffers_per_shader_stage >= 14;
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
        let resampling = rt_ok.then(|| resampling::Resampling::new(&device));
        let aov_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("studio aov"), entries: &[storage(0, false)] });
        let rt = rt_ok.then(|| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("studio rt"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::AccelerationStructure { vertex_return: false },
                    count: None,
                }, storage(1, true), storage(2, false)],
            });
            let module = own_kernel(&device, wgpu::ShaderModuleDescriptor {
                label: Some("trace rt"),
                source: wgpu::ShaderSource::Wgsl(
                    format!("{}\n{}", rt_source(), compact::RT_ENTRY_SOURCE).into(),
                ),
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("trace rt"), bind_group_layouts: &[Some(&trace_layout), Some(&layout)], immediate_size: 0 });
            Rt {
                floor_cache: None,
                layout, module, pl, trace: None, trace_specialized: std::collections::HashMap::new(), aniso_split: None, opaque_native: [None, None],
                #[cfg(feature = "oidn")]
                guides_native: [None, None, None],
                aovs_src: None, aovs: std::collections::HashMap::new(), resampled_src: None, resampled: Default::default(),
                photons: Default::default(), ahead: Vec::new(), group: None, tlas: None, blas: Vec::new(), parts: Vec::new(), instance_geometry: Vec::new(),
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
        #[cfg(feature = "oidn")]
        let ((accum, accum_mtl), (bgsum, bgsum_mtl), (gbuf, gbuf_mtl)) = (
            crate::denoise::create_shared_buffer(&device, &queue, "accum", pixels * 16, rw),
            crate::denoise::create_shared_buffer(&device, &queue, "bgsum", pixels * 16, rw),
            crate::denoise::create_shared_buffer(&device, &queue, "gbuf", pixels * 16, rw),
        );
        #[cfg(not(feature = "oidn"))]
        let (accum, bgsum, gbuf) = (
            buf("accum", pixels * 16, rw),
            buf("bgsum", pixels * 16, rw),
            buf("gbuf", pixels * 16, rw),
        );
        let mut r = Renderer {
            adapter,
            timings: Default::default(), sampling_policy: Default::default(),
            params: buf("params", std::mem::size_of::<Params>() as u64, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST),
            params_staging: buf("params staging", PARAMS_RING_SLOTS as u64 * PARAMS_STRIDE, wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST),
            post_params: (0..10).map(|_| buf("post params", std::mem::size_of::<PostParams>() as u64, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST)).collect(),
            accum, bgsum, gbuf,
            // Emission/luminance moments by default; expand lazily to include
            // RGB moments/edge flags and inverse film CDF for mode 0 / mode 3.
            ebuf: buf("ebuf", (pixels * 16).max(64), rw),
            ebuf_full: false,
            pixel_filter: Default::default(), film_reset: true, edge_classifier: None, convergence_probe: None, compaction: None,
            emitters: Default::default(),
            glow: glow::Glow::new(&device),
            // Lazily allocate large auxiliary buffers (photon grid, AOV guides,
            // post-processing ping-pong, packed/readback) only when the active
            // render path actually uses them.
            photon_replay: photon_replay_enabled().then(Box::default),
            reuse_photon_paths: true,
            light_motion: None,
            lean_paths: false,
            share: None,
            preserve_highlights: false,
            export_filter: false,
            photon_budget: PhotonBudget::Complete,
            coarse_photons: false,
            grid: buf("photon grid", 64, rw),
            aov: buf("aov", 64, rw),
            display: [buf("display a", 64, rw), buf("display b", 64, rw)],
            packed: buf("packed", 64, rw),
            history: [buf("history a", 64, rw), buf("history b", 64, rw)],
            history_index: 0, history_valid: false, previous_camera: [[0.;4];4],
            current_instance_worlds: Vec::new(),
            kept_meshes: None,
            whole_uploads: 0,
            renumber: None,
            previous_instance_worlds: Vec::new(),
            instant_neural: false,
            instant_cycles: false,
            refine: std::env::var_os("STUDIO_NO_REFINE").is_none(),
            detail_samples: 128,
            note_doubt: false,
            moment: None,
            keep_first_hits: false,
            first_hits: None,
            whole_round: 0,
            whole_active: 0,
            #[cfg(feature = "oidn")]
            exposure_photons: 0.,
            refine_noted: None,
            doubt_in_film: false,
            readback: buf("readback", 64, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
            f32_readback: std::cell::RefCell::new(None),
            scene_caps: 0,
            imported_models: false,
            scene_caps2: 0,
            timeline_cap_hints: 0,
            aniso_tri_fraction: 1.0,
            has_vertex_alpha: false,
            see_through: false,
            material_tri_counts: Vec::new(),
            solids: Default::default(),
            mirrors: Default::default(),
            focus: Default::default(),
            #[cfg(feature = "oidn")]
            floor_light: Default::default(),
            store_floor_light: true,
            total_tris: 0,
            uploaded_world_generation: None,
            streamed_map_row: None,
            opaque_layers: vec![false],
            coverage_layers: Vec::new(),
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
            env_rotation: 0.,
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
            native_steps: 0,
            parts: None,
            #[cfg(feature = "oidn")]
            frame_doubt: None,
            more_rays: 0,
            noisy_shot: false,
            last_trace_mode: 0,
            frame: 0,
            live: false,
            quality_temporal: false,
            export_temporal: false,
            centred: false,
            whole_paths: false,
            rays_per_level: 25.,
            rays_share: 1.,
            rays_mean: 0.,
            rays_free: 0.,
            one_if_held: false,
            noisy_part: 0.,
            takes: 1,
            #[cfg(feature = "oidn")]
            film_guide: None,
            #[cfg(feature = "oidn")]
            window: None,
            caustics: false,
            sharp_caustics: false,
            caustics_enabled: true,
            watch_caustics: None,
            keep_caustic_watch: false,
            caustic_watch: Default::default(),
            glow_aim: Default::default(),
            precompute_caustics: false,
            guide_samples: 64,
            adaptive_enabled: false,
            adaptive_floor: 0,
            scene_adaptive: Default::default(),
            even_haze: false,
            last_adaptive: None,
            budget_batch_samples: 4,
            shutter_guides: false,
            #[cfg(feature = "oidn")]
            grain: None,
            hardware_rt: true,
            rt,
            #[cfg(all(feature="metalfx",target_os="macos"))] metalfx:None,
            #[cfg(all(feature="metalfx",target_os="macos"))] parked_fx:None,
            #[cfg(all(feature="metalfx",feature="oidn",target_os="macos"))] settling:None,
            #[cfg(feature = "oidn")] oidn_shared:[accum_mtl,bgsum_mtl,gbuf_mtl],
            #[cfg(feature = "oidn")] aov_shared:None,
            #[cfg(feature = "oidn")] oidn_zc:None,
            #[cfg(feature = "oidn")] oidn_zc_failed: false,
            #[cfg(feature = "oidn")] last_zc_oidn_timings: None,
            last_surface:None,
            film_released: false,
            metalfx_enabled:metalfx_ok&&cfg!(all(feature="metalfx",target_os="macos"))&&std::env::var_os("STUDIO_NO_METALFX").is_none(),
            synchronous_metalfx_init: false,
            query:None,
            resampling, resampled_lighting: std::env::var_os("STUDIO_NO_RIS").is_none(),
            resolve_emissive_maps: false,
            other_lens_ahead: false,
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            other_lens: Default::default(),
            moving: false,
            short_lived: false,
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            stand_in: Default::default(),
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            ink: Default::default(),
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            outline: Default::default(),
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
        if (width,height)==(self.width,self.height) && !self.film_released {return Ok(false);}
        self.film_released=false;
        self.replace_film(u64::from(width)*u64::from(height));
        self.width=width;self.height=height;
        self.set_pixel_filter(self.pixel_filter)?;
        Ok(true)
    }

    /// Lets go of what only tracing needs: the film, the denoiser's networks,
    /// the scaler's pictures and the notes on lamps. The scene, the pipelines
    /// and the scaler stay, so the next trace starts at once, but from its
    /// first sample.
    pub fn release_at_rest(&mut self) {
        if self.film_released { return; }
        self.film_released=true;
        self.replace_film(4);
        self.release_glow_notes();
        if let Some(compaction) = &mut self.compaction {
            compaction.release(&self.device);
        }
        #[cfg(feature = "oidn")]
        {
            self.floor_light.rest();
            if let Some(zc) = self.oidn_zc.as_mut() {
                zc.rest();
            }
            self.film_guide = None;
            if let Some(window) = &mut self.window {
                window.rest();
            }
        }
        #[cfg(all(feature="metalfx",target_os="macos"))]
        self.rest_scalers();
    }

    fn replace_film(&mut self, pixels:u64) {
        // Drop the bindings before replacing their buffers, so they cannot
        // keep a complete old target alive alongside the replacement.
        self.trace_group=None;
        #[cfg(feature = "oidn")]
        if let Some(zc) = self.oidn_zc.as_mut() {
            zc.unbind_shared_buffers();
        }
        let rw=wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_DST|wgpu::BufferUsages::COPY_SRC;
        let buffer=|label,size,usage|self.device.create_buffer(&wgpu::BufferDescriptor{label:Some(label),size,usage,mapped_at_creation:false});
        #[cfg(feature = "oidn")]
        {
            let (a, am) = crate::denoise::create_shared_buffer(&self.device, &self.queue, "accum", pixels*16, rw);
            let (b, bm) = crate::denoise::create_shared_buffer(&self.device, &self.queue, "bgsum", pixels*16, rw);
            let (g, gm) = crate::denoise::create_shared_buffer(&self.device, &self.queue, "gbuf", pixels*16, rw);
            self.accum = a;
            self.bgsum = b;
            self.gbuf = g;
            self.oidn_shared = [am, bm, gm];
        }
        #[cfg(not(feature = "oidn"))]
        {
            self.accum=buffer("accum",pixels*16,rw);
            self.bgsum=buffer("bgsum",pixels*16,rw);
            self.gbuf=buffer("gbuf",pixels*16,rw);
        }
        self.ebuf=buffer("ebuf",(pixels*16).max(64),rw);
        self.ebuf_full=false;
        self.aov=buffer("aov",64,rw);
        #[cfg(feature = "oidn")]
        { self.aov_shared=None; }
        self.display=[buffer("display a",64,rw),buffer("display b",64,rw)];
        self.packed=buffer("packed",64,rw);
        self.readback=buffer("readback",64,wgpu::BufferUsages::MAP_READ|wgpu::BufferUsages::COPY_DST);
        *self.f32_readback.borrow_mut()=None;
        self.history=[buffer("history a",64,rw),buffer("history b",64,rw)];
        self.samples=0;self.history_valid=false;self.history_index=0;
        if let Some(r) = self.resampling.as_mut() {
            r.shrink(&self.device);
        }
        self.invalidate_resampling();
    }

    pub(super) fn ensure_full_ebuf(&mut self) {
        self.ensure_film_storage(0);
    }

    fn full_film_bytes(&self) -> u64 {
        // The tiles of a second look follow the film table, then the blocks that
        // aim at glowing meshes. See refine.wgsl and glow-aim.wgsl.
        let tile_list = u64::from(self.width.div_ceil(8) * self.height.div_ceil(8) + 1) * 16;
        let blocks = u64::from(self.width.div_ceil(16) * self.height.div_ceil(16)) * 16;
        u64::from(self.width) * u64::from(self.height) * 32 + 4096 + tile_list + blocks
    }

    fn ensure_film_storage(&mut self, extra: u64) {
        let needed = self.full_film_bytes() + extra;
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
        #[cfg(feature = "oidn")]
        if let Some(zc) = self.oidn_zc.as_mut() {
            zc.invalidate_pack_groups();
        }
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
        self.discard_replay();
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
        self.opaque_layers.clear();
        self.opaque_layers.push(all_rgba_opaque(rgba));
        self.base.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
        self.trace_group = None;
        // Includes removing the last material map. Motion vectors cannot
        // reproject a different image onto the same surface.
        self.samples = 0;
        self.invalidate_history();
    }

    fn ensure_photon_grid(&mut self) {
        let needed = if self.photon_replay.is_some() { photon_replay::BYTES } else { PHOTON_GRID_BYTES + focus::BYTES };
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

    // Run after the last photon write. Rebuilding from this trace's map
    // also covers moving lights, photon replay, and a newly allocated film.
    fn cache_floor(&mut self) {
        let rt = self.rt.as_mut().unwrap();
        let pipe = rt.floor_cache.get_or_insert_with(|| {
            self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("floor lookup"), layout: None, module: &rt.module,
                entry_point: Some("cache_floor"), compilation_options: Default::default(), cache: None,
            })
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("floor lookup"), layout: &pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 10, resource: self.ebuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 12, resource: self.grid.as_entire_binding() },
            ],
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&named_pass("floor lookup"));
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(128, 128, 3);
        }
        self.queue.submit([enc.finish()]);
    }

    fn ensure_guide_grid(&mut self) {
        if self.grid.size() < GUIDE_GRID_BYTES {
            let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
            self.grid = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("path guide grid"),
                size: GUIDE_GRID_BYTES,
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
            #[cfg(feature = "oidn")]
            {
                (self.aov, self.aov_shared) = crate::denoise::create_shared_buffer(&self.device, &self.queue, "aov", needed.max(64), rw);
            }
            #[cfg(not(feature = "oidn"))]
            {
                self.aov = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("aov"),
                    size: needed.max(64),
                    usage: rw,
                    mapped_at_creation: false,
                });
            }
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

    fn ensure_packed_buffer(&mut self) {
        let needed = (u64::from(self.width) * u64::from(self.height) * 4).max(64);
        if self.packed.size() < needed {
            let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
            self.packed = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("packed"),
                size: needed,
                usage: rw,
                mapped_at_creation: false,
            });
            // A different post path may promote the readback buffer
            // between a texture-only render and the next CPU frame.
            #[cfg(feature = "oidn")]
            if let Some(zc) = self.oidn_zc.as_mut() {
                zc.invalidate_pack_groups();
            }
        }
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

    /// Whether an upload of other meshes finds this world on the GPU, behind as
    /// many rows of `lights` and `instances`: it can then come without one.
    pub fn holds_world(&self, generation: u64, lights: usize, instances: usize) -> bool {
        self.uploaded_world_generation == Some(generation)
            && self.scene_buffers.len() == 5
            && self.light_count as usize == lights
            && self.instance_count as usize == instances
    }

    /// Only sky orientation, power or background visibility changed. The
    /// photon pass emits from analytic lights, never from the environment.
    /// The caller verifies the same emitters, surfaces and map pixels.
    pub fn refresh_streamed_map_controls(
        &mut self,
        mut controls: [f32; 4],
        resident: u64,
        next: u64,
    ) -> bool {
        let prefix = self.light_count as usize * 4 + self.instance_count as usize * 9;
        let Some(row) = self.streamed_map_row.filter(|&row| row >= prefix + 6) else {
            return false;
        };
        if self.uploaded_world_generation != Some(resident) {
            return false;
        }
        self.env_rotation = controls[0];
        controls[3] = (row - prefix) as f32;
        self.queue.write_buffer(&self.scene_buffers[3], (prefix + 1) as u64 * 16,
            bytemuck::bytes_of(&controls));
        self.uploaded_world_generation = Some(next);
        // Environment changes still invalidate cached indirect radiance.
        self.invalidate_resampling();
        true
    }

    /// Patch the map controls and final sampling rows before set_instanced_scene_streamed
    /// uploads the dynamic prefix. The caller must verify that the environment
    /// and instance layout still match the resident generation.
    pub fn refresh_streamed_light_table(
        &mut self,
        prepared: &Prepared,
        total_rows: usize,
        resident: u64,
        next: u64,
    ) -> bool {
        let Some(dst) = self.scene_buffers.get(3) else {
            return false;
        };
        let prefix = prepared.lights.len() * 4 + self.instance_count as usize * 9;
        let Some(gap) = self.streamed_map_row.and_then(|at| at.checked_sub(prefix + 6)) else {
            return false;
        };
        if self.uploaded_world_generation != Some(resident)
            || prepared.sdata.len() != prefix + 6
            || prepared.sdata[prefix][2] <= 0.
            || total_rows + gap > (dst.size() / 16) as usize
            || (gap != 0 && total_rows + gap > 1 << 24)
        {
            return false;
        }
        let mut header: [[f32; 4]; 6] = prepared.sdata[prefix..].try_into().unwrap();
        if header[0][1] > 1. && prepared.lights.len() != self.light_count as usize {
            return false;
        }
        offset_world_header(&mut header, gap);
        let mut rows = Vec::new();
        crate::environment::append_light_distribution(&mut rows, &prepared.lights, 0);
        let Some(start) = (total_rows + gap).checked_sub(rows.len()) else {
            return false;
        };
        if start < prefix + 6 + gap || (start - prefix) as f32 != header[4][2] {
            return false;
        }
        self.env_rotation = header[1][0];
        if prepared.lights.len() == self.light_count as usize {
            // Keep the adaptive sampling override for a controls-only edit.
            self.queue.write_buffer(dst, (prefix + 1) as u64 * 16, bytemuck::bytes_of(&header[1]));
        } else {
            self.queue.write_buffer(dst, prefix as u64 * 16, bytemuck::cast_slice(&header));
        }
        if !rows.is_empty() {
            self.queue
                .write_buffer(dst, start as u64 * 16, bytemuck::cast_slice(&rows));
        }
        self.uploaded_world_generation = Some(next);
        true
    }

    /// Copy `len` bytes into `dst` through at most two mapped 4 MB buffers, so
    /// a large upload never needs a second copy of its full size. `fill` writes
    /// the bytes from `at` on. Returns once the GPU has read them.
    fn stream_upload(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dst: &wgpu::Buffer,
        len: usize,
        mut fill: impl FnMut(&mut wgpu::BufferViewMut, usize, usize),
    ) {
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        let chunk = len.min(UPLOAD_CHUNK_BYTES);
        let aligned = |bytes: usize| (bytes as u64).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        let stages: Vec<_> = (0..len.div_ceil(chunk.max(1)).min(2))
            .map(|_| {
                let stage = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("studio upload chunk"),
                    size: aligned(chunk),
                    usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::MAP_WRITE,
                    mapped_at_creation: true,
                });
                (stage, Arc::new(AtomicBool::new(true)))
            })
            .collect();
        for (i, at) in (0..len).step_by(chunk.max(1)).enumerate() {
            let (stage, ready) = &stages[i % stages.len()];
            while !ready.load(Ordering::Acquire) {
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            }
            let count = chunk.min(len - at);
            let copy = aligned(count);
            {
                let mut view = stage.slice(..copy).get_mapped_range_mut().expect("upload stage map");
                fill(&mut view, at, count);
                view.slice(count..copy as usize).fill(0);
            }
            stage.unmap();
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(stage, 0, dst, at as u64, copy);
            queue.submit([enc.finish()]);
            if at + stages.len() * chunk < len {
                ready.store(false, Ordering::Release);
                let flag = ready.clone();
                stage.slice(..).map_async(wgpu::MapMode::Write, move |_| flag.store(true, Ordering::Release));
            }
        }
        drop(stages);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }

    fn create_scene_buffer(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        data: &[u8],
        extra: wgpu::BufferUsages,
    ) -> wgpu::Buffer {
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | extra;
        if data.len() <= UPLOAD_CHUNK_BYTES {
            // A binding may not be empty.
            let fallback = [0u8; std::mem::size_of::<crate::scene::GpuMaterial>()];
            return device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: if data.is_empty() { &fallback } else { data },
                usage,
            });
        }
        let dst = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (data.len() as u64).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT),
            usage,
            mapped_at_creation: false,
        });
        Self::stream_upload(device, queue, &dst, data.len(), |view, at, count| {
            view.slice(..count).copy_from_slice(&data[at..at + count]);
        });
        dst
    }

    fn write_buffer_chunked(&self, dst: &wgpu::Buffer, data: &[u8]) {
        if data.len() <= UPLOAD_CHUNK_BYTES {
            self.queue.write_buffer(dst, 0, data);
            return;
        }
        Self::stream_upload(&self.device, &self.queue, dst, data.len(), |view, at, count| {
            view.slice(..count).copy_from_slice(&data[at..at + count]);
        });
    }

    fn write_world_upload_into(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dst: &wgpu::Buffer,
        dynamic_prefix: &[[f32; 4]],
        upload: WorldUpload<'_>,
    ) {
        let total_rows = upload.stream_rows(dynamic_prefix.len());
        if total_rows == 0 {
            return;
        }
        // Small non-HDR updates (e.g. animated lights) can ride the next
        // submission. Staging and waiting here drains the entire preview queue.
        if upload.pixels.is_empty() && total_rows * 16 <= UPLOAD_CHUNK_BYTES {
            let mut offset = 0;
            for rows in [dynamic_prefix, &upload.header[..], upload.tail] {
                if !rows.is_empty() {
                    let bytes = bytemuck::cast_slice(rows);
                    queue.write_buffer(dst, offset, bytes);
                    offset += bytes.len() as u64;
                }
            }
            return;
        }
        // Logical row cursor across: 0=dynamic_prefix, 1=header, 2=pixels, 3=tail.
        let seg0_end = dynamic_prefix.len();
        let seg1_end = seg0_end + upload.header.len();
        let pixel_start = seg1_end + upload.gap();
        let seg2_end = pixel_start + upload.pixels.len();
        Self::stream_upload(device, queue, dst, total_rows * 16, |view, at, bytes| {
            let (row_cursor, count) = (at / 16, bytes / 16);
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
                } else if abs < pixel_start {
                    let take = (pixel_start - abs).min(rem);
                    view.slice(written * 16..(written + take) * 16).fill(0);
                    written += take;
                } else if abs < seg2_end {
                    let off = abs - pixel_start;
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
        });
    }

    fn create_sdata_buffer_streamed(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dynamic_prefix: &[[f32; 4]],
        upload: WorldUpload<'_>,
        total_rows: usize,
    ) -> wgpu::Buffer {
        let fallback_len = std::mem::size_of::<crate::scene::GpuMaterial>() as u64;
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
        self.discard_replay();
        self.photons_emitted = 0.;
        self.invalidate_resampling();
        self.uploaded_world_generation = None;
        self.streamed_map_row = None;
        // Release prior bindings, acceleration structures, and scene buffers
        // before allocating replacements so scene swaps do not double peak GPU memory.
        self.trace_group = None;
        if let Some(rt) = self.rt.as_mut() {
            rt.group = None;
            rt.tlas = None;
            rt.blas.clear();
            rt.parts.clear();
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
        let scene_buffer = |label, data, extra| {
            Self::create_scene_buffer(&self.device, &self.queue, label, data, extra)
        };
        self.scene_buffers = vec![
            scene_buffer("tris", bytemuck::cast_slice(&prepared.tris), wgpu::BufferUsages::empty()),
            scene_buffer("nodes", bytemuck::cast_slice(&prepared.nodes), wgpu::BufferUsages::empty()),
            scene_buffer("materials", bytemuck::cast_slice(&packed_materials), wgpu::BufferUsages::empty()),
            scene_buffer("scene data", bytemuck::cast_slice(&prepared.sdata), wgpu::BufferUsages::empty()),
            scene_buffer("positions", bytemuck::cast_slice(&prepared.positions), pos_extra),
        ];
        // Cache immutable per-geometry summary once on upload so placement and
        // material updates never need to rescan millions of triangles (or retain
        // CPU copies of `prepared.tris` / `prepared.positions`).
        let mut counts = vec![0u32; prepared.materials.len()];
        let mut has_vertex_alpha = false;
        self.solids.begin_triangles();
        self.solids.add_triangles(&prepared.tris);
        self.mirrors.begin_triangles(prepared.instancing.as_ref().map_or(&[], |i| &i.geometries));
        self.focus.begin_triangles(&prepared.materials, prepared.instancing.as_ref().map_or(&[], |i| &i.geometries));
        self.mirrors.add_triangles(&prepared.tris, &prepared.positions);
        self.focus.add_triangles(&prepared.tris, &prepared.positions);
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
        (self.bounds, self.base.extent) = scene_bounds(prepared, prepared.instancing.is_some());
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
        let light_motion = self.light_motion.take().filter(|m| {
            !geometry_changed
                && m.lights.len() == prepared.lights.len()
                && self.light_count as usize == prepared.lights.len()
                && self.instance_count as usize == placements.len()
        });
        if light_motion.is_none() {
            self.discard_replay();
        }
        let need_upload = geometry_changed || self.scene_buffers.is_empty();
        let dynamic_len = prepared.lights.len() * 4 + placements.len() * 9;
        let dynamic_prefix = &prepared.sdata[..dynamic_len.min(prepared.sdata.len())];
        let mut world_upload = world_upload;
        let mut reserved_rows = 0;
        let world_there = (need_upload && world_upload.is_none()
            && self.holds_world(world_generation, prepared.lights.len(), placements.len()))
            .then(|| self.scene_buffers[3].clone());
        if (need_upload && world_there.is_none()) || self.uploaded_world_generation != Some(world_generation) {
            self.streamed_map_row = None;
            if let Some(wu) = &mut world_upload {
                let limit = self.device.limits().max_storage_buffer_binding_size as usize / 16;
                reserved_rows = wu.reserve_lights(dynamic_prefix.len(), prepared.lights.len(), limit);
                if !wu.pixels.is_empty() {
                    self.streamed_map_row = Some(dynamic_prefix.len() + 6 + wu.gap());
                }
            }
        }
        if need_upload {
            let t_upload_start = Instant::now();
            // Every wait lasts until the GPU has done all it was given, other
            // apps' work included, so do without those that only save memory.
            let brief = self.moving && self.short_lived && triangle_count <= BRIEF_TRIANGLES;
            self.short_lived = self.moving;
            let mut kept = if material_tri_counts.as_ref().is_some_and(|c| c.len() == prepared.materials.len()) {
                self.take_kept(geometries, placements, triangle_count)
            } else {
                self.kept_meshes = None;
                None
            };
            self.photons_emitted = 0.;
            self.invalidate_resampling();
            self.trace_group = None;
            if let Some(rt) = self.rt.as_mut() {
                rt.group = None;
                rt.tlas = None;
                rt.blas.clear();
                rt.parts.clear();
            }
            self.scene_buffers.clear();
            if kept.is_none() {
                self.whole_uploads += 1;
                self.history_valid = false;
                self.previous_instance_worlds.clear();
            }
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
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let pos_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("positions"),
                size: pos_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC | pos_extra,
                mapped_at_creation: false,
            });

            let need_counts = material_tri_counts
                .as_ref()
                .is_none_or(|c| c.len() != prepared.materials.len());
            let mut counts = material_tri_counts
                .filter(|c| c.len() == prepared.materials.len())
                .unwrap_or_else(|| vec![0u32; prepared.materials.len()]);
            let mut has_vertex_alpha = false;
            if let Some(kept) = &kept {
                // What is kept may have them still.
                has_vertex_alpha = self.has_vertex_alpha
                    | self.copy_kept(kept, &prepared.materials, geometries, &tris_buf, &pos_buf, &mut fill_chunk);
            } else {
                self.solids.begin_triangles();
                self.mirrors.begin_triangles(geometries);
                self.focus.begin_triangles(&prepared.materials, geometries);
            }
            if triangle_count > 0 && kept.is_none() {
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
                    self.solids.add_triangles(&cpu_tris[..written]);
                    self.mirrors.add_triangles(&cpu_tris[..written], &cpu_pos);
                    self.focus.add_triangles(&cpu_tris[..written], &cpu_pos);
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
                if !brief {
                    let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
                }
            }

            let t_after_stream = Instant::now();
            self.has_vertex_alpha = has_vertex_alpha;
            self.material_tri_counts = counts;
            self.total_tris = triangle_count;
            self.light_count = prepared.lights.len() as u32;
            if let Some(wu) = world_upload {
                self.update_env_texture_from_world_upload(wu);
            } else if world_there.is_none() {
                self.update_env_texture(prepared);
            }
            let t_after_env = Instant::now();
            self.uploaded_world_generation = Some(world_generation);
            self.set_placement_bounds(prepared, top_nodes);
            self.adaptive_floor = 0;
            self.set_camera(scene);
            self.mirrors.update(&prepared.materials, geometries, placements);
            self.focus.update(&prepared.materials, geometries, placements);
            self.classify_scene(scene, prepared);
            self.release_photon_grid();

            let nodes_buf = Self::create_scene_buffer(
                &self.device,
                &self.queue,
                "nodes",
                bytemuck::cast_slice(&prepared.nodes),
                wgpu::BufferUsages::empty(),
            );
            let packed_materials = pack_materials_for_gpu(&prepared.materials);
            let mats_buf = Self::create_scene_buffer(
                &self.device,
                &self.queue,
                "materials",
                bytemuck::cast_slice(&packed_materials),
                wgpu::BufferUsages::empty(),
            );

            // Populate glow emitter brightness before computing prewarm_spec and
            // MetalFX guide caps so the prewarmed RT pipeline matches trace_mask
            // on the very first frame (eliminating a duplicate 2-4s RT compile on open).
            self.glow.update(&prepared.materials, geometries, placements, true);

            // Overlap CPU/MetalFX initialization and specialized RT pipeline
            // compilation with GPU-bound `sdata` upload and BLAS/TLAS builds
            // (after CPU-heavy geometry streaming completes, avoiding P-core contention).
            let will_have_rt = self.hardware_rt
                && self.rt.is_some()
                && !geometries.is_empty()
                && !placements.is_empty();
            let prewarm_spec = prewarm_metalfx.and_then(|(_, _, mode_opt)| {
                // Use the upcoming trace mode, not the previous frame's live flag.
                // Opacity is already known because maps are uploaded before geometry.
                let mask = self.trace_mask(self.uses_photons(mode_opt == 1), mode_opt)?;
                let caps2 = self.effective_scene_caps2(mode_opt);
                let rt = self.rt.as_ref()?;
                #[cfg(all(feature = "metalfx", target_os = "macos"))]
                if mode_opt == 2 && self.has_stand_in(mask, caps2) {
                    return None;
                }
                if will_have_rt && rt.find_specialized_trace(mask, caps2, mode_opt).is_none() {
                    Some((mask, caps2, mode_opt))
                } else {
                    None
                }
            });
            let prewarm_aniso = prewarm_spec.filter(|&(mask, caps2, mode_opt)| {
                self.use_aniso_split(Some(mask)).is_some()
                    && self
                        .rt
                        .as_ref()
                        .and_then(|rt| rt.aniso_split.as_ref())
                        .is_none_or(|s| !s.pipelines.contains_key(&(mask, caps2, mode_opt)))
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

            self.solids.update(&prepared.materials, geometries, placements, &self.opaque_layers);
            let solids = &self.solids;
            let device = &self.device;
            let queue = &self.queue;
            let rt_ref = self.rt.as_ref();
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            let (trace_layout, iw, ih) = (&self.trace_layout, self.width, self.height);

            let (sdata_buf, built_rt, prebuilt_pipe, prebuilt_aniso, prebuilt_fx) = std::thread::scope(|scope| {
                let pipe_handle = prewarm_spec.map(|(mask, caps2, mode_opt)| {
                    let rt = rt_ref.unwrap();
                    scope.spawn(move || {
                        ((mask, caps2, mode_opt), Self::compile_specialized(device, &rt.pl, &rt.module, mask, caps2, mode_opt))
                    })
                });
                let aniso_handle = prewarm_aniso.map(|(mask, caps2, mode_opt)| {
                    let split = rt_ref.unwrap().aniso_split.as_ref().unwrap();
                    scope.spawn(move || {
                        ((mask, caps2, mode_opt), Self::compile_aniso_split_pair(device, &split.pl, &split.module, mask, caps2, mode_opt))
                    })
                });
                #[cfg(all(feature = "metalfx", target_os = "macos"))]
                let fx_handle = do_fx_prewarm.map(|(ow, oh, mode_opt)| {
                    let ray_layout = will_have_rt.then(|| &rt_ref.unwrap().layout);
                    // The guide pass never traces photon paths.
                    let precompile_guides = self.specialized_cap_mask(false)
                        .map(|mask| (self.guide_cap_mask(mask, mode_opt), mode_opt));
                    let synchronous = self.synchronous_metalfx_init;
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
                            synchronous,
                        )
                    })
                });
                #[cfg(not(all(feature = "metalfx", target_os = "macos")))]
                let fx_handle: Option<std::thread::ScopedJoinHandle<'_, Result<(), String>>> = None;

                let t_sdata = Instant::now();
                let sdata_buf = if let Some(there) = world_there {
                    queue.write_buffer(&there, 0, bytemuck::cast_slice(dynamic_prefix));
                    there
                } else if let Some(wu) = world_upload {
                    Self::create_sdata_buffer_streamed(device, queue, dynamic_prefix, wu, reserved_rows)
                } else {
                    Self::create_scene_buffer(
                        device,
                        queue,
                        "scene data",
                        bytemuck::cast_slice(&prepared.sdata),
                        wgpu::BufferUsages::empty(),
                    )
                };
                let sdata_ms = t_sdata.elapsed().as_secs_f64() * 1000.0;
                let built_rt = if let Some(rt) = rt_ref
                    && !geometries.is_empty()
                    && !placements.is_empty()
                {
                    let (blases, parts) = match &mut kept {
                        Some(kept) => kept.structures(device, queue, &pos_buf, geometries, solids.splits()),
                        None => (
                            Self::build_compacted_blases(device, queue, &pos_buf, geometries, brief, brief),
                            Self::build_parts(device, queue, &pos_buf, solids.splits(), brief),
                        ),
                    };
                    let (tlas, group) = Self::build_tlas_and_group(
                        device, queue, &rt.layout, &blases, &parts, placements, solids, &self.glow);
                    Some((blases, parts, tlas, group))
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
                if let Some((blases, parts, tlas, group)) = built_rt {
                    rt.blas = blases;
                    rt.parts = parts;
                    rt.instance_geometry = placements.iter().map(|p| p.geometry as u32).collect();
                    rt.tlas = Some(tlas);
                    rt.group = Some(group);
                } else {
                    rt.instance_geometry.clear();
                }
                if let Some((key, pipe)) = prebuilt_pipe {
                    programs::insert(&mut rt.trace_specialized, 24, key, pipe);
                }
                if let Some((key, pair)) = prebuilt_aniso
                    && let Some(split) = rt.aniso_split.as_mut()
                {
                    programs::insert(&mut split.pipelines, 16, key, pair);
                }
            }
            if self.rt.as_ref().is_some_and(|rt| rt.group.is_none()) {
                self.bind_empty_rt();
            }
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            if let Some(fx) = prebuilt_fx {
                self.metalfx = Some(fx);
            }
            #[cfg(not(all(feature = "metalfx", target_os = "macos")))]
            let _ = prebuilt_fx;
            self.emitters.update(prepared, Some((geometries, placements)));
            return;
        } else {
            self.invalidate_resampling();
            self.photons_emitted = 0.;
            self.queue.write_buffer(&self.scene_buffers[1], 0, bytemuck::cast_slice(&prepared.nodes[..top_nodes]));
            let packed_materials = pack_materials_for_gpu(&prepared.materials);
            self.queue.write_buffer(&self.scene_buffers[2], 0, bytemuck::cast_slice(&packed_materials));
            if self.uploaded_world_generation != Some(world_generation) {
                if let Some(wu) = world_upload {
                    let needed = (reserved_rows * 16) as u64;
                    if self.scene_buffers[3].size() < needed {
                        self.scene_buffers[3] = Self::create_sdata_buffer_streamed(
                            &self.device,
                            &self.queue,
                            dynamic_prefix,
                            wu,
                            reserved_rows,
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
                    self.write_buffer_chunked(&self.scene_buffers[3], bytemuck::cast_slice(&prepared.sdata));
                    self.light_count = prepared.lights.len() as u32;
                    self.update_env_texture(prepared);
                }
                self.uploaded_world_generation = Some(world_generation);
            } else {
                self.queue.write_buffer(&self.scene_buffers[3], 0, bytemuck::cast_slice(dynamic_prefix));
                self.light_count = prepared.lights.len() as u32;
            }
            self.set_placement_bounds(prepared, top_nodes);
            self.adaptive_floor = 0;
            self.set_camera(scene);
            if let Some(m) = light_motion {
                self.observe_placements(placements, &m.boxes,
                    &dynamic_prefix[prepared.lights.len() * 4..], &m.layers, &m.lights);
            }
        }
        self.apply_placements(scene, prepared, geometries, placements, need_upload);
    }

    /// Write some of the resident meshes again where they are: `dirty` indexes
    /// `geometries`, whose ranges are those of the last streamed upload. An
    /// upload with `geometry_changed` false must follow, for the placements.
    pub fn patch_geometry<F>(&mut self, geometries: &[RtGeometry], dirty: &[usize], keep_history: bool, mut fill: F)
    where
        F: FnMut(usize, &mut [[f32; 4]], &mut [crate::scene::GpuTri]) -> (usize, bool),
    {
        self.discard_replay();
        self.photons_emitted = 0.;
        if !keep_history {
            self.history_valid = false;
            self.previous_instance_worlds.clear();
        }
        let most = dirty.iter().map(|&i| geometries[i].vertex_count as usize / 3).max().unwrap_or(0);
        let mut tris: Vec<crate::scene::GpuTri> = vec![bytemuck::Zeroable::zeroed(); most];
        let mut positions = vec![[0f32; 4]; most * 3];
        for &index in dirty {
            let first = geometries[index].first_vertex as usize / 3;
            let count = geometries[index].vertex_count as usize / 3;
            let (tris, positions) = (&mut tris[..count], &mut positions[..count * 3]);
            let mut done = 0;
            while done < count {
                let (written, alpha) = fill(first + done, &mut positions[done * 3..], &mut tris[done..]);
                assert!(written > 0, "a patched mesh lies within the stream");
                self.has_vertex_alpha |= alpha;
                done += written;
            }
            self.queue.write_buffer(&self.scene_buffers[0], std::mem::size_of_val(&tris[..1]) as u64 * first as u64,
                bytemuck::cast_slice(tris));
            self.queue.write_buffer(&self.scene_buffers[4], 48 * first as u64, bytemuck::cast_slice(positions));
            self.mirrors.replace_mesh(first as u32, tris, positions);
            self.focus.replace_mesh(first as u32, tris, positions);
        }
        self.glow.textures_changed();
        let Some(rt) = self.rt.as_mut() else { return };
        // The placements are bound to the old structures until rebuilt.
        rt.group = None;
        if rt.blas.len() != geometries.len() {
            return;
        }
        let ranges: Vec<_> = dirty.iter().map(|&i| geometries[i].clone()).collect();
        let built = Self::build_compacted_blases(&self.device, &self.queue, &self.scene_buffers[4], &ranges, true, self.moving);
        for (&index, blas) in dirty.iter().zip(built) {
            rt.blas[index] = blas;
        }
        if self.moving {
            for g in &ranges {
                self.solids.loosen(g.first_vertex / 3);
            }
            rt.parts.retain(|(split, _)| self.solids.splits().contains(split));
        }
        // The parts that shadow rays meet are cut from the same triangles.
        let touched = |split: &solids::Split| {
            let first = split.first();
            ranges.iter().any(|g| (g.first_vertex / 3..(g.first_vertex + g.vertex_count) / 3).contains(&first))
        };
        for part in rt.parts.iter_mut().filter(|p| touched(&p.0)) {
            let mut made = Self::build_parts(&self.device, &self.queue, &self.scene_buffers[4], std::slice::from_ref(&part.0), self.moving);
            *part = made.pop().expect("one for one");
        }
    }

    /// Upload a scene (geometry, materials, lights, camera). Resets accumulation.
    pub fn set_scene(&mut self, scene: &Scene, prepared: &Prepared) {
        self.upload_scene_buffers(scene, prepared);
        let instances = prepared.instancing.as_ref()
            .map(|i| (i.geometries.as_slice(), i.placements.as_slice()));
        self.emitters.update(prepared, instances);
        let (g, p) = instances.unwrap_or_default();
        self.solids.update(&prepared.materials, g, p, &self.opaque_layers);
        self.mirrors.update(&prepared.materials, g, p);
        self.focus.update(&prepared.materials, g, p);
        if let Some((geometries, placements)) = instances {
            self.glow.update(&prepared.materials, geometries, placements, true);
        } else {
            let whole = RtGeometry { first_vertex: 0, vertex_count: prepared.positions.len() as u32 };
            let transform = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];
            self.glow.update(&prepared.materials, &[whole], &[RtPlacement { geometry: 0, transform, triangle_offset: 0 }], true);
        }
        self.classify_scene(scene, prepared);
        self.release_photon_grid();
        if let Some(i) = &prepared.instancing {
            self.build_instanced_rt(&i.geometries, &i.placements, true);
        } else {
            self.build_rt(prepared.positions.len() as u32);
        }
    }

    /// Native host upload. Geometry stays resident across camera/transform edits.
    /// `top_nodes` is the mutable TLAS prefix; BLAS nodes and triangles are immutable.
    pub fn set_instanced_scene(&mut self, scene: &Scene, prepared: &Prepared,
        geometries: &[RtGeometry], placements: &[RtPlacement], top_nodes: usize,
        geometry_changed: bool) {
        self.discard_replay();
        // This upload may change materials, lights or visibility without
        // changing their counts. Camera-only updates use set_camera instead.
        let need_upload = geometry_changed || self.scene_buffers.is_empty();
        if need_upload {
            self.upload_scene_buffers(scene, prepared);
            self.set_placement_bounds(prepared, top_nodes);
            self.base.bounds = self.bounds;
        } else {
            self.invalidate_resampling();
            self.photons_emitted = 0.;
            self.queue.write_buffer(&self.scene_buffers[1], 0, bytemuck::cast_slice(&prepared.nodes[..top_nodes]));
            let packed_materials = pack_materials_for_gpu(&prepared.materials);
            self.queue.write_buffer(&self.scene_buffers[2], 0, bytemuck::cast_slice(&packed_materials));
            // This contiguous upload replaces any padded streamed map.
            self.uploaded_world_generation = None;
            self.streamed_map_row = None;
            self.queue.write_buffer(&self.scene_buffers[3], 0, bytemuck::cast_slice(&prepared.sdata));
            self.light_count = prepared.lights.len() as u32;
            self.update_env_texture(prepared);
            self.set_placement_bounds(prepared, top_nodes);
            self.adaptive_floor = 0;
            self.set_camera(scene);
        }
        self.apply_placements(scene, prepared, geometries, placements, need_upload);
    }

    /// Refresh only the mutable tree and instance rows. The caller must
    /// retain identical geometry, materials, lights and packed world data.
    pub fn update_instance_placements(&mut self, scene: &Scene, prepared: &Prepared) {
        self.update_bounded_placements(scene, prepared, &[]);
    }

    /// Announce that the next streamed upload changes nothing except light
    /// values and placements. The caller has compared every other input.
    /// `lights` marks the ones that differ from the last upload.
    pub fn expect_light_motion(&mut self, boxes: &[[[f32; 3]; 2]], layers: Vec<bool>, lights: Vec<bool>) {
        if self.photon_replay.is_some() && self.reuse_photon_paths {
            self.light_motion = Some(LightMotion { boxes: boxes.to_vec(), layers, lights });
        }
    }

    /// Placement-only edit, with conservative world-space bounds in TLAS
    /// order. Same immutable inputs as update_instance_placements.
    pub fn update_bounded_placements(&mut self, scene: &Scene, prepared: &Prepared, boxes: &[[[f32; 3]; 2]]) {
        self.update_placements_with_motion_hints(scene, prepared, boxes, &[]);
    }

    /// Same as update_bounded_placements, with optional motion hints indexed
    /// by zero-based layer ID. Hints can only add guards to a new capture.
    pub fn update_placements_with_motion_hints(
        &mut self, scene: &Scene, prepared: &Prepared, boxes: &[[[f32; 3]; 2]], moving: &[bool],
    ) {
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
        self.set_placement_bounds(prepared, instances.top_nodes);
        self.set_camera(scene);
        self.observe_placements(&instances.placements, boxes, &prepared.sdata[start..end], moving, &[]);
        self.apply_placements(scene, prepared, &instances.geometries, &instances.placements, false);
    }

    /// Derive every renderer choice that depends on the uploaded materials,
    /// lights and instances. The per-geometry summaries must be current.
    fn classify_scene(&mut self, scene: &Scene, prepared: &Prepared) {
        let counts = (self.material_tri_counts.len() == prepared.materials.len())
            .then_some(self.material_tri_counts.as_slice());
        self.imported_models = prepared.materials.iter().any(|m| m.imported[5][3] > 0.5);
        self.scene_caps = compute_scene_caps_cached(
            prepared,
            self.light_count,
            self.instance_count,
            Some(self.has_vertex_alpha),
            counts,
            &mut self.coverage_layers,
        );
        self.scene_caps2 = compute_scene_caps2(scene, prepared);
        self.see_through = (self.has_vertex_alpha && self.scene_caps & SPEC_VERTEX_COLOR != 0)
            || prepared.materials.iter().any(|m| m.extra[2] < 1. || m.policy[2] > 1.);
        self.scene_adaptive = scene.world.adaptive;
        self.even_haze = scene.world.atmosphere.density > 0. && scene.world.volumes.is_empty();
        self.aniso_tri_fraction = compute_aniso_tri_fraction(&prepared.materials, counts, self.total_tris);
        // Caustics only where something can focus light: glass or polished metal.
        self.caustics = prepared.materials.iter().any(crate::scene::GpuMaterial::can_cast_caustics);
        self.sharp_caustics = prepared
            .materials
            .iter()
            .any(|m| m.max_transmission() > 0.5 || (m.base[3] > 0.5 && m.spec[0] < 0.12));
        self.has_gi_surfaces = match counts {
            Some(counts) => compute_gi_eligible_from_counts(scene, &prepared.materials, counts, self.total_tris),
            None => compute_gi_eligible(scene, prepared),
        };
        self.base.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
    }

    /// Give back a photon map that the new scene cannot use.
    fn release_photon_grid(&mut self) {
        if !self.caustics && self.grid.size() > 64 {
            self.grid = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("photon grid"),
                size: 64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            self.trace_group = None;
        }
    }

    fn apply_placements(&mut self, scene: &Scene, prepared: &Prepared,
        geometries: &[RtGeometry], placements: &[RtPlacement], geometry_changed: bool) {
        self.emitters.update(prepared, Some((geometries, placements)));
        self.glow.update(&prepared.materials, geometries, placements, geometry_changed);
        self.solids.update(&prepared.materials, geometries, placements, &self.opaque_layers);
        self.mirrors.update(&prepared.materials, geometries, placements);
        self.focus.update(&prepared.materials, geometries, placements);
        self.instance_count = placements.len() as u32;
        if placements.len() != self.previous_instance_worlds.len() {
            self.previous_instance_worlds.clear();
        }
        self.current_instance_worlds = placements.iter().map(|p| p.transform).collect();
        self.classify_scene(scene, prepared);
        self.build_instanced_rt(geometries, placements, geometry_changed);
    }

    /// `brief` ones are gone by the next picture: compacting them would only
    /// hold this one up.
    fn build_compacted_blases(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pos_buf: &wgpu::Buffer,
        geometries: &[RtGeometry],
        brief: bool,
        passing: bool,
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
        let compact_flags = wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
            | wgpu::AccelerationStructureFlags::ALLOW_COMPACTION;
        let fast_flags = Self::mesh_flags(passing);
        let t_blas = Instant::now();
        // Compact meshes large enough for compaction to save meaningful VRAM,
        // keeping the single-BLAS-per-encoder path (avoiding Metal multi-BLAS
        // compaction issues). Smaller meshes (up to 16k triangles) save at
        // most a few hundred kB when compacted and would each wait for the
        // GPU, which shows as a hitch when one appears mid-playback; build
        // them in batched encoders with no compaction stall.
        const COMPACT_MIN_VERTS: u32 = 49_152;
        const LARGE_MESH_VERTS: u32 = 300_000;
        const SMALL_BATCH_VERTS: u32 = 150_000;
        let mut out: Vec<Option<wgpu::Blas>> = (0..geometries.len()).map(|_| None).collect();
        let mut small_batch: Vec<(usize, wgpu::Blas)> = Vec::new();
        let mut small_batch_verts: u32 = 0;
        let flush_small = |batch: &mut Vec<(usize, wgpu::Blas)>,
                           batch_verts: &mut u32,
                           out: &mut [Option<wgpu::Blas>]| {
            if batch.is_empty() {
                return;
            }
            let entries: Vec<_> = batch
                .iter()
                .map(|(idx, blas)| wgpu::BlasBuildEntry {
                    blas,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(vec![
                        wgpu::BlasTriangleGeometry {
                            size: &sizes[*idx],
                            vertex_buffer: pos_buf,
                            first_vertex: geometries[*idx].first_vertex,
                            vertex_stride: 16,
                            index_buffer: None,
                            first_index: None,
                            transform_buffer: None,
                            transform_buffer_offset: None,
                        },
                    ]),
                })
                .collect();
            let mut build = device.create_command_encoder(&Default::default());
            build.build_acceleration_structures(entries.iter(), std::iter::empty::<&wgpu::Tlas>());
            queue.submit([build.finish()]);
            for (idx, blas) in batch.drain(..) {
                out[idx] = Some(blas);
            }
            *batch_verts = 0;
        };
        let mut pending: Option<(usize, wgpu::Blas, std::sync::Arc<std::sync::atomic::AtomicBool>)> = None;
        let mut compacted_any = false;
        let flush_pending =
            |pending: &mut Option<(usize, wgpu::Blas, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
             out: &mut [Option<wgpu::Blas>],
             compacted_any: &mut bool| {
                if let Some((idx, blas, ready)) = pending.take() {
                    while !ready.load(std::sync::atomic::Ordering::Acquire) {
                        let _ = device.poll(wgpu::PollType::wait_indefinitely());
                    }
                    if blas.ready_for_compaction() {
                        out[idx] = Some(queue.compact_blas(&blas));
                        *compacted_any = true;
                    } else {
                        out[idx] = Some(blas);
                    }
                }
            };
        for (idx, (size, g)) in sizes.iter().zip(geometries.iter()).enumerate() {
            if brief || g.vertex_count < COMPACT_MIN_VERTS {
                if small_batch_verts.saturating_add(g.vertex_count) > SMALL_BATCH_VERTS {
                    flush_small(&mut small_batch, &mut small_batch_verts, &mut out);
                }
                let blas = device.create_blas(
                    &wgpu::CreateBlasDescriptor {
                        label: Some("studio mesh blas"),
                        flags: fast_flags,
                        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                    },
                    wgpu::BlasGeometrySizeDescriptors::Triangles {
                        descriptors: vec![size.clone()],
                    },
                );
                small_batch.push((idx, blas));
                small_batch_verts = small_batch_verts.saturating_add(g.vertex_count);
                continue;
            }
            flush_small(&mut small_batch, &mut small_batch_verts, &mut out);
            if g.vertex_count > LARGE_MESH_VERTS {
                flush_pending(&mut pending, &mut out, &mut compacted_any);
            }
            let blas = device.create_blas(
                &wgpu::CreateBlasDescriptor {
                    label: Some("studio mesh blas"),
                    flags: compact_flags,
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
            flush_pending(&mut pending, &mut out, &mut compacted_any);
            pending = Some((idx, blas, ready));
        }
        flush_small(&mut small_batch, &mut small_batch_verts, &mut out);
        flush_pending(&mut pending, &mut out, &mut compacted_any);
        if compacted_any {
            // compact_blas records a pending queue write. Polling alone only
            // waits for prior submissions.
            queue.submit([]);
        }
        if !out.is_empty() {
            // Finish all BLAS builds and compactions before Metal reads the
            // new BLAS bounds for the first top-level acceleration build.
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        let compacted_blases: Vec<wgpu::Blas> = out.into_iter().map(Option::unwrap).collect();
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!(
                "STUDIO_BLAS_TIMING count={} blas_ms={:.2}",
                compacted_blases.len(),
                t_blas.elapsed().as_secs_f64() * 1000.0,
            );
        }
        compacted_blases
    }

    /// Of a mesh in its shape of this picture only, the rays do not win back what
    /// the better tree costs to build.
    fn mesh_flags(passing: bool) -> wgpu::AccelerationStructureFlags {
        if passing {
            wgpu::AccelerationStructureFlags::PREFER_FAST_BUILD
        } else {
            wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
        }
    }

    fn build_parts(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pos_buf: &wgpu::Buffer,
        splits: &[solids::Split],
        passing: bool,
    ) -> Vec<(solids::Split, [wgpu::Blas; 2])> {
        let build = |triangles: &[std::ops::Range<u32>]| {
            let corners: Vec<u32> = triangles.iter().flat_map(|r| 3 * r.start..3 * r.end).collect();
            let index = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("shadow part corners"),
                size: 4 * corners.len() as u64,
                usage: wgpu::BufferUsages::BLAS_INPUT | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&index, 0, bytemuck::cast_slice(&corners));
            let size = wgpu::BlasTriangleGeometrySizeDescriptor {
                vertex_format: wgpu::VertexFormat::Float32x3,
                vertex_count: corners.last().map_or(0, |last| last + 1),
                index_format: Some(wgpu::IndexFormat::Uint32),
                index_count: Some(corners.len() as u32),
                flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
            };
            let blas = device.create_blas(
                &wgpu::CreateBlasDescriptor {
                    label: Some("shadow part"),
                    flags: Self::mesh_flags(passing),
                    update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                },
                wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: vec![size.clone()] },
            );
            let mut enc = device.create_command_encoder(&Default::default());
            enc.build_acceleration_structures(
                [&wgpu::BlasBuildEntry {
                    blas: &blas,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                        size: &size,
                        vertex_buffer: pos_buf,
                        first_vertex: 0,
                        vertex_stride: 16,
                        index_buffer: Some(&index),
                        first_index: Some(0),
                        transform_buffer: None,
                        transform_buffer_offset: None,
                    }]),
                }],
                std::iter::empty::<&wgpu::Tlas>(),
            );
            queue.submit([enc.finish()]);
            blas
        };
        let parts: Vec<_> = splits.iter().map(|s| (s.clone(), [build(&s.solid), build(&s.clear)])).collect();
        if !parts.is_empty() {
            // As in build_compacted_blases: Metal reads their bounds next.
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        parts
    }

    fn build_tlas_and_group(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        blases: &[wgpu::Blas],
        parts: &[(solids::Split, [wgpu::Blas; 2])],
        placements: &[RtPlacement],
        solids: &solids::Solids,
        glow: &glow::Glow,
    ) -> (wgpu::Tlas, wgpu::BindGroup) {
        // What only shadow rays meet comes last, so that every other ray finds
        // an object at its place in the instance data.
        let shadows: Vec<_> = placements
            .iter()
            .zip(solids.masks())
            .zip(solids.split_of())
            .flat_map(|((p, &mask), split)| match split {
                Some(s) => vec![
                    wgpu::TlasInstance::new(&parts[*s].1[0], p.transform, solids::BLOCKS, solids::SOLID_SHADOW),
                    wgpu::TlasInstance::new(&parts[*s].1[1], p.transform, 0, solids::CLEAR_SHADOW),
                ],
                None if mask == solids::SOLID => vec![wgpu::TlasInstance::new(
                    &blases[p.geometry], p.transform, solids::BLOCKS, solids::SOLID_SHADOW)],
                None => Vec::new(),
            })
            .collect();
        let mut tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: Some("studio instances"),
            max_instances: (placements.len() + shadows.len()) as u32,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        });
        for (i, p) in placements.iter().enumerate() {
            tlas[i] = Some(wgpu::TlasInstance::new(
                &blases[p.geometry],
                p.transform,
                p.triangle_offset,
                solids.masks()[i],
            ));
        }
        for (i, shadow) in shadows.into_iter().enumerate() {
            tlas[placements.len() + i] = Some(shadow);
        }
        let mut enc = device.create_command_encoder(&Default::default());
        enc.build_acceleration_structures(std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(), [&tlas]);
        queue.submit([enc.finish()]);
        let group = rt_group(device, layout, &tlas, glow);
        (tlas, group)
    }

    /// A scene without a triangle (its model still loading, or missing) has
    /// structures too, with nothing in them. Without them it is drawn by the
    /// software tracer, whose one shader takes a Mac most of a minute to
    /// compile the first time: an empty viewer held up everything after it.
    fn bind_empty_rt(&mut self) {
        let Some(rt) = self.rt.as_mut() else { return };
        let tlas = self.device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: Some("studio empty scene"),
            max_instances: 1,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.build_acceleration_structures(std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(), [&tlas]);
        self.queue.submit([enc.finish()]);
        rt.group = Some(rt_group(&self.device, &rt.layout, &tlas, &self.glow));
        rt.tlas = Some(tlas);
    }

    fn build_instanced_rt(&mut self, geometries: &[RtGeometry], placements: &[RtPlacement], rebuild: bool) {
        let Some(rt) = self.rt.as_mut() else { return };
        if geometries.is_empty() || placements.is_empty() {
            rt.instance_geometry.clear();
            self.bind_empty_rt();
            return;
        }
        let solids = &self.solids;
        let kept = rt.parts.iter().map(|p| &p.0).eq(solids.splits());
        // Light, world and material edits still update shading data and
        // invalidate history. Only skip the acceleration build for an exact
        // ordered match on the same resident set of bottom-level structures.
        if !rebuild && kept && rt.group.is_some() && rt.blas.len() == geometries.len()
            && rt.instance_geometry.len() == placements.len()
            && let Some(tlas) = &rt.tlas
            && tlas.get().iter().zip(&rt.instance_geometry).zip(placements).zip(solids.masks()).all(
                |(((slot, &geometry), p), &mask)| slot.as_ref().is_some_and(|i| {
                    geometry as usize == p.geometry && i.custom_data == p.triangle_offset
                        && i.mask == mask && i.transform.map(f32::to_bits) == p.transform.map(f32::to_bits)
                }),
            )
        {
            return;
        }
        if rebuild || rt.blas.len() != geometries.len() {
            rt.group = None;
            rt.tlas = None;
            rt.blas.clear();
            rt.blas = Self::build_compacted_blases(&self.device, &self.queue, &self.scene_buffers[4], geometries, false, false);
        }
        if rebuild || !kept {
            rt.parts = Self::build_parts(&self.device, &self.queue, &self.scene_buffers[4], solids.splits(), false);
        }
        rt.instance_geometry.clear();
        rt.instance_geometry.extend(placements.iter().map(|p| p.geometry as u32));
        let (tlas, group) = Self::build_tlas_and_group(
            &self.device, &self.queue, &rt.layout, &rt.blas, &rt.parts, placements, solids, &self.glow);
        rt.group = Some(group);
        rt.tlas = Some(tlas);
    }

    /// The mask of a mesh's second instance, which only shadow rays may meet.
    fn shadow_mask(mask: u8) -> u8 {
        if mask == solids::SOLID { solids::SOLID_SHADOW } else { 0 }
    }

    /// A texture edit can open a hole in an instance that was solid before.
    fn refresh_shadow_masks(&mut self) {
        if self.rt.as_ref().is_some_and(|rt| rt.tlas.is_some()) && self.solids.refresh(&self.opaque_layers) {
            self.rebuild_instances();
        }
    }

    /// The same meshes in the same places, with new masks.
    fn rebuild_instances(&mut self) {
        let Some(rt) = self.rt.as_mut() else { return };
        let Some(tlas) = rt.tlas.as_mut() else { return };
        let masks = self.solids.masks();
        if masks.is_empty() { return; }
        if rt.instance_geometry.is_empty() {
            // The whole scene as one mesh (see build_rt).
            if let Some(instance) = tlas[0].as_mut() { instance.mask = masks[0]; }
            if let Some(shadow) = tlas[1].as_mut() { shadow.mask = Self::shadow_mask(masks[0]); }
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.build_acceleration_structures(std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(), [&*tlas]);
            self.queue.submit([enc.finish()]);
            return;
        }
        if rt.instance_geometry.len() != masks.len() { return; }
        let placements: Vec<_> = rt.instance_geometry.iter().zip(tlas.get()).filter_map(|(&geometry, slot)| {
            let i = slot.as_ref()?;
            Some(RtPlacement { geometry: geometry as usize, transform: i.transform, triangle_offset: i.custom_data })
        }).collect();
        rt.parts = Self::build_parts(&self.device, &self.queue, &self.scene_buffers[4], self.solids.splits(), false);
        let (tlas, group) = Self::build_tlas_and_group(
            &self.device, &self.queue, &rt.layout, &rt.blas, &rt.parts, &placements, &self.solids, &self.glow);
        rt.group = Some(group);
        rt.tlas = Some(tlas);
    }

    /// A hair below what stands on it. Where the bottom of a glass lies in the very
    /// plane of the floor, the light that goes through one of them misses the other,
    /// and the glass looks smoked. Many times what rounding moves a ray by. In
    /// whole powers of two: things that move change the bounds a little in every
    /// frame, and light stored for a floor is lost with every change of its height.
    /// A camera that lies in the floor sees it edge on, and so it stays.
    fn floor_beneath(floor: f32, bounds: [f32; 4], camera: f32) -> f32 {
        let most = bounds.iter().fold(1f32, |most, v| most.max(v.abs()));
        let below = floor - 1.5e-5 * most.log2().ceil().exp2();
        if camera <= floor && camera > below { floor } else { below }
    }

    /// Update the already serialized camera basis, keeping the editor's camera roll.
    pub fn set_view(&mut self, camera: [[f32; 4]; 4], ground: [f32;4], shadows: bool, bounds: [f32;4]) {
        self.base.cam_pos = camera[0]; self.base.cam_fwd = camera[1];
        self.base.cam_right = camera[2]; self.base.cam_up = camera[3];
        self.base.ground = [ground[0], ground[1], ground[2], Self::floor_beneath(ground[3], bounds, camera[0][1])];
        self.base.opts[1] = u32::from(!shadows) | self.effective_scene_caps();
        self.set_scene_bounds(bounds);
        self.samples = 0;
    }

    /// Draw only some of the layers. A new camera ends it.
    pub fn set_apart(&mut self, apart: Apart) {
        self.base.apart = apart.words();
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
            ground: (scene.environment.1 * 0.5).to4(Self::floor_beneath(0., self.bounds, scene.camera.position.y)),
            caustic: [0.0; 4],
            bounds: self.bounds,
            iris: [0.,0.,0.,1.],
            ambient:[0.;4],
            extent: self.base.extent,
            apart: [0; 4],
            part: [0; 4],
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

    /// Whether traces use hardware ray tracing (the GPU has it and it is on).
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
        rt.parts.clear();
        if vertices < 3 {
            self.bind_empty_rt();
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
            let compacted = self.queue.compact_blas(&blas);
            self.queue.submit([]);
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            compacted
        } else {
            blas
        };
        let mut tlas = self.device.create_tlas(&wgpu::CreateTlasDescriptor { label: Some("studio tlas"), max_instances: 2, flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE, update_mode: wgpu::AccelerationStructureUpdateMode::Build });
        let mask = self.solids.masks().first().copied().unwrap_or(solids::CLEAR);
        let transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        tlas[0] = Some(wgpu::TlasInstance::new(&blas, transform, 0, mask));
        tlas[1] = Some(wgpu::TlasInstance::new(&blas, transform, solids::BLOCKS, Self::shadow_mask(mask)));
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.build_acceleration_structures(std::iter::empty::<&wgpu::BlasBuildEntry<'_>>(), std::iter::once(&tlas));
        self.queue.submit([enc.finish()]);
        rt.group = Some(rt_group(&self.device, &rt.layout, &tlas, &self.glow));
        rt.tlas = Some(tlas);
        rt.instance_geometry.clear();
        rt.blas = vec![blas];
    }

    fn update_env_texture(&mut self, prepared: &Prepared) {
        let world_base = 4 * self.light_count as usize + 9 * self.instance_count as usize;
        if world_base >= prepared.sdata.len() {
            self.env_rotation = 0.;
            self.env_tex_ready = false;
            return;
        }
        self.update_env_texture_from_world(&prepared.sdata[world_base..]);
    }

    fn update_env_texture_from_world_upload(&mut self, upload: WorldUpload<'_>) {
        self.env_rotation = upload.header[1][0];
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
        self.env_rotation = world.get(1).map_or(0., |row| row[0]);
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
        let trace_src = own_kernel(device, wgpu::ShaderModuleDescriptor {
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

    /// A resident texture can start or stop casting a cutout shadow without
    /// any new pixels being uploaded. Compare bindings using the alpha flags
    /// already collected on upload. Purely opaque color swaps keep history.
    pub fn coverage_binding_changed(
        &self,
        old: &[crate::scene::GpuMaterial],
        new: &[crate::scene::GpuMaterial],
    ) -> bool {
        let layer = |m: &crate::scene::GpuMaterial| {
            if m.imported[5][3] > 0.5 { m.physical_maps[0].info[0] } else { m.maps[0] }
        };
        let opaque = |i: f32| i < 0. || self.opaque_layers.get(i as usize) == Some(&true);
        old.len() != new.len() || old.iter().zip(new).any(|(a, b)| {
            let (i, j) = (layer(a), layer(b));
            if i != j {
                return !(opaque(i) && opaque(j));
            }
            // A fixed mask can blink across its cutoff even when both
            // material opacities, in isolation, pass the alpha test.
            a.policy[2] != b.policy[2] && !opaque(i)
        })
    }

    fn effective_scene_caps(&self) -> u32 {
        let mut base = self.scene_caps & DISPATCH_CAPS;
        if self.base.apart != [0; 4] {
            base |= CAP_HIDDEN_PRIMARY;
        }
        if base & CAP_TEXTURE_COLOR_ALPHA == 0 {
            return base;
        }
        // Re-evaluate on texture updates, including partial animated maps.
        // Unknown or out-of-range bindings cannot prove opaque coverage.
        let opaque = if self.coverage_layers.is_empty() {
            self.opaque_layers.iter().all(|&opaque| opaque)
        } else {
            self.coverage_layers.iter().all(|&i| self.opaque_layers.get(i) == Some(&true))
        };
        if opaque {
            base & !CAP_TEXTURE_COLOR_ALPHA
        } else {
            base
        }
    }

    #[cfg(all(target_os = "macos", feature = "metalfx"))]
    fn guide_cap_mask(&self, mask: u32, mode_opt: u32) -> u32 {
        let mask = if mask != u32::MAX && self.samples_glow(mode_opt) { mask | SPEC_GLOW } else { mask };
        let incompatible = CAP_VOLUMES | CAP_PROCEDURAL | CAP_DROPLETS
            | SPEC_INSTANCE_COLOR | SPEC_TRANSMISSION;
        if self.resolve_emissive_maps
            && mode_opt == 2
            && self.base.cam_pos[3] <= 0.0
            && self.scene_caps & SPEC_MAPPED_EMISSION != 0
            && mask & incompatible == 0
            // Vertex opacity cannot be inferred from the material alone.
            && (mask & SPEC_ALPHA_CUTOUT == 0 || mask & SPEC_VERTEX_COLOR == 0)
            // The geometry union owns every emitter when it also owns the backdrop.
            && match self.output_layer {
                None => !self.output_all_objects || self.output_include_void,
                Some(layer) => layer == u32::MAX - 1 && self.output_include_void,
            }
        {
            mask | SPEC_MAPPED_EMISSION
        } else {
            mask
        }
    }

    fn uses_photons(&self, live: bool) -> bool {
        self.has_caustics(live) && !self.whole_paths
    }

    fn has_caustics(&self, live: bool) -> bool {
        self.caustics && self.caustics_enabled && !live && self.light_count > 0
    }

    #[cfg(not(feature = "oidn"))]
    fn stores_floor_light(&self) -> bool { false }

    /// The path tracer's mask. It also notes what later passes of the same
    /// frame need. See glow.rs.
    fn trace_mask(&self, photons: bool, mode_opt: u32) -> Option<u32> {
        // Both fixed and adaptive Final passes use solid_coverage for direct
        // shadows when the photon map supplies transmitted light. Compile out
        // the multi-hit walk only while their params actually enable the map.
        let mask = final_shadow_mask(
            self.specialized_cap_mask(photons)?,
            self.scene_caps2,
            mode_opt,
            photons && !self.caustic_watch.muted(),
        );
        #[cfg(all(target_os = "macos", feature = "metalfx"))]
        return Some(self.guide_cap_mask(mask, mode_opt));
        #[cfg(not(all(target_os = "macos", feature = "metalfx")))]
        Some(if self.samples_glow(mode_opt) { mask | SPEC_GLOW } else { mask })
    }

    fn samples_glow(&self, mode_opt: u32) -> bool {
        // A lens sees a different point of the surface with every path.
        mode_opt == 2 && self.rt.is_some() && self.base.cam_pos[3] <= 0. && self.glow.wanted(self.base.env_zenith[3])
    }

    fn samples_glow_inline(&self, mode_opt: u32) -> bool {
        (mode_opt == 0 || mode_opt == 3 || (mode_opt == 2 && self.base.cam_pos[3] > 0.))
            && self.rt.is_some()
            && self.glow.wanted(self.base.env_zenith[3])
    }

    fn effective_scene_caps2(&self, mode_opt: u32) -> u32 {
        let mut caps2 = self.scene_caps2;
        if mode_opt == 3 && self.stores_floor_light() {
            caps2 |= SPEC2_STORED_FLOOR;
        }
        if self.samples_glow_inline(mode_opt) {
            caps2 |= SPEC2_GLOW_INLINE;
            if mode_opt != 2 && self.instant_cycles && self.glow.dazzles(self.base.env_zenith[3]) {
                caps2 |= SPEC2_GLOW_RIMS;
            }
            if mode_opt != 2 && self.glow.crowded() {
                caps2 |= SPEC2_GLOW_CROWD;
            }
            // Costs a street full of lamps a quarter of its speed, and there
            // the lamps light the haze.
            if mode_opt == 3 && self.scene_caps & CAP_VOLUMES != 0 && self.base.counts[0] <= 8 {
                caps2 |= SPEC2_GLOW_HAZE;
            }
        }
        // The shader weighs up to 128 lamps (EXPORT_RIG_LIGHTS).
        let [x, y, z, _] = self.base.cam_pos;
        if mode_opt == 3 && (1..=128).contains(&self.base.counts[0]) && self.mirrors.matter(crate::math::v3(x, y, z)) {
            caps2 |= SPEC2_MIRRORS;
        }
        caps2
    }

    /// Pre-enable runtime-guarded specialization bits (`TIMELINE_CAP_*`) that
    /// may become active elsewhere on the composition timeline.
    pub fn set_timeline_cap_hints(&mut self, bits: u32) {
        self.timeline_cap_hints = bits & TIMELINE_CAP_ALLOWED;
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
                    | SPEC_NON_PANEL_LIGHT
                    | SPEC_SHADOWLESS_LIGHT))
            | self.timeline_cap_hints;
        if (base & CAP_TEXTURE_COLOR_ALPHA) != 0 {
            mask |= SPEC_ALPHA_CUTOUT;
        }
        if photons {
            mask |= SPEC_CAUSTICS;
        }
        if self.has_shadow_catcher() {
            mask |= SPEC_SHADOW_CATCHER;
        }
        // Always enable SPEC_DOF in specialized RT pipelines: every shader site
        // guards lens math with uniform `P.cam_pos.w > 0.`, so keeping the bit
        // constant avoids a ~2 s mid-playback shader recompile whenever aperture
        // animates from 0 to >0 or the user toggles Camera / Free View.
        mask |= SPEC_DOF;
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
        let post_src = own_kernel(device, wgpu::ShaderModuleDescriptor {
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
        self.uses_hardware_rt()
            && self.effective_scene_caps() == CAP_VALID
            && (self.scene_caps2 & !SPEC2_TRANSFORMED_INSTANCES) == 0
            && !self.samples_glow_inline(3)
            && self.light_count <= 8
    }

    fn use_native_guides(&self) -> bool {
        // Only the Metal OIDN path dispatches the separate guide pass.
        // Other builds need inline lighting even with hardware ray queries.
        if !cfg!(feature = "oidn") {
            return false;
        }
        // That pass sees one moment. The others need the guides traced with them.
        if self.moment.is_some() || self.scene_caps2 & SPEC2_LOOKS != 0 {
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
        caps == CAP_VALID && !self.has_shadow_catcher() && (self.base.opts[3] & 1) == 0
            && self.light_count >= 3
    }

    /// A lit screen or key is as sharp as the rays that drew it, for nothing
    /// cleans light seen directly. An export traces few to a pixel. Ones that
    /// only look cost next to nothing, so it draws that light with many.
    fn draws_light_apart(&self) -> bool {
        cfg!(feature = "oidn") && self.can_trace_opaque_native()
            && !self.use_native_guides() && self.base.cam_pos[3] <= 0. && self.moment.is_none()
    }

    /// How much of a pixel something out of focus covers is as grainy as the few
    /// rays that drew it. Ones that only look can tell it far better, where all
    /// that a ray meets is solid.
    fn counts_cover_apart(&self) -> bool {
        const NOT_SOLID: u32 = CAP_HIDDEN_PRIMARY | CAP_VOLUMES | CAP_TEXTURE_COLOR_ALPHA;
        cfg!(feature = "oidn") && self.uses_hardware_rt() && !self.use_native_guides()
            && self.moment.is_none() && self.base.cam_pos[3] > 0. && self.base.backdrop[3] < 0.5
            && !self.see_through && self.effective_scene_caps() & NOT_SOLID == 0
            && self.scene_caps & (SPEC_TRANSMISSION | SPEC_THIN_LEAF) == 0
            && self.scene_caps2 & (SPEC2_LOOKS | SPEC2_HAIR) == 0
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
        let layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("aniso split"),
            entries: &[storage(0, false)],
        });
        let pl = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("aniso split"),
            bind_group_layouts: &[Some(&self.trace_layout), Some(&rt.layout), Some(&layout)],
            immediate_size: 0,
        });
        let module = own_kernel(&self.device, wgpu::ShaderModuleDescriptor {
            label: Some("trace rt aniso split"),
            source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", rt_source(), ANISO_SPLIT_WGSL).into()),
        });
        let prepare_layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("aniso split prepare"),
            entries: &[storage(0, true), storage(1, false)],
        });
        let prepare_pl = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("aniso split prepare"),
            bind_group_layouts: &[Some(&prepare_layout)],
            immediate_size: 0,
        });
        let prepare_mod = own_kernel(&self.device, wgpu::ShaderModuleDescriptor {
            label: Some("aniso split prepare"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("shaders/queue-grid.wgsl"),
                    r#"
                    @group(0) @binding(0) var<storage, read> q: array<u32>;
                    @group(0) @binding(1) var<storage, read_write> ind: array<u32>;
                    @compute @workgroup_size(1) fn main() {
                      let grid = queue_grid(q[0]);
                      ind[0] = grid.x;
                      ind[1] = grid.y;
                      ind[2] = 1u;
                    }
                    "#,
                )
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
        caps2: u32,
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
                            ("cap_mask2", f64::from(caps2)),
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
                        ("cap_mask2", f64::from(caps2)),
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
                "STUDIO_RT_ANISO_SPLIT_COMPILE cap_mask=0x{mask:06x} cap_mask2=0x{caps2:x} mode={mode_opt} ms={:.2}",
                t_pipe.elapsed().as_secs_f64() * 1000.0,
            );
        }
        (pass1, pass2)
    }

    fn ensure_aniso_split_pipelines(&mut self, mask: u32, caps2: u32, mode_opt: u32) {
        self.ensure_aniso_split_base();
        let Some(rt) = self.rt.as_mut() else { return };
        let Some(split) = rt.aniso_split.as_mut() else { return };
        let key = (mask, caps2, mode_opt);
        if split.pipelines.contains_key(&key) {
            return;
        }
        let pair = Self::compile_aniso_split_pair(&self.device, &split.pl, &split.module, mask, caps2, mode_opt);
        programs::insert(&mut split.pipelines, 16, key, pair);
    }

    fn encode_aniso_split_passes(
        enc: &mut wgpu::CommandEncoder,
        rt: &Rt,
        group: &wgpu::BindGroup,
        w: u32,
        h: u32,
        area: Area<'_>,
        mask: u32,
        caps2: u32,
        mode_opt: u32,
    ) {
        let split = rt.aniso_split.as_ref().unwrap();
        let (pass1, pass2) = &split.pipelines[&(mask, caps2, mode_opt)];
        enc.clear_buffer(&split.queue_buf, 0, Some(4));
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pass1);
            pass.set_bind_group(0, group, &[]);
            pass.set_bind_group(1, rt.group.as_ref(), &[]);
            pass.set_bind_group(2, &split.group, &[]);
            dispatch_tiles(&mut pass, w, h, area);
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

    fn compile_specialized(
        device: &wgpu::Device,
        pl: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        mask: u32,
        caps2: u32,
        mode_opt: u32,
    ) -> wgpu::ComputePipeline {
        let start = Instant::now();
        let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("main specialized"),
            layout: Some(pl),
            module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[
                    ("cap_mask", f64::from(mask)),
                    ("cap_mask2", f64::from(caps2)),
                    ("trace_mode", f64::from(mode_opt)),
                ],
                ..Default::default()
            },
            cache: None,
        });
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!(
                "STUDIO_RT_PIPE_COMPILE cap_mask=0x{mask:06x} cap_mask2=0x{caps2:x} mode={mode_opt} ms={:.2}",
                start.elapsed().as_secs_f64() * 1000.0,
            );
        }
        pipe
    }

    fn ensure_rt_trace_specialized(&mut self, mask: u32, caps2: u32, mode_opt: u32) -> u32 {
        let Some(rt) = self.rt.as_mut() else { return mask };
        if let Some(existing) = rt.find_specialized_trace(mask, caps2, mode_opt) {
            return existing;
        }
        let key = (mask, caps2, mode_opt);
        let pipe = Self::compile_specialized(&self.device, &rt.pl, &rt.module, mask, caps2, mode_opt);
        programs::insert(&mut rt.trace_specialized, 24, key, pipe);
        mask
    }

    fn ensure_opaque_native(&mut self) {
        let caps2 = self.effective_scene_caps2(3) & SPEC2_MIRRORS;
        let Some(rt) = self.rt.as_mut() else { return };
        let slot = usize::from(caps2 != 0);
        if rt.opaque_native[slot].is_none() {
            rt.opaque_native[slot] = Some(Self::compile_opaque_native(&self.device, &rt.pl, &rt.module, caps2));
        }
    }

    fn compile_opaque_native(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        caps2: u32,
    ) -> wgpu::ComputePipeline {
        // can_trace_opaque_native excludes complex shadows, imported maps,
        // procedural leaves, HDR environments and rigs with >8 emitters.
        // Compile once for that entire class so edits to lights, lens or
        // materials never have to wait for another Native pipeline.
        // No pass adds the light of glowing meshes here, so SPEC_GLOW would
        // lose what bounces find of those that glow.rs listed before.
        let mask = !(SPEC_TRANSMISSION | SPEC_ALPHA_CUTOUT | SPEC_IMPORTED_EXT_MAPS
            | SPEC_IMPORTED_NORMALS | SPEC_THIN_LEAF | SPEC_LIGHT_TREE | SPEC_ENV_TEX | SPEC_GLOW);
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("studio native opaque shadows"),
            layout: Some(layout),
            module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[
                    ("opaque_native", 1.0),
                    ("trace_mode", 3.0),
                    ("cap_mask", f64::from(mask)),
                    ("cap_mask2", f64::from(caps2 | SPEC2_TRANSFORMED_INSTANCES)),
                ],
                ..Default::default()
            },
            cache: None,
        })
    }

    #[cfg(feature = "oidn")]
    /// `has_glow`: the traced film already holds the light of blurred lamps, as
    /// adaptive tracing leaves it, so only the sharp part is taken from here.
    /// `light_only`: draw nothing but the light seen directly.
    pub(super) fn encode_guides_native(&mut self, enc: &mut wgpu::CommandEncoder, samples: u32, has_glow: bool, only: Guides) {
        if self.rt.is_none() { return; }
        {
            let rt = self.rt.as_mut().unwrap();
            if rt.guides_native[only as usize].is_none() {
                let module = own_kernel(&self.device, wgpu::ShaderModuleDescriptor {
                    label: Some("guides-native.wgsl"),
                    source: wgpu::ShaderSource::Wgsl(concat!(
                        include_str!("shaders/guides-native.wgsl"),
                        "\n",
                        include_str!("shaders/droplets.wgsl"),
                    ).into()),
                });
                rt.guides_native[only as usize] = Some(self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("guides_native"),
                    layout: Some(&rt.pl),
                    module: &module,
                    entry_point: Some("guides_native"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[
                            ("light_only", f64::from(u8::from(only == Guides::Light))),
                            ("cover_only", f64::from(u8::from(only == Guides::Cover))),
                        ],
                        ..Default::default()
                    },
                    cache: None,
                }));
            }
        }
        let (w, h) = (self.width, self.height);
        let mut p = self.base;
        p.dims = [w, h, self.frame, samples];
        let blazing = self.glow.dazzles(self.base.env_zenith[3]);
        p.counts = [self.light_count, 0, 1 + u32::from(blazing), u32::from(has_glow)];
        p.opts = [3, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let group = self.trace_group().clone();
        let rt = self.rt.as_ref().unwrap();
        let mut pass = enc.begin_compute_pass(&named_pass("studio guides"));
        pass.set_pipeline(rt.guides_native[only as usize].as_ref().unwrap());
        pass.set_bind_group(0, &group, &[]);
        pass.set_bind_group(1, rt.group.as_ref(), &[]);
        pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
    }

    fn ensure_rt_photons(&mut self, mask: Option<u32>) -> Option<u32> {
        let Some(rt) = self.rt.as_mut() else { return mask };
        if let Some(existing) = rt.find_specialized_photons(mask) {
            return existing;
        }
        let pipeline = Self::compile_photons(&self.device, &rt.pl, &rt.module, mask, self.photon_replay.is_some());
        programs::insert(&mut rt.photons, 8, mask, pipeline);
        mask
    }

    fn compile_photons(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        mask: Option<u32>,
        replay: bool,
    ) -> wgpu::ComputePipeline {
        // Only specialize the temporal path. Other modes and scenes without
        // validated capabilities keep the general photon kernel.
        let constants = mask.map(|m| [
            ("cap_mask", f64::from(m)), ("trace_mode", 2.),
            ("photon_replay", f64::from(replay as u8)),
        ]);
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("photons"),
            layout: Some(layout),
            module,
            entry_point: Some("photons"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: constants.as_ref().map_or(&[], |values| values.as_slice()),
                ..Default::default()
            },
            cache: None,
        })
    }

    /// The source and layout of the tracer that reuses light.
    fn ensure_resampled_source(&mut self) {
        let (Some(rt), Some(resampling)) = (self.rt.as_mut(), self.resampling.as_ref()) else {
            return;
        };
        if rt.resampled_src.is_none() {
            let ris_src = resampling::source(&rt_source());
            let ris_module = own_kernel(&self.device, wgpu::ShaderModuleDescriptor {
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
    }

    fn ensure_rt_resampled(&mut self, key: (bool, u32, u32, u32, u32)) {
        self.ensure_resampled_source();
        let Some(rt) = self.rt.as_mut() else { return };
        let Some((ris_module, ris_layout)) = rt.resampled_src.as_ref() else { return };
        // Use the same material specialization for reused and fresh lighting.
        // Otherwise every live bounce still runs the full general shader.
        if rt.resampled.contains_key(&key) {
            return;
        }
        let pipe = Self::compile_resampled(&self.device, ris_layout, ris_module, key);
        programs::insert(&mut rt.resampled, 16, key, pipe);
    }

    fn compile_resampled(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        (opaque_native, mask, caps2, mode_opt, flags): (bool, u32, u32, u32, u32),
    ) -> wgpu::ComputePipeline {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("trace reservoirs"),
            layout: Some(layout),
            module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[
                    ("opaque_native", f64::from(u8::from(opaque_native))),
                    ("cap_mask", f64::from(mask)),
                    ("cap_mask2", f64::from(caps2)),
                    ("trace_mode", f64::from(mode_opt)),
                    ("reservoir_flags", f64::from(flags)),
                ],
                ..Default::default()
            },
            cache: None,
        })
    }

    fn ensure_aovs(&mut self, use_rt: bool) {
        if use_rt {
            let cap_mask = self.specialized_cap_mask(false);
            let Some(rt) = self.rt.as_mut() else { return };
            let (module, layout) = rt.aovs_src.get_or_insert_with(|| {
                let guide_source = own_kernel(&self.device, wgpu::ShaderModuleDescriptor {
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
                let aov_src = own_kernel(&self.device, wgpu::ShaderModuleDescriptor {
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
        self.last_adaptive = Some((settings, explicit_floor));
        self.adaptive_enabled = settings.enabled;
        // Past eight lamps each ray lights a surface from one of them. A pixel
        // whose few rays have yet to draw a faint one looks finished without it,
        // and the light of that lamp goes missing from whole areas.
        let mut settings = settings;
        if self.light_count > 8 {
            settings.min_samples = settings.min_samples.max((4 * self.light_count).min(128));
        }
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
    /// Submit a full-quality still and prepare its resolve and denoiser before
    /// waiting. The trace, guide samples and filter executions are unchanged.
    #[cfg(feature = "oidn")]
    pub fn trace_for_denoising(
        &mut self, spp: u32, bounces: u32, reset: bool, clamp: u32,
        denoiser: &crate::oidn::Denoiser,
    ) -> f64 {
        let start = Instant::now();
        self.trace_impl(spp, bounces, reset, clamp, 0, 0, &|| false, false, None);
        self.ensure_post();
        self.ensure_aovs(self.uses_hardware_rt());
        denoiser.prepare_final(self.width, self.height);
        self.wait();
        self.timings.trace_deferred = false;
        self.timings.trace_ms = start.elapsed().as_secs_f64() * 1000.;
        self.timings.trace_ms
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
    /// Returns `None` if the request requires photon emission, multiple steps,
    /// or per-step diagnostics (caller should fall back to `trace_impl`).
    #[cfg(all(feature = "metalfx", target_os = "macos"))]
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
        let photons = self.uses_photons(self.live);
        // Only emission needs its own submission. A stationary photon grid
        // may be read by the same encoder that produces the motion guides.
        let stale = self.photon_map_is_stale(bounces);
        // A muted map keeps its pipelines and only skips photons and lookups.
        let mapped = photons && !self.caustic_watch.muted();
        if mapped && (stale || !self.precompute_caustics || self.photons_emitted == 0.) {
            return None;
        }
        let use_rt = self.uses_hardware_rt();
        if !use_rt {
            return None;
        }
        let mode_opt = self.trace_mode();
        if mode_opt == 0 {
            return None;
        }
        if pass_times::many() { pass_times::print(); }
        self.film_reset = false;
        self.timings = Default::default();
        self.refresh_shadow_masks();
        let start = Instant::now();
        self.drop_stale_photon_map(bounces);
        let kernel = self.prepare_trace(mode_opt, photons, bounces, false);
        self.frame = self.frame.wrapping_add(1);
        let mut p = self.trace_params(&kernel, spp, bounces, clamp, true, mapped);
        let project_emitters = self.prepare_motion_emitters(mode_opt, kernel.uses_reservoirs());
        if project_emitters {
            p.opts[1] |= EMITTER_BOUNDS;
        }
        let shares = spp == 1 && self.can_share_light(&kernel, mapped);
        if shares {
            p.opts[1] |= share::SHARED_LIGHT;
            self.ensure_share();
        }
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let group = self.trace_group().clone();
        if project_emitters {
            self.emitters.encode(enc, &group, &self.accum);
        }
        let reservoirs = kernel.uses_reservoirs().then(|| {
            self.reservoir_group(
                mode_opt, kernel.di, kernel.gi,
                resampling::IndirectTransport { bounces, clamp, photons: mapped },
            )
        });
        if shares {
            self.encode_shared_trace(enc, &kernel, &group);
        } else {
            self.encode_trace(enc, &kernel, &group, reservoirs.as_ref(), Area::All);
        }
        if let Some(pipeline) = &kernel.glow_add {
            self.encode_glow_add(enc, pipeline, &group);
        }
        self.last_trace_mode = mode_opt;
        self.samples = spp;
        self.timings.trace_ms = start.elapsed().as_secs_f64() * 1000.;
        self.timings.trace_deferred = true;
        Some((mode_opt, kernel.di, kernel.gi))
    }

    /// The photon map was traced for other bounces or another floor.
    fn photon_map_is_stale(&self, bounces: u32) -> bool {
        // Compare the final authored floor, after camera and view overrides.
        // Camera-only movement must retain a stationary photon map.
        self.photon_bounces != bounces
            || self.photon_receiver != Some((self.base.ground[3], self.has_shadow_catcher()))
    }

    fn drop_stale_photon_map(&mut self, bounces: u32) {
        if self.photon_map_is_stale(bounces) {
            self.photons_emitted = 0.;
            self.photon_bounces = bounces;
            self.photon_receiver = Some((self.base.ground[3], self.has_shadow_catcher()));
        }
    }

    /// The last trace left finished, exposed means in the film, not sums:
    /// `bgsum.w` then holds a distance for the export stabiliser, not void
    /// samples.
    fn native_film(&self) -> bool {
        self.last_trace_mode == 3
    }

    /// `opts.x` in trace.wgsl.
    fn trace_mode(&self) -> u32 {
        if self.live { 1 } else if self.instant_cycles { 3 } else if self.instant_neural { 2 } else { 0 }
    }

    /// Choose how to trace the current scene.
    fn choose_trace(&mut self, mode_opt: u32, photons: bool, bounces: u32, path_guiding: bool) -> TraceKernel {
        let use_rt = self.uses_hardware_rt();
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if mode_opt == 2 {
            self.take_other_lens();
        }
        if mode_opt == 2 && use_rt {
            self.prepare_glow();
        } else if use_rt && self.samples_glow_inline(mode_opt) {
            self.prepare_glow_tree();
        }
        if mode_opt == 0 || mode_opt == 3 {
            self.ensure_full_ebuf();
        }
        // Small light rigs (<= 8 lights) stratify every emitter directly in trace.wgsl
        // and neural frames weigh every lamp of a rig up to RIG_LIGHTS (sample_rig);
        // for noise-free shadows and speculars; skip DI reservoir traffic for zero or one Live emitter.
        // ReSTIR GI applies to eligible native interactive/motion modes when bounces >= 1.
        let want_di = match mode_opt {
            1 => self.light_count > 1,
            2 => self.light_count > RIG_LIGHTS,
            3 => self.light_count > 8,
            _ => false,
        } && self.resampled_lighting
            && use_rt;
        let want_gi = mode_opt != 0
            && self.resampled_gi
            && self.has_gi_surfaces
            && (self.effective_scene_caps() & CAP_VOLUMES) == 0
            && use_rt
            && bounces >= 1;
        let (di, gi) = if (want_di || want_gi) && self.can_allocate_reservoirs(want_di, want_gi) {
            (want_di, want_gi)
        } else if want_di && self.can_allocate_reservoirs(true, false) {
            (true, false)
        } else {
            (false, false)
        };
        let opaque_native = mode_opt == 3 && self.can_trace_opaque_native();
        let mask = self.trace_mask(photons, mode_opt);
        TraceKernel {
            mode_opt,
            use_rt,
            opaque_native,
            native_guides: mode_opt == 3 && self.use_native_guides(),
            mask,
            aniso_split: (!di && !gi && !opaque_native && use_rt)
                .then(|| self.use_aniso_split(mask))
                .flatten(),
            caps2: self.effective_scene_caps2(mode_opt) | if path_guiding { SPEC2_PATH_GUIDING } else { 0 },
            di,
            gi,
            glow_add: None,
            lean: None,
        }
    }

    /// Choose how to trace the current scene and compile what that needs.
    fn prepare_trace(&mut self, mode_opt: u32, photons: bool, bounces: u32, path_guiding: bool) -> TraceKernel {
        let mut kernel = self.choose_trace(mode_opt, photons, bounces, path_guiding);
        let TraceKernel { use_rt, opaque_native, mask, .. } = kernel;
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if mode_opt == 2 && self.trace_with_stand_in(&mut kernel) {
            return kernel;
        }
        if kernel.uses_reservoirs() {
            self.ensure_rt_resampled(kernel.reservoir_key());
        } else if opaque_native {
            self.ensure_opaque_native();
        } else if use_rt {
            if let Some(mask) = kernel.aniso_split {
                self.ensure_aniso_split_pipelines(mask, kernel.caps2, mode_opt);
            } else if let Some(mask) = mask {
                let resolved = self.ensure_rt_trace_specialized(mask, kernel.caps2, mode_opt);
                kernel.mask = Some(resolved);
                if mode_opt == 3 && self.glow_aim.splits() {
                    let caps2 = kernel.caps2 & !SPEC2_GLOWS;
                    kernel.lean = Some((self.ensure_rt_trace_specialized(mask, caps2, mode_opt), caps2));
                }
            } else {
                self.ensure_rt_trace();
            }
        }
        kernel.glow_add = self.ensure_glow_add(mask.filter(|_| use_rt));
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if mode_opt == 2 {
            self.know_pipelines(&kernel, mask);
            self.build_other_lens(&kernel, photons);
        }
        kernel
    }

    fn trace_params(&self, kernel: &TraceKernel, samples: u32, bounces: u32, clamp: u32, reset: bool, mapped: bool) -> Params {
        let mut p = self.base;
        p.dims = [self.width, self.height, self.frame, samples];
        p.ambient[3] = 0.;
        p.counts = [self.light_count, bounces, u32::from(reset), clamp];
        p.opts = [kernel.mode_opt, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
        if kernel.caps2 & SPEC2_PATH_GUIDING != 0 {
            p.opts[1] |= PATH_GUIDING;
        }
        if kernel.native_guides {
            p.opts[1] |= NATIVE_GUIDES;
        }
        if self.lean_paths {
            p.opts[1] |= LEAN_PATHS;
        }
        if self.centred {
            p.opts[1] |= OWN_PLACES;
        }
        if mapped {
            p.caustic = [self.bounds[3] / 160., self.photons_emitted, if self.precompute_caustics { 2. } else { 1. }, self.caustic_watch.probe_flag()];
        }
        if kernel.mode_opt == 3 {
            p.caustic[3] += self.glow_aim.flags(kernel.lean.is_some()) as f32;
        }
        p
    }

    /// One dispatch of a prepared kernel, over the whole frame or over the tiles
    /// that refine.wgsl counted.
    fn encode_trace(&self, enc: &mut wgpu::CommandEncoder, kernel: &TraceKernel, group: &wgpu::BindGroup, reservoirs: Option<&wgpu::BindGroup>, area: Area<'_>) {
        let (w, h) = (self.width, self.height);
        if let Some(mask) = kernel.aniso_split {
            let rt = self.rt.as_ref().unwrap();
            Self::encode_aniso_split_passes(enc, rt, group, w, h, area, mask, kernel.caps2, kernel.mode_opt);
            return;
        }
        let mut pass = enc.begin_compute_pass(&named_pass("studio trace"));
        if kernel.use_rt {
            let rt = self.rt.as_ref().unwrap();
            if let Some(reservoirs) = reservoirs {
                pass.set_pipeline(&rt.resampled[&kernel.reservoir_key()]);
                pass.set_bind_group(2, reservoirs, &[]);
            } else if kernel.opaque_native {
                let slot = usize::from(kernel.caps2 & SPEC2_MIRRORS != 0);
                pass.set_pipeline(rt.opaque_native[slot].as_ref().unwrap());
            } else if let Some(mask) = kernel.mask {
                pass.set_pipeline(&rt.trace_specialized[&(mask, kernel.caps2, kernel.mode_opt)]);
            } else {
                pass.set_pipeline(rt.trace.as_ref().unwrap());
            }
            pass.set_bind_group(1, rt.group.as_ref(), &[]);
        } else {
            pass.set_pipeline(&self.sw.as_ref().unwrap().trace);
        }
        pass.set_bind_group(0, group, &[]);
        dispatch_tiles(&mut pass, w, h, area);
        if let Some((mask, caps2)) = kernel.lean {
            pass.set_pipeline(&self.rt.as_ref().unwrap().trace_specialized[&(mask, caps2, kernel.mode_opt)]);
            dispatch_tiles(&mut pass, w, h, area);
        }
    }

    /// [`Self::encode_trace`] for a picture that gives way to newer input, in
    /// parts that the GPU is done with one after the other: rows of tiles, or
    /// runs of the `listed` ones. Each pixel is the one of the undivided pass.
    /// Returns an encoder for what follows, or `None` if it was cancelled on
    /// the way.
    fn trace_in_parts(
        &mut self, mut enc: wgpu::CommandEncoder, kernel: &TraceKernel, group: &wgpu::BindGroup,
        reservoirs: Option<&wgpu::BindGroup>, samples: u32, listed: Option<u32>, cancelled: &dyn Fn() -> bool,
    ) -> Option<wgpu::CommandEncoder> {
        let at = std::mem::offset_of!(Params, part) as u64;
        // A part is as slow as its slowest tile. The listed tiles are the hardest
        // of the picture: small parts of them take nearly as long as large ones,
        // so there are two, alike. Four made the finished picture a sixth later
        // and a stop hardly sooner. How fast the rest went says nothing of them.
        let (total, pixels, most_parts) = match listed {
            Some(tiles) => (tiles, 64, 2),
            None => (self.height.div_ceil(8), self.width.div_ceil(8) * 64, 8),
        };
        // A dispatch takes no more than this many workgroups across.
        let least = total.div_ceil(most_parts).min(65_535);
        let mut from = 0;
        while from < total {
            if cancelled() {
                return None;
            }
            let began = Instant::now();
            let fits = match listed {
                Some(_) => least,
                None => self.parts.as_ref().unwrap().next(0, u32::MAX, samples).count / pixels,
            };
            let count = fits.max(least).min(total - from);
            let (start, area) = match listed {
                Some(_) => ([0, from, 0, 0], Area::Tiles(count)),
                None => ([from * 8, 0, 0, 0], Area::Rows(count)),
            };
            self.queue.write_buffer(&self.params, at, bytemuck::bytes_of(&start));
            self.encode_trace(&mut enc, kernel, group, reservoirs, area);
            self.queue.submit([enc.finish()]);
            self.wait();
            if listed.is_none() {
                let part = compact::Part { start: 0, count: count * pixels };
                self.parts.as_mut().unwrap().note(part, samples, began.elapsed().as_secs_f64() * 1000.);
            }
            from += count;
            enc = self.device.create_command_encoder(&Default::default());
        }
        self.queue.write_buffer(&self.params, at, bytemuck::bytes_of(&[0u32; 4]));
        Some(enc)
    }

    /// Photons to launch for the whole map under the current budget.
    fn budgeted_photons(&mut self, complete: u32) -> u32 {
        // The moments of an exposure average their maps.
        let complete = complete / self.moment.map_or(1, |(_, moments)| moments);
        self.coarse_photons = self.precompute_caustics && self.photon_budget != PhotonBudget::Complete;
        if self.coarse_photons { complete / self.photon_budget.divisor() } else { complete }
    }

    /// Trace `count` photons from every light into the grid, `chunk` at a time.
    /// `p` describes the frame. Seed, launch count and progress are filled in.
    /// `restart` clears the map first, as does an empty one. `aimed` launches
    /// them at what can focus light instead of the whole scene. Returns false if
    /// cancelled between chunks, which leaves no partial map marked complete.
    fn emit_photons(&mut self, mut p: Params, count: u32, chunk: u32, mask: Option<u32>, restart: bool, aimed: bool, cancelled: &dyn Fn() -> bool) -> bool {
        if let Some(replay) = &mut self.photon_replay {
            // Clearing the grid also clears the stored paths behind it.
            replay.fall_back();
        }
        // The lens shape means nothing to photons, which use its lanes.
        p.iris = [0.; 4];
        let mut targets = None;
        if aimed {
            let (rows, share) = self.focus.targets();
            p.iris = [rows.len() as f32, 0., share, 0.];
            if !rows.is_empty() {
                targets = Some(self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("photon targets"),
                    contents: bytemuck::cast_slice(&rows),
                    usage: wgpu::BufferUsages::COPY_SRC,
                }));
            }
        }
        let use_rt = self.uses_hardware_rt();
        let mut emitted = 0;
        let mut index = 0u32;
        while emitted < count {
            if index > 0 && cancelled() {
                self.photons_emitted = 0.;
                return false;
            }
            let batch = (count - emitted).min(chunk);
            p.dims[2] = if self.precompute_caustics { index + 1 } else { self.frame.wrapping_add(index + 1) };
            p.caustic[1] = self.photons_emitted + emitted as f32;
            p.caustic[3] = batch as f32;
            let mut enc = self.device.create_command_encoder(&Default::default());
            if index == 0 && (restart || self.photons_emitted == 0.) {
                enc.clear_buffer(&self.grid, 0, None);
            }
            if index == 0 && let Some(rows) = &targets {
                enc.copy_buffer_to_buffer(rows, 0, &self.grid, PHOTON_GRID_BYTES, rows.size());
            }
            self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
            let group = self.trace_group().clone();
            {
                let mut pass = enc.begin_compute_pass(&named_pass("studio photons"));
                if use_rt {
                    let rt = self.rt.as_ref().unwrap();
                    pass.set_pipeline(&rt.photons[&mask]);
                    pass.set_bind_group(1, rt.group.as_ref(), &[]);
                } else {
                    pass.set_pipeline(&self.sw.as_ref().unwrap().photons);
                }
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(batch.div_ceil(64).min(4096), batch.div_ceil(64 * 4096), 1);
            }
            self.queue.submit([enc.finish()]);
            if self.parts.is_some() { self.wait(); }
            emitted += batch;
            index += 1;
            if emitted < count {
                self.wait();
            }
        }
        true
    }

    fn trace_impl(&mut self, spp:u32, bounces:u32, reset:bool, clamp:u32, min_samples:u32, budget_ms:u64, cancelled:&dyn Fn()->bool, wait:bool, progress:Option<&dyn Fn(u32,u32)->bool>)->f64 {
        self.trace_batches(spp, bounces, reset, clamp, min_samples, budget_ms, cancelled, wait, progress, false)
    }

    // Instant product stills use the same four-sample sequence as Final.
    // Only the active pixel list changes. Keep this policy local to the
    // call so the next frame retains its authored adaptive configuration.
    fn trace_batches(
        &mut self, spp: u32, bounces: u32, reset: bool, clamp: u32, min_samples: u32,
        budget_ms: u64, cancelled: &dyn Fn() -> bool, wait: bool,
        progress: Option<&dyn Fn(u32, u32) -> bool>, instant_detail: bool,
    ) -> f64 {
        // Before the configured floor every pixel is active. Skip building
        // a full-screen index list and probing the GPU for convergence.
        let adaptive = self.adaptive_enabled || instant_detail;
        let min_samples = if instant_detail { min_samples.max(8) } else { min_samples.max(self.adaptive_floor) };
        let film_reset = std::mem::take(&mut self.film_reset);
        let reset = reset || film_reset;
        self.refine_noted = None;
        let note_doubt = std::mem::take(&mut self.note_doubt);
        self.timings = Default::default();
        self.refresh_shadow_masks();
        let (w, h) = (self.width, self.height);
        let start = Instant::now();
        let step_timings=std::env::var_os("STUDIO_TRACE_STEPS").is_some();
        if reset {
            if !self.live && !self.instant_neural { self.frame = self.seed_salt.wrapping_mul(4099); }
            if !self.precompute_caustics { self.photons_emitted = 0.0; }
        }
        self.drop_stale_photon_map(bounces);
        let photons = self.uses_photons(self.live);
        let mapped = photons && !self.caustic_watch.muted();
        let use_rt = self.uses_hardware_rt();
        if !use_rt { self.ensure_sw(); }
        if reset || pass_times::many() { pass_times::print(); }
        let mode_opt = self.trace_mode();
        let path_guiding = mode_opt == 0 && !mapped && spp >= 32 && bounces >= 2
            && std::env::var_os("STUDIO_NO_PATH_GUIDING").is_none();
        if photons {
            self.ensure_photon_grid();
        } else if path_guiding {
            self.ensure_guide_grid();
        }
        if path_guiding && reset {
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.clear_buffer(&self.grid, 0, Some(GUIDE_GRID_BYTES));
            self.queue.submit([enc.finish()]);
        }
        // Spatially reorder the final floor data once per trace. Keep the
        // film, filter and adaptive tiles intact ahead of the scratch range.
        let cache_floor = use_rt && mapped && mode_opt == 0 && self.precompute_caustics
            && reset && spp >= 16 && self.has_shadow_catcher()
            && u64::from(w) * u64::from(h) >= 256 * 256
            && self.full_film_bytes() + FLOOR_CACHE_BYTES
                <= u64::from(self.device.limits().max_storage_buffer_binding_size);
        if cache_floor {
            self.ensure_film_storage(FLOOR_CACHE_BYTES);
        }
        #[cfg(feature = "oidn")]
        {
            self.plan_floor_light();
            self.ensure_floor_light();
        }
        let gives_way = || cancelled() || progress.is_some_and(|p| !p(0, spp));
        if !self.trace_programs_come(mode_opt, photons, bounces, path_guiding, &gives_way) {
            self.film_reset = film_reset;
            self.note_doubt = note_doubt;
            return start.elapsed().as_secs_f64() * 1000.;
        }
        let kernel = self.prepare_trace(mode_opt, photons, bounces, path_guiding);
        let use_reservoirs = kernel.uses_reservoirs();
        let clear_air = self.effective_scene_caps() & CAP_VOLUMES == 0;
        let mut photon_mask = if mode_opt == 2 { kernel.mask } else { None };
        if use_rt && photons {
            photon_mask = self.ensure_rt_photons(photon_mask);
        }
        let batch_chunk: usize = if progress.is_some() || budget_ms > 0 || step_timings || self.live || self.instant_neural || self.instant_cycles || (photons && !self.precompute_caustics) {
            1
        } else {
            8.min(PARAMS_RING_SLOTS)
        };
        let params_size = std::mem::size_of::<Params>() as u64;
        // This auxiliary pass borrows buffers overwritten in a single opaque
        // dispatch. Never touch progressive accumulation or a separate guide pass.
        let project_emitters = reset && (1..=4).contains(&spp) && budget_ms == 0
            && (self.prepare_motion_emitters(mode_opt, use_reservoirs)
                // Before a floor the guide pass counts what covers a pixel, too.
                || (kernel.opaque_native && !kernel.native_guides && !(self.draws_light_apart() && self.base.backdrop[3] >= 0.5) && !use_reservoirs
                    && self.base.cam_pos[3] == 0. && self.base.opts[3] == 0
                    && self.prepare_emitters()));
        let asked = spp;
        let mut spp = spp;
        let mut left = spp;
        let mut first = true;
        if reset {
            self.native_steps = 0;
            self.more_rays = 0;
        }
        let mut staged = [0u8; PARAMS_RING_SLOTS * PARAMS_STRIDE as usize];

        'trace: while left > 0 {
            let step_start=step_timings.then(Instant::now);
            if cancelled() || progress.is_some_and(|p|!p(spp-left,spp)){break;}
            if !first && budget_ms > 0 && start.elapsed().as_millis() >= budget_ms as u128 { break; }

            // Handle photon map emission before this chunk if needed.
            if mapped && (!self.precompute_caustics || self.photons_emitted == 0.) {
                let photon_start=Instant::now();
                let mut photon_count = if self.precompute_caustics { PHOTONS_PER_PASS * 64 } else if reset && first { PHOTONS_PER_PASS * 4 } else { PHOTONS_PER_PASS };
                let mut p = self.base;
                p.dims = [w, h, if self.precompute_caustics { 1 } else { self.frame.wrapping_add(1) }, 4];
                p.ambient[3]=if self.live {0.}else{self.sampling_policy.packed() as f32};
                p.counts = [self.light_count, bounces, if reset && first { 1 } else { 0 }, clamp];
                p.opts = [mode_opt, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
                p.caustic = [self.bounds[3] / 160.0, self.photons_emitted, if self.precompute_caustics { 2. } else { 1. }, photon_count as f32];
                let glance = self.caustic_watch.glancing();
                let replayed = !glance && self.photon_replay.is_some() && use_rt && self.precompute_caustics
                    && photon_mask.is_some_and(|mask| self.try_replay(p, mask));
                if !replayed {
                    photon_count = self.budgeted_photons(photon_count);
                    let aimed = self.stores_floor_light() && self.focus.found();
                    #[cfg(feature = "oidn")]
                    if aimed {
                        photon_count /= floor_light::PHOTON_SHARE;
                    }
                    if glance {
                        self.coarse_photons = true;
                        photon_count = photon_count.min(PHOTONS_PER_PASS * 64 / caustic_watch::GLANCE);
                    }
                    // A replay repeats the launches of one dispatch, so a full
                    // map that stands in for it must not be split either.
                    let chunk = if self.photon_replay.is_some() { photon_count.max(1) } else { PHOTON_CHUNK };
                    if !self.emit_photons(p, photon_count, chunk, photon_mask, reset && first, aimed, cancelled) {
                        break;
                    }
                }
                if self.precompute_caustics {
                    // Replayed deposits and the trace use the same queue. Waiting here
                    // would also block the CPU on the previous frame's compositor.
                    // Capture already synchronizes its list count for overflow safety.
                    // A preview map is short enough to overlap the same way.
                    let overlaps = replayed || self.coarse_photons;
                    if !overlaps || wait || step_timings || progress.is_some() || budget_ms > 0 {
                        self.wait();
                    }
                    self.timings.photon_setup_ms+=photon_start.elapsed().as_secs_f64()*1000.;
                }
                self.photons_emitted += photon_count as f32;
            }

            if cache_floor && first {
                self.cache_floor();
            }
            #[cfg(feature = "oidn")]
            if first && self.stores_floor_light() {
                let p = self.trace_params(&kernel, 1, bounces, clamp, true, mapped);
                self.solve_floor_light(p, photons);
                if self.parts.is_some() {
                    self.wait();
                    if cancelled() { self.film_reset = true; break; }
                }
            }
            // Build 1..=batch_chunk steps in this submission.
            // Stop the chunk right after the very first step when adaptive edge
            // classification is needed, so edges are classified before compacting.
            let max_steps = if first && mode_opt == 0 && adaptive && reset {
                1
            } else {
                batch_chunk
            };
            let mut steps: Vec<(bool, bool)> = Vec::with_capacity(max_steps);
            let mut chunk_samples = 0u32;
            for slot in 0..max_steps {
                if left == 0 { break; }
                let n = left.min(if budget_ms > 0 { self.budget_batch_samples.clamp(1, 4) } else { 4 });
                self.frame = self.frame.wrapping_add(1);
                let mut p = self.trace_params(&kernel, n, bounces, clamp, reset && first && slot == 0, mapped);
                if cache_floor { p.caustic[3] = -128.; }
                p.ambient[3] = match mode_opt {
                    // SamplingPolicy occupies bits 0..22. Bit 23 still fits
                    // exactly in f32 and only the compact pass reads it.
                    0 => (self.sampling_policy.packed() | (u32::from(instant_detail) << 23)) as f32,
                    // In neural exposures this lane carries the prior jitter weight.
                    2 if reset => (spp - left) as f32,
                    // In multi-step & continuation Native traces, carry completed step count for running-mean accumulation.
                    3 => {
                        let s = self.native_steps as f32;
                        self.native_steps += 1;
                        // See refine.wgsl. Longer traces were asked for as they are.
                        let doubt = note_doubt && asked <= 16 && use_rt
                            && (reset || self.moment.is_some());
                        if doubt {
                            self.refine_noted = Some((spp, bounces, clamp, mapped));
                            self.doubt_in_film = true;
                        }
                        match self.moment {
                            Some((moment, moments)) => {
                                -((4 + moment + 32 * moments + 2048 * u32::from(doubt) + 4096 * (self.native_steps - 1)) as f32)
                            }
                            None if doubt && self.native_steps == 1 => -1.,
                            // As the one moment of an exposure, which counts its steps.
                            None if doubt => -((4 + 32 + 2048 + 4096 * (self.native_steps - 1)) as f32),
                            None => s,
                        }
                    }
                    _ => 0.,
                };
                if project_emitters {
                    p.opts[1] |= EMITTER_BOUNDS;
                }
                let off = slot * PARAMS_STRIDE as usize;
                staged[off..off + params_size as usize].copy_from_slice(bytemuck::bytes_of(&p));
                let cur_samples = if reset && first && slot == 0 { 0 } else { self.samples + chunk_samples };
                let use_compact = mode_opt == 0 && adaptive && !(reset && first && slot == 0) && cur_samples >= min_samples.max(4);
                let rebuild = !instant_detail || compact::refresh_product_list(cur_samples, min_samples);
                steps.push((use_compact, rebuild));
                chunk_samples += n;
                left -= n;
                // Stop chunk at multiples of 32 for optional early-exit check.
                let after = cur_samples + n;
                if adaptive && after >= min_samples && after % 32 == 0 {
                    break;
                }
            }
            if steps.len() == 1 {
                self.queue.write_buffer(&self.params, 0, &staged[..params_size as usize]);
            } else {
                self.queue.write_buffer(&self.params_staging, 0, &staged[..steps.len() * PARAMS_STRIDE as usize]);
            }

            let group = self.trace_group().clone();
            let before = self.timings.gi_history_available;
            let reservoirs = use_reservoirs.then(|| {
                self.reservoir_group(
                    mode_opt, kernel.di, kernel.gi,
                    resampling::IndirectTransport { bounces, clamp, photons: mapped },
                )
            });
            // Later steps of a frame go on from its own first one. Only that
            // one tells whether the frame before left anything.
            if mode_opt == 3 && !first {
                self.timings.gi_history_available = before;
            }
            let mut enc = self.device.create_command_encoder(&Default::default());
            for (slot, &(use_compact, rebuild)) in steps.iter().enumerate() {
                if steps.len() > 1 {
                    enc.copy_buffer_to_buffer(&self.params_staging, slot as u64 * PARAMS_STRIDE, &self.params, 0, params_size);
                }
                if project_emitters {
                    self.emitters.encode(&mut enc, &group, &self.accum);
                }
                if use_compact {
                    self.encode_compact_step(&mut enc, &group, rebuild, kernel.mask, kernel.caps2, false, None);
                } else if self.parts.is_some() && batch_chunk == 1 {
                    let samples = chunk_samples;
                    let Some(rest) = self.trace_in_parts(enc, &kernel, &group, reservoirs.as_ref(), samples, None, cancelled) else {
                        // Part of the picture is missing: nothing goes on from here.
                        self.film_reset = true;
                        break 'trace;
                    };
                    enc = rest;
                } else {
                    self.encode_trace(&mut enc, &kernel, &group, reservoirs.as_ref(), Area::All);
                }
                if let Some(pipeline) = &kernel.glow_add {
                    self.encode_glow_add(&mut enc, pipeline, &group);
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
            if use_reservoirs { self.finish_reservoir_step(mode_opt, kernel.di, kernel.gi); }
            if reset && first {
                self.samples = 0;
            }
            self.last_trace_mode = mode_opt;
            self.samples += chunk_samples;
            if mode_opt == 0 && adaptive && reset && first {
                self.classify_edges();
            }
            // The first rays of a video frame tell how many it needs.
            #[cfg(feature = "oidn")]
            if first && mode_opt == 3 && self.refine_noted.is_some() {
                if reset {
                    self.more_rays = self.missing_rays(asked, self.moment.map_or(1, |(_, moments)| moments));
                    self.noisy_shot |= self.more_rays > 0;
                }
                left += self.more_rays;
                spp += self.more_rays;
            }
            first = false;
            if !instant_detail && mode_opt == 0 && adaptive && self.samples >= min_samples && self.samples % 32 == 0 && left > 0 {
                let probe=Instant::now();let maximum=self.max_sample_count();
                self.timings.convergence_check_ms+=probe.elapsed().as_secs_f64()*1000.;
                if maximum <= self.samples-4 {break;}
            }
        }
        if wait && !(step_timings || progress.is_some() || budget_ms > 0) {
            self.wait();
        }
        // Haze costs far more to look at again than it gains.
        if self.refine_noted.is_some() && !clear_air {
            self.refine_noted = None;
        }
        if let Some(progress)=progress { let _=progress(spp-left,spp); }
        let elapsed=start.elapsed().as_secs_f64()*1000.;
        self.timings.trace_ms=elapsed;
        if wait && std::env::var_os("STUDIO_IC_TIMINGS").is_some() {
            eprintln!("  [IC_TIMINGS] photons={:.1}ms caps={:x?}/{:x} lights={} instances={}",
                self.timings.photon_setup_ms, kernel.mask, kernel.caps2, self.light_count, self.instance_count);
        }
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

    #[cfg(feature = "oidn")]
    pub(super) fn encode_aovs_for_oidn(&mut self, enc: &mut wgpu::CommandEncoder, samples: u32) {
        let prev = self.guide_samples;
        self.guide_samples = samples.clamp(1, 64);
        self.ensure_aovs(self.uses_hardware_rt());
        self.ensure_aov_buffer();
        self.encode_guides(enc, None, false);
        self.guide_samples = prev;
    }

    /// Stream-compacted variable adaptive tracing (`min_samples` -> `max_samples`,
    /// e.g. 8 -> 1024 spp) for zero-copy Metal GPU OIDN stills and Full Quality
    /// viewer frames. Smooth areas converge at `min_samples`, while high-variance
    /// close-up detail (knurling, metallic bevels, grilles, sharp shadows) climbs
    /// to `max_samples` at 100% SIMD occupancy within `trace_budget_ms`.
    #[cfg(feature = "oidn")]
    pub fn trace_adaptive_variable(
        &mut self,
        config: AdaptiveConfig,
        bounces: u32,
        clamp: u32,
        instant_detail: bool,
        interrupt: Option<&dyn Fn() -> bool>,
    ) -> Result<(f64, u32, f64, u32), String> {
        let cancelled = || interrupt.is_some_and(|stop| stop());
        let mut parts = interrupt.map(|_| compact::Parts::new());
        let AdaptiveConfig {
            min_samples, max_samples, relative_error, absolute_error,
            budget_ms: trace_budget_ms, fast_adaptive,
        } = config;
        let start = Instant::now();
        let (w, h) = (self.width, self.height);
        let total_pixels = (u64::from(w) * u64::from(h)).max(1);
        let min_samples = min_samples.max(1);
        let max_samples = max_samples.max(min_samples);

        self.timings = Default::default();
        self.refresh_shadow_masks();
        self.film_reset = false;
        self.frame = self.seed_salt.wrapping_mul(4099);
        if !self.precompute_caustics {
            self.photons_emitted = 0.0;
        }
        self.drop_stale_photon_map(bounces);

        // Satin/brushed metals (roughness >= 0.12) cannot focus sharp caustics
        // and are sampled directly by BSDF paths; skip the 27-cell photon gather
        // on those scenes to save ~1.2 s/frame while preserving glass & mirror caustics.
        let photons = self.sharp_caustics && self.caustics_enabled && self.light_count > 0 && !self.whole_paths;
        let mapped = photons && !self.caustic_watch.muted();
        let use_rt = self.uses_hardware_rt();
        if !use_rt {
            self.ensure_sw();
        }
        if photons {
            self.ensure_photon_grid();
        }
        if use_rt && self.samples_glow_inline(0) {
            self.prepare_glow_tree();
        }
        self.ensure_full_ebuf();

        let opaque_native = !instant_detail && self.can_trace_opaque_native();
        let specialize_mask = self.trace_mask(photons, 0);
        if cancelled() {
            return Err(crate::SUPERSEDED.into());
        }
        if use_rt && photons {
            self.ensure_rt_photons(None);
        }
        let mut caps2 = self.effective_scene_caps2(0);
        // Compile a single RT pipeline (`main_compact`) for BOTH base and
        // compacted adaptive passes, cutting cold Metal shader compile time in half.
        if interrupt.is_some()
            && !programs::wait_for(&cancelled, || self.compact_pipeline_comes(specialize_mask, caps2, opaque_native))
        {
            return Err(crate::SUPERSEDED.into());
        }
        self.ensure_compact_pipeline(specialize_mask, caps2, opaque_native);
        let glow_add = self.ensure_glow_add(specialize_mask.filter(|_| use_rt));

        // Save prior adaptive configuration and apply caller's adaptive rule.
        // A zero relative & absolute error disables adaptive termination so
        // every pixel runs the full authored `max_samples`.
        let prev_adaptive = self.last_adaptive;
        let prev_enabled = self.adaptive_enabled;
        let prev_floor = self.adaptive_floor;
        let adaptive_stop_enabled = relative_error > 0.0 || absolute_error > 0.0;
        self.set_adaptive_sampling_with_floor(
            crate::environment::AdaptiveSampling {
                enabled: adaptive_stop_enabled,
                min_samples,
                relative_error,
                absolute_error,
            },
            true,
        );

        let restore = |this: &mut Self| {
            if let Some((settings, explicit_floor)) = prev_adaptive {
                this.set_adaptive_sampling_with_floor(settings, explicit_floor);
            } else {
                this.set_adaptive_sampling_with_floor(this.scene_adaptive, false);
                this.last_adaptive = None;
                this.adaptive_enabled = prev_enabled;
                this.adaptive_floor = prev_floor;
            }
        };

        if cancelled() {
            restore(self);
            return Err(crate::SUPERSEDED.into());
        }

        // 1. Optional precomputed caustic photon pass (exact same physics as Path::Adaptive).
        if mapped && (!self.precompute_caustics || self.photons_emitted == 0.0) {
            let photon_start = Instant::now();
            let photon_count = self.budgeted_photons(if self.precompute_caustics {
                PHOTONS_PER_PASS * 64
            } else {
                PHOTONS_PER_PASS * 4
            });
            let mut p = self.base;
            p.dims = [w, h, 0, 4];
            p.ambient[3] = self.sampling_policy.packed() as f32;
            p.counts = [self.light_count, bounces, 1, clamp];
            p.opts = [0, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
            p.caustic = [self.bounds[3] / 160.0, 0., if self.precompute_caustics { 2.0 } else { 1.0 }, 0.];
            if !self.emit_photons(p, photon_count, PHOTON_CHUNK, None, true, false, &cancelled) {
                restore(self);
                return Err(crate::SUPERSEDED.into());
            }
            self.wait();
            self.photons_emitted += photon_count as f32;
            self.timings.photon_setup_ms += photon_start.elapsed().as_secs_f64() * 1000.0;
        }

        if cancelled() {
            restore(self);
            return Err(crate::SUPERSEDED.into());
        }

        let fast_flag = if fast_adaptive || self.whole_paths && !self.on_studio_floor() { FAST_ADAPTIVE } else { 0 };
        let make_params = |this: &Self, frame: u32, n: u32, reset_flag: u32| {
            let mut p = this.base;
            p.dims = [w, h, frame, n];
            p.ambient[3] = (this.sampling_policy.packed() | (u32::from(instant_detail) << 23)) as f32;
            p.counts = [this.light_count, bounces, reset_flag, clamp];
            p.opts = [
                0,
                (this.base.opts[1] & 1) | this.effective_scene_caps() | fast_flag | if this.whole_paths { 0 } else { DEEP_GLASS },
                this.instance_count,
                this.base.opts[3],
            ];
            if mapped {
                p.caustic = [
                    this.bounds[3] / 160.0,
                    this.photons_emitted,
                    if this.precompute_caustics { 2.0 } else { 1.0 },
                    this.caustic_watch.probe_flag(),
                ];
            } else if this.whole_paths && this.has_caustics(false) {
                // Rays that meet a lamp through glass by themselves: photons have
                // to be blurred to be seen, which shows right where things touch.
                p.caustic = [0., 0., 0.25, 0.];
            }
            p
        };

        let glows = self.whole_paths && !mapped && caps2 & SPEC2_GLOW_INLINE != 0;
        // Nothing of what the frame before had to share.
        self.rays_share = 1.;
        if let Some((moment, moments)) = self.moment {
            let round = self.whole_round;
            // A frame number of its own, in the same block of 4099: the points
            // of a pixel go on from moment to moment.
            self.frame = self.frame.wrapping_add(1 + round * 32 + moment);
            let shares = compact::exposure_shares(moments, min_samples, max_samples);
            let n = shares[round as usize];
            let done = moments * shares[..round as usize].iter().sum::<u32>();
            let first = round == 0 && moment == 0;
            if round > 0 && moment == 0 {
                self.whole_active = self.list_whole_paths(make_params(self, self.frame, 4, 0), done, moments * shares[0])
                    .inspect_err(|_| restore(self))?;
            } else if first {
                self.whole_active = total_pixels as u32;
            }
            let weighs = glows && first && n > 1;
            if first { self.glow_aim.still_aims = None; }
            if weighs { self.make_still_notes(); }
            if self.glow_aim.still_aims == Some(false) {
                caps2 &= !SPEC2_GLOW_ANY;
                self.ensure_compact_pipeline(specialize_mask, caps2, opaque_native);
            }
            if self.whole_active > 0 {
                let mut p = make_params(self, self.frame, n, u32::from(first));
                if weighs { p.caustic[3] = glow_aim::MEASURE_STILL as f32; }
                self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
                let group = self.trace_group().clone();
                self.trace_list(&group, (specialize_mask, caps2, opaque_native), first, self.whole_active, n, glow_add.as_ref(), parts.as_mut(), &cancelled);
                self.wait();
                if weighs { self.glow_aim.still_aims = Some(self.still_aim()); }
            }
            restore(self);
            self.last_trace_mode = 0;
            self.samples = done + moments * n;
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            self.timings.trace_ms = elapsed;
            return Ok((elapsed, self.samples, f64::from(self.samples), self.whole_active));
        }

        // 2. Base pass: `min_samples` (default 8) across all pixels in 4-spp steps,
        //    classifying geometric/normal/contrast edges right after the first 4 spp.
        //    Start the trace time budget after shader compilation & photon setup so
        //    first-frame pipeline compilation never starves adaptive refinement.
        let budget_start = Instant::now();
        let base_start = Instant::now();
        let mut samples_done = 0u32;
        let mut cumulative_pixel_samples = 0u64;
        while samples_done < min_samples {
            if cancelled() {
                restore(self);
                return Err(crate::SUPERSEDED.into());
            }
            let n = (min_samples - samples_done).min(if self.whole_paths && samples_done > 0 { 16 } else { 4 });
            let is_first = samples_done == 0;
            self.frame = self.frame.wrapping_add(1);
            let mut p = make_params(self, self.frame, n, u32::from(is_first));
            let weighs = glows && is_first && n > 1;
            if weighs {
                self.make_still_notes();
                p.caustic[3] = glow_aim::MEASURE_STILL as f32;
            }
            self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
            let group = self.trace_group().clone();
            // First step populates the full-frame active list (counts.z == 1
            // bypasses convergence in compact.wgsl); second base step reuses it.
            let kernel = (specialize_mask, caps2, opaque_native);
            if !self.trace_list(&group, kernel, is_first, total_pixels as u32, n, glow_add.as_ref(), parts.as_mut(), &cancelled) {
                restore(self);
                return Err(crate::SUPERSEDED.into());
            }
            if is_first && !self.whole_paths {
                self.classify_edges();
            }
            if weighs {
                self.wait();
                if !self.still_aim() {
                    caps2 &= !SPEC2_GLOW_ANY;
                    self.ensure_compact_pipeline(specialize_mask, caps2, opaque_native);
                }
            }
            samples_done += n;
            cumulative_pixel_samples += total_pixels * u64::from(n);
        }
        self.wait();
        let base_ms = base_start.elapsed().as_secs_f64() * 1000.0;
        let base_ms_per_full_spp = (base_ms / f64::from(min_samples)).max(0.5);

        // 3. Stream-compacted adaptive refinement (`min_samples` -> `max_samples`, up to 1024 spp).
        //    Only unconverged pixels are packed into dense 64-wide dispatches, eliminating
        //    warp divergence and keeping render time within `trace_budget_ms`.
        let mut last_active = total_pixels as u32;
        let ic_timings = std::env::var_os("STUDIO_IC_TIMINGS").is_some();
        let mut held = self.rays_mean > 0. && !self.on_studio_floor();
        while samples_done < max_samples {
            if cancelled() {
                restore(self);
                return Err(crate::SUPERSEDED.into());
            }
            let elapsed_ms = budget_start.elapsed().as_secs_f64() * 1000.0;
            if trace_budget_ms > 0 && elapsed_ms >= trace_budget_ms as f64 {
                break;
            }
            // Without an error threshold the base pass list remains valid
            // for every batch. Reuse it without a GPU-to-CPU synchronization.
            // The product policy cannot drop any pixel before 16 samples.
            // Keep the same batch sizes and check cancellation each time.
            let can_stop = !instant_detail || samples_done >= 16;
            // Few looks at who has enough, for each costs a round trip.
            let whole = self.whole_paths;
            let looks = !whole || samples_done == min_samples || samples_done.is_power_of_two() || (samples_done / 3).is_power_of_two();
            let active = if whole && !looks {
                last_active
            } else if whole {
                let p = make_params(self, self.frame, 4, 0);
                if held && (samples_done == min_samples || samples_done.is_power_of_two()) {
                    let had = cumulative_pixel_samples as f64 / total_pixels as f64;
                    let more = match self.ask_for_rays(p, samples_done, min_samples) {
                        Ok(more) => more,
                        Err(e) => {
                            restore(self);
                            return Err(e);
                        }
                    };
                    if samples_done == min_samples {
                        held = had + extra_rays(&more, samples_done, max_samples, 1.) > f64::from(self.rays_free);
                        if held && self.one_if_held { self.takes = 1; }
                    }
                    if held {
                        let left = f64::from(self.rays_mean) / f64::from(self.takes.max(1)) - had;
                        self.rays_share = fit_rays(&more, samples_done, max_samples, left.max(0.));
                    }
                }
                match self.list_whole_paths(p, samples_done, min_samples) {
                    Ok(n) => n,
                    Err(e) => {
                        restore(self);
                        return Err(e);
                    }
                }
            } else if adaptive_stop_enabled && can_stop {
                let p_compact = make_params(self, self.frame, 4, 0);
                self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p_compact));
                let mut enc = self.device.create_command_encoder(&Default::default());
                self.encode_compact_prepare(&mut enc, true);
                self.queue.submit([enc.finish()]);
                match self.read_compact_active_count() {
                    Ok(n) => n,
                    Err(e) => {
                        restore(self);
                        return Err(e);
                    }
                }
            } else {
                total_pixels as u32
            };
            last_active = active;
            if active == 0 {
                break;
            }

            // Cap per-dispatch adaptive batches at 16 spp so every Metal command
            // buffer completes well inside the GPU watchdog limit and remains
            // promptly cancellable even on slower Apple Silicon GPUs or at 4K.
            let active_frac = active as f64 / total_pixels as f64;
            let est_ms_per_spp = (base_ms_per_full_spp * active_frac).max(0.05);
            let mut batch = if whole {
                // A short list is traced for longer at a time, up to the next look.
                let longer = (total_pixels / (2 * u64::from(active))).clamp(1, 8).ilog2();
                let next = (1u32..).map(|k| if k % 2 == 0 { 3 << (k / 2) } else { 4 << (k / 2) }).find(|n| *n > samples_done);
                (16 << longer).min(next.map_or(16, |n| n - samples_done))
            } else if samples_done < 16 {
                4
            } else if samples_done < 32 {
                8
            } else if active_frac < 0.15 {
                16
            } else {
                8
            };
            if trace_budget_ms > 0 {
                let remaining_ms = (trace_budget_ms as f64 - budget_start.elapsed().as_secs_f64() * 1000.0).max(20.0);
                let fit = (remaining_ms / est_ms_per_spp).floor().clamp(4.0, 16.0) as u32;
                let fit_aligned = (fit / 4).max(1) * 4;
                batch = batch.min(fit_aligned);
            }
            batch = batch.min(max_samples - samples_done).max(1);
            if ic_timings {
                eprintln!(
                    "  [IC_ADAPT] spp={samples_done}+={batch} active={active} ({:.2}%) elapsed={:.0}ms",
                    active_frac * 100.0,
                    budget_start.elapsed().as_secs_f64() * 1000.0,
                );
            }

            self.frame = self.frame.wrapping_add(1);
            let p = make_params(self, self.frame, batch, 0);
            self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
            let group = self.trace_group().clone();
            let kernel = (specialize_mask, caps2, opaque_native);
            if !self.trace_list(&group, kernel, false, active, batch, glow_add.as_ref(), parts.as_mut(), &cancelled) {
                restore(self);
                return Err(crate::SUPERSEDED.into());
            }
            self.wait();
            samples_done += batch;
            cumulative_pixel_samples += u64::from(active) * u64::from(batch);
        }

        restore(self);
        self.last_trace_mode = 0;
        self.samples = samples_done;
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        let mean_spp = cumulative_pixel_samples as f64 / total_pixels as f64;
        self.timings.trace_ms = elapsed;
        self.timings.sample_mean = Some(mean_spp);
        self.timings.trace_deferred = false;
        Ok((elapsed, samples_done, mean_spp, last_active))
    }

    /// Which part of the pixels want more rays than the `done` that those still
    /// asking have had, more than twice that, four times that...
    #[cfg(feature = "oidn")]
    fn ask_for_rays(&mut self, p: Params, done: u32, least: u32) -> Result<Vec<f64>, String> {
        let pixels = f64::from((self.width * self.height).max(1));
        let share = self.rays_share;
        let mut more = vec![];
        for k in 0..13 {
            self.rays_share = 0.5f32.powi(k);
            let n = self.list_whole_paths(p, done, least);
            self.rays_share = share;
            more.push(f64::from(n?) / pixels);
            if more[more.len() - 1] == 0. { break; }
        }
        Ok(more)
    }

    /// List the pixels that have not had the rays their noise asks for, and count
    /// them. All still listed have had `done`, and none less than `least`.
    #[cfg(feature = "oidn")]
    fn list_whole_paths(&mut self, mut p: Params, done: u32, least: u32) -> Result<u32, String> {
        p.opts[1] |= WHOLE_PATHS;
        // The takes of a still are too few to count on each other as much. A single
        // one has none, but is as well off with fewer rays on its lines: they take
        // them from all the rest of the picture.
        let helped = self.centred && self.takes <= 1;
        p.iris = [self.rays_per_level * self.rays_share, done as f32, least as f32, f32::from(helped)];
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let mut enc = self.device.create_command_encoder(&Default::default());
        self.encode_compact_prepare(&mut enc, true);
        self.queue.submit([enc.finish()]);
        self.read_compact_active_count()
    }

    /// Trace the active pixel list once and add the glow. With `parts` the list
    /// is traced a part at a time, each waited for, and `false` means that
    /// `cancelled` stopped it between two of them. The picture is the same.
    #[cfg(feature = "oidn")]
    #[allow(clippy::too_many_arguments)]
    fn trace_list(
        &mut self,
        group: &wgpu::BindGroup,
        (mask, caps2, opaque_native): (Option<u32>, u32, bool),
        rebuild: bool,
        active: u32,
        samples: u32,
        glow_add: Option<&wgpu::ComputePipeline>,
        parts: Option<&mut compact::Parts>,
        cancelled: &dyn Fn() -> bool,
    ) -> bool {
        let mut enc = self.device.create_command_encoder(&Default::default());
        if let Some(parts) = parts {
            let mut start = 0;
            while start < active {
                if cancelled() {
                    return false;
                }
                let began = Instant::now();
                let part = parts.next(start, active, samples);
                self.encode_compact_step(&mut enc, group, rebuild && start == 0, mask, caps2, opaque_native, Some(part));
                self.queue.submit([enc.finish()]);
                self.wait();
                parts.note(part, samples, began.elapsed().as_secs_f64() * 1000.0);
                start += part.count;
                enc = self.device.create_command_encoder(&Default::default());
            }
        } else {
            self.encode_compact_step(&mut enc, group, rebuild, mask, caps2, opaque_native, None);
        }
        if let Some(pipeline) = glow_add {
            self.encode_glow_add(&mut enc, pipeline, group);
        }
        self.queue.submit([enc.finish()]);
        true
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
        self.prepare_output(passes, denoise, false).map(|(_, ms)| ms)
    }

    // Image callers can read the packed result in the same submission as
    // composition. Keep error propagation identical to texture output.
    fn prepare_output(&mut self, passes: u32,
        denoise: Option<&dyn Fn(&mut [f32], &mut [f32], &[f32], &[f32]) -> Result<(), String>>,
        readback: bool,
    ) -> Result<(Vec<u8>, f64), String> {
        let failure = std::cell::RefCell::new(None);
        let filter = |color: &mut [f32], shade: &mut [f32], albedo: &[f32], normal: &[f32]| {
            let result = denoise.unwrap()(color, shade, albedo, normal);
            if let Err(error) = &result { *failure.borrow_mut() = Some(error.clone()); }
            result
        };
        let output = self.post(passes, readback, denoise.map(|_| &filter as &dyn Fn(&mut [f32], &mut [f32], &[f32], &[f32]) -> Result<(), String>), None);
        if let Some(error) = failure.into_inner() { return Err(error); }
        Ok(output)
    }

    /// Present a previously prepared image into the host's shared-device target.
    /// No readback, path tracing, denoising or history advancement occurs here.
    pub fn present_frame(&mut self, target: PresentTarget<'_>) {
        self.ensure_post_buffers();
        self.ensure_present(target.format);
        let present = self.present.as_ref().unwrap();
        self.queue.write_buffer(&present.params, 0, bytemuck::cast_slice(&target.settings(self.width, self.height)));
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
            let params = device.create_buffer(&wgpu::BufferDescriptor { label: Some("present params"), size: 32, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            Present { layout, params, pipelines: Default::default() }
        });
        if present.pipelines.contains_key(&format) {
            return;
        }
        let module = own_kernel(device, wgpu::ShaderModuleDescriptor { label: Some("present.wgsl"), source: wgpu::ShaderSource::Wgsl(include_str!("shaders/present.wgsl").into()) });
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
        let params = PostParams { dims: [w, h, 1, 0], k: [self.exposure, 1.6, self.output_layer.map_or(0.,|l|(l+1) as f32), (u32::from(self.output_include_void) | (u32::from(self.straight_output) << 1) | ((self.base.opts[3]&1)<<2) | (u32::from(self.quality_temporal)<<3) | (u32::from(self.base.backdrop[3]>0.)<<4) | (u32::from(self.native_film())<<5)) as f32], backdrop: self.backdrop, cameras: [[0.0; 4]; 8], dof: [0.0; 4], iris: self.base.iris };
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
        self.with_readback(buffer, bytes, |data: &[f32]| data.to_vec())
    }

    fn with_readback<V: bytemuck::Pod, T>(&self, buffer: &wgpu::Buffer, bytes: u64, read: impl FnOnce(&[V]) -> T) -> T {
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
        let out = read(bytemuck::cast_slice(&slice.get_mapped_range().expect("mapped readback")));
        rb.unmap();
        out
    }

    /// GPU time of resolve + denoise + compose + pack alone (what a viewer
    /// frame costs; it presents the result instead of reading it back).
    pub fn post_only(&mut self, passes: u32) -> f64 {
        self.post(passes, false, None, None).1
    }

    fn encode_guides(&self, enc:&mut wgpu::CommandEncoder, shutter:Option<u32>, adaptive_guides:bool) {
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
        p.ambient[3] = if adaptive_guides { 1. } else { 0. };
        p.opts = [0, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
        p.counts = [self.light_count, 6, if shutter.is_some() {2} else {1}, 64];
        p.dims[2]=shutter.unwrap_or(0);
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let trace_group = self.trace_group.clone().expect("traced before finishing");
        let aov_mask = self.specialized_cap_mask(false);
        {
            let mut pass = enc.begin_compute_pass(&named_pass("studio guides"));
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
        self.encode_guides(&mut enc,Some(index),false);self.queue.submit([enc.finish()]);
        #[cfg(feature = "oidn")]
        self.light_relief(index, 4);
        self.wait();self.shutter_guides=true;
    }

    #[allow(clippy::type_complexity)]
    fn post(&mut self, passes: u32, readback: bool, denoise: Option<&dyn Fn(&mut [f32], &mut [f32], &[f32], &[f32]) -> Result<(), String>>, present: Option<PresentTarget<'_>>) -> (Vec<u8>, f64) {
        self.post_with_filter(passes, readback, denoise, present, None)
            .expect("only GPU filters can fail here")
    }

    // Both paths use the same film, guide generation, composition and output.
    // A failing GPU filter stops before publication so the caller can retry
    // from the untouched accumulation with the host-backed denoiser.
    #[allow(clippy::type_complexity)]
    fn post_with_filter(
        &mut self, passes: u32, readback: bool,
        denoise: Option<&dyn Fn(&mut [f32], &mut [f32], &[f32], &[f32]) -> Result<(), String>>,
        present: Option<PresentTarget<'_>>,
        gpu_filter: Option<&dyn Fn(&Self, &mut wgpu::CommandEncoder, &mut PipelineTimings) -> Result<(), String>>,
    ) -> Result<(Vec<u8>, f64), String> {
        let start = Instant::now();
        self.ensure_post();
        self.ensure_post_buffers();
        if readback {
            self.ensure_readback_buffer();
        }
        if (denoise.is_some() || gpu_filter.is_some()) && !self.shutter_guides {
            self.ensure_aovs(self.uses_hardware_rt());
            self.ensure_aov_buffer();
            #[cfg(feature = "oidn")]
            self.light_relief(0, 1);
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
            let params = PostParams { dims: [w, h, step, u32::from(self.history_valid)], k: [self.exposure, 1.6, self.output_layer.map_or(0.,|l|(l+1) as f32), (u32::from(self.output_include_void) | (u32::from(self.straight_output) << 1) | ((self.base.opts[3]&1)<<2) | (u32::from(self.quality_temporal)<<3) | (u32::from(self.base.backdrop[3]>0.)<<4) | (u32::from(self.native_film())<<5)) as f32], backdrop: self.backdrop, cameras: [[self.base.cam_pos[0],self.base.cam_pos[1],self.base.cam_pos[2],self.base.ground[3]],self.base.cam_fwd,self.base.cam_right,self.base.cam_up,self.previous_camera[0],self.previous_camera[1],self.previous_camera[2],self.previous_camera[3]], dof: dof_vec, iris: self.base.iris };
            self.queue.write_buffer(&self.post_params[*slot], 0, bytemuck::bytes_of(&params));
            let group = self.post_group(*slot, src, dst);
            *slot += 1;
            let mut pass = enc.begin_compute_pass(&named_pass("studio post"));
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        };
        let mut filtered_catcher = false;
        // resolve → display[0]; à-trous ping-pongs; compose; pack.
        run(&mut enc, &self.post.as_ref().unwrap().resolve, 1, 0, 1, &mut slot);
        if let Some(filter) = gpu_filter {
            filter(self, &mut enc, &mut timings)?;
            filtered_catcher = self.has_shadow_catcher();
        } else if let Some(denoise) = denoise {
            let guide_start=Instant::now();
            // Guides, then read back, denoise on the CPU and upload the result.
            if !self.shutter_guides {self.encode_guides(&mut enc,None,false);}
            self.queue.submit([std::mem::replace(&mut enc, self.device.create_command_encoder(&Default::default())).finish()]);
            if std::env::var_os("STUDIO_TIMINGS").is_some() {self.wait();}
            timings.guides_ms=guide_start.elapsed().as_secs_f64()*1000.;
            let read_start=Instant::now();
            let pixels = (w * h) as usize;
            let row_width = w as usize;
            let catcher_albedo = self.base.env_horizon[3];
            let has_catcher = self.has_shadow_catcher();
            // Map the larger image first so the subsequent color read reuses
            // the allocation. Split both guides directly from the mapping,
            // avoiding an intermediate 32 bytes per pixel on the host.
            let (albedo, normal, aov_mask) = self.with_readback(&self.aov, pixels as u64 * 32, |aov: &[f32]| {
                let mut albedo = vec![0f32; pixels * 4];
                let mut normal = vec![0f32; pixels * 4];
                crate::parallel::rows(&mut albedo, row_width * 4, |y, row| {
                    for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                        let i = (y * row_width + x) * 8;
                        for c in 0..3 { pixel[c] = aov[i+c] * aov[i+3]; }
                        if has_catcher && aov[i+3] == 0. && aov[i+5] > 0.9 {
                            pixel[..3].fill(catcher_albedo);
                        }
                    }
                });
                crate::parallel::rows(&mut normal, row_width * 4, |y, row| {
                    for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                        let i = (y * row_width + x) * 8;
                        pixel.copy_from_slice(&aov[i+4..i+8]);
                    }
                });
                let mask = has_catcher.then(|| {
                    aov.chunks_exact(8).map(|p| p[3] > 0. || p[5] > 0.).collect::<Vec<bool>>()
                });
                (albedo, normal, mask)
            });
            let mut color = self.read_f32(&self.display[0], pixels as u64 * 16);
            let mut shade = vec![0f32; pixels * 4];
            crate::parallel::rows(&mut shade, row_width * 4, |y, row| {
                for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                    pixel[..3].fill(color[(y * row_width + x) * 4 + 3]);
                }
            });
            // As large as two of the film's planes, and not read again here.
            *self.f32_readback.borrow_mut() = None;
            timings.guide_readback_ms=read_start.elapsed().as_secs_f64()*1000.;
            let denoise_start=Instant::now();
            if let Err(e) = denoise(&mut color, &mut shade, &albedo, &normal) {
                eprintln!("denoise failed, keeping the noisy frame: {e}");
            } else {
                // Empty sky has exact unit catcher shading. Only a receiver's
                // alpha is replaced by the filtered shade; RGB stays untouched.
                if let Some(mask) = &aov_mask {
                    filtered_catcher = true;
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
        #[cfg(feature = "oidn")]
        if denoise.is_some() || gpu_filter.is_some() {
            self.queue.submit([std::mem::replace(&mut enc, self.device.create_command_encoder(&Default::default())).finish()]);
            self.restore_relief(&self.display[0], 1.);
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
        run(&mut enc, &self.post.as_ref().unwrap().compose, cur, 1 - cur, u32::from(filtered_catcher), &mut slot);
        cur = 1 - cur;
        if live_dof {
            run(&mut enc, &self.post.as_ref().unwrap().dof, cur, 1 - cur, 1, &mut slot);
            cur = 1 - cur;
        }
        if let (Some(t), Some(p)) = (present, self.present.as_ref()) {
            self.queue.write_buffer(&p.params, 0, bytemuck::cast_slice(&t.settings(w, h)));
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
            return Ok((Vec::new(), timings.post_ms));
        }
        run(&mut enc, &self.post.as_ref().unwrap().pack, cur, 1 - cur, 1, &mut slot);
        if !readback {
            self.queue.submit([enc.finish()]);
            self.wait();
            self.last_display=cur;
            self.advance_history();
            timings.post_ms=start.elapsed().as_secs_f64()*1000.;
            self.timings=timings;
            return Ok((Vec::new(), timings.post_ms));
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
        Ok((pixels, gpu_ms))
    }

    /// Repack a different layer from the same finished trace (no tracing/denoising).
    pub fn frame_pixels(&mut self) -> (Vec<u8>,f64) {
        let start=Instant::now();let(w,h)=(self.width,self.height);
        self.ensure_post();
        self.ensure_post_buffers();
        self.ensure_readback_buffer();
        let params=PostParams { dims:[w,h,1,0], k:[self.exposure,1.6,self.output_layer.map_or(0.,|l|(l+1) as f32),(u32::from(self.output_include_void)|(u32::from(self.straight_output)<<1)|(u32::from(self.native_film())<<5)) as f32],backdrop:self.backdrop,cameras:[[0.;4];8],dof:[0.;4],iris:self.base.iris };
        self.queue.write_buffer(&self.post_params[0],0,bytemuck::bytes_of(&params));
        let group=self.post_group(0,self.last_display,1-self.last_display);
        let mut enc=self.device.create_command_encoder(&Default::default());
        {let mut pass=enc.begin_compute_pass(&Default::default());pass.set_pipeline(&self.post.as_ref().unwrap().pack);pass.set_bind_group(0,&group,&[]);pass.dispatch_workgroups(w.div_ceil(8),h.div_ceil(8),1);}
        let readback_bytes = (w * h * 4) as u64;
        enc.copy_buffer_to_buffer(&self.packed,0,&self.readback,0,readback_bytes);self.queue.submit([enc.finish()]);
        let slice=self.readback.slice(..readback_bytes);slice.map_async(wgpu::MapMode::Read,|_|{});self.wait();let bytes=slice.get_mapped_range().expect("mapped native frame").to_vec();self.readback.unmap();
        (bytes,start.elapsed().as_secs_f64()*1000.)
    }
    /// Choose the launch count for this frame's photon map. Call it after the
    /// scene upload. A moving preview replaces its map every frame, so a
    /// shorter prefix of the same sequence serves it. As soon as a map is
    /// kept for a second frame, or leaves the preview, trace it in full.
    pub fn set_photon_budget(&mut self, budget: PhotonBudget) {
        let replacing = self.photons_emitted == 0.;
        self.photon_budget = if replacing { budget } else { PhotonBudget::Complete };
        if self.coarse_photons && !replacing {
            self.photons_emitted = 0.;
        }
    }
    pub fn set_scene_bounds(&mut self, bounds: [f32; 4]) {
        if self.bounds != bounds {
            self.photons_emitted = 0.;
            // A host override is a photon target, not a geometry guarantee.
            self.base.extent = [0.; 4];
        }
        self.bounds = bounds;
        self.base.bounds = bounds;
    }

    fn set_placement_bounds(&mut self, prepared: &Prepared, top_nodes: usize) {
        let (bounds, extent) = scene_bounds(prepared, top_nodes > 0);
        self.bounds = bounds;
        self.base.extent = if top_nodes > 0 { extent } else { [0.; 4] };
    }
    pub fn set_precomputed_caustics(&mut self, enabled:bool) {if self.precompute_caustics!=enabled {self.discard_replay();self.photons_emitted=0.;}self.precompute_caustics=enabled;}
    pub fn set_projection(&mut self, orthographic: bool) {
        // The low bit shares this word with the encoded near plane.
        self.base.opts[3] = (self.base.opts[3] & !1) | u32::from(orthographic);
    }
    /// Replace both camera clipping planes. An incomplete or invalid range
    /// restores an unclipped view without changing projection or the floor.
    pub fn set_clip_planes(&mut self, near: Option<f32>, far: Option<f32>) {
        let projection = self.base.opts[3] & 1;
        let catcher = self.base.backdrop[3] > 0.;
        if let (Some(near), Some(far)) = (near, far)
            && near.is_finite() && far.is_finite() && near >= 0. && far > near
        {
            self.base.opts[3] = projection | 0x80000000 | (near.to_bits() & 0x7ffffffe);
            self.base.backdrop[3] = if catcher { far } else { -far };
        } else {
            self.base.opts[3] = projection;
            self.base.backdrop[3] = if catcher { 1. } else { 0. };
        }
    }
    pub fn set_time_seed(&mut self, salt:u32) {self.seed_salt=salt;}
    pub fn set_straight_output(&mut self, on:bool) {self.straight_output=on;}

    fn advance_history(&mut self) {
        self.update_history(self.live || self.quality_temporal || self.instant_neural);
    }

    fn update_history(&mut self, temporal: bool) {
        if temporal {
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
    /// The compositor sends even a sole object through its layer path. When
    /// it owns the opaque background too, all emitter samples belong to this
    /// output. Keep the per-layer packing policy for the residual filter.
    pub fn set_temporal_layer_mask(&mut self, layer: u32, include_void: bool, output_count: usize) {
        let full_frame = self.resolve_emissive_maps
            && self.scene_caps & SPEC_MAPPED_EMISSION != 0
            && output_count == 1
            && layer == 0
            && include_void
            && self.backdrop[3] >= 0.5;
        self.set_output_mask((!full_frame).then_some(layer), include_void);
    }
    /// Pack the union of object masks while keeping the per-layer filter
    /// and separate background ownership. MetalFX uses MAX as
    /// its object-only mask and encodes a layer as its zero-based index + 1.
    pub fn set_temporal_geometry_mask(&mut self, include_void: bool) {
        self.set_output_mask(Some(u32::MAX - 1), include_void);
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
        self.discard_replay();
        self.glow.textures_changed();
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

        self.opaque_layers.resize(layers.len(), false);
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
                    let flags = &mut self.opaque_layers[batch_start..batch_start + batch.len()];
                    let handles: Vec<_> = batch
                        .iter()
                        .zip(flags)
                        .map(|(layer, opaque)| {
                            let src = &layer.as_ref()[..layer_bytes];
                            scope.spawn(move || {
                                *opaque = all_rgba_opaque(src);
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
                self.opaque_layers[l] = all_rgba_opaque(src);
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
        self.discard_replay();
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
        // Only a complete replacement can prove that a previously transparent
        // layer is now opaque. A partial write can introduce transparency.
        let full = width == self.screen.width() && height == self.screen.height();
        let opaque = &mut self.opaque_layers[layer as usize];
        *opaque = (full || *opaque) && all_rgba_opaque(&rgba[..width as usize * height as usize * 4]);
        self.base.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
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
        let module=own_kernel(&self.device, wgpu::ShaderModuleDescriptor{label:Some("probe"),source:wgpu::ShaderSource::Wgsl(format!("{base}\n{kernel}").into())});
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
    enc.set_compression(png::Compression::Fast);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    writer.write_image_data(rgba).map_err(std::io::Error::other)?;
    Ok(())
}
