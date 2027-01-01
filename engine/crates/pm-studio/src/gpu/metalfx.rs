//! macOS 26's temporal denoised scaler. Wgpu owns all textures; only this
//! module borrows tracked Metal textures on wgpu's own command queue. Native
//! texture work stays ordered on that queue; CPU readback still waits.
use super::{Renderer, rt_source, storage, uniform};
use std::{ffi::c_void, time::Instant};

mod other_lens;
mod stand_in;
pub(super) use other_lens::OtherLens;
pub(super) use stand_in::StandIn;

unsafe extern "C" {
    fn studio_metalfx_create(
        device: *mut c_void,
        queue: *mut c_void,
        iw: u32,
        ih: u32,
        ow: u32,
        oh: u32,
        synchronous: bool,
    ) -> *mut c_void;
    fn studio_metalfx_encode(
        context: *mut c_void,
        textures: *mut *mut c_void,
        view: *const f32,
        projection: *const f32,
        jitter_x: f32,
        jitter_y: f32,
        pre_exposure: f32,
        reset: bool,
        wait: bool,
    ) -> bool;
    fn studio_metalfx_gpu_ms(context: *mut c_void) -> f64;
    fn studio_metalfx_send(context: *mut c_void, texture: *mut c_void, frame: u64) -> bool;
    fn studio_metalfx_release(context: *mut c_void, frame: u64);
    fn studio_metalfx_detach_textures(context: *mut c_void);
    fn studio_metalfx_destroy(context: *mut c_void);
    fn studio_metal_allocated_bytes(device:*mut c_void)->u64;
}
pub(super) fn picture(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Guides {
    previous: [[f32; 4]; 4],
    misc: [f32; 4],
    flags: [u32; 4],
    backdrop: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Pack {
    mask_offset: [f32; 4],
    dims: [u32; 4],
    mask: [u32; 4],
    backdrop: [f32; 4],
}

// The packed camera word contains the projection flag and an optional
// near plane. The sign of the far limit indicates the shadow catcher.
#[derive(Clone, Copy, Default, PartialEq)]
struct Projection {
    orthographic: bool,
    catcher: bool,
    near: f32,
    far: f32,
}

impl Projection {
    fn from_camera(p: &super::Params) -> Self {
        let word = p.opts[3];
        let clipped = word & 0x8000_0000 != 0;
        Self {
            orthographic: word & 1 != 0,
            catcher: p.backdrop[3] > 0.,
            near: f32::from_bits(word & 0x7fff_fffe),
            far: if clipped { p.backdrop[3].abs() } else { f32::INFINITY },
        }
    }

    fn is_cut_from(self, old: Self, p: &super::Params, bounds: [f32; 4]) -> bool {
        if self == old { return false; }
        if self.orthographic != old.orthographic || self.catcher != old.catcher { return true; }
        // Orthographic zoom may move the far plane every frame. A sweep
        // wholly outside the scene sphere cannot uncover any geometry.
        let depth: f32 = (0..3).map(|i| (bounds[i] - p.cam_pos[i]) * p.cam_fwd[i]).sum();
        let radius = bounds[3];
        let crosses = |a: f32, b: f32| {
            a != b && a.min(b) <= depth + radius && a.max(b) >= depth - radius
        };
        crosses(self.near, old.near) || crosses(self.far, old.far)
    }
}

const FRAME_RING_SLOTS: usize = 4;
const INPUT_FORMATS: [wgpu::TextureFormat; 12] = [
    wgpu::TextureFormat::Rgba16Float, // 0: color
    wgpu::TextureFormat::R32Float,    // 1: depth
    wgpu::TextureFormat::Rg32Float,   // 2: motion
    wgpu::TextureFormat::Rgba16Float, // 3: diffuse albedo (+ reactive in w)
    wgpu::TextureFormat::Rgba16Float, // 4: specular albedo (+ denoise_ignore in w)
    wgpu::TextureFormat::Rgba16Float, // 5: normal (+ specular_distance in w)
    wgpu::TextureFormat::R32Float,    // 6: roughness
    wgpu::TextureFormat::Rgba32Float, // 7: coverage, packed emission RG, object ID, packed B + coverage counts
    wgpu::TextureFormat::R32Float,    // 8: specular hit distance
    wgpu::TextureFormat::R32Float,    // 9: reactive mask
    wgpu::TextureFormat::R32Float,    // 10: denoise strength mask
    wgpu::TextureFormat::Rgba16Float, // 11: firefly-clamped color (native export only)
];

/// See shaders/metalfx-lens.wgsl.
struct LensPass {
    /// `lens_tiles`, `lens_spread`, `lens_parts`, `lens_gather`, in this order.
    pipelines: [wgpu::ComputePipeline; 4],
    layouts: [wgpu::BindGroupLayout; 2],
    params: wgpu::Buffer,
    /// What the guide pass wrote, and the groups that read it.
    frame: Option<LensFrame>,
}
struct LensFrame {
    /// The guide pass writes here instead of the scaler's inputs.
    guides: wgpu::BindGroup,
    traced: wgpu::BindGroup,
    outputs: wgpu::BindGroup,
    traced_from: [wgpu::Buffer; 2],
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LensParams {
    dims: [u32; 4],
    camera: [f32; 4],
    exposure: [f32; 4],
}

/// A scaler no renderer has yet.
struct Loose(*mut c_void);
// SAFETY: as for `MetalFX`: it may move between threads, and one uses it.
unsafe impl Send for Loose {}
impl Drop for Loose {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { studio_metalfx_destroy(self.0) };
        }
    }
}
/// A scaler for the next size, on its way on another thread.
struct Ahead {
    input: (u32, u32),
    output: (u32, u32),
    job: std::thread::JoinHandle<Result<Loose, String>>,
}
/// The viewer's scalers while a still of another size is drawn: the sizes of
/// the last one, the one that comes next, and the parked one.
#[cfg(feature = "oidn")]
pub(super) struct Settling {
    before: ((u32, u32), (u32, u32)),
    next: Option<Ahead>,
    spare: Option<MetalFX>,
}
/// Lets go of a scaler no frame is encoded with any more.
fn retire(context: Loose) {
    if !context.0.is_null() {
        // Waits for its last frames.
        unsafe { studio_metalfx_detach_textures(context.0) };
    }
}

pub(super) struct MetalFX {
    /// Null once it made way for the next one (`ahead`).
    context: *mut c_void,
    ahead: Option<Ahead>,
    queue: wgpu::Queue,
    pub(super) output_size: (u32, u32),
    synchronous_init: bool,
    input_size: (u32, u32),
    guide_module: wgpu::ShaderModule,
    guide_pl: wgpu::PipelineLayout,
    guides_specialized: std::collections::HashMap<(u32, u32), (wgpu::ComputePipeline, Option<wgpu::ComputePipeline>)>,
    guide_group: Option<wgpu::BindGroup>,
    lens: Option<LensPass>,
    distance_pipeline: wgpu::ComputePipeline,
    distance_group: Option<wgpu::BindGroup>,
    stabilize_pipeline: wgpu::ComputePipeline,
    stabilize_layout: wgpu::BindGroupLayout,
    stable: [Option<wgpu::Texture>; 2],
    stabilize_groups: [Option<wgpu::BindGroup>; 2],
    stable_pack_groups: [[Option<wgpu::BindGroup>; FRAME_RING_SLOTS]; 2],
    stable_slot: usize,
    stable_valid: bool,
    guide_layout: wgpu::BindGroupLayout,
    guide_params: wgpu::Buffer,
    motion_deltas: wgpu::Buffer,
    motion_deltas_cap: usize,
    inputs: Vec<wgpu::Texture>,
    output: Option<wgpu::Texture>,
    needs_output_clear: bool,
    frame_images: [Option<wgpu::Texture>; FRAME_RING_SLOTS],
    frame_slot: usize,
    multi_layer_ring: bool,
    pack: wgpu::ComputePipeline,
    pack_layout: wgpu::BindGroupLayout,
    pack_params: wgpu::Buffer,
    pack_groups: [Option<wgpu::BindGroup>; FRAME_RING_SLOTS],
    /// What `Renderer::draw_ink` draws into, and a single empty pixel.
    ink: Option<wgpu::TextureView>,
    no_ink: wgpu::TextureView,
    /// What `Renderer::draw_outlines` draws into.
    outlines: Option<wgpu::TextureView>,
    packed: wgpu::Buffer,
    readback: wgpu::Buffer,
    pub(super) ray_queries: bool,
    empty_group: wgpu::BindGroup,
    valid: bool,
    resolved_backdrop: [f32; 4],
    resolved_stroke_softness: f32,
    resolved_env_rotation: f32,
    resolved_projection: Projection,
}
// SAFETY: the retained Metal device/queue/scaler may move between threads.
// Encoding remains exclusive through &mut Renderer; no concurrent scaler use.
unsafe impl Send for MetalFX {}
impl Drop for MetalFX {
    fn drop(&mut self) {
        if !self.context.is_null() {
            unsafe { studio_metalfx_destroy(self.context) };
        }
    }
}
fn raw_texture(t: &wgpu::Texture) -> Result<*mut c_void, String> {
    // SAFETY: every texture is created on this renderer's Metal device. We
    // retain the wgpu Texture and its HAL guard while borrowing its ObjC handle.
    let hal = unsafe { t.as_hal::<wgpu::hal::api::Metal>() }.ok_or("not a Metal texture")?;
    Ok((hal.raw_handle() as *const _ as *mut c_void).cast())
}
/// Depth saturates in front of this plane. Seen from outside, half a percent
/// of the radius keeps millimetre product shots well conditioned. Inside the
/// scene, anything could be close. A fixed plane there once flattened a whole
/// street to one depth, so signs left trails over the buildings behind them.
/// The distance to the bounds joins the two ranges without a jump.
fn guide_near_plane(eye: [f32; 4], bounds: [f32; 4]) -> f32 {
    let radius = bounds[3].max(0.);
    let d: [f32; 3] = std::array::from_fn(|i| eye[i] - bounds[i]);
    let outside = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() - radius;
    (radius * 0.005).clamp(0.01, 5.).min(outside.max((radius * 1e-5).max(1e-4)))
}

fn halton(mut index: u32, base: u32) -> f32 {
    let mut f = 1.0f32;
    let mut r = 0.0f32;
    while index > 0 {
        f /= base as f32;
        r += f * (index % base) as f32;
        index /= base;
    }
    r
}
fn jitter(frame: u32) -> [f32; 2] {
    let k = (frame % 16) + 1;
    // MetalFX reads at pixel + offset. Its correction is the inverse
    // of the camera sample's displacement from the pixel centre.
    [0.5 - halton(k, 2), 0.5 - halton(k, 3)]
}

/// trace_impl advances the Halton sequence once per dispatch (up to four
/// paths). The guide ray and MetalFX both need the centre of the accumulated
/// exposure. For six paths, the first offset carries twice the final weight.
/// Per-material extra paths can vary across pixels, so use the nominal count
/// for the single offset accepted by the scaler.
fn exposure_jitter(last: u32, samples: u32) -> [f32; 2] {
    if samples <= 4 {
        return jitter(last);
    }
    let groups = samples.div_ceil(4);
    let mut sum = [0.; 2];
    for i in 0..groups {
        let offset = jitter(last.wrapping_sub(groups - 1 - i));
        let weight = (samples - 4 * i).min(4) as f32;
        sum[0] += weight * offset[0];
        sum[1] += weight * offset[1];
    }
    [sum[0] / samples as f32, sum[1] / samples as f32]
}

const SURFACE_USAGE: wgpu::TextureUsages = wgpu::TextureUsages::STORAGE_BINDING
    .union(wgpu::TextureUsages::TEXTURE_BINDING)
    .union(wgpu::TextureUsages::COPY_SRC);

fn surface(
    device: &wgpu::Device,
    label: &str,
    format: wgpu::TextureFormat,
    (width, height): (u32, u32),
    extra: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: SURFACE_USAGE | extra,
        view_formats: &[],
    })
}

/// A bind group whose textures take consecutive bindings from zero, followed
/// by one buffer.
fn texture_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    textures: &[&wgpu::Texture],
    params: &wgpu::Buffer,
) -> wgpu::BindGroup {
    let views: Vec<_> = textures.iter().map(|t| t.create_view(&Default::default())).collect();
    let mut entries: Vec<_> = (0u32..)
        .zip(&views)
        .map(|(binding, view)| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) })
        .collect();
    entries.push(wgpu::BindGroupEntry { binding: views.len() as u32, resource: params.as_entire_binding() });
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(label), layout, entries: &entries })
}

fn create_context(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    (iw, ih): (u32, u32),
    (ow, oh): (u32, u32),
    synchronous: bool,
) -> Result<*mut c_void, String> {
    // SAFETY: both guards outlive the call. The scaler retains its device, and
    // wgpu continues to own its original reference.
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }.ok_or("MetalFX needs Metal")?;
    let raw = (&**hal.raw_device() as *const _ as *mut c_void).cast();
    // All producer/MetalFX/compositor work uses the same Metal queue and
    // tracked resources, as the native viewer presentation path does.
    let queue = unsafe { queue.as_hal::<wgpu::hal::api::Metal>() }.ok_or("MetalFX needs a Metal queue")?;
    let raw_queue = (queue.as_raw() as *const _ as *mut c_void).cast();
    let context = unsafe { studio_metalfx_create(raw, raw_queue, iw, ih, ow, oh, synchronous) };
    if context.is_null() {
        return Err("MetalFX temporal denoised scaling is unavailable on this Mac".into());
    }
    Ok(context)
}

/// Whether a scaler is small enough to keep beside another: up to a 1080p
/// composition.
fn parks((iw, ih): (u32, u32), (w, h): (u32, u32)) -> bool {
    u64::from(iw) * u64::from(ih) <= 1280 * 720 && u64::from(w) * u64::from(h) <= 2560 * 1440
}

impl MetalFX {
    fn new(r: &Renderer, ow: u32, oh: u32) -> Result<Self, String> {
        let ray_layout = r.uses_hardware_rt().then(|| &r.rt.as_ref().unwrap().layout);
        Self::build_standalone(
            &r.device,
            &r.queue,
            &r.trace_layout,
            ray_layout,
            r.width,
            r.height,
            ow,
            oh,
            None,
            r.synchronous_metalfx_init,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_standalone(
        device: &wgpu::Device,
        queue_handle: &wgpu::Queue,
        trace_layout: &wgpu::BindGroupLayout,
        ray_layout_opt: Option<&wgpu::BindGroupLayout>,
        iw: u32,
        ih: u32,
        ow: u32,
        oh: u32,
        precompile_guides: Option<(u32, u32)>,
        synchronous_init: bool,
    ) -> Result<Self, String> {
        let t_fx_new = Instant::now();
        let context = create_context(device, queue_handle, (iw, ih), (ow, oh), synchronous_init)?;
        let mut entries: Vec<_> = INPUT_FORMATS
            .iter().take(8)
            .enumerate()
            .map(|(i, &format)| wgpu::BindGroupLayoutEntry {
                binding: i as u32,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            })
            .collect();
        entries.push(uniform(8));
        entries.push(storage(9, true));
        let guide_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("MetalFX guides"),
            entries: &entries,
        });
        let ray_queries = ray_layout_opt.is_some();
        let t_fx_ctx = Instant::now();
        let source = if ray_queries {
            rt_source()
        } else {
            super::TRACE_WGSL.into()
        };
        let guide_module = super::own_query_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("MetalFX guides"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "{source}\n{}",
                    include_str!("../shaders/metalfx-guides.wgsl")
                )
                .into(),
            ),
        });
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!(
                "STUDIO_METALFX_INIT ctx_ms={:.2} guide_module_ms={:.2}",
                t_fx_ctx.duration_since(t_fx_new).as_secs_f64() * 1000.0,
                t_fx_ctx.elapsed().as_secs_f64() * 1000.0,
            );
        }
        let empty_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let empty_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &empty_layout,
            entries: &[],
        });
        let ray_layout = ray_layout_opt.unwrap_or(&empty_layout);
        let guide_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("MetalFX guides"),
            bind_group_layouts: &[
                Some(trace_layout),
                Some(ray_layout),
                Some(&guide_layout),
            ],
            immediate_size: 0,
        });
        let tex_entry = picture;
        // Unpack specular hit distance (normal.w), reactive mask (diffuse.w),
        // and denoise-strength mask (specular.w) in one tiny pass to stay
        // within Metal's 8 storage-texture-per-stage limit in fx_guides.
        let rw_tex = |binding, format| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let distance_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("MetalFX aux unpack"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                rw_tex(3, wgpu::TextureFormat::R32Float),
                rw_tex(4, wgpu::TextureFormat::R32Float),
                rw_tex(5, wgpu::TextureFormat::R32Float),
                tex_entry(6),
                tex_entry(7),
                tex_entry(8),
                tex_entry(9),
                rw_tex(10, wgpu::TextureFormat::Rgba16Float),
                uniform(11),
            ],
        });
        let distance_source = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("MetalFX aux unpack"),
            source: wgpu::ShaderSource::Wgsl(r#"
struct AuxFX {
  previous_pos: vec4f,
  previous_fwd: vec4f,
  previous_right: vec4f,
  previous_up: vec4f,
  misc: vec4f,
  flags: vec4u,
  backdrop: vec4f,
}
@group(0) @binding(0) var normal: texture_2d<f32>;
@group(0) @binding(1) var diffuse: texture_2d<f32>;
@group(0) @binding(2) var specular: texture_2d<f32>;
@group(0) @binding(3) var distance_out: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var reactive_out: texture_storage_2d<r32float, write>;
@group(0) @binding(5) var strength_out: texture_storage_2d<r32float, write>;
@group(0) @binding(6) var color_in: texture_2d<f32>;
@group(0) @binding(7) var depth_in: texture_2d<f32>;
@group(0) @binding(8) var motion_in: texture_2d<f32>;
@group(0) @binding(9) var prev_out: texture_2d<f32>;
@group(0) @binding(10) var color_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(11) var<uniform> F: AuxFX;
@compute @workgroup_size(8, 8)
fn unpack_distance(@builtin(global_invocation_id) g: vec3u) {
  let dims = textureDimensions(normal);
  if (any(g.xy >= dims)) { return; }
  let p = vec2i(g.xy);
  let norm_tex = textureLoad(normal, p, 0);
  let diff_tex = textureLoad(diffuse, p, 0);
  let spec_tex = textureLoad(specular, p, 0);
  var reactive = clamp(diff_tex.w, 0.0, 1.0);
  // On Instant Neural exports (F.previous_fwd.w > 0.5, i.e. preserve_highlights):
  // 1) Clamp extreme isolated 1-pixel indirect firefly sparks on diffuse/matte
  //    surfaces in color_in -> color_out before MetalFX sees them. Glossy/wet
  //    specular surfaces (spec_l >= 0.08) are left 100% untouched so real GGX
  //    highlight glints never lose energy.
  // 2) Detect moving shadows, moving car headlights, and dynamic reflection shifts
  //    via a fast two-stage depth+normal-gated comparison against reprojected
  //    previous output, raising the reactive mask there.
  // Live playback (F.previous_fwd.w <= 0.5) bypasses both.
  if (F.flags.y != 0u && F.previous_fwd.w > 0.5) {
    let luma_w = vec3f(0.2126, 0.7152, 0.0722);
    let max_in = vec2i(dims) - vec2i(1);
    let center_depth = textureLoad(depth_in, p, 0).x;
    let center_n = norm_tex.xyz;
    let depth_tol = max(center_depth * 0.06, 1e-4);
    let c0_raw = textureLoad(color_in, p, 0);
    var c0_clean = c0_raw.rgb;
    let l0 = dot(max(c0_clean, vec3f(0.0)), luma_w);
    let spec_l = dot(max(spec_tex.rgb, vec3f(0.0)), luma_w);
    if (center_depth > 1e-5 && spec_l < 0.08 && l0 > 0.6) {
      let nb4 = array<vec2i, 4>(vec2i(-1, 0), vec2i(1, 0), vec2i(0, -1), vec2i(0, 1));
      var nb_max = 0.0;
      var nb_sum = 0.0;
      var nb_cnt = 0.0;
      for (var k = 0u; k < 4u; k++) {
        let q = clamp(p + nb4[k], vec2i(0), max_in);
        let qd = textureLoad(depth_in, q, 0).x;
        let qn = textureLoad(normal, q, 0).xyz;
        if (abs(qd - center_depth) <= depth_tol && dot(qn, center_n) > 0.75) {
          let ql = dot(max(textureLoad(color_in, q, 0).rgb, vec3f(0.0)), luma_w);
          nb_max = max(nb_max, ql);
          nb_sum += ql;
          nb_cnt += 1.0;
        }
      }
      if (nb_cnt >= 3.0) {
        let nb_mean = nb_sum / nb_cnt;
        let spark_thresh = max(nb_max * 6.0, nb_mean * 9.0);
        if (l0 > spark_thresh) {
          let target_l = max(nb_max * 4.0, nb_mean * 5.0);
          c0_clean *= target_l / max(l0, 1e-6);
        }
      }
    }
    textureStore(color_out, p, vec4f(c0_clean, c0_raw.a));

    let mv = textureLoad(motion_in, p, 0).xy;
    if (any(F.previous_fwd.xyz != vec3f(0.0)) && center_depth > 1e-5) {
      let in_dims = vec2f(dims);
      let prev_uv = (vec2f(g.xy) + 0.5 + mv) / in_dims;
      if (all(prev_uv >= vec2f(0.0)) && all(prev_uv < vec2f(1.0))) {
        let out_dims = vec2i(textureDimensions(prev_out));
        let max_out = vec2f(out_dims - vec2i(1));
        let prev_pos = prev_uv * vec2f(out_dims) - vec2f(0.5);
        let out_step = vec2f(out_dims) / in_dims;
        var cur_rgb = clamp(c0_clean, vec3f(0.0), vec3f(4.0));
        let pq0 = vec2i(clamp(round(prev_pos), vec2f(0.0), max_out));
        var prev_rgb = clamp(textureLoad(prev_out, pq0, 0).rgb, vec3f(0.0), vec3f(4.0));
        var cur_w = 1.0;
        let cardinals = array<vec2i, 4>(vec2i(-2, 0), vec2i(2, 0), vec2i(0, -2), vec2i(0, 2));
        for (var k = 0u; k < 4u; k++) {
          let off = cardinals[k];
          let q = clamp(p + off, vec2i(0), max_in);
          let qd = textureLoad(depth_in, q, 0).x;
          let qn = textureLoad(normal, q, 0).xyz;
          if (abs(qd - center_depth) <= depth_tol && dot(qn, center_n) > 0.65) {
            cur_rgb += clamp(textureLoad(color_in, q, 0).rgb, vec3f(0.0), vec3f(4.0));
            let pq = vec2i(clamp(round(prev_pos + vec2f(off) * out_step), vec2f(0.0), max_out));
            prev_rgb += clamp(textureLoad(prev_out, pq, 0).rgb, vec3f(0.0), vec3f(4.0));
            cur_w += 1.0;
          }
        }
        let c5 = cur_rgb / cur_w;
        let p5 = prev_rgb / cur_w;
        let tm_c5 = c5 / (vec3f(1.0) + c5);
        let tm_p5 = p5 / (vec3f(1.0) + p5);
        let l_c5 = dot(tm_c5, luma_w);
        let l_p5 = dot(tm_p5, luma_w);
        let d5 = max(abs(l_c5 - l_p5), length(tm_c5 - tm_p5) * 0.65);
        let r5 = d5 / max(max(l_c5, l_p5), 0.06);
        if (d5 > 0.020 && r5 > 0.16) {
          let extras = array<vec2i, 8>(
            vec2i(-1, -1), vec2i(1, -1), vec2i(-1, 1), vec2i(1, 1),
            vec2i(-2, -2), vec2i(2, -2), vec2i(-2, 2), vec2i(2, 2)
          );
          for (var k = 0u; k < 8u; k++) {
            let off = extras[k];
            let q = clamp(p + off, vec2i(0), max_in);
            let qd = textureLoad(depth_in, q, 0).x;
            let qn = textureLoad(normal, q, 0).xyz;
            if (abs(qd - center_depth) <= depth_tol && dot(qn, center_n) > 0.65) {
              cur_rgb += clamp(textureLoad(color_in, q, 0).rgb, vec3f(0.0), vec3f(4.0));
              let pq = vec2i(clamp(round(prev_pos + vec2f(off) * out_step), vec2f(0.0), max_out));
              prev_rgb += clamp(textureLoad(prev_out, pq, 0).rgb, vec3f(0.0), vec3f(4.0));
              cur_w += 1.0;
            }
          }
          if (cur_w >= 4.0) {
            let c_avg = cur_rgb / cur_w;
            let p_avg = prev_rgb / cur_w;
            let tm_c = c_avg / (vec3f(1.0) + c_avg);
            let tm_p = p_avg / (vec3f(1.0) + p_avg);
            let tm_c_l = dot(tm_c, luma_w);
            let tm_p_l = dot(tm_p, luma_w);
            let tm_delta = max(abs(tm_c_l - tm_p_l), length(tm_c - tm_p) * 0.65);
            let tm_rel = tm_delta / max(max(tm_c_l, tm_p_l), 0.06);
            let fading = tm_p_l > tm_c_l;
            let d_lo = select(0.085, 0.024, fading);
            let d_hi = select(0.18, 0.068, fading);
            let r_lo = select(0.50, 0.22, fading);
            let r_hi = select(0.80, 0.44, fading);
            let shift_prob = smoothstep(d_lo, d_hi, tm_delta) * smoothstep(r_lo, r_hi, tm_rel);
            if (shift_prob > 0.0) {
              // Drive MetalFX's native continuous reactive mask (0..1) without
              // corrupting motion vectors with binary -1e4 cliffs or random IGN
              // dithering, eliminating both crusty blotch cutouts and speckles.
              reactive = max(reactive, shift_prob);
            }
          }
        }
      }
    }
  }
  textureStore(distance_out, p, vec4f(norm_tex.w));
  textureStore(reactive_out, p, vec4f(reactive));
  textureStore(strength_out, p, vec4f(clamp(spec_tex.w, 0.0, 1.0)));
}"#.into()),
        });
        let distance_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("MetalFX aux unpack"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&distance_layout)], immediate_size: 0 })),
            module: &distance_source, entry_point: Some("unpack_distance"), compilation_options: Default::default(), cache: None,
        });
        let stabilize_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("MetalFX temporal stabilize"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                rw_tex(3, wgpu::TextureFormat::Rgba16Float),
                tex_entry(4),
                uniform(5),
            ],
        });
        let stabilize_source = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("MetalFX temporal stabilize"),
            source: wgpu::ShaderSource::Wgsl(concat!(include_str!("../shaders/metalfx-strokes.wgsl"), r#"
@group(0) @binding(0) var cur_color: texture_2d<f32>;
@group(0) @binding(1) var prev_stable: texture_2d<f32>;
@group(0) @binding(2) var motion_in: texture_2d<f32>;
@group(0) @binding(3) var stable_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var masks: texture_2d<f32>;
@group(0) @binding(5) var<uniform> Q: Pack;
fn tm(c: vec3f) -> vec3f { let p = max(c, vec3f(0.0)); return p / (vec3f(1.0) + p); }
fn inv_tm(y: vec3f) -> vec3f { let c = clamp(y, vec3f(0.0), vec3f(0.9999)); return c / max(vec3f(1.0) - c, vec3f(1e-4)); }
fn sample_emission(p: vec2i) -> vec3f {
  let uv = (vec2f(p) + 0.5) * vec2f(Q.dims.zw) / vec2f(Q.dims.xy) - 0.5 + Q.mask_offset.xy;
  let lo = vec2i(floor(uv));
  let mx = vec2i(Q.dims.zw) - vec2i(1);
  return stroke_emission(
    textureLoad(masks, clamp(lo, vec2i(0), mx), 0),
    textureLoad(masks, clamp(lo + vec2i(1, 0), vec2i(0), mx), 0),
    textureLoad(masks, clamp(lo + vec2i(0, 1), vec2i(0), mx), 0),
    textureLoad(masks, clamp(lo + vec2i(1, 1), vec2i(0), mx), 0),
    fract(uv));
}
fn load_total(p: vec2i) -> vec3f {
  return max(textureLoad(cur_color, p, 0).rgb, vec3f(0.0)) + sample_emission(p);
}
@compute @workgroup_size(8, 8)
fn stabilize(@builtin(global_invocation_id) g: vec3u) {
  let dims = textureDimensions(cur_color);
  if (any(g.xy >= dims)) { return; }
  let p = vec2i(g.xy);
  let max_p = vec2i(dims) - vec2i(1);
  let cur4 = textureLoad(cur_color, p, 0);
  let cur = max(cur4.rgb, vec3f(0.0)) + sample_emission(p);
  if (Q.mask_offset.w < 0.5) {
    textureStore(stable_out, p, vec4f(cur, cur4.a));
    return;
  }
  let peak = max(cur.r, max(cur.g, cur.b));
  let in_dims = vec2f(textureDimensions(motion_in));
  let fdims = vec2f(dims);
  let mv_p = vec2i(clamp(floor((vec2f(g.xy) + 0.5) * in_dims / fdims), vec2f(0.0), in_dims - vec2f(1.0)));
  let mv = textureLoad(motion_in, mv_p, 0).xy * (fdims / in_dims);
  let mv_len = length(mv);
  let prev_pos = vec2f(g.xy) + mv;
  // Bypass fast-moving cars and foreground road scroll (mv_len >= 3.5 px)
  // so moving reflections and silhouettes stay 100% trail-free.
  if (mv_len >= 3.5 || any(prev_pos < vec2f(0.0)) || any(prev_pos > fdims - vec2f(1.0))) {
    textureStore(stable_out, p, vec4f(cur, cur4.a));
    return;
  }
  // 3x3 Reinhard neighborhood statistics over the complete pre-tonemap image
  // (including direct emissive strokes from glow_resolve).
  var m1 = vec3f(0.0);
  var m2 = vec3f(0.0);
  var mn = vec3f(1.0);
  var mx = vec3f(0.0);
  for (var dy = -1; dy <= 1; dy++) {
    for (var dx = -1; dx <= 1; dx++) {
      let t = tm(load_total(clamp(p + vec2i(dx, dy), vec2i(0), max_p)));
      m1 += t;
      m2 += t * t;
      mn = min(mn, t);
      mx = max(mx, t);
    }
  }
  let mu = m1 / 9.0;
  let sigma = sqrt(max(m2 / 9.0 - mu * mu, vec3f(0.0)));
  // Manual bilinear fetch from previous stabilized linear history.
  let lo_p = vec2i(floor(prev_pos));
  let fr = fract(prev_pos);
  let p00 = clamp(lo_p, vec2i(0), max_p);
  let p10 = clamp(lo_p + vec2i(1, 0), vec2i(0), max_p);
  let p01 = clamp(lo_p + vec2i(0, 1), vec2i(0), max_p);
  let p11 = clamp(lo_p + vec2i(1, 1), vec2i(0), max_p);
  let h00 = textureLoad(prev_stable, p00, 0).rgb;
  let h10 = textureLoad(prev_stable, p10, 0).rgb;
  let h01 = textureLoad(prev_stable, p01, 0).rgb;
  let h11 = textureLoad(prev_stable, p11, 0).rgb;
  let hist = mix(mix(h00, h10, fr.x), mix(h01, h11, fr.x), fr.y);
  let tm_cur = tm(cur);
  let tm_hist = tm(hist);
  // Regime 1: Flat/shadowed surface grain suppression (mv_len < 3.5 px).
  let lo_g = max(mn, mu - sigma * 0.85);
  let hi_g = min(mx, mu + sigma * 0.85);
  let tm_clamped_g = clamp(tm_hist, lo_g, hi_g);
  let clip_err = length(tm_hist - tm_clamped_g);
  let speed_w = 1.0 - smoothstep(0.6, 3.5, mv_len);
  let sub = abs(fr - vec2f(0.5)) * 2.0;
  let sub_w = mix(0.65, 1.0, min(sub.x, sub.y));
  let hdr_w = 1.0 - smoothstep(1.5, 4.0, peak);
  let edge_move = smoothstep(0.15, 0.65, mv_len);
  let abs_contrast = length(mx - mn);
  let rel_contrast = abs_contrast / max(length(mu), 0.12);
  let edge_metric = max(abs_contrast, rel_contrast * 0.35);
  let edge_w = mix(1.0, 1.0 - smoothstep(0.08, 0.22, edge_metric), edge_move);
  let alpha_grain = 0.65 * speed_w * sub_w * hdr_w * edge_w * smoothstep(0.028, 0.006, clip_err);

  // Regime 2: Near-static / vanishing-point sub-pixel strobing suppression
  // (tiny distant taillights, headlights, streetlamps, signs, and tree edges
  // with mv_len < 1.8 px that pop ON/OFF from single-frame sub-pixel aliasing).
  let slow_w = 1.0 - smoothstep(0.5, 1.8, mv_len);
  let jump = length(tm_cur - tm_hist);
  let strobe_w = smoothstep(0.055, 0.18, jump);
  let pad = 0.14 * slow_w;
  let lo_s = max(vec3f(0.0), mn - vec3f(pad));
  let hi_s = min(vec3f(0.9999), mx + vec3f(pad));
  let tm_clamped_s = clamp(tm_hist, lo_s, hi_s);
  let alpha_strobe = 0.68 * slow_w * sub_w * strobe_w;

  var out_rgb = cur;
  if (alpha_strobe > alpha_grain && alpha_strobe > 0.005) {
    out_rgb = inv_tm(mix(tm_cur, tm_clamped_s, alpha_strobe));
  } else if (alpha_grain > 0.005) {
    out_rgb = inv_tm(mix(tm_cur, tm_clamped_g, alpha_grain));
  }
  textureStore(stable_out, p, vec4f(out_rgb, cur4.a));
}"#).into()),
        });
        let stabilize_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("MetalFX temporal stabilize"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&stabilize_layout)], immediate_size: 0 })),
            module: &stabilize_source, entry_point: Some("stabilize"), compilation_options: Default::default(), cache: None,
        });
        let uniform_buf = |size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("MetalFX params"),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let guide_params = uniform_buf(std::mem::size_of::<Guides>() as u64);
        let pack_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("MetalFX pack"),
            entries: &[
                uniform(0),
                tex_entry(1),
                tex_entry(2),
                storage(3, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                tex_entry(5),
                tex_entry(6),
            ],
        });
        let module = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("MetalFX pack"),
            source: wgpu::ShaderSource::Wgsl(concat!(
                include_str!("../shaders/metalfx-strokes.wgsl"),
                include_str!("../shaders/metalfx-pack.wgsl"),
            ).into()),
        });
        let pack = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("MetalFX pack"),
            layout: Some(
                &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: None,
                    bind_group_layouts: &[Some(&pack_layout)],
                    immediate_size: 0,
                }),
            ),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pack_params = uniform_buf(std::mem::size_of::<Pack>() as u64);
        let motion_deltas_cap = 64usize;
        let motion_deltas = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("MetalFX instance motion deltas"),
            size: (motion_deltas_cap * 48) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let packed = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("MetalFX frame"),
            size: 64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut fx = Self {
            context,
            queue: queue_handle.clone(),
            output_size: (ow, oh),
            synchronous_init,
            input_size: (iw, ih),
            guide_module,
            guide_pl,
            guides_specialized: std::collections::HashMap::new(),
            ahead: None,
            guide_group: None,
            lens: None,
            distance_pipeline,
            distance_group: None,
            stabilize_pipeline,
            stabilize_layout,
            stable: [None, None],
            stabilize_groups: [None, None],
            stable_pack_groups: std::array::from_fn(|_| std::array::from_fn(|_| None)),
            stable_slot: 0,
            stable_valid: false,
            guide_layout,
            guide_params,
            motion_deltas,
            motion_deltas_cap,
            inputs: Vec::new(),
            output: None,
            needs_output_clear: true,
            frame_images: std::array::from_fn(|_| None),
            frame_slot: FRAME_RING_SLOTS - 1,
            multi_layer_ring: false,
            pack,
            pack_layout,
            pack_params,
            pack_groups: std::array::from_fn(|_| None),
            ink: None,
            outlines: None,
            no_ink: surface(device, "no ink", wgpu::TextureFormat::Rgba16Float, (1, 1), wgpu::TextureUsages::empty()).create_view(&Default::default()),
            packed,
            readback: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("MetalFX readback"),
                size: 64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            ray_queries,
            empty_group,
            valid: false,
            resolved_backdrop: [0.; 4],
            resolved_stroke_softness: 1.,
            resolved_env_rotation: 0.,
            resolved_projection: Projection::default(),
        };
        if let Some((cap_mask, mode_opt)) = precompile_guides {
            fx.ensure_guide_pipeline_key(device, cap_mask, mode_opt);
        }
        Ok(fx)
    }
    fn release_lens(&mut self) {
        if let Some(lens) = &mut self.lens {
            lens.frame = None;
        }
    }
    fn invalidate_pack_groups(&mut self) {
        self.pack_groups = std::array::from_fn(|_| None);
        self.stable_pack_groups = std::array::from_fn(|_| std::array::from_fn(|_| None));
    }
    /// Prepare to pack into one slot of the ring, from the scaler's output or
    /// from a stabilised history.
    fn ensure_pack_slot(&mut self, device: &wgpu::Device, slot: usize, stable: Option<usize>) {
        if self.frame_images[slot].is_none() {
            self.frame_images[slot] = Some(surface(
                device, "MetalFX", wgpu::TextureFormat::Rgba8Unorm, self.output_size, wgpu::TextureUsages::empty(),
            ));
            self.pack_groups[slot] = None;
            self.stable_pack_groups[0][slot] = None;
            self.stable_pack_groups[1][slot] = None;
        }
        match stable {
            Some(i) if self.stable_pack_groups[i][slot].is_none() => {
                let group = self.pack_group(device, self.stable[i].as_ref().unwrap(), slot);
                self.stable_pack_groups[i][slot] = Some(group);
            }
            None if self.pack_groups[slot].is_none() => {
                self.pack_groups[slot] = Some(self.pack_group(device, self.output.as_ref().unwrap(), slot));
            }
            _ => {}
        }
    }
    fn find_guide_pipeline(&self, cap_mask: u32, mode_opt: u32) -> Option<(u32, u32)> {
        let key = (cap_mask, mode_opt);
        if self.guides_specialized.contains_key(&key) {
            return Some(key);
        }
        if cap_mask == u32::MAX {
            return None;
        }
        self.guides_specialized
            .keys()
            .filter(|&&(cached, mode)| {
                mode == mode_opt
                    && cached != u32::MAX
                    && (cached & cap_mask) == cap_mask
                    && (cached & super::SPEC_EXACT_BITS) == (cap_mask & super::SPEC_EXACT_BITS)
                    && ((cached & 0x1ffe_u32) == 0) == ((cap_mask & 0x1ffe_u32) == 0)
            })
            .copied()
            .min_by_key(|&(cached, _)| cached.count_ones())
    }
    pub(super) fn ensure_guide_pipeline_key(&mut self, device: &wgpu::Device, cap_mask: u32, mode_opt: u32) -> (u32, u32) {
        if let Some(existing) = self.find_guide_pipeline(cap_mask, mode_opt) {
            return existing;
        }
        let key = (cap_mask, mode_opt);
        if self.guides_specialized.len() >= 16 {
            self.guides_specialized.clear();
        }
        self.guides_specialized.insert(key, Self::compile_guides(device, &self.guide_pl, &self.guide_module, cap_mask, mode_opt));
        key
    }
    /// `fx_guides`, and `fx_resolve` where the mask asks for it.
    fn compile_guides(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        cap_mask: u32,
        mode_opt: u32,
    ) -> (wgpu::ComputePipeline, Option<wgpu::ComputePipeline>) {
        let constants = [
            ("cap_mask", f64::from(cap_mask)),
            ("trace_mode", f64::from(mode_opt)),
        ];
        let make = |entry| device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("MetalFX guides specialized"),
            layout: Some(layout),
            module,
            entry_point: Some(entry),
            compilation_options: if cap_mask == u32::MAX && mode_opt == 255 {
                Default::default()
            } else {
                wgpu::PipelineCompilationOptions {
                    constants: &constants,
                    // fx_resolve sets what it reads.
                    zero_initialize_workgroup_memory: false,
                }
            },
            cache: None,
        });
        let resolve = cap_mask != u32::MAX && cap_mask & super::SPEC_MAPPED_EMISSION != 0;
        (make("fx_guides"), resolve.then(|| make("fx_resolve")))
    }
    fn ensure_guide_group(&mut self, device: &wgpu::Device) {
        if self.guide_group.is_none() {
            self.guide_group = Some(self.make_guide_group(device, &self.inputs));
        }
    }
    fn ensure_lens(&mut self, device: &wgpu::Device, traced_from: [&wgpu::Buffer; 2]) {
        let lens = self.lens.take().unwrap_or_else(|| LensPass::new(device));
        let frame = lens.frame.filter(|f| [0, 1].iter().all(|&i| f.traced_from[i] == *traced_from[i]));
        let frame = frame.unwrap_or_else(|| {
            let (w, h) = self.input_size;
            let raw: Vec<_> = INPUT_FORMATS[..8].iter()
                .map(|&format| surface(device, "MetalFX lens", format, (w, h), wgpu::TextureUsages::empty()))
                .collect();
            let tiles = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("MetalFX lens tiles"),
                size: 2 * 16 * u64::from(w.div_ceil(8)) * u64::from(h.div_ceil(8)),
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let seen = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("MetalFX lens light"),
                size: 8 * u64::from(w) * u64::from(h),
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let parts = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("MetalFX lens parts"),
                size: 2 * 48 * u64::from(w.div_ceil(2)) * u64::from(h.div_ceil(2)),
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let views = |textures: &[wgpu::Texture]| -> Vec<_> {
                textures.iter().take(8).map(|t| t.create_view(&Default::default())).collect()
            };
            let (read, write) = (views(&raw), views(&self.inputs));
            let bind = |views: &[wgpu::TextureView], buffers: &[&wgpu::Buffer], layout| {
                let mut entries: Vec<_> = (0u32..).zip(views)
                    .map(|(binding, v)| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(v) })
                    .collect();
                entries.extend((8u32..).zip(buffers)
                    .map(|(binding, b)| wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }));
                device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("MetalFX lens"), layout, entries: &entries })
            };
            LensFrame {
                guides: self.make_guide_group(device, &raw),
                traced: bind(&read, &[&lens.params, traced_from[0], traced_from[1], &tiles, &seen, &parts], &lens.layouts[0]),
                outputs: bind(&write, &[], &lens.layouts[1]),
                traced_from: traced_from.map(Clone::clone),
            }
        });
        self.lens = Some(LensPass { frame: Some(frame), ..lens });
    }
    fn make_guide_group(&self, device: &wgpu::Device, textures: &[wgpu::Texture]) -> wgpu::BindGroup {
        let views: Vec<_> = textures
            .iter()
            .take(8)
            .map(|t| t.create_view(&Default::default()))
            .collect();
        let mut entries: Vec<_> = views
            .iter()
            .enumerate()
            .map(|(i, v)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: wgpu::BindingResource::TextureView(v),
            })
            .collect();
        entries.push(wgpu::BindGroupEntry {
            binding: 8,
            resource: self.guide_params.as_entire_binding(),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: 9,
            resource: self.motion_deltas.as_entire_binding(),
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("MetalFX guides"),
            layout: &self.guide_layout,
            entries: &entries,
        })
    }
    fn park(&mut self, device: &wgpu::Device) {
        self.ahead = None;
        self.release_pictures(device);
    }
    /// The picture at rest needs no scaler, or no longer: the one for the next
    /// size is on its way, and this one's memory goes.
    fn give_way(&mut self) {
        if self.ahead.is_some() && !self.context.is_null() {
            let previous = Loose(std::mem::replace(&mut self.context, std::ptr::null_mut()));
            self.valid = false;
            self.input_size = (0, 0);
            std::thread::spawn(move || retire(previous));
        }
    }
    /// A denoised still is drawn without the scaler: lets go of its pictures,
    /// but not of the scaler for the movement after it.
    pub(super) fn sit_out(&mut self, device: &wgpu::Device) {
        self.give_way();
        self.release_pictures(device);
    }
    /// The scaler and the pipelines stay, and the one for the next size.
    fn release_pictures(&mut self, device: &wgpu::Device) {
        self.valid = false;
        self.guide_group = None;
        self.release_lens();
        self.distance_group = None;
        self.stable = [None, None];
        self.stabilize_groups = [None, None];
        self.stable_valid = false;
        self.frame_images = std::array::from_fn(|_| None);
        self.invalidate_pack_groups();
        if !self.context.is_null() {
            unsafe { studio_metalfx_detach_textures(self.context) };
        }
        self.inputs.clear();
        self.output = None;
        self.needs_output_clear = true;
        if self.packed.size() > 64 {
            self.packed = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("MetalFX frame"),
                size: 64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
        }
        if self.readback.size() > 64 {
            self.readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("MetalFX readback"),
                size: 64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
        }
        let _ = device.poll(wgpu::PollType::Poll);
    }
    /// Create the textures and groups that parking or a resize released.
    fn ensure_io_textures(&mut self, device: &wgpu::Device) {
        if self.output.is_none() {
            self.output = Some(surface(
                device,
                "MetalFX output",
                wgpu::TextureFormat::Rgba16Float,
                self.output_size,
                wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
            ));
            self.needs_output_clear = true;
            self.invalidate_pack_groups();
            self.distance_group = None;
        }
        if self.inputs.is_empty() {
            self.inputs = INPUT_FORMATS
                .iter()
                .map(|&format| surface(device, "MetalFX", format, self.input_size, wgpu::TextureUsages::empty()))
                .collect();
            self.guide_group = None;
            self.release_lens();
            self.invalidate_pack_groups();
            self.distance_group = None;
        }
        if self.distance_group.is_none() {
            let i = &self.inputs;
            self.distance_group = Some(texture_group(
                device,
                "MetalFX aux unpack",
                &self.distance_pipeline.get_bind_group_layout(0),
                &[&i[5], &i[3], &i[4], &i[8], &i[9], &i[10], &i[0], &i[1], &i[2], self.output.as_ref().unwrap(), &i[11]],
                &self.guide_params,
            ));
            self.stabilize_groups = [None, None];
            self.stable_valid = false;
        }
    }
    fn ensure_stable(&mut self, device: &wgpu::Device) {
        let mut rebuilt = false;
        for stable in &mut self.stable {
            if stable.is_none() {
                *stable = Some(surface(
                    device,
                    "MetalFX stable history",
                    wgpu::TextureFormat::Rgba16Float,
                    self.output_size,
                    wgpu::TextureUsages::COPY_DST,
                ));
                rebuilt = true;
            }
        }
        if rebuilt {
            self.stabilize_groups = [None, None];
            self.stable_pack_groups = std::array::from_fn(|_| std::array::from_fn(|_| None));
            self.stable_valid = false;
        }
        if self.stabilize_groups[0].is_none() {
            let output = self.output.as_ref().unwrap();
            let stable = |slot: usize| self.stable[slot].as_ref().unwrap();
            // Each slot reads the other one as its history.
            self.stabilize_groups = std::array::from_fn(|slot| {
                Some(texture_group(
                    device,
                    "MetalFX stabilize",
                    &self.stabilize_layout,
                    &[output, stable(1 - slot), &self.inputs[2], stable(slot), &self.inputs[7]],
                    &self.pack_params,
                ))
            });
        }
    }
    fn pack_group(&self, device: &wgpu::Device, color: &wgpu::Texture, slot: usize) -> wgpu::BindGroup {
        let view = |t: &wgpu::Texture| t.create_view(&Default::default());
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("MetalFX pack"),
            layout: &self.pack_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.pack_params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view(color)) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&view(&self.inputs[7])) },
                wgpu::BindGroupEntry { binding: 3, resource: self.packed.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&view(self.frame_images[slot].as_ref().unwrap())) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(self.ink.as_ref().unwrap_or(&self.no_ink)) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(self.outlines.as_ref().unwrap_or(&self.no_ink)) },
            ],
        })
    }
    /// Keep the guide/pack pipelines when only the tracing or output resolution
    /// changes. Recompiling `guide_module` and specialized guide pipelines stalls
    /// drags and adaptive playback steps. Release the previous scaler and IO
    /// textures before allocating the replacement so GPU and Neural Engine memory
    /// never peak at 2x.
    fn resize_io(&mut self, device: &wgpu::Device, iw: u32, ih: u32, ow: u32, oh: u32) -> Result<(), String> {
        let output_changed = self.output_size != (ow, oh);
        self.valid = false;
        self.guide_group = None;
        self.release_lens();
        self.distance_group = None;
        self.stabilize_groups = [None, None];
        self.stable_valid = false;
        self.invalidate_pack_groups();
        let ahead = self.ahead.take().filter(|a| (a.input, a.output) == ((iw, ih), (ow, oh)));
        let previous = Loose(std::mem::replace(&mut self.context, std::ptr::null_mut()));
        if ahead.is_some() {
            // The next one is there already: do not wait for this one's frames.
            std::thread::spawn(move || retire(previous));
        } else {
            retire(previous);
        }
        self.inputs.clear();
        if output_changed {
            self.output = None;
            self.stable = [None, None];
            self.frame_images = std::array::from_fn(|_| None);
            self.needs_output_clear = true;
            if self.packed.size() > 64 {
                self.packed = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("MetalFX frame"),
                    size: 64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
            }
            if self.readback.size() > 64 {
                self.readback = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("MetalFX readback"),
                    size: 64,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
            }
        }
        self.context = match ahead.and_then(|a| a.job.join().ok()?.ok()) {
            Some(mut made) => std::mem::replace(&mut made.0, std::ptr::null_mut()),
            None => create_context(device, &self.queue, (iw, ih), (ow, oh), self.synchronous_init)?,
        };
        // ensure_io_textures creates the inputs/output and the groups that read them.
        self.input_size = (iw, ih);
        self.output_size = (ow, oh);
        Ok(())
    }
    fn comes(&self, input: (u32, u32), output: (u32, u32)) -> bool {
        self.ahead.as_ref().is_some_and(|a| (a.input, a.output) == (input, output))
    }
    /// Makes a scaler of the next size on another thread. This one draws until
    /// then, or makes way first, as in `resize_io`; its pictures stay.
    fn resize_ahead(&mut self, device: &wgpu::Device, input: (u32, u32), output: (u32, u32), keep: bool) {
        let mut previous = Loose(std::ptr::null_mut());
        if !keep {
            previous.0 = std::mem::replace(&mut self.context, std::ptr::null_mut());
            self.valid = false;
            self.input_size = (0, 0);
        }
        let (device, queue, synchronous) = (device.clone(), self.queue.clone(), self.synchronous_init);
        let job = std::thread::Builder::new().name("pm-studio-scaler".into()).spawn(move || {
            retire(previous);
            create_context(&device, &queue, input, output, synchronous).map(Loose)
        });
        self.ahead = job.ok().map(|job| Ahead { input, output, job });
    }
    #[cfg(test)]
    fn resize_inputs(&mut self, device: &wgpu::Device, iw: u32, ih: u32) -> Result<(), String> {
        let (ow, oh) = self.output_size;
        self.resize_io(device, iw, ih, ow, oh)
    }
}
impl LensPass {
    fn new(device: &wgpu::Device) -> Self {
        let texture = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None,
        };
        let mut traced: Vec<_> = (0..8).map(|i| texture(i, wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        })).collect();
        traced.extend([uniform(8), storage(9, true), storage(10, true), storage(11, false), storage(12, false), storage(13, false)]);
        let outputs: Vec<_> = (0u32..).zip(&INPUT_FORMATS[..8]).map(|(i, &format)| texture(i, wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D2,
        })).collect();
        let layouts = [traced, outputs].map(|entries| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("MetalFX lens"), entries: &entries })
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("MetalFX lens"),
            bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1])],
            immediate_size: 0,
        });
        let module = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("MetalFX lens"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/metalfx-lens.wgsl").into()),
        });
        let pipelines = ["lens_tiles", "lens_spread", "lens_parts", "lens_gather"].map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("MetalFX lens"),
                layout: Some(&layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("MetalFX lens"),
            size: std::mem::size_of::<LensParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { pipelines, layouts, params, frame: None }
    }
}
impl Renderer {
    /// Metal's allocations for this process/device; unified allocations can
    /// overlap RSS and must not be added to it as an independent resident sum.
    pub fn allocated_gpu_bytes(&self)->Option<u64>{
        let hal=unsafe{self.device.as_hal::<wgpu::hal::api::Metal>()}?;
        let raw=(&**hal.raw_device() as *const _ as *mut c_void).cast();
        Some(unsafe{studio_metal_allocated_bytes(raw)})
    }
    /// Frames traced at `input` and scaled to `output` come next: makes their
    /// scaler on another thread. At 4K it takes about 80 ms. Whether they can
    /// be drawn without waiting for it. In a `moving` picture others are drawn
    /// until then, and so is the final still after a quick one; at rest a large
    /// scaler makes way, not to hold two.
    pub fn expect_scaler(&mut self, input: (u32, u32), output: (u32, u32), moving: bool) -> bool {
        let is = |f: &MetalFX| (f.input_size, f.output_size) == (input, output);
        if !self.metalfx_enabled || self.parked_fx.as_ref().is_some_and(is) {
            return true;
        }
        let Some(fx) = self.metalfx.as_mut().filter(|fx| !is(fx)) else { return true };
        if !fx.comes(input, output) {
            let keep = moving || parks(fx.input_size, fx.output_size);
            fx.resize_ahead(&self.device, input, output, keep);
        } else if !moving && !parks(fx.input_size, fx.output_size) {
            fx.give_way();
        }
        fx.ahead.as_ref().is_none_or(|ahead| ahead.job.is_finished())
    }
    /// Frames of a scene that waits for its turn come next, at another size than
    /// it was made for: as [`Self::expect_scaler`], but nothing is drawn until
    /// then, so the scaler it has makes way. One is made at a time: Metal fails
    /// when it makes many at once. Ask again before each frame until then.
    pub fn replace_scaler(&mut self, input: (u32, u32), output: (u32, u32)) {
        if let Some(fx) = &mut self.metalfx
            && !fx.comes(input, output)
            && let Some(other) = fx.ahead.take_if(|a| a.job.is_finished())
        {
            std::thread::spawn(move || drop(other));
        }
        if self.metalfx.as_ref().is_some_and(|fx| fx.ahead.is_some() && !fx.comes(input, output)) {
            return;
        }
        self.expect_scaler(input, output, false);
        if let Some(fx) = &mut self.metalfx
            && fx.comes(input, output)
        {
            fx.give_way();
        }
    }
    /// Never wait for a scaler again, as after `synchronous_metalfx_init`.
    pub fn initialize_scalers_in_background(&mut self) {
        self.synchronous_metalfx_init = false;
        for fx in self.metalfx.iter_mut().chain(&mut self.parked_fx) {
            fx.synchronous_init = false;
        }
    }
    /// Of two scalers the one for motion stays, for the next play. The larger
    /// one for stills goes, unless it is small enough to keep.
    pub(super) fn rest_scalers(&mut self) {
        let pixels = |f: &MetalFX| u64::from(f.input_size.0) * u64::from(f.input_size.1);
        if let (Some(used), Some(spare)) = (&self.metalfx, &self.parked_fx) {
            let still = if pixels(used) > pixels(spare) { used } else { spare };
            if !parks(still.input_size, still.output_size) {
                if pixels(used) > pixels(spare) {
                    std::mem::swap(&mut self.metalfx, &mut self.parked_fx);
                }
                self.parked_fx = None;
            }
        }
        if let Some(fx) = &mut self.metalfx {
            fx.release_pictures(&self.device);
        }
    }
    /// Drop the scaler parked for the paused picture. Its textures went when it
    /// was parked, but a scaler's own memory is 190 to 340 MB at 1080p. While
    /// playback still shows that picture, the smaller one for motion is the
    /// spare, and it stays: the next movement needs it at once.
    pub fn release_spare_scaler(&mut self) {
        let pixels = |f: &MetalFX| u64::from(f.input_size.0) * u64::from(f.input_size.1);
        if let (Some(used), Some(spare)) = (&self.metalfx, &self.parked_fx)
            && pixels(spare) > pixels(used)
        {
            self.parked_fx = None;
        }
    }
    /// Traces a still at its full size, to be cleaned by a scaler of that size.
    /// It is made on another thread meanwhile, so that `cancelled` never waits
    /// for more than a piece of the trace. [`Self::finish_settled`] ends it.
    #[cfg(all(feature = "oidn", target_os = "macos"))]
    pub fn trace_settled(&mut self, config: super::AdaptiveConfig, bounces: u32, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        let size = (self.width, self.height);
        if self.metalfx_enabled
            && let Some(fx) = self.metalfx.as_mut().filter(|fx| (fx.input_size, fx.output_size) != (size, size))
        {
            let before = (fx.input_size, fx.output_size);
            let next = fx.ahead.take();
            let keep = parks(before.0, before.1);
            fx.resize_ahead(&self.device, size, size, keep);
            self.settling = Some(Settling { before, next, spare: self.parked_fx.take() });
        }
        let traced = self.trace_adaptive_variable(config, bounces, 64, false, Some(cancelled)).map(|_| ());
        let made = |r: &Self| r.metalfx.as_ref().and_then(|fx| fx.ahead.as_ref()).is_none_or(|a| a.job.is_finished());
        let ready = traced.and_then(|()| {
            while !made(self) {
                if cancelled() {
                    return Err(crate::SUPERSEDED.into());
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Ok(())
        });
        if ready.is_err() {
            self.finish_settled();
        }
        ready
    }
    /// Gives the viewer's scalers their places back, as before the still.
    #[cfg(all(feature = "oidn", target_os = "macos"))]
    pub fn finish_settled(&mut self) {
        let Some(Settling { before, next, spare }) = self.settling.take() else { return };
        self.parked_fx = spare;
        let Some(fx) = &mut self.metalfx else { return };
        let drawn = fx.input_size == (self.width, self.height);
        fx.ahead = next;
        if drawn {
            fx.release_pictures(&self.device);
            if fx.ahead.is_none() && parks(before.0, before.1) {
                fx.resize_ahead(&self.device, before.0, before.1, false);
            }
            fx.give_way();
        }
    }
    pub fn holds_spare_scaler(&self) -> bool {
        self.parked_fx.is_some()
    }
}

#[cfg(test)]
mod resize_tests {
    use super::*;
    #[test]
    fn guide_depth_resolves_nearby_surfaces_inside_a_large_scene() {
        let city = [0., 0., 0., 2000.];
        // At street level, five units of near plane would flatten every sign.
        assert!(guide_near_plane([10., 1., 10., 0.], city) < 0.05);
        // Looking at the same city from outside, depth precision comes first.
        assert_eq!(guide_near_plane([0., 0., 9000., 0.], city), 5.);
        let near = guide_near_plane([0., 0., 2001., 0.], city);
        assert!((near - 1.).abs() < 1e-3);
        for bounds in [[0.; 4], [0., 0., 0., 1e-6], [0., 0., 0., 1.]] {
            let near = guide_near_plane([0., 0., 0.5, 0.], bounds);
            assert!(near.is_finite() && near > 0., "{bounds:?} {near}");
        }
    }

    #[test]
    fn projection_cuts_ignore_clipping_changes_outside_the_scene() {
        let mut p: super::super::Params = bytemuck::Zeroable::zeroed();
        p.cam_pos = [0., 0., 5., 0.];
        p.cam_fwd = [0., 0., -1., 5.];
        let bounds = [0., 0., 0., 1.];
        let initial = Projection::from_camera(&p);
        p.opts[3] = 0x8000_0000 | 0.25f32.to_bits();
        p.backdrop[3] = -1000.;
        let clipped = Projection::from_camera(&p);
        assert!(!clipped.is_cut_from(initial, &p, bounds));
        p.backdrop[3] = -1200.;
        assert!(!Projection::from_camera(&p).is_cut_from(clipped, &p, bounds));
        p.backdrop[3] = -5.;
        let through = Projection::from_camera(&p);
        assert!(through.is_cut_from(clipped, &p, bounds));
        assert!(clipped.is_cut_from(through, &p, bounds));
        assert!(!through.is_cut_from(through, &p, bounds));
        p.backdrop[3] = -1000.;
        p.opts[3] |= 1;
        assert!(Projection::from_camera(&p).is_cut_from(clipped, &p, bounds));
        p.opts[3] = 0x8000_0000 | 7f32.to_bits();
        assert!(Projection::from_camera(&p).is_cut_from(clipped, &p, bounds));
        p.opts[3] = 0;
        p.backdrop[3] = 1.;
        assert!(Projection::from_camera(&p).is_cut_from(initial, &p, bounds));
    }

    #[test]
    fn exposure_jitter_tracks_split_samples_across_wrap_and_preserves_single_pass() {
        for last in 0u32..32 {
            for samples in 1..=4 {
                assert_eq!(exposure_jitter(last, samples), jitter(last));
            }
            let a = jitter(last.wrapping_sub(1));
            let b = jitter(last);
            let six = exposure_jitter(last, 6);
            let eight = exposure_jitter(last, 8);
            for axis in 0..2 {
                assert_eq!(six[axis], (2. * a[axis] + b[axis]) / 3.);
                assert_eq!(eight[axis], (a[axis] + b[axis]) / 2.);
            }
        }
    }

    #[test]
    fn a_scene_at_rest_keeps_the_scaler_and_none_of_its_pictures() {
        let Ok(mut r) = Renderer::new(640, 360) else { return };
        if !r.metalfx_enabled { return; }
        let scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        r.set_scene(&scene, &scene.prepare());
        r.render_instant_metalfx(1280, 720, 1, 2, 1, true).unwrap();
        let scaler = r.metalfx.as_ref().unwrap().context;
        r.release_at_rest();
        let film = [&r.accum, &r.bgsum, &r.gbuf, &r.ebuf, &r.aov, &r.packed, &r.glow.memory];
        assert!(film.iter().all(|b| b.size() <= 64), "{:?}", film.map(|b| b.size()));
        let fx = r.metalfx.as_ref().unwrap();
        assert!(fx.context == scaler && fx.inputs.is_empty() && fx.output.is_none());
        assert!(fx.frame_images.iter().chain(&fx.stable).all(Option::is_none));
        assert!(r.resize(640, 360).unwrap(), "the next frame makes its film again");
        r.render_instant_metalfx(1280, 720, 1, 2, 1, true).unwrap();
        assert_eq!(r.metalfx.as_ref().unwrap().context, scaler);
    }

    #[test]
    fn a_waiting_scene_has_its_next_scaler_made_ahead() {
        let Ok(mut r) = Renderer::new(640, 360) else { return };
        if !r.metalfx_enabled { return; }
        r.synchronous_metalfx_init = true;
        let scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        r.set_scene(&scene, &scene.prepare());
        r.render_instant_metalfx(1920, 1080, 1, 2, 1, true).unwrap();
        r.initialize_scalers_in_background();
        assert!(!r.metalfx.as_ref().unwrap().synchronous_init);
        r.replace_scaler((640, 360), (1920, 1080));
        let fx = r.metalfx.as_ref().unwrap();
        assert!(fx.ahead.is_none() && !fx.context.is_null(), "it has this one");
        for _ in 0..2 {
            r.replace_scaler((640, 360), (1600, 900));
            let fx = r.metalfx.as_ref().unwrap();
            assert!(fx.comes((640, 360), (1600, 900)) && fx.context.is_null(), "one at a time");
        }
        while !r.metalfx.as_ref().unwrap().ahead.as_ref().unwrap().job.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        r.render_instant_metalfx(1600, 900, 1, 2, 1, true).unwrap();
        let fx = r.metalfx.as_ref().unwrap();
        assert!(fx.ahead.is_none() && !fx.context.is_null());
        assert_eq!((fx.input_size, fx.output_size), ((640, 360), (1600, 900)));
    }

    #[test]
    fn two_scalers_at_rest_leave_the_one_for_motion() {
        let Ok(mut r) = Renderer::new(640, 360) else { return };
        if !r.metalfx_enabled { return; }
        let scaler = |r: &Renderer, input, output| {
            let mut fx = MetalFX::new(r, 1280, 720).unwrap();
            (fx.input_size, fx.output_size) = (input, output);
            fx
        };
        let motion = ((716, 403), (1440, 810));
        for (still, both) in [(((2560, 1440), (3840, 2160)), false), (((1280, 720), (1920, 1080)), true)] {
            for playing in [false, true] {
                r.film_released = false;
                (r.metalfx, r.parked_fx) = (Some(scaler(&r, still.0, still.1)), Some(scaler(&r, motion.0, motion.1)));
                if playing {
                    std::mem::swap(&mut r.metalfx, &mut r.parked_fx);
                }
                r.release_at_rest();
                assert_eq!(r.parked_fx.is_some(), both);
                let used = r.metalfx.as_ref().unwrap();
                assert!(both || (used.input_size, used.output_size) == motion);
            }
        }
    }

    #[test]
    fn disabled_metalfx_refuses_cpu_and_texture_outputs_without_allocating_a_scaler() {
        let mut renderer = Renderer::new(16, 16).unwrap();
        renderer.metalfx_enabled = false;
        assert!(renderer.finish_metalfx(32, 32, false, None).is_err());
        assert!(renderer.finish_metalfx_texture(32, 32, false, false).is_err());
        let scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        renderer.set_scene(&scene, &scene.prepare());
        renderer.live = true;
        renderer.instant_neural = false;
        assert!(renderer.render_instant_metalfx(32, 32, 2, 2, 1, true).is_err());
        assert!(renderer.live && !renderer.instant_neural);
        assert!(renderer.metalfx.is_none());
    }

    #[test]
    fn distant_static_geometry_tracks_camera_motion_without_subpixel_wobble() {
        use crate::math::v3;
        let Ok(mut r) = Renderer::new(64, 36) else { return };
        if !r.metalfx_enabled || !r.hardware_rt { return; }
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.shadow_catcher = false;
        scene.objects = vec![crate::scene::Object {
            mesh: crate::mesh::Mesh {
                positions: vec![v3(-8., -8., 0.), v3(8., -8., 0.), v3(8., 8., 0.), v3(-8., 8., 0.)],
                normals: vec![v3(0., 0., 1.); 4],
                uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
                indices: vec![[0, 1, 2], [0, 2, 3]],
                ..Default::default()
            },
            material: 0,
        }];
        let center = v3(32768., 16384., 0.);
        scene.instances = vec![crate::scatter::Instance {
            position: center,
            rotation: v3(0., 0., 27.),
            ..Default::default()
        }];
        // A transparent foreground panel exercises the continued ray. Its
        // first intersection must still count toward the rear panel depth.
        let mut cutout = scene.objects[0].clone();
        cutout.material = 1;
        scene.objects.push(cutout);
        scene.instances.push(crate::scatter::Instance {
            object: 1,
            position: center + v3(0., 0., 2.),
            ..Default::default()
        });
        let dst = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: 8, mapped_at_creation: false,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        });
        // At 4 m and 72 px focal length, 25 cm projects to 4.5 pixels.
        // Jitter changes on every step, including when nothing moves.
        for (i, (eye_x, object_x, expected)) in [
            (0., 0., 0.), (0., 0., 0.), (0.25, 0., 4.5),
            (0.25, 0., 0.), (0.25, 0.25, -4.5), (0.25, 0.25, 0.),
            (0.25, 0.25, 0.),
        ].into_iter().enumerate() {
            let eye = center + v3(eye_x, 0., 4.);
            scene.camera = crate::scene::Camera::lens(eye, eye - v3(0., 0., 1.), 48., 0.);
            scene.instances[0].position.x = center.x + object_x;
            if i == 6 {
                scene.instances[0].rotation.z += 90.;
            }
            let mut p = scene.prepare();
            p.materials[1].extra[2] = 0.;
            let inst = p.instancing.as_ref().unwrap();
            r.set_instanced_scene(&scene, &p, &inst.geometries, &inst.placements, inst.top_nodes, i == 0);
            r.trace_instant_neural(2, 3, 64, false);
            r.finish_metalfx(128, 72, false, None).unwrap();
            let mut encoder = r.device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &r.metalfx.as_ref().unwrap().inputs[2], mip_level: 0,
                    origin: wgpu::Origin3d { x: 32, y: 18, z: 0 }, aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo { buffer: &dst, layout: Default::default() },
                wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            );
            r.queue.submit([encoder.finish()]);
            let mv = r.read_f32(&dst, 8);
            let [x, y] = if i == 6 {
                // A quarter turn around the optical axis maps the sampled
                // screen offset (x, y) back to (-y, x) in the previous view.
                let [jx, jy] = exposure_jitter(r.frame, r.samples);
                let (x, y) = (0.5 - jx, 0.5 - jy);
                [-y - x, x - y]
            } else {
                [expected, 0.]
            };
            eprintln!("step {i}: {mv:?} expected {x},{y}");
            assert!((mv[0] - x).abs() < 0.001 && (mv[1] - y).abs() < 0.001,
                "step {i}: {mv:?}, expected {x}, {y}");
        }
    }

    #[test]
    fn visible_panorama_motion_wraps_and_ignores_camera_translation() {
        use crate::math::{Vec3, v3};
        let Ok(mut r) = Renderer::new(64, 36) else { return };
        if !r.metalfx_enabled || !r.hardware_rt { return; }
        let mut s = crate::scene::preset("hero", "blue", 0.).unwrap();
        s.instances = (0..s.objects.len())
            .map(|object| crate::scatter::Instance { object, ..Default::default() })
            .collect();
        s.shadow_catcher = false;
        s.world.hdri = Some(crate::environment::EnvironmentMap {
            width: 8, height: 4, visible: true, pixels: vec![Vec3::splat(0.5); 32],
            ..Default::default()
        });
        let dst = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: 8, mapped_at_creation: false,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        });
        // Look away from the mesh. A 24 mm lens has a focal length of 36
        // input pixels here. A two degree turn moves the centre by 1.257 px.
        for (i, (rotation, expected)) in [(359., 0.), (1., 1.257), (1., 0.), (359., -1.257)]
            .into_iter().enumerate()
        {
            let eye = v3(i as f32 * 1000., 0., -1000.);
            s.camera = crate::scene::Camera::lens(eye, eye - v3(0., 0., 1.), 24., 0.);
            s.world.hdri.as_mut().unwrap().rotation = rotation;
            let p = s.prepare();
            let inst = p.instancing.as_ref().unwrap();
            r.set_instanced_scene(&s, &p, &inst.geometries, &inst.placements, inst.top_nodes, i == 0);
            r.trace_instant_neural(2, 3, 64, false);
            r.finish_metalfx(128, 72, false, None).unwrap();
            let mut encoder = r.device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &r.metalfx.as_ref().unwrap().inputs[2], mip_level: 0,
                    origin: wgpu::Origin3d { x: 32, y: 18, z: 0 }, aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo { buffer: &dst, layout: Default::default() },
                wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            );
            r.queue.submit([encoder.finish()]);
            let mv = r.read_f32(&dst, 8);
            assert!((mv[0] - expected).abs() < 0.01 && mv[1].abs() < 0.01, "step {i}: {mv:?}");
        }
    }

    #[test]
    fn a_dark_rough_surface_is_clean_and_keeps_its_brightness_in_one_sample() {
        use crate::math::{Vec3, v3};
        let Ok(mut r) = Renderer::new(64, 36) else { return };
        if !r.metalfx_enabled || !r.hardware_rt { return; }
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.shadow_catcher = false;
        scene.lights.clear();
        scene.extra_lights.clear();
        scene.environment = (Vec3::splat(1.), Vec3::splat(1.));
        // Dark soil. Its faint sheen carries about as much light as its color.
        scene.materials = vec![crate::scene::Material::dielectric(v3(0.04, 0.06, 0.02), 0.88)];
        scene.objects = vec![crate::scene::Object {
            mesh: crate::mesh::Mesh {
                positions: vec![v3(-90., 0., -90.), v3(-90., 0., 90.), v3(90., 0., 90.), v3(90., 0., -90.)],
                normals: vec![v3(0., 1., 0.); 4],
                uvs: vec![[0., 0.], [0., 1.], [1., 1.], [1., 0.]],
                indices: vec![[0, 1, 2], [0, 2, 3]],
                ..Default::default()
            },
            material: 0,
        }];
        scene.instances = vec![crate::scatter::Instance::default()];
        scene.camera = crate::scene::Camera::lens(v3(0., 10., 10.), v3(0., 0., 0.), 48., 0.);
        let p = scene.prepare();
        let inst = p.instancing.as_ref().unwrap();
        r.set_instanced_scene(&scene, &p, &inst.geometries, &inst.placements, inst.top_nodes, true);
        let mut green = |samples: u32, lean: bool| {
            r.lean_paths = lean;
            if lean {
                r.instant_neural = true;
                let mut enc = r.device.create_command_encoder(&Default::default());
                r.encode_single_trace_pass(&mut enc, samples, 3, 64).unwrap();
                r.queue.submit([enc.finish()]);
            } else {
                r.trace_instant_neural(samples, 3, 64, true);
            }
            assert_eq!(r.share.is_some(), lean, "whether pixels share their light");
            let pixels = r.read_f32(&r.accum, 64 * 36 * 16);
            let values: Vec<f32> = pixels.chunks_exact(4).map(|p| p[1] / samples as f32).collect();
            let mean = values.iter().sum::<f32>() / values.len() as f32;
            let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / values.len() as f32;
            (mean, variance.sqrt() / mean)
        };
        let (reference, _) = green(64, false);
        // Playback lights one pixel in four, and the rest from those.
        for lean in [false, true] {
            let (mean, noise) = green(1, lean);
            assert!((mean / reference - 1.).abs() < 0.02, "{mean} against {reference}, lean {lean}");
            assert!(noise < 0.25, "relative noise {noise}, lean {lean}");
        }
    }

    #[test]
    fn a_lamp_in_front_of_a_glowing_mesh_blocks_it_in_the_viewer_as_in_a_still() {
        use crate::math::{Vec3, v3};
        let Ok(mut r) = Renderer::new(64, 36) else { return };
        if !r.metalfx_enabled || !r.hardware_rt { return; }
        let sheet = |y: f32, half: f32, up: f32| crate::mesh::Mesh {
            positions: vec![v3(-half, y, -half), v3(-half, y, half), v3(half, y, half), v3(half, y, -half)],
            normals: vec![v3(0., up, 0.); 4],
            uvs: vec![[0., 0.], [0., 1.], [1., 1.], [1., 0.]],
            indices: if up > 0. { vec![[0, 1, 2], [0, 2, 3]] } else { vec![[0, 2, 1], [0, 3, 2]] },
            ..Default::default()
        };
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.shadow_catcher = false;
        scene.extra_lights.clear();
        scene.environment = (Vec3::ZERO, Vec3::ZERO);
        scene.materials = vec![
            crate::scene::Material { specular: 0., ..crate::scene::Material::dielectric(Vec3::splat(0.5), 1.) },
            crate::scene::Material { emission: v3(0., 0., 20.), ..crate::scene::Material::dielectric(Vec3::ZERO, 1.) },
        ];
        scene.objects = vec![
            crate::scene::Object { mesh: sheet(0., 90., 1.), material: 0 },
            crate::scene::Object { mesh: sheet(40., 10., -1.), material: 1 },
        ];
        // A red panel between the floor and the blue glow, facing down.
        scene.lights = vec![crate::scene::Softbox {
            center: v3(0., 30., 0.),
            u: v3(20., 0., 0.),
            v: v3(0., 0., 20.),
            radiance: v3(1., 0., 0.),
        }];
        scene.camera = crate::scene::Camera::lens(v3(0., 10., 10.), v3(0., 0., 0.), 48., 0.);
        r.set_scene(&scene, &scene.prepare());
        let mean = |light: Vec<f32>, n: f32| {
            let sum = light.chunks_exact(4).fold([0.; 3], |s, p| [s[0] + p[0], s[1] + p[1], s[2] + p[2]]);
            sum.map(|v: f32| v / (64. * 36. * n))
        };
        r.trace(64, 1, true, 64);
        let still = mean(r.linear_beauty(), 1.);
        r.trace_instant_neural(16, 1, 64, true);
        let viewer = mean(r.read_f32(&r.accum, 64 * 36 * 16), 16.);
        assert!(still[0] > 0.05 && still[2] < still[0] * 0.05, "still {still:?}");
        assert!(viewer[0] > 0.05 && viewer[2] < viewer[0] * 0.05, "viewer {viewer:?}");
    }

    #[test]
    fn a_slightly_blurred_edge_covers_what_lies_below() {
        use crate::math::{Vec3, v3};
        let (w, h) = (640, 360);
        let Ok(mut r) = Renderer::new(w, h) else { return };
        if !r.metalfx_enabled || !r.hardware_rt { return; }
        let sheet = |x: [f32; 2], y: f32, z: f32| crate::mesh::Mesh {
            positions: vec![v3(x[0], -y, z), v3(x[1], -y, z), v3(x[1], y, z), v3(x[0], y, z)],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        };
        let mut scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        scene.shadow_catcher = false;
        scene.lights.clear();
        scene.extra_lights.clear();
        scene.environment = (Vec3::splat(1.), Vec3::splat(1.));
        scene.materials = vec![crate::scene::Material {
            specular: 0.,
            ..crate::scene::Material::dielectric(Vec3::splat(0.2), 1.)
        }];
        // The wall fills the frame, far out of focus. The slanted sheet runs
        // from the focus to a little in front of it.
        let mut slanted = sheet([-40., 0.], 60., 0.);
        for p in &mut slanted.positions { p.z = (p.y + 60.) * 0.07; }
        scene.objects = vec![
            crate::scene::Object { mesh: sheet([-900., 900.], 900., -300.), material: 0 },
            crate::scene::Object { mesh: slanted, material: 0 },
        ];
        scene.camera = crate::scene::Camera::lens(v3(0., 0., 100.), Vec3::ZERO, 35., 0.);
        scene.camera.f_stop = 2.;
        r.set_scene(&scene, &scene.prepare());
        r.set_void(None);
        r.instant_neural = true;
        r.trace_instant_neural(4, 1, 64, false);
        let (pixels, _) = r.finish_metalfx(w * 2, h * 2, false, None).unwrap();
        // Over other layers, each pixel says how much of them it covers.
        let least = pixels.chunks_exact(4).map(|p| p[3]).min().unwrap();
        assert!(least >= 254, "the layers below show through: {least}");
    }

    #[test]
    fn merged_motion_trace_reuses_only_a_current_photon_grid() {
        let mut r = Renderer::new(96, 54).unwrap();
        let scene = crate::scene::preset("caustics", "blue", 0.).unwrap();
        r.set_scene(&scene, &scene.prepare());
        if !r.uses_hardware_rt() || std::env::var_os("STUDIO_TRACE_STEPS").is_some() {
            return;
        }
        r.set_precomputed_caustics(true);
        r.live = false;
        r.instant_neural = true;
        assert!(r.uses_photons(false));
        let mut enc = r.device.create_command_encoder(&Default::default());
        assert!(r.encode_single_trace_pass(&mut enc, 2, 4, 64).is_none());
        r.trace_instant_neural(2, 4, 64, true);
        let reference = r.read_f32(&r.accum, 96 * 54 * 16);
        assert!(r.photons_emitted > 0.);
        assert!(r.encode_single_trace_pass(&mut enc, 2, 5, 64).is_none());
        let floor = r.base.ground[3];
        r.base.ground[3] = floor + 1.;
        assert!(r.encode_single_trace_pass(&mut enc, 2, 4, 64).is_none());
        r.base.ground[3] = floor;
        r.frame = r.frame.wrapping_sub(1);
        assert!(r.encode_single_trace_pass(&mut enc, 2, 4, 64).is_some());
        r.queue.submit([enc.finish()]);
        let merged = r.read_f32(&r.accum, 96 * 54 * 16);
        assert!(reference.iter().zip(merged).all(|(a, b)| *a == b));
        r.set_precomputed_caustics(false);
        let mut enc = r.device.create_command_encoder(&Default::default());
        assert!(r.encode_single_trace_pass(&mut enc, 2, 4, 64).is_none());
    }

    #[test]
    fn deferred_neural_frames_advance_once_even_with_extra_layer_readbacks() {
        let mut renderer = Renderer::new(64, 36).unwrap();
        if !renderer.metalfx_enabled { return; }
        let scene = crate::scene::preset("hero", "blue", 0.).unwrap();
        renderer.set_scene(&scene, &scene.prepare());
        renderer.live = false;
        renderer.instant_neural = false;
        renderer.quality_temporal = false;
        for _ in 0..2 {
            let previous = renderer.history_index;
            renderer.trace_instant_neural(2, 3, 64, false);
            assert!(!renderer.instant_neural);
            renderer.set_output_mask(None, true);
            renderer.finish_metalfx(128, 72, false, None).unwrap();
            assert!(renderer.history_valid);
            assert_eq!(renderer.history_index, 1 - previous);
            renderer.set_output_all_objects(false);
            renderer.finish_metalfx(128, 72, true, None).unwrap();
            renderer.finish_metalfx_texture_waited(128, 72, true, false).unwrap();
            assert!(renderer.history_valid);
            assert_eq!(renderer.history_index, 1 - previous);
        }
    }
    #[test]
    fn resized_specular_distance_reads_the_current_guide_textures() {
        let Ok(renderer) = Renderer::new(64, 36) else { return };
        if !renderer.metalfx_enabled { return; }
        let mut fx = MetalFX::new(&renderer, 128, 72).unwrap();
        let device = &renderer.device;
        let module = crate::gpu::own_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("specular distance resize fixture"),
            source: wgpu::ShaderSource::Wgsl(r#"
@group(0) @binding(0) var normal:texture_storage_2d<rgba16float,write>;
@compute @workgroup_size(8,8)
fn fill(@builtin(global_invocation_id) g:vec3u){
 if(any(g.xy>=textureDimensions(normal))){return;}
 textureStore(normal,vec2i(g.xy),vec4f(0.,1.,0.,7.));
}"#.into()),
        });
        let fill = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None, layout: None, module: &module, entry_point: Some("fill"), compilation_options: Default::default(), cache: None,
        });
        for (width, height) in [(64u32, 36u32), (48, 27), (80, 45)] {
            if fx.input_size != (width, height) { fx.resize_inputs(device, width, height).unwrap(); }
            fx.ensure_io_textures(device);
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None, layout: &fill.get_bind_group_layout(0), entries: &[wgpu::BindGroupEntry {
                    binding: 0, resource: wgpu::BindingResource::TextureView(&fx.inputs[5].create_view(&Default::default())),
                }],
            });
            let stride = (width * 4).div_ceil(256) * 256;
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: None, size: u64::from(stride) * u64::from(height), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&fill); pass.set_bind_group(0, &group, &[]); pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
            }
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&fx.distance_pipeline); pass.set_bind_group(0, fx.distance_group.as_ref().unwrap(), &[]); pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
            }
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture: &fx.inputs[8], mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo { buffer: &readback, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: Some(height) } },
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
            renderer.queue.submit([encoder.finish()]);
            let slice = readback.slice(..); slice.map_async(wgpu::MapMode::Read, |_| {}); renderer.wait();
            let bytes = slice.get_mapped_range().unwrap();
            for row in bytes.chunks_exact(stride as usize) {
                assert!(bytemuck::cast_slice::<u8, f32>(&row[..width as usize * 4]).iter().all(|v| *v == 7.), "specular distance lost after resize to {width}x{height}");
            }
            drop(bytes); readback.unmap();
        }
    }
}
impl Renderer {
    pub fn release_surface(&mut self, frame: u64) {
        if let Some(fx) = self.metalfx.as_ref().filter(|fx| !fx.context.is_null()) {
            unsafe { studio_metalfx_release(fx.context, frame) };
        }
    }
    /// Native-only denoise+upscale. On failure the host keeps the portable Live
    /// pipeline; Refine and Final continue through OIDN.
    pub fn finish_metalfx(
        &mut self, ow:u32, oh:u32, reuse:bool, surface_id:Option<u64>,
    )->Result<(Vec<u8>,f64),String>{
        self.finish_metalfx_impl(ow,oh,reuse,surface_id,false,false,false,None,false)
    }

    /// In-process output for shared-device native viewers. Pixels stay on GPU.
    /// Returned texture is ring-buffered across recent frames.
    pub fn finish_metalfx_texture(&mut self, ow:u32, oh:u32, reuse:bool, flip_y:bool)
        ->Result<(wgpu::Texture,f64),String>{
        let (_,ms)=self.finish_metalfx_impl(ow,oh,reuse,None,true,flip_y,std::env::var_os("STUDIO_SYNC_METALFX").is_none(),None,false)?;
        let fx=self.metalfx.as_ref().unwrap();
        Ok((fx.frame_images[fx.frame_slot].as_ref().unwrap().clone(),ms))
    }

    /// Completed reference path for diagnostics and queue parity checks.
    pub fn finish_metalfx_texture_waited(&mut self,ow:u32,oh:u32,reuse:bool,flip_y:bool)
        ->Result<(wgpu::Texture,f64),String>{
        let (_,ms)=self.finish_metalfx_impl(ow,oh,reuse,None,true,flip_y,false,None,false)?;
        let fx=self.metalfx.as_ref().unwrap();
        Ok((fx.frame_images[fx.frame_slot].as_ref().unwrap().clone(),ms))
    }

    /// Instant Cycles-grade neural path-traced frame using Apple MetalFX
    /// Temporal Denoised Scaler (100% GPU, zero CPU OIDN round-trip).
    /// - For single-frame stills / cut frame 0 (`reset_history = true`), set
    ///   `warmup_passes = 3..=4` so MetalFX converges temporal history cleanly.
    /// - For sequential video export frames (`reset_history = false`), set
    ///   `warmup_passes = 1` to reuse per-object + camera motion vectors at ~40-80 fps.
    #[allow(clippy::too_many_arguments)]
    pub fn render_instant_metalfx(
        &mut self,
        ow: u32,
        oh: u32,
        spp: u32,
        bounces: u32,
        warmup_passes: u32,
        reset_history: bool,
    ) -> Result<(Vec<u8>, f64), String> {
        let start = Instant::now();
        let passes = if reset_history { warmup_passes.max(1) } else { 1 };
        let prev_instant = self.instant_neural;
        let prev_live = self.live;
        self.live = false;
        self.instant_neural = true;
        if reset_history {
            self.frame = self.seed_salt.wrapping_mul(4099);
            self.history_valid = false;
            self.glow.forget = true;
        }
        let mut last = Ok((Vec::new(), 0.0));
        for pass in 0..passes {
            let is_last = pass + 1 == passes;
            last = self.instant_metalfx_pass((ow, oh), spp, bounces, &|| false, |r, pending| {
                r.finish_metalfx_impl(ow, oh, false, None, !is_last, false, !is_last, pending, !is_last)
            });
            if last.is_err() { break; }
        }
        self.live = prev_live;
        self.instant_neural = prev_instant;
        Ok((last?.0, start.elapsed().as_secs_f64() * 1000.0))
    }

    /// Zero-copy GPU-texture variant of [`Self::render_instant_metalfx`] for
    /// shared-device video export and interactive viewport compositing.
    #[allow(clippy::too_many_arguments)]
    pub fn render_instant_metalfx_texture(
        &mut self,
        ow: u32,
        oh: u32,
        spp: u32,
        bounces: u32,
        warmup_passes: u32,
        reset_history: bool,
        reuse: bool,
        flip_y: bool,
    ) -> Result<(wgpu::Texture, f64), String> {
        self.render_instant_metalfx_texture_interruptible(
            ow,
            oh,
            spp,
            bounces,
            warmup_passes,
            reset_history,
            reuse,
            flip_y,
            None,
        )
    }

    /// Interruptible variant of [`Self::render_instant_metalfx_texture`] for
    /// paused viewport previews. When `cancelled` is provided, intermediate
    /// warmup passes synchronize and check cancellation before queuing more GPU
    /// work so new orbit/scrub/play input never stalls behind multi-pass bursts.
    #[allow(clippy::too_many_arguments)]
    pub fn render_instant_metalfx_texture_interruptible(
        &mut self,
        ow: u32,
        oh: u32,
        spp: u32,
        bounces: u32,
        warmup_passes: u32,
        reset_history: bool,
        reuse: bool,
        flip_y: bool,
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> Result<(wgpu::Texture, f64), String> {
        let start = Instant::now();
        if cancelled.is_some_and(|c| c()) {
            return Err(crate::SUPERSEDED.into());
        }
        // Release export OIDN scratch heaps when switching back to interactive playback.
        #[cfg(all(feature = "oidn", target_os = "macos"))]
        if self.oidn_zc.is_some() {
            self.oidn_zc = None;
        }
        let prev_instant = self.instant_neural;
        let prev_live = self.live;
        self.live = false;
        self.instant_neural = true;
        let result = if reuse {
            self.finish_metalfx_impl(ow, oh, true, None, true, flip_y, true, None, false).map(drop)
        } else {
            if reset_history {
                self.frame = self.seed_salt.wrapping_mul(4099);
                self.history_valid = false;
                self.glow.forget = true;
            }
            let passes = if reset_history { warmup_passes.max(1) } else { 1 };
            let sync = std::env::var_os("STUDIO_SYNC_METALFX").is_some();
            let stop = || cancelled.is_some_and(|c| c());
            let caustic_cut = reset_history && !std::mem::take(&mut self.keep_caustic_watch);
            self.begin_caustic_watch(caustic_cut);
            let result = (0..passes).try_for_each(|pass| {
                if stop() {
                    return Err(crate::SUPERSEDED.into());
                }
                // Wait between intermediate warmup passes so heavy multi-pass cold
                // frames never pile up past macOS's Metal GPU watchdog timeout and
                // interruptible previews can cancel promptly.
                let is_last = pass + 1 == passes;
                self.instant_metalfx_pass((ow, oh), spp, bounces, &stop, |r, pending| {
                    r.finish_metalfx_impl(ow, oh, false, None, true, flip_y, is_last && !sync, pending, !is_last)
                })
                .map(drop)
            });
            if result.is_ok() {
                self.finish_caustic_watch();
            } else {
                self.end_caustic_watch();
            }
            result
        };
        self.live = prev_live;
        self.instant_neural = prev_instant;
        result?;
        let fx = self.metalfx.as_ref().unwrap();
        Ok((fx.frame_images[fx.frame_slot].as_ref().unwrap().clone(), start.elapsed().as_secs_f64() * 1000.0))
    }

    /// Trace one exposure and resolve it, in one submission where possible.
    fn instant_metalfx_pass(
        &mut self,
        output: (u32, u32),
        spp: u32,
        bounces: u32,
        stop: &dyn Fn() -> bool,
        finish: impl FnOnce(&mut Self, Option<wgpu::CommandEncoder>) -> Result<(Vec<u8>, f64), String>,
    ) -> Result<(Vec<u8>, f64), String> {
        let trace = |r: &mut Self| {
            let mut enc = r.device.create_command_encoder(&Default::default());
            let merged = r.encode_single_trace_pass(&mut enc, spp.max(1), bounces, 64);
            let pending = if merged.is_some() {
                Some(enc)
            } else {
                r.trace_impl(spp.max(1), bounces, true, 64, 0, 0, stop, false, None);
                None
            };
            (merged, pending)
        };
        // On the first exposure the scaler and its guides can compile while
        // the renderer prepares the trace. A parked scaler or a streamed
        // scene may have already done this work. The worker never submits.
        let (merged, pending) = if self.metalfx_enabled && self.metalfx.is_none()
            && self.parked_fx.is_none() && self.uses_hardware_rt()
        {
            let device = self.device.clone();
            let queue = self.queue.clone();
            let layout = self.trace_layout.clone();
            let rays = self.rt.as_ref().unwrap().layout.clone();
            let (w, h) = (self.width, self.height);
            let mode = self.trace_mode();
            let guides = self.specialized_cap_mask(false)
                .map(|mask| (self.guide_cap_mask(mask, mode), mode));
            let synchronous = self.synchronous_metalfx_init;
            std::thread::scope(|scope| {
                let worker = scope.spawn(|| MetalFX::build_standalone(
                    &device, &queue, &layout, Some(&rays), w, h,
                    output.0, output.1, guides, synchronous,
                ));
                let traced = trace(self);
                let built = worker.join().map_err(|_| "MetalFX initialization panicked".to_owned())?;
                if stop() { return Err(crate::SUPERSEDED.to_owned()); }
                self.metalfx = Some(built?);
                Ok::<_, String>(traced)
            })?
        } else {
            let traced = trace(self);
            if stop() { return Err(crate::SUPERSEDED.into()); }
            traced
        };
        let result = finish(self, pending);
        if let Some((mode_opt, di_on, gi_on)) = merged
            && (di_on || gi_on)
        {
            self.finish_reservoir_step(mode_opt, di_on, gi_on);
        }
        result
    }
    // Readbacks, layer masks and shared surfaces can all consume one
    // resolved image. Only the trace itself advances temporal history.
    fn complete_metalfx_frame(&mut self, reuse: bool) {
        self.metalfx.as_mut().unwrap().valid = true;
        if !reuse {
            self.update_history(matches!(self.last_trace_mode, 1 | 2) || self.quality_temporal);
        }
    }

    /// Parameters shared by the stabilising and packing passes. `stable` marks
    /// colour that already contains the emission.
    #[allow(clippy::too_many_arguments)]
    fn pack_params(&self, (ow, oh): (u32, u32), jitter: [f32; 2], stroke_softness: f32, history: bool, flip_y: bool, texture_only: bool, stable: bool) -> Pack {
        let neural = self.last_trace_mode == 2;
        // Only the neural and one-ray Live paths use the Halton camera
        // displacement. The other paths already center their pixel footprints.
        let offset = if self.backdrop[3] < 0.5 && (neural || (self.last_trace_mode == 1 && self.samples == 1)) {
            jitter
        } else {
            [0.; 2]
        };
        let layer = if !self.output_all_objects {
            self.output_layer.map_or(0, |l| l + 1)
        } else if self.output_include_void {
            0
        } else {
            u32::MAX
        };
        Pack {
            mask_offset: [offset[0], offset[1], stroke_softness, f32::from(u8::from(history))],
            dims: [ow, oh, self.width, self.height],
            mask: [
                layer,
                u32::from(self.output_include_void),
                u32::from(flip_y),
                u32::from(neural)
                    | (u32::from(texture_only) << 1)
                    | (u32::from(neural && self.samples > 2 && self.output_all_objects) << 2)
                    | (u32::from(stable) << 3)
                    | (u32::from(self.has_ink()) << 4)
                    | (u32::from(self.has_outlines()) << 5),
            ],
            backdrop: self.backdrop,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_metalfx_impl(&mut self, ow:u32, oh:u32, reuse:bool,
        surface_id:Option<u64>, texture_only:bool, flip_y:bool, queued:bool,
        pending_enc: Option<wgpu::CommandEncoder>, skip_pack: bool,
    )->Result<(Vec<u8>,f64),String>{
        let start = Instant::now();
        self.last_surface = None;
        if !self.metalfx_enabled {
            return Err("MetalFX is disabled or unavailable; use portable denoising".into());
        }
        #[cfg(all(feature = "oidn", target_os = "macos"))]
        if let Some(zc) = &mut self.oidn_zc {
            zc.release_transient();
        }
        let rt = self.uses_hardware_rt();
        let input = (self.width, self.height);
        let matches = |f: &MetalFX| f.input_size == input && f.output_size == (ow, oh)
            && f.ray_queries == rt;
        if !self.metalfx.as_ref().is_some_and(matches) {
            // Orbit and refinement alternate between two predictable sizes.
            // Park just that pair. A resize outside the pair evicts the spare
            // before allocation.
            let parked = self.parked_fx.take().filter(|f| texture_only && matches(f));
            let growing = self.metalfx.as_ref().is_some_and(|f| {
                u64::from(f.output_size.0) * u64::from(f.output_size.1)
                    < u64::from(ow) * u64::from(oh)
                    || (f.input_size.0 * f.input_size.1 <= 520_000
                        && f.input_size.0 * f.input_size.1 < input.0 * input.1)
            });
            if texture_only && self.metalfx.as_ref().is_some_and(|f| {
                f.ray_queries == rt && parks(f.input_size, f.output_size)
                    && !f.context.is_null() && !f.comes(input, (ow, oh))
                    && (parked.is_some()
                        || !parks(input, (ow, oh))
                        || growing)
            }) {
                let mut fx = self.metalfx.take().unwrap();
                // Retain only the compiled scaler and pipelines while parked;
                // release its input textures, output texture, and frame ring
                // so parking never keeps two full sets of MetalFX surfaces alive.
                // The scaler itself stays large: see `release_spare_scaler`.
                fx.park(&self.device);
                self.parked_fx = Some(fx);
            }
            if parked.is_some() {
                self.metalfx = parked;
                self.history_valid = false;
            } else if self.metalfx.as_ref().is_some_and(|f| f.ray_queries != rt) {
                self.metalfx = None;
            }
        }
        if self.metalfx.is_none() {
            self.metalfx = Some(MetalFX::new(self, ow, oh)?);
        }
        if self.metalfx.as_ref().is_some_and(|f| {
            f.input_size != (self.width, self.height) || f.output_size != (ow, oh)
        }) {
            if let Err(err) = self
                .metalfx
                .as_mut()
                .unwrap()
                .resize_io(&self.device, self.width, self.height, ow, oh)
            {
                self.metalfx = None;
                return Err(err);
            }
        }
        let fx = self.metalfx.as_mut().unwrap();
        fx.ensure_io_textures(&self.device);
        // The scaler sees the composited background. A new void color needs
        // fresh guides and a new resolve, even when reusing the same trace.
        // Compare after all view setters. set_camera clears these flags before
        // callers restore them. The guide shader can only reproject between
        // matching projections, and clipping can expose a different surface
        // without any corresponding motion vector.
        let camera_projection = Projection::from_camera(&self.base);
        if fx.resolved_backdrop != self.backdrop
            || camera_projection.is_cut_from(fx.resolved_projection, &self.base, self.bounds)
        {
            fx.valid = false;
        }
        let mode_opt = self.last_trace_mode;
        let neural = mode_opt == 2;
        let j = if mode_opt == 0 {
            // Its samples cover the pixel evenly.
            [0.; 2]
        } else if neural {
            exposure_jitter(self.frame, self.samples)
        } else {
            jitter(self.frame)
        };
        // Scale near plane to scene bounds so millimetre product scenes do not
        // waste depth precision in the first 10 microns in front of the lens.
        let near = guide_near_plane(self.base.cam_pos, self.bounds);
        let far = (self.bounds[3] * 1000. + self.base.cam_fwd[3] * 10.).max(10000.);
        let mut stable_enc: Option<wgpu::CommandEncoder> = None;
        if !reuse || !self.metalfx.as_ref().unwrap().valid {
            let guide_start = Instant::now();
            // The guide only needs the change in placement. Avoid both the
            // upload and an inverse round trip for camera-only animation.
            let prev_count = if self.history_valid
                && self.previous_instance_worlds.len() == self.current_instance_worlds.len()
                && bytemuck::cast_slice::<_, u8>(&self.previous_instance_worlds)
                    != bytemuck::cast_slice::<_, u8>(&self.current_instance_worlds)
            {
                self.previous_instance_worlds.len()
            } else {
                0
            };
            if prev_count > self.metalfx.as_ref().unwrap().motion_deltas_cap {
                let cap = prev_count.next_power_of_two();
                let fx_mut = self.metalfx.as_mut().unwrap();
                fx_mut.motion_deltas = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("MetalFX instance motion deltas"),
                    size: (cap * 48) as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                fx_mut.motion_deltas_cap = cap;
                fx_mut.guide_group = None;
                fx_mut.release_lens();
            }
            let mask = self.specialized_cap_mask(false).unwrap_or(u32::MAX);
            // A picture traced by a stand-in goes with that one's guides.
            let spec_mask = self.stand_in.guides().unwrap_or_else(|| self.guide_cap_mask(mask, mode_opt));
            // A resolved window already carries four area averages. Keep
            // one stratum of smoothing across the half-pixel boundaries.
            let stroke_softness = if spec_mask != u32::MAX && spec_mask & super::SPEC_MAPPED_EMISSION != 0
                && self.samples <= 4 && self.backdrop[3] >= 0.5
            {
                0.25
            } else {
                1.
            };
            let through_lens = neural && self.base.cam_pos[3] > 0.;
            let guide_key = {
                let fx_mut = self.metalfx.as_mut().unwrap();
                let key = fx_mut.ensure_guide_pipeline_key(&self.device, spec_mask, mode_opt);
                fx_mut.ensure_guide_group(&self.device);
                if through_lens {
                    fx_mut.ensure_lens(&self.device, [&self.ebuf, &self.accum]);
                }
                key
            };
            let needs_output_clear = std::mem::take(&mut self.metalfx.as_mut().unwrap().needs_output_clear);
            let fx = self.metalfx.as_ref().unwrap();
            if prev_count > 0 {
                // Subtract translations before adding a fine local offset.
                // Even if one object moves, every static object gets exactly
                // zero displacement. Write directly into the upload buffer.
                let size = wgpu::BufferSize::new((prev_count * 48) as u64).unwrap();
                let mut upload = self.queue.write_buffer_with(&fx.motion_deltas, 0, size)
                    .ok_or("MetalFX instance motion upload failed")?;
                for (index, (old, new)) in self.previous_instance_worlds.iter()
                    .zip(&self.current_instance_worlds)
                    .enumerate()
                {
                    let delta = super::motion::motion_delta(old, new, self.base.cam_pos);
                    upload.slice(index * 48..(index + 1) * 48).copy_from_slice(bytemuck::bytes_of(&delta));
                }
            }
            // For a fixed sky texel, longitude - rotation is constant.
            // Calculate the reverse rotation once per resolve, including
            // resets, same-frame warm-ups and wraps across 360 degrees.
            let delta = if self.history_valid && fx.valid {
                fx.resolved_env_rotation - self.env_rotation
            } else { 0. };
            let (sin, cos) = delta.sin_cos();
            // A native-size input pixel has the same footprint as an output pixel.
            // When scaling, MetalFX needs the jittered guide for subpixel detail.
            let guide_mode = if !neural { 0 } else if (ow, oh) == (self.width, self.height) { 2 } else { 1 };
            let export_filter = neural && self.export_filter;
            let history_ok = self.history_valid && fx.valid && !needs_output_clear;
            // Precompute camera displacement (cam_pos - previous_pos) on the CPU
            // so Metal's fast-math optimizer can never reassociate
            // (cam_pos - previous_pos) + relative_hit into (cam_pos + relative_hit) - previous_pos,
            // which loses subpixel precision at large world coordinates.
            let mut previous = if history_ok { self.previous_camera } else { [[0.; 4]; 4] };
            if history_ok {
                for axis in 0..3 {
                    previous[0][axis] = self.base.cam_pos[axis] - self.previous_camera[0][axis];
                }
            }
            previous[1][3] = if export_filter { 1.0 } else { 0.0 };
            let params = Guides {
                previous,
                misc: [near, far, j[0], j[1]],
                flags: [prev_count as u32, guide_mode, sin.to_bits(), cos.to_bits()],
                backdrop: self.backdrop,
            };
            self.queue
                .write_buffer(&fx.guide_params, 0, bytemuck::bytes_of(&params));
            let mut enc = pending_enc.unwrap_or_else(|| self.device.create_command_encoder(&Default::default()));
            // Prewarming runs concurrently with BLAS compaction. Submitting
            // from that worker can deadlock wgpu's queue and device locks.
            // Initialize on our first guide submission, before the external
            // MetalFX write, so wgpu never lazy-clears the completed image.
            if needs_output_clear {
                let view = fx.output.as_ref().unwrap().create_view(&Default::default());
                let _pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("initialize MetalFX output"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
            }
            {
                // One pass for all of it: the GPU runs dry at the end of each.
                let (guides, resolve) = &fx.guides_specialized[&guide_key];
                let mut pass = enc.begin_compute_pass(&super::named_pass("studio metalfx guides"));
                pass.set_pipeline(guides);
                pass.set_bind_group(0, self.trace_group.as_ref().unwrap(), &[]);
                if fx.ray_queries {
                    pass.set_bind_group(1, self.rt.as_ref().unwrap().group.as_ref(), &[]);
                } else {
                    pass.set_bind_group(1, &fx.empty_group, &[]);
                }
                let lens = fx.lens.as_ref().and_then(|l| l.frame.as_ref()).filter(|_| through_lens);
                pass.set_bind_group(2, lens.map_or(fx.guide_group.as_ref(), |l| Some(&l.guides)), &[]);
                if let Some(resolve) = resolve {
                    pass.set_pipeline(resolve);
                    pass.dispatch_workgroups(self.width.div_ceil(16), self.height.div_ceil(16), 1);
                    pass.set_pipeline(guides);
                }
                pass.dispatch_workgroups(self.width.div_ceil(8), self.height.div_ceil(8), 1);
                if let Some(lens) = fx.lens.as_ref().filter(|_| through_lens) {
                    let frame = lens.frame.as_ref().unwrap();
                    let focus = self.base.cam_fwd[3].max(1e-5);
                    self.queue.write_buffer(&lens.params, 0, bytemuck::bytes_of(&LensParams {
                        dims: [self.width, self.height, self.base.opts[3] & 1, u32::from(self.backdrop[3] < 0.5)],
                        camera: [
                            self.base.cam_pos[3] * self.base.iris[3].max(1.) * self.height as f32
                                / (2. * self.base.cam_up[3]).max(1e-6)
                                / if self.base.opts[3] & 1 != 0 { 1. } else { focus },
                            focus, near, far,
                        ],
                        exposure: [self.exposure, 0., 0., 0.],
                    }));
                    for (pipeline, unit) in lens.pipelines.iter().zip([64, 64, 16, 8]) {
                        pass.set_pipeline(pipeline);
                        pass.set_bind_group(0, &frame.traced, &[]);
                        pass.set_bind_group(1, &frame.outputs, &[]);
                        pass.dispatch_workgroups(self.width.div_ceil(unit), self.height.div_ceil(unit), 1);
                    }
                }
                pass.set_pipeline(&fx.distance_pipeline);
                pass.set_bind_group(0, fx.distance_group.as_ref().unwrap(), &[]);
                pass.dispatch_workgroups(self.width.div_ceil(8), self.height.div_ceil(8), 1);
            }
            self.queue.submit([enc.finish()]);
            if !queued { self.wait(); }
            self.timings.metalfx_deferred=queued;
            self.timings.guides_ms += guide_start.elapsed().as_secs_f64()*1000.;
            let mut textures = Vec::with_capacity(11);
            for input in fx.inputs.iter().take(7) {
                textures.push(raw_texture(input)?);
            }
            if export_filter {
                textures[0] = raw_texture(&fx.inputs[11])?;
            }
            textures.push(raw_texture(fx.output.as_ref().unwrap())?);
            textures.push(raw_texture(&fx.inputs[8])?);
            textures.push(raw_texture(&fx.inputs[9])?);
            textures.push(raw_texture(&fx.inputs[10])?);
            let p = self.base.cam_pos;
            let f = self.base.cam_fwd;
            let r = self.base.cam_right;
            let u = self.base.cam_up;
            let dot = |a: [f32; 4]| a[0] * p[0] + a[1] * p[1] + a[2] * p[2];
            let view = [
                r[0],
                u[0],
                f[0],
                0.,
                r[1],
                u[1],
                f[1],
                0.,
                r[2],
                u[2],
                f[2],
                0.,
                -dot(r),
                -dot(u),
                -dot(f),
                1.,
            ];
            let ortho = self.base.opts[3] & 1 != 0;
            let projection = [
                1. / r[3],
                0.,
                0.,
                0.,
                0.,
                1. / u[3],
                0.,
                0.,
                0.,
                0.,
                if ortho {
                    -1. / (far - near)
                } else {
                    -near / (far - near)
                },
                if ortho { 0. } else { 1. },
                0.,
                0.,
                if ortho {
                    far / (far - near)
                } else {
                    near * far / (far - near)
                },
                if ortho { 1. } else { 0. },
            ];
            // SAFETY: the handles are tracked textures on the same retained
            // Metal queue. Earlier wgpu writes precede these reads; later pack
            // reads follow the MetalFX write. Command buffers retain resources.
            // Non-texture callers and diagnostics retain CPU completion waits.
            let fx = self.metalfx.as_ref().unwrap();
            let encode_start = Instant::now();
            let use_history = self.history_valid && fx.valid;
            // MetalFX averages compressed color, which darkens rare bright
            // samples. Declaring the input as pre-exposed only moves where
            // that compression starts; the output keeps its scale.
            let pre_exposure = if self.preserve_highlights { 2. } else { 1. };
            let ok = unsafe {
                studio_metalfx_encode(
                    fx.context,
                    textures.as_mut_ptr(),
                    view.as_ptr(),
                    projection.as_ptr(),
                    j[0],
                    j[1],
                    pre_exposure,
                    !use_history,
                    !queued,
                )
            };
            self.timings.metalfx_ms += encode_start.elapsed().as_secs_f64()*1000.;
            // Queued mode reports the most recently completed MetalFX buffer.
            self.timings.metalfx_gpu_ms += unsafe { studio_metalfx_gpu_ms(fx.context) };
            if !ok {
                return Err("MetalFX command buffer failed".into());
            }
            self.timings.metalfx_history_available = use_history;
            let fx = self.metalfx.as_mut().unwrap();
            fx.resolved_backdrop = self.backdrop;
            fx.resolved_stroke_softness = stroke_softness;
            fx.resolved_env_rotation = self.env_rotation;
            fx.resolved_projection = camera_projection;
            if export_filter {
                fx.ensure_stable(&self.device);
                let next_slot = 1 - fx.stable_slot;
                let has_prev = use_history && fx.stable_valid;
                let stroke_softness = fx.resolved_stroke_softness;
                let params = self.pack_params((ow, oh), j, stroke_softness, has_prev, flip_y, texture_only, true);
                let fx = self.metalfx.as_mut().unwrap();
                self.queue.write_buffer(&fx.pack_params, 0, bytemuck::bytes_of(&params));
                let mut enc = self.device.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_compute_pass(&super::named_pass("studio metalfx stabilize"));
                    pass.set_pipeline(&fx.stabilize_pipeline);
                    pass.set_bind_group(0, fx.stabilize_groups[next_slot].as_ref().unwrap(), &[]);
                    pass.dispatch_workgroups(ow.div_ceil(8), oh.div_ceil(8), 1);
                }
                fx.stable_slot = next_slot;
                fx.stable_valid = true;
                stable_enc = Some(enc);
            } else {
                fx.stable_valid = false;
            }
        }
        if skip_pack {
            if let Some(enc) = stable_enc {
                self.queue.submit([enc.finish()]);
            }
            self.complete_metalfx_frame(reuse);
            return Ok((Vec::new(), start.elapsed().as_secs_f64() * 1000.));
        }
        let packed_bytes = u64::from(ow) * u64::from(oh) * 4;
        if !texture_only && self.metalfx.as_ref().unwrap().packed.size() < packed_bytes {
            let fx_mut = self.metalfx.as_mut().unwrap();
            fx_mut.packed = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("MetalFX frame"),
                size: packed_bytes.max(64),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            fx_mut.invalidate_pack_groups();
        }
        let mut enc = stable_enc.unwrap_or_else(|| self.device.create_command_encoder(&Default::default()));
        if self.has_ink() {
            self.draw_ink(&mut enc, (ow, oh));
            let view = self.ink.view();
            let fx = self.metalfx.as_mut().unwrap();
            if fx.ink.as_ref() != view {
                fx.ink = view.cloned();
                fx.invalidate_pack_groups();
            }
        }
        if self.has_outlines() {
            let offset = self.pack_params((ow, oh), j, 1., false, false, false, false).mask_offset;
            let masks = self.metalfx.as_ref().unwrap().inputs[7].create_view(&Default::default());
            self.draw_outlines(&mut enc, &masks, [offset[0], offset[1]], (ow, oh));
            let view = self.outline.view();
            let fx = self.metalfx.as_mut().unwrap();
            if fx.outlines.as_ref() != view {
                fx.outlines = view.cloned();
                fx.invalidate_pack_groups();
            }
        }
        let use_stable_pack = neural && self.export_filter && self.metalfx.as_ref().unwrap().stable_valid;
        let slot = {
            let fx_mut = self.metalfx.as_mut().unwrap();
            if reuse {
                fx_mut.multi_layer_ring = true;
            }
            let ring_len = if fx_mut.multi_layer_ring { FRAME_RING_SLOTS } else { 3 };
            fx_mut.frame_slot = (fx_mut.frame_slot + 1) % ring_len;
            let s = fx_mut.frame_slot;
            let stable = use_stable_pack.then_some(fx_mut.stable_slot);
            fx_mut.ensure_pack_slot(&self.device, s, stable);
            s
        };
        let fx = self.metalfx.as_ref().unwrap();
        let pack_start = Instant::now();
        if !use_stable_pack || reuse {
            let params = self.pack_params((ow, oh), j, fx.resolved_stroke_softness, false, flip_y, texture_only, use_stable_pack);
            self.queue
                .write_buffer(&fx.pack_params, 0, bytemuck::bytes_of(&params));
        }
        {
            let mut pass = enc.begin_compute_pass(&super::named_pass("studio metalfx pack"));
            pass.set_pipeline(&fx.pack);
            let bg = if use_stable_pack {
                fx.stable_pack_groups[fx.stable_slot][slot].as_ref().unwrap()
            } else {
                fx.pack_groups[slot].as_ref().unwrap()
            };
            pass.set_bind_group(0, bg, &[]);
            pass.dispatch_workgroups(ow.div_ceil(8), oh.div_ceil(8), 1);
        }
        if texture_only {
            self.queue.submit([enc.finish()]);
            self.complete_metalfx_frame(reuse);
            self.timings.post_ms += pack_start.elapsed().as_secs_f64()*1000.;
            return Ok((Vec::new(),start.elapsed().as_secs_f64()*1000.));
        }
        if let Some(frame) = surface_id {
            self.queue.submit([enc.finish()]);
            self.wait();
            // SAFETY: the completed image is borrowed for one blit. The sender
            // transfers a Mach right; no process-local pointer leaves Rust.
            if unsafe { studio_metalfx_send(fx.context, raw_texture(fx.frame_images[slot].as_ref().unwrap())?, frame) } {
                self.last_surface = Some(frame);
                self.complete_metalfx_frame(reuse);
                self.timings.post_ms += pack_start.elapsed().as_secs_f64()*1000.;
                return Ok((Vec::new(), start.elapsed().as_secs_f64() * 1000.));
            }
            enc = self.device.create_command_encoder(&Default::default());
        }
        let readback_bytes = u64::from(ow) * u64::from(oh) * 4;
        if self.metalfx.as_ref().unwrap().readback.size() < readback_bytes {
            self.metalfx.as_mut().unwrap().readback = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("MetalFX readback"),
                size: readback_bytes.max(64),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
        }
        let fx = self.metalfx.as_ref().unwrap();
        enc.copy_buffer_to_buffer(
            &fx.packed,
            0,
            &fx.readback,
            0,
            readback_bytes,
        );
        self.queue.submit([enc.finish()]);
        let slice = fx.readback.slice(..readback_bytes);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.wait();
        let bytes = slice
            .get_mapped_range()
            .map_err(|e| e.to_string())?
            .to_vec();
        fx.readback.unmap();
        self.complete_metalfx_frame(reuse);
        self.timings.post_ms += pack_start.elapsed().as_secs_f64()*1000.;
        Ok((bytes, start.elapsed().as_secs_f64() * 1000.))
    }
}
