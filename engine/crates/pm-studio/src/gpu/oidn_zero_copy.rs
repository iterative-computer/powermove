//! Zero-copy Metal GPU Open Image Denoise sharing wgpu's exact MTLCommandQueue
//! and the path tracer’s private Metal buffers. No per-frame copies or blits.
use super::{Renderer, storage, uniform};
use wgpu::util::DeviceExt;
use std::{
    ffi::{CString, c_void},
    time::Instant,
};

use crate::denoise::{self, Buffer, Device, Filter, Work};

/// Retained Metal private buffer shared between wgpu (`accum`/`bgsum`/`gbuf`)
/// and OIDN (`oidnNewSharedBufferFromMetal`) on the same `MTLCommandQueue`.
#[derive(Clone)]
pub(super) struct SharedMetalBuffer(
    objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLBuffer>>,
);

// SAFETY: Exclusive access through &mut Renderer; ObjC retain/release is atomic.
unsafe impl Send for SharedMetalBuffer {}

impl SharedMetalBuffer {
    pub(super) fn as_raw(&self) -> *mut c_void {
        objc2::rc::Retained::as_ptr(&self.0) as *mut c_void
    }
}

/// The denoiser's own memory as a buffer, until it next runs: see
/// `studioDenoiseScratch`.
fn denoiser_scratch(device: &wgpu::Device, denoiser: Device, desc: &wgpu::BufferDescriptor) -> Option<wgpu::Buffer> {
    // SAFETY: The denoiser returns one of its live buffers, or null. Retained
    // here, on the device that both share. Every pass writes before it reads.
    unsafe {
        let raw = denoise::studioDenoiseScratch(denoiser, desc.size as usize);
        let metal = objc2::rc::Retained::retain(raw.cast())?;
        let buffer = wgpu::hal::metal::Device::buffer_from_raw(metal, desc.size);
        Some(device.create_buffer_from_hal::<wgpu::hal::api::Metal>(buffer, desc))
    }
}

pub(super) fn create_shared_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> (wgpu::Buffer, Option<SharedMetalBuffer>) {
    use objc2_metal::{
        MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
        MTLDevice, MTLResourceOptions,
    };
    let desc = wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    };
    // SAFETY: Import only private, non-mappable planes on this same Metal
    // device. Submit a full initialization before the buffer is visible to
    // either consumer. Metal tracks all access on the same ordered queue.
    let mtl = objc2::rc::autoreleasepool(|_| {
        let hal = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }?;
        let raw = hal.raw_device().newBufferWithLength_options(
            size as usize, MTLResourceOptions::StorageModePrivate,
        )?;
        drop(hal);
        let q = unsafe { queue.as_hal::<wgpu::hal::api::Metal>() }?;
        let cmd = q.as_raw().commandBuffer()?;
        let blit = cmd.blitCommandEncoder()?;
        blit.fillBuffer_range_value(&raw, (0..size as usize).into(), 0);
        blit.endEncoding();
        cmd.commit();
        Some(raw)
    });
    if let Some(raw) = mtl {
        let shared = SharedMetalBuffer(raw.clone());
        let hal_buf = unsafe { wgpu::hal::metal::Device::buffer_from_raw(raw, size) };
        let wgpu_buf =
            unsafe { device.create_buffer_from_hal::<wgpu::hal::api::Metal>(hal_buf, &desc) };
        return (wgpu_buf, Some(shared));
    }
    (device.create_buffer(&desc), None)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Pack {
    dims: [u32; 4],
    film_weight: f32,
    texture_only: u32,
    flip_y: u32,
    film_mode: u32,
    backdrop: [f32; 4],
    glow_rays: f32,
    wax: f32,
    haze: f32,
    pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TemporalParams {
    dims: [u32; 4],
    cameras: [[f32; 4]; 8],
    k: [f32; 4],
    energy: [f32; 4],
    spike: [f32; 4],
}

/// Reprojected history for consecutive native export frames. See
/// shaders/oidn-temporal.wgsl.
pub(super) struct ExportTemporal {
    /// Give back the light OIDN loses in noisy areas, in this order.
    energy: [wgpu::ComputePipeline; 3],
    tiles: Option<wgpu::Buffer>,
    /// Soften lone blazing pixels before the filter, in this order.
    spike: [wgpu::ComputePipeline; 2],
    /// Find where moving objects came from. Needs hardware ray tracing.
    motion: Option<(wgpu::ComputePipeline, wgpu::BindGroupLayout)>,
    /// Reproject, judge change over areas, blend, write back, in this order.
    reproject: wgpu::ComputePipeline,
    change: [wgpu::ComputePipeline; 2],
    blend: wgpu::ComputePipeline,
    apply: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    /// The history of the last frame.
    history: Option<wgpu::Buffer>,
    size: (u32, u32),
    previous_camera: Option<[[f32; 4]; 4]>,
    previous_worlds: Vec<[f32; 12]>,
}

impl ExportTemporal {
    fn release(&mut self) {
        self.history = None;
        self.tiles = None;
        self.size = (0, 0);
        self.previous_camera = None;
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct AdaptivePrepare {
    dims: [u32; 4],
    backdrop: [f32; 4],
    exposure: [f32; 4],
}

const OIDN_ADAPTIVE_PREPARE_WGSL: &str = r#"
struct AdaptivePrepare {
  // z: the guides are here too, w: the film is to hold the floor, as
  // floor_apart() in trace.wgsl has it.
  dims: vec4u,
  backdrop: vec4f,
  // y: blur at infinity in pixels, z: focus distance, negative without
  // perspective.
  exposure: vec4f,
}
@group(0) @binding(0) var<uniform> Q: AdaptivePrepare;
@group(0) @binding(1) var<storage, read_write> accum: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> bgsum: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> gbuf: array<vec4f>;
@group(0) @binding(4) var<storage, read_write> ebuf: array<vec4f>;
@group(0) @binding(5) var<storage, read> aov: array<vec4f>;

fn safe_normalize(v: vec3f) -> vec3f {
  let s = max(max(abs(v.x), abs(v.y)), abs(v.z));
  if (any(v != v) || s == 0.0 || s > 1e30) { return vec3f(0.0); }
  return normalize(v / s);
}

@compute @workgroup_size(8, 8)
fn prepare_adaptive(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let idx = g.y * Q.dims.x + g.x;
  let a = accum[idx];
  let b = bgsum[idx];
  let e = ebuf[idx];
  let first = gbuf[idx];
  let n = max(a.w, 1.0);
  let inv_n = 1.0 / n;
  let nbg = b.w;
  let coverage = clamp((n - nbg) * inv_n, 0.0, 1.0);
  let scene_lin = a.xyz * inv_n * Q.exposure.x;
  let emit_lin = e.xyz * inv_n * Q.exposure.x;
  if (Q.dims.w != 0u) {
    var shade = 1.0;
    if (nbg > 0.0) {
      shade = dot(b.xyz / nbg, vec3f(1.0)) / max(dot(Q.backdrop.xyz, vec3f(1.0)), 1e-6);
      if (nbg == a.w) {
        let rec = gbuf[idx];
        if (rec.w == -2.0 && rec.y > 0.0) {
          shade = rec.x / rec.y;
        }
      }
    }
    let open = clamp(shade, 0.0, FLOOR_MOST) * (1.0 - coverage);
    let hdr = scene_lin + inv_neutral(decode_srgb(clamp(Q.backdrop.xyz, vec3f(0.0), vec3f(1.0)))) * open;
    accum[idx] = vec4f(clamp(hdr, vec3f(0.0), vec3f(60000.0)), open / FLOOR_MOST);
    ebuf[idx] = vec4f(emit_lin, coverage);
  } else {
    accum[idx] = vec4f(clamp(scene_lin, vec3f(0.0), vec3f(60000.0)), coverage);
    ebuf[idx] = vec4f(emit_lin, coverage);
  }
  if (Q.dims.z != 0u) {
    let ga = aov[2u * idx];
    let gn = aov[2u * idx + 1u];
    var alb = ga.xyz;
    var nrm = gn.xyz;
    if (ga.w < 0.001 && Q.backdrop.w >= 0.5) {
      alb = decode_srgb(Q.backdrop.xyz);
      nrm = vec3f(0.0, 1.0, 0.0);
    }
    bgsum[idx] = vec4f(clamp(alb, vec3f(0.0), vec3f(1.0)), 0.0);
    // How blurred the nearest surface is, as blur_radius_pixels() has it.
    var blur = 0.0;
    if (first.z > 0.5 && first.w > 0.0) {
      blur = Q.exposure.y * abs(1.0 - first.w / abs(Q.exposure.z)) / select(first.w, 1.0, Q.exposure.z < 0.0);
    }
    gbuf[idx] = vec4f(safe_normalize(nrm), blur);
  }
}

// A shot over other layers keeps how much of each pixel it covers beside the
// filter, and out of focus that is a count of the few lens samples that met
// something: grain in what should be a smooth edge. Nothing there is finer
// than the blur, so average it, over less than the blur so that the edge
// stays as wide as its colour. Sharp edges are left alone.
// First note by tile how blurred its surfaces are, and whether what they cover
// is even. Only where it is not, marked by MIXED in the blur, is there more to do.
const MIXED: f32 = 1024.;
fn blur_of(mark: f32) -> f32 { return mark - sign(mark) * select(0., MIXED, abs(mark) >= MIXED); }
@compute @workgroup_size(8, 8)
fn cover_tiles(@builtin(global_invocation_id) g: vec3u) {
  let tiles = (Q.dims.xy + 7u) / 8u;
  if (any(g.xy >= tiles)) { return; }
  var most = 0.;
  var low = 1.;
  var high = 0.;
  for (var i = 0u; i < 64u; i++) {
    let p = g.xy * 8u + vec2u(i % 8u, i / 8u);
    if (any(p >= Q.dims.xy)) { continue; }
    let k = p.y * Q.dims.x + p.x;
    most = max(most, gbuf[k].w);
    low = min(low, ebuf[k].w);
    high = max(high, ebuf[k].w);
  }
  accum[g.y * tiles.x + g.x] = vec4f(most, low, high, 0.);
}

// Give an empty pixel the blur around it, as a negative number. Reads the
// tiles as aov.
@compute @workgroup_size(8, 8)
fn cover_empty(@builtin(global_invocation_id) g: vec3u, @builtin(workgroup_id) here: vec3u, @builtin(local_invocation_index) lid: u32) {
  let tiles = vec2i((Q.dims.xy + 7u) / 8u);
  if (lid < 49u) {
    let to = vec2i(vec2u(lid % 7u, lid / 7u)) - 3;
    let q = clamp(vec2i(here.xy) + to, vec2i(0), tiles - 1);
    around[lid] = aov[u32(q.y * tiles.x + q.x)].xyz;
  }
  workgroupBarrier();
  // An average reaches 12 pixels, and what it reads needs a blur as well.
  if (lid == 0u) {
    var most = 0.;
    var range = vec2f(1., 0.);
    var wide = vec2f(1., 0.);
    for (var t = 0u; t < 49u; t++) {
      let tile = around[t];
      let off = max(abs(i32(t % 7u) - 3), abs(i32(t / 7u) - 3));
      if (off <= 1) { most = max(most, tile.x); }
      if (off <= 2) { range = vec2f(min(range.x, tile.y), max(range.y, tile.z)); }
      wide = vec2f(min(wide.x, tile.y), max(wide.y, tile.z));
    }
    around[0] = vec3f(most, range.y - range.x, wide.y - wide.x);
  }
  let near = workgroupUniformLoad(&around)[0];
  if (near.z < .002 || g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let i = g.y * Q.dims.x + g.x;
  var blur = gbuf[i].w;
  if (ebuf[i].w <= 0. || blur < 0.) { blur = -near.x; }
  if (near.y >= .002) { blur += select(MIXED, -MIXED, blur < 0.); }
  gbuf[i].w = blur;
}
var<workgroup> around: array<vec3f, 49>;

fn cover_at(i: u32, across: bool) -> f32 {
  if (across || abs(gbuf[i].w) < MIXED) { return ebuf[i].w; }
  return accum[i].w;
}

fn cover_sum(p: vec2i, across: bool) -> f32 {
  let i = u32(p.y) * Q.dims.x + u32(p.x);
  let own = cover_at(i, across);
  let blur = abs(gbuf[i].w) - MIXED;
  let soft = smoothstep(1., 2., blur);
  if (soft <= 0.) { return own; }
  let sigma = clamp(Q.exposure.x * blur, 0.5, 6.);
  // What lies in focus behind something blurred has a sharp edge in its count,
  // and that is no grain.
  let grain = Q.exposure.y;
  let axis = select(vec2i(0, 1), vec2i(1, 0), across);
  var sum = own;
  var total = 1.;
  for (var d = 1; d <= i32(ceil(2. * sigma)); d++) {
    for (var side = -1; side <= 1; side += 2) {
      let q = p + axis * d * side;
      if (any(q < vec2i(0)) || any(q >= vec2i(Q.dims.xy))) { continue; }
      let k = u32(q.y) * Q.dims.x + u32(q.x);
      // What is in focus has an edge of its own, and what nearly is has one no
      // wider than its own blur. An empty pixel has the most of any around it.
      let theirs = abs(blur_of(gbuf[k].w));
      let reach = min(sigma, max(Q.exposure.x * theirs, 0.1));
      let there = cover_at(k, across);
      var a = exp(-f32(d * d) / (2. * reach * reach)) * smoothstep(0.6, 1.5, theirs);
      if (grain > 0.) {
        // Two counts of as many rays differ by about this much, squared.
        let mean = 0.5 * (there + own);
        a *= exp(-(there - own) * (there - own) / (2. * grain * (mean * (1. - mean) + 0.01)));
      }
      sum += there * a;
      total += a;
    }
  }
  return mix(own, sum / total, soft);
}

// Reads ebuf, writes the spare channel of accum.
@compute @workgroup_size(8, 8)
fn cover_h(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let i = g.y * Q.dims.x + g.x;
  if (abs(gbuf[i].w) >= MIXED) { accum[i].w = cover_sum(vec2i(g.xy), true); }
}

// Reads that, writes ebuf.
@compute @workgroup_size(8, 8)
fn cover_v(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let i = g.y * Q.dims.x + g.x;
  if (abs(gbuf[i].w) >= MIXED) { ebuf[i].w = cover_sum(vec2i(g.xy), false); }
}

// Leaves the plain blur to the passes that follow.
@compute @workgroup_size(8, 8)
fn cover_unmark(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let i = g.y * Q.dims.x + g.x;
  gbuf[i].w = blur_of(gbuf[i].w);
}

// The tracer leaves the floor in the film as the backdrop's light times its
// shade (floor_apart() in trace.wgsl), and beside it how much floor that is.
// On screen a shadow is darker than that. Dim it by what its wide surroundings
// call for: near enough to its final light for the filter to weigh it rightly
// against what stands on it, and too smooth for noise to show. The rest is up to
// finish_floor() in oidn-pack.wgsl, which finds the dimming beside the film.
fn floor_around() -> i32 { return clamp(i32(Q.dims.y) / 27, 16, 40); }
// Reads the film as aov.
@compute @workgroup_size(8, 8)
fn floor_h(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  var sum = vec2f(0.);
  let reach = floor_around();
  for (var d = -reach; d <= reach; d++) {
    let x = u32(clamp(i32(g.x) + d, 0, i32(Q.dims.x) - 1));
    let k = g.y * Q.dims.x + x;
    sum += f32(reach + 1 - abs(d)) * vec2f(FLOOR_MOST * aov[k].w, 1. - clamp(ebuf[k].w, 0., 1.));
  }
  accum[g.y * Q.dims.x + g.x] = vec4f(sum, 0., 0.);
}

// Reads those sums as aov, writes the film.
@compute @workgroup_size(8, 8)
fn floor_v(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let i = g.y * Q.dims.x + g.x;
  var sum = vec2f(0.);
  let reach = floor_around();
  for (var d = -reach; d <= reach; d++) {
    let y = u32(clamp(i32(g.y) + d, 0, i32(Q.dims.y) - 1));
    sum += f32(reach + 1 - abs(d)) * aov[y * Q.dims.x + g.x].xy;
  }
  // About the display curve, without its steep end near white, which would
  // turn the noise left in this average into creases.
  let around = select(1., sum.x / max(sum.y, 1e-6), sum.y > 0.);
  let dim = .2 + .8 * pow(max(around, 0.) / pow(1. + pow(max(around, 0.), 8.), .125), 1.5);
  let film = accum[i];
  let beside = pack_floor(FloorShare(FLOOR_MOST * film.w, 1. - clamp(ebuf[i].w, 0., 1.), dim));
  let whole = inv_neutral(decode_srgb(clamp(Q.backdrop.xyz, vec3f(0.), vec3f(1.))));
  let hdr = film.xyz + (floor_share(beside).dim - 1.) * whole * FLOOR_MOST * film.w;
  accum[i] = vec4f(clamp(hdr, vec3f(0.), vec3f(60000.)), beside);
}

// A lens mixes the floor with what stands before it by a few rays to a pixel, and
// where the two are not as bright, the count of each is deep grain. Once the
// coverage is smooth, the count can go by that: find how bright each side is from
// all the rays around, and trade one for the other until the shares are right.
// finish_floor() needs the shade of the floor to tell the two apart again.
// Light the guide pass drew by itself, beside the film, has a count of its own.
fn front_drawn(i: u32) -> vec3f {
  return select(vec3f(0.), max(ebuf[Q.dims.x * Q.dims.y + i].xyw, vec3f(0.)), Q.dims.z != 0u);
}
fn floor_whole() -> vec3f { return inv_neutral(decode_srgb(clamp(Q.backdrop.xyz, vec3f(0.), vec3f(1.)))); }

// Reads the film as aov. Writes the light of what stands in front, and the shade.
@compute @workgroup_size(8, 8)
fn floor_behind(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let i = g.y * Q.dims.x + g.x;
  let blur = abs(gbuf[i].w);
  if (blur <= 1. || ebuf[i].w <= 0.) { return; }
  let whole = floor_whole();
  // Neither is finer than the blur, but each ray met one point of it.
  let reach = i32(clamp(ceil(1.5 * blur), 2., 12.));
  var front = vec4f(0.);
  var behind = vec2f(0.);
  // Toward what stands on the floor its shade falls off, and most of the floor
  // seen around here is on the far side. So follow that slope beneath it.
  var place = vec2f(0.);
  var spread = vec3f(0.);
  var rise = vec2f(0.);
  for (var y = -reach; y <= reach; y++) {
    for (var x = -reach; x <= reach; x++) {
      let q = clamp(vec2i(g.xy) + vec2i(x, y), vec2i(0), vec2i(Q.dims.xy) - 1);
      let k = u32(q.y) * Q.dims.x + u32(q.x);
      let floor = floor_share(aov[k].w);
      let kernel = f32((reach + 1 - abs(x)) * (reach + 1 - abs(y)));
      behind += kernel * vec2f(floor.light, floor.open);
      let at = vec2f(f32(x), f32(y));
      place += kernel * floor.open * at;
      spread += kernel * floor.open * vec3f(at * at, at.x * at.y);
      rise += kernel * floor.light * at;
      front += kernel * vec4f(aov[k].xyz - floor.light * floor.dim * whole - front_drawn(k), 1. - floor.open);
    }
  }
  let all = pow(f32(reach + 1), 4.);
  let wide = shade_around(floor_share(aov[i].w).dim);
  let seen = max(behind.y, 1e-6);
  let middle = place / seen;
  // Where the few that see it are all in one spot there is no telling a slope.
  let own = spread / seen - vec3f(middle * middle, middle.x * middle.y) + vec3f(1., 1., 0.);
  let lean = rise / seen - middle * (behind.x / seen);
  let slope = vec2f(own.y * lean.x - own.z * lean.y, own.x * lean.y - own.z * lean.x) / max(own.x * own.y - own.z * own.z, 1e-6);
  let level = behind.x / seen;
  let there = clamp(level - dot(slope, middle), 0., 2. * level);
  accum[i] = vec4f(max(front.xyz, vec3f(0.)) / max(front.w, .004 * all),
                   mix(wide, there, smoothstep(.004, .03, behind.y / all)));
}

// Reads those as aov, writes the film.
@compute @workgroup_size(8, 8)
fn floor_back(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let i = g.y * Q.dims.x + g.x;
  if (abs(gbuf[i].w) <= 1. || ebuf[i].w <= 0.) { return; }
  let film = accum[i];
  let old = floor_share(film.w);
  let beside = pack_floor(FloorShare(aov[i].w, 1., old.dim));
  let open = 1. - min(ebuf[i].w, 1.);
  let light = film.xyz + (open - old.open) * (floor_share(beside).light * old.dim * floor_whole() - aov[i].xyz);
  accum[i] = vec4f(max(light, vec3f(0.)), beside);
}

// The clean floor still has a trace of cloudiness, a level or so. Even out what
// is that faint, along each row and then each column. A step of the shade is a
// step on screen, so the edge of a shadow stands out by the same measure all over.
const FLOOR_EVEN = 12;
// Whether something stands before the floor. Even haze covers a little of every
// pixel, but the floor behind it is as smooth as without, and what the haze adds
// is smooth as well. The depth beside the guide is of the nearest surface.
fn stands(i: u32) -> bool { return ebuf[i].w > 0. && (Q.dims.w == 0u || bgsum[i].w > 0.); }
const FLOOR_FAINT = .012;
fn filtered_shade(i: u32) -> f32 {
  let dim = floor_share(accum[i].w).dim;
  let whole = inv_neutral(decode_srgb(clamp(Q.backdrop.xyz, vec3f(0.), vec3f(1.))));
  return dot(aov[i].xyz, vec3f(1.)) / max(dot(whole, vec3f(1.)) * dim, 1e-6);
}
fn floor_shade(at: vec2i) -> f32 {
  // The filter sees nothing past the frame and errs on its last two pixels: go
  // on from those further in as they do.
  let inside = min(clamp(at, vec2i(2), max(vec2i(Q.dims.xy) - 3, vec2i(2))), vec2i(Q.dims.xy) - 1);
  let own = u32(at.y) * Q.dims.x + u32(at.x);
  let k = u32(inside.y) * Q.dims.x + u32(inside.x);
  if (k == own || stands(k) || Q.dims.w != 0u) { return filtered_shade(own); }
  let further = clamp(inside - 2 * (at - inside), vec2i(0), vec2i(Q.dims.xy) - 1);
  let j = u32(further.y) * Q.dims.x + u32(further.x);
  let shade = filtered_shade(k);
  if (stands(j)) { return shade; }
  return max(shade + .5 * (shade - filtered_shade(j)), 0.);
}
// The filter draws the edge of a soft shadow a little too early or too late, the
// same in every frame. The rays around a point tell its shade almost exactly, for
// they share one even set (floor_pixel_point() in trace.wgsl): give back what the
// filter changed on average among those that ended up alike.
const FLOOR_ALIKE = .06;
const FLOOR_LUCK = 1.;
fn floor_change(at: vec2i, across: bool) -> vec2f {
  let i = u32(at.y) * Q.dims.x + u32(at.x);
  if (!across) { return unpack2x16float(bitcast<u32>(accum[i].z)).yx; }
  // Haze adds its own light to what is clean, and more of it from pixel to pixel:
  // go by the shade alone, and by the clean picture only for what is alike.
  if (Q.dims.w != 0u) { return vec2f(floor_share(accum[i].w).light, 0.); }
  let change = floor_share(accum[i].w).light - floor_shade(at);
  return vec2f(change, change * change);
}
// How far apart two shades look. Lighter than the backdrop is all the same, except
// for haze: before a dark one its light alone is many times that.
fn shade_apart(a: f32, b: f32) -> f32 {
  if (Q.dims.w != 0u) { return (a - b) / max(max(a, b), 1.); }
  return min(a, 1.) - min(b, 1.);
}
// The shade, the change, and by how much that may be off, squared.
fn floor_step(p: vec2i, across: bool) -> vec3f {
  let i = u32(p.y) * Q.dims.x + u32(p.x);
  var own = accum[i].x;
  if (across) { own = floor_shade(p); }
  // Shade falls off evenly past where an average ends: at the frame, beside what
  // stands there, where a shadow runs out. So fit a line, not a level.
  var sum = vec2f(own, 0.);
  var total = vec3f(1., 0., 0.);
  var changed = floor_change(p, across);
  var among = 1.;
  var aside = vec3f(0.);
  let axis = select(vec2i(0, 1), vec2i(1, 0), across);
  for (var side = -1; side <= 1; side += 2) {
    for (var d = 1; d <= FLOOR_EVEN; d++) {
      let q = p + axis * d * side;
      if (any(q < vec2i(0)) || any(q >= vec2i(Q.dims.xy))) { break; }
      let k = u32(q.y) * Q.dims.x + u32(q.x);
      if (stands(k)) { break; }
      var there = accum[k].x;
      if (across) { there = floor_shade(q); }
      let apart = shade_apart(there, own) / FLOOR_FAINT;
      let weight = f32(FLOOR_EVEN + 1 - d) / f32(FLOOR_EVEN + 1) * exp(-.5 * apart * apart);
      let off = f32(d * side);
      sum += weight * there * vec2f(1., off);
      total += weight * vec3f(1., off, off * off);
      let like = f32(FLOOR_EVEN + 1 - d) * exp(-.5 * pow(shade_apart(there, own) / FLOOR_ALIKE, 2.)) / f32(FLOOR_EVEN + 1);
      let change = floor_change(q, across);
      changed += vec2f(like, like * like) * change;
      aside += like * off * vec3f(1., off, change.x);
      among += like;
    }
  }
  let middle = total.y / total.x;
  let slope = (sum.y - middle * sum.x) / (total.z - middle * total.y + 4.);
  let level = sum.x / total.x - slope * middle;
  if (Q.dims.w != 0u) {
    let center = aside.x / among;
    let lean = (aside.z - center * changed.x) / (aside.y - center * aside.x + 4.);
    return vec3f(level, changed.x / among - lean * center, 0.);
  }
  return vec3f(level, changed / vec2f(among, among * among));
}

// Both read the filter's output as aov, and keep the shade beside the film's
// spare channel, in place of a film that is no longer needed.
@compute @workgroup_size(8, 8)
fn floor_even_h(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let i = g.y * Q.dims.x + g.x;
  if (!stands(i)) {
    let row = floor_step(vec2i(g.xy), true);
    accum[i].x = row.x;
    accum[i].z = bitcast<f32>(pack2x16float(row.zy));
  }
}

@compute @workgroup_size(8, 8)
fn floor_even_v(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let i = g.y * Q.dims.x + g.x;
  if (!stands(i)) {
    let column = floor_step(vec2i(g.xy), false);
    accum[i].y = max(column.x + column.y * max(1. - FLOOR_LUCK * column.z / max(column.y * column.y, 1e-12), 0.), 0.);
    if (Q.dims.w != 0u) { accum[i].y = clamp(column.y, 0., max(1. - ebuf[i].w, 0.)); }
  }
}

// The filter copies its guides, so what a handful of lens samples leaves in
// them shows as mottling and dotted edges. Nothing here is finer than the blur.
fn dof_aux_radius(blur: f32) -> i32 { return clamp(i32(blur * 1.5), 1, 12); }
// Blur in front of the focus also covers sharp pixels that happened to meet
// none of it. Leave those out, and the guide ends in a ragged step where its
// colour fades. So let that blur run out over as many pixels as it is wide.
// It is kept as a negative number. Where it fades, its few hits lie pixels
// apart: hold it level over the gaps, or a dot of the guide marks each hit.
const DOF_FAR: i32 = 12;
fn dof_in_front(i: u32) -> f32 {
  let blur = gbuf[i].w;
  if (blur <= 1.25 || Q.exposure.z <= 0.) { return blur; }
  let depth = bgsum[i].w;
  return select(blur, -blur, depth > 0. && depth < Q.exposure.z);
}
// The blurs of a workgroup's 8 rows (or columns), and of DOF_FAR to each side.
var<workgroup> row: array<f32, 256>;
var<workgroup> row_front: atomic<u32>;
fn dof_near(lid: vec3u, vertical: bool, d: i32) -> f32 {
  let along = select(lid.x, lid.y, vertical);
  let line = select(lid.y, lid.x, vertical);
  return row[line * 32u + u32(i32(along) + DOF_FAR + d)];
}
fn dof_spread(own: f32, lid: vec3u, vertical: bool) -> f32 {
  if (atomicLoad(&row_front) == 0u) { return own; }
  var front = -abs(own);
  for (var d = -DOF_FAR; d <= DOF_FAR; d++) {
    // More than 8 smooths no wider, and has run out DOF_FAR away.
    let there = max(dof_near(lid, vertical, d), -8.);
    if (there < -1.25) { front = min(front, there + max(f32(abs(d)) - min(-.75 * there, 4.), 0.)); }
  }
  return select(own, front, front < -abs(own));
}

// Whether the rays of two pixels may have come to these by chance: the mean of
// so many of anything from 0 to 1 is off by no more. See cover_sum().
fn dof_alike(a: vec3f, b: vec3f) -> f32 {
  if (Q.exposure.y <= 0.) { return 1.; }
  // A normal's parts go from -1.
  let part = select(1., .5, (Q.dims.z & 1u) != 0u);
  let mean = clamp(.5 * part * (a + b) + 1. - part, vec3f(0.), vec3f(1.));
  let apart = part * part * (a - b) * (a - b) / (Q.exposure.y * (mean * (1. - mean) + .01));
  return exp(-.5 * max(apart.x, max(apart.y, apart.z)));
}

// Horizontal separable DoF-aware aux smooth: reads ONLY bgsum/gbuf, writes ONLY accum (scratch).
@compute @workgroup_size(8, 8)
fn smooth_dof_aux_h(@builtin(global_invocation_id) g: vec3u, @builtin(workgroup_id) here: vec3u,
                    @builtin(local_invocation_id) lid: vec3u, @builtin(local_invocation_index) lane: u32) {
  for (var k = lane; k < 256u; k += 64u) {
    let at = clamp(vec2i(here.xy * 8u + vec2u(k % 32u, k / 32u)) - vec2i(DOF_FAR, 0), vec2i(0), vec2i(Q.dims.xy) - 1);
    row[k] = dof_in_front(u32(at.y) * Q.dims.x + u32(at.x));
    if (row[k] < -1.25) { atomicStore(&row_front, 1u); }
  }
  workgroupBarrier();
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let w = i32(Q.dims.x);
  let x = i32(g.x);
  let y = i32(g.y);
  let idx = u32(y * w + x);
  let is_normal = (Q.dims.z & 1u) != 0u;
  let b0 = dof_spread(dof_near(lid, false, 0), lid, false);
  let own = select(bgsum[idx].xyz, gbuf[idx].xyz, is_normal);
  if (abs(b0) <= 1.25) {
    if (is_normal) {
      accum[idx] = vec4f(gbuf[idx].xyz, b0);
    } else {
      accum[idx] = vec4f(bgsum[idx].xyz, b0);
    }
    return;
  }
  let radius = dof_aux_radius(abs(b0));
  let inv_2s2 = 1.0 / (2.0 * f32(radius) * f32(radius) * 0.25);
  var sum = vec3f(0.0);
  var wsum = 0.0;
  for (var d = -radius; d <= radius; d++) {
    let nx = clamp(x + d, 0, w - 1);
    let nidx = u32(y * w + nx);
    let nb = abs(dof_near(lid, false, d));
    let ws = exp(-f32(d * d) * inv_2s2);
    let wd = select(smoothstep(0.6, 1.5, nb), 1.0, d == 0 || b0 < 0.);
    let wt = ws * wd;
    var val = vec3f(0.0);
    if (is_normal) {
      val = gbuf[nidx].xyz;
    } else {
      val = bgsum[nidx].xyz;
    }
    let kept = wt * dof_alike(val, own);
    sum += val * kept;
    wsum += kept;
  }
  accum[idx] = vec4f(sum / max(wsum, 1e-6), b0);
}

// Vertical separable DoF-aware aux smooth: reads ONLY accum (scratch), writes ONLY bgsum or gbuf.
@compute @workgroup_size(8, 8)
fn smooth_dof_aux_v(@builtin(global_invocation_id) g: vec3u, @builtin(workgroup_id) here: vec3u,
                    @builtin(local_invocation_id) lid: vec3u, @builtin(local_invocation_index) lane: u32) {
  for (var k = lane; k < 256u; k += 64u) {
    let at = clamp(vec2i(here.xy * 8u + vec2u(k / 32u, k % 32u)) - vec2i(0, DOF_FAR), vec2i(0), vec2i(Q.dims.xy) - 1);
    row[k] = accum[u32(at.y) * Q.dims.x + u32(at.x)].w;
    if (row[k] < -1.25) { atomicStore(&row_front, 1u); }
  }
  workgroupBarrier();
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let w = i32(Q.dims.x);
  let h = i32(Q.dims.y);
  let x = i32(g.x);
  let y = i32(g.y);
  let idx = u32(y * w + x);
  let is_normal = (Q.dims.z & 1u) != 0u;
  let center = accum[idx];
  let b0 = dof_spread(center.w, lid, true);
  if (abs(b0) <= 1.25) {
    if (is_normal) {
      gbuf[idx] = vec4f(center.xyz, gbuf[idx].w);
    } else {
      bgsum[idx] = vec4f(center.xyz, bgsum[idx].w);
    }
    return;
  }
  let radius = dof_aux_radius(abs(b0));
  let inv_2s2 = 1.0 / (2.0 * f32(radius) * f32(radius) * 0.25);
  var sum = vec3f(0.0);
  var wsum = 0.0;
  for (var d = -radius; d <= radius; d++) {
    let ny = clamp(y + d, 0, h - 1);
    let nidx = u32(ny * w + x);
    let tap = accum[nidx];
    let ws = exp(-f32(d * d) * inv_2s2);
    let wd = select(smoothstep(0.6, 1.5, abs(dof_near(lid, true, d))), 1.0, d == 0 || b0 < 0.);
    let wt = ws * wd;
    let kept = wt * dof_alike(tap.xyz, center.xyz);
    sum += tap.xyz * kept;
    wsum += kept;
  }
  let avg = sum / max(wsum, 1e-6);
  if (is_normal) {
    gbuf[idx] = vec4f(safe_normalize(avg), gbuf[idx].w);
  } else {
    bgsum[idx] = vec4f(clamp(avg, vec3f(0.0), vec3f(1.0)), bgsum[idx].w);
  }
}
"#;

fn cname(s: &str) -> CString {
    CString::new(s).unwrap()
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LayeredParams {
    dims: [u32; 4],
    params: [f32; 4],
}

const LAYERED_OIDN_WGSL: &str = r#"
struct LayeredParams {
  dims: vec4u,
  params: vec4f,
}
@group(0) @binding(0) var<uniform> L: LayeredParams;
@group(0) @binding(1) var<storage, read_write> display0: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> display1: array<vec4f>;
@group(0) @binding(3) var<storage, read> aov: array<vec4f>;
@group(0) @binding(4) var<storage, read_write> oidn_color: array<vec4f>;
@group(0) @binding(5) var<storage, read_write> oidn_albedo: array<vec4f>;
@group(0) @binding(6) var<storage, read_write> oidn_normal: array<vec4f>;
@group(0) @binding(7) var<storage, read_write> oidn_output: array<vec4f>;
@group(0) @binding(8) var<storage, read_write> flags: array<atomic<u32>, 16>;

fn check_rgb(rgb: vec3f) {
  if (any((bitcast<vec3u>(rgb) & vec3u(0x7f800000u)) == vec3u(0x7f800000u))) {
    atomicStore(&flags[2], 1u);
  }
}

fn guide_albedo(ga: vec4f, gn: vec4f) -> vec3f {
  var alb = ga.xyz * ga.w;
  if (ga.w == 0.0 && gn.y > 0.9) {
    alb = vec3f(L.params.x);
  }
  return alb;
}

@compute @workgroup_size(8, 8)
fn layered_prepare(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= L.dims.x || g.y >= L.dims.y) { return; }
  let i = g.y * L.dims.x + g.x;
  let ga = aov[2u * i];
  let gn = aov[2u * i + 1u];
  let alb = guide_albedo(ga, gn);
  let first_alb = guide_albedo(aov[0], aov[1]);
  let first_gn = aov[1];
  let color = display0[i];
  check_rgb(color.xyz);
  check_rgb(vec3f(color.w));
  let first = display0[0];
  if (any(color.xyz != first.xyz) && atomicLoad(&flags[0]) == 0u) { atomicStore(&flags[0], 1u); }
  if (color.w != first.w && atomicLoad(&flags[1]) == 0u) { atomicStore(&flags[1], 1u); }
  if (any(color.xyz != first.xyz)) {
    atomicMin(&flags[3], g.x);
    atomicMin(&flags[4], g.y);
    atomicMax(&flags[5], g.x);
    atomicMax(&flags[6], g.y);
  }
  if (color.w != first.w) {
    atomicMin(&flags[7], g.x);
    atomicMin(&flags[8], g.y);
    atomicMax(&flags[9], g.x);
    atomicMax(&flags[10], g.y);
  }
  if (any(alb != first_alb) || any(gn.xyz != first_gn.xyz)) {
    if (atomicLoad(&flags[11]) == 0u) { atomicStore(&flags[11], 1u); }
    atomicMin(&flags[12], g.x);
    atomicMin(&flags[13], g.y);
    atomicMax(&flags[14], g.x);
    atomicMax(&flags[15], g.y);
  }
  oidn_color[i] = color;
  oidn_albedo[i] = vec4f(alb, 0.0);
  oidn_normal[i] = gn;
}

@compute @workgroup_size(8, 8)
fn layered_stage_shade(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= L.dims.x || g.y >= L.dims.y) { return; }
  let i = g.y * L.dims.x + g.x;
  let shade = display0[i].w;
  var beauty = display0[i].xyz;
  let in_roi = g.x >= L.dims.z && g.x < (L.dims.z + u32(L.params.y))
            && g.y >= L.dims.w && g.y < (L.dims.w + u32(L.params.z));
  if (atomicLoad(&flags[0]) != 0u && in_roi) {
    beauty = oidn_output[i].xyz;
    check_rgb(beauty);
  }
  display1[i] = vec4f(beauty, shade);
  oidn_color[i] = vec4f(shade, shade, shade, 0.0);
}

@compute @workgroup_size(8, 8)
fn layered_merge(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= L.dims.x || g.y >= L.dims.y) { return; }
  let i = g.y * L.dims.x + g.x;
  let beauty = display1[i];
  var shade = beauty.w;
  let in_roi = g.x >= L.dims.z && g.x < (L.dims.z + u32(L.params.y))
            && g.y >= L.dims.w && g.y < (L.dims.w + u32(L.params.z));
  if (atomicLoad(&flags[1]) != 0u && in_roi) {
    let filtered = oidn_output[i].xyz;
    check_rgb(filtered);
    if (aov[2u * i].w > 0.0 || aov[2u * i + 1u].y > 0.0) {
      shade = filtered.x;
    }
  }
  display0[i] = vec4f(beauty.xyz, shade);
}

@compute @workgroup_size(8, 8)
fn layered_aux_down(@builtin(global_invocation_id) g: vec3u) {
  let w = L.dims.x;
  let bx = L.dims.z;
  let by = L.dims.w;
  let bw = u32(L.params.y);
  let bh = u32(L.params.z);
  let mode = u32(L.params.w);
  if (g.x >= bw || g.y >= bh) { return; }
  let src = (by + g.y) * w + (bx + g.x);
  let dst = g.y * bw + g.x;
  if (mode == 0u) {
    oidn_output[dst] = oidn_albedo[src];
    oidn_output[bw * bh + dst] = oidn_normal[src];
  } else if (mode == 1u) {
    oidn_output[dst] = oidn_albedo[src];
  } else {
    oidn_output[dst] = oidn_normal[src];
  }
}

@compute @workgroup_size(8, 8)
fn layered_aux_up(@builtin(global_invocation_id) g: vec3u) {
  let w = L.dims.x;
  let bx = L.dims.z;
  let by = L.dims.w;
  let bw = u32(L.params.y);
  let bh = u32(L.params.z);
  let mode = u32(L.params.w);
  if (g.x >= bw || g.y >= bh) { return; }
  let dst = (by + g.y) * w + (bx + g.x);
  let src = g.y * bw + g.x;
  if (mode == 0u) {
    oidn_albedo[dst] = oidn_output[src];
    oidn_normal[dst] = vec4f(oidn_output[bw * bh + src].xyz, oidn_normal[dst].w);
  } else if (mode == 1u) {
    oidn_albedo[dst] = oidn_output[src];
  } else {
    oidn_normal[dst] = vec4f(oidn_output[src].xyz, oidn_normal[dst].w);
  }
}
@compute @workgroup_size(8, 8)
fn layered_shade_down(@builtin(global_invocation_id) g: vec3u) {
  let w = L.dims.x;
  let h = L.dims.y;
  let hw = (w + 1u) / 2u;
  let hh = (h + 1u) / 2u;
  if (g.x >= hw || g.y >= hh) { return; }
  let x0 = min(g.x * 2u, w - 1u);
  let x1 = min(x0 + 1u, w - 1u);
  let y0 = min(g.y * 2u, h - 1u);
  let y1 = min(y0 + 1u, h - 1u);
  let i00 = y0 * w + x0;
  let i10 = y0 * w + x1;
  let i01 = y1 * w + x0;
  let i11 = y1 * w + x1;
  let s = 0.25 * (display0[i00].w + display0[i10].w + display0[i01].w + display0[i11].w);
  let alb = 0.25 * (oidn_albedo[i00].xyz + oidn_albedo[i10].xyz + oidn_albedo[i01].xyz + oidn_albedo[i11].xyz);
  let nsum = oidn_normal[i00].xyz + oidn_normal[i10].xyz + oidn_normal[i01].xyz + oidn_normal[i11].xyz;
  let nlen = length(nsum);
  let nrm = select(vec3f(0.0), nsum / nlen, nlen > 1e-6);
  let hi = g.y * hw + g.x;
  let n_half = hw * hh;
  oidn_color[hi] = vec4f(s, s, s, 0.0);
  oidn_color[n_half + hi] = vec4f(alb, 0.0);
  oidn_color[2u * n_half + hi] = vec4f(nrm, 0.0);
}

@compute @workgroup_size(8, 8)
fn layered_shade_up(@builtin(global_invocation_id) g: vec3u) {
  let w = L.dims.x;
  let h = L.dims.y;
  if (g.x >= w || g.y >= h) { return; }
  let hw = (w + 1u) / 2u;
  let hh = (h + 1u) / 2u;
  let i = g.y * w + g.x;
  let beauty = display1[i];
  var shade = beauty.w;
  if (atomicLoad(&flags[1]) != 0u) {
    let fx = clamp((f32(g.x) + 0.5) * 0.5 - 0.5, 0.0, f32(hw - 1u));
    let fy = clamp((f32(g.y) + 0.5) * 0.5 - 0.5, 0.0, f32(hh - 1u));
    let x0 = u32(floor(fx));
    let y0 = u32(floor(fy));
    let x1 = min(x0 + 1u, hw - 1u);
    let y1 = min(y0 + 1u, hh - 1u);
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let s00 = oidn_output[y0 * hw + x0].x;
    let s10 = oidn_output[y0 * hw + x1].x;
    let s01 = oidn_output[y1 * hw + x0].x;
    let s11 = oidn_output[y1 * hw + x1].x;
    let s = mix(mix(s00, s10, tx), mix(s01, s11, tx), ty);
    check_rgb(vec3f(s));
    if (aov[2u * i].w > 0.0 || aov[2u * i + 1u].y > 0.0) {
      shade = s;
    }
  }
  display0[i] = vec4f(beauty.xyz, shade);
}
"#;

struct LayeredOidn {
    albedo: Filter,
    normal: Filter,
    beauty: Filter,
    shade: Filter,
    wgpu_buffers: [Option<wgpu::Buffer>; 4],
    mtl_buffers: [Option<SharedMetalBuffer>; 4],
    oidn_buffers: [Buffer; 4],
    size: (u32, u32),
    beauty_cfg: std::cell::Cell<Option<((u32, u32, u32, u32), i32, bool)>>,
    shade_cfg: std::cell::Cell<Option<((u32, u32, u32, u32), i32, bool)>>,
    aux_cfg: std::cell::Cell<Option<((u32, u32, u32, u32), i32)>>,
    pipelines: [wgpu::ComputePipeline; 7],
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    status: wgpu::Buffer,
}

impl LayeredOidn {
    fn release_buffers(&mut self, device: Device) {
        let has_any = self.oidn_buffers.iter().any(|b| !b.is_null())
            || self.mtl_buffers.iter().any(Option::is_some);
        if has_any && !device.is_null() {
            unsafe {
                denoise::studioSyncDenoise(device);
                for f in [self.beauty, self.shade] {
                    if !f.is_null() {
                        for name in [c"color", c"albedo", c"normal", c"output"] {
                            denoise::studioUnsetDenoiseImage(f, name.as_ptr());
                        }
                    }
                }
                if !self.albedo.is_null() {
                    for name in [c"albedo", c"output"] {
                        denoise::studioUnsetDenoiseImage(self.albedo, name.as_ptr());
                    }
                }
                if !self.normal.is_null() {
                    for name in [c"normal", c"output"] {
                        denoise::studioUnsetDenoiseImage(self.normal, name.as_ptr());
                    }
                }
            }
        }
        for b in &mut self.oidn_buffers {
            if !b.is_null() {
                unsafe { denoise::studioReleaseDenoiseBuffer(*b) };
                *b = std::ptr::null_mut();
            }
        }
        self.wgpu_buffers = std::array::from_fn(|_| None);
        self.mtl_buffers = std::array::from_fn(|_| None);
        self.size = (0, 0);
        self.beauty_cfg.set(None);
        self.shade_cfg.set(None);
        self.aux_cfg.set(None);
    }

    fn release_all(mut self, device: Device) {
        self.release_buffers(device);
        unsafe {
            for f in [self.beauty, self.shade, self.albedo, self.normal] {
                if !f.is_null() {
                    denoise::studioReleaseDenoiseFilter(f);
                }
            }
        }
    }
}

const OIDN_FRAME_RING: usize = 3;

pub(super) struct ZeroCopyOidn {
    device: Device,
    filter: Filter,
    albedo_filter: Filter,
    normal_filter: Filter,
    // Hold all four Metal planes, including the distinct output, so they stay
    // alive until after oidnSyncDevice + oidnReleaseBuffer on drop/resize.
    mtl_buffers: [Option<SharedMetalBuffer>; 4],
    oidn_buffers: [Buffer; 4],
    output: Option<wgpu::Buffer>,
    bound_ptrs: [*mut c_void; 3],
    bound_size: (u32, u32),
    bound_quality: i32,
    bound_clean_aux: Option<bool>,
    steady_glow: wgpu::ComputePipeline,
    pack: wgpu::ComputePipeline,
    prepare: wgpu::ComputePipeline,
    smooth_dof_aux_h: wgpu::ComputePipeline,
    smooth_dof_aux_v: wgpu::ComputePipeline,
    /// `cover_tiles`, `cover_empty`, `cover_h`, `cover_v`, `cover_unmark`, in this order.
    cover: [wgpu::ComputePipeline; 5],
    /// `floor_h`, `floor_v` before the filter, `floor_even_h`, `floor_even_v` after,
    /// then `floor_behind` and `floor_back`, which belong before it with a lens.
    floor: [wgpu::ComputePipeline; 6],
    prepare_layout: wgpu::BindGroupLayout,
    /// refine.wgsl: `gather`, `choose`, `fill`, `collect`, `finish`, `mark`, and the tiles counted.
    refine: [wgpu::ComputePipeline; 6],
    /// In place of all of those: see `forget_doubt`.
    forget: wgpu::ComputePipeline,
    refine_layout: wgpu::BindGroupLayout,
    pub(super) refine_args: wgpu::Buffer,
    prepare_params: wgpu::Buffer,
    pack_layout: wgpu::BindGroupLayout,
    pack_params: wgpu::Buffer,
    pack_groups: [Option<wgpu::BindGroup>; OIDN_FRAME_RING],
    frame_images: [Option<wgpu::Texture>; OIDN_FRAME_RING],
    frame_slot: usize,
    pub(super) temporal: ExportTemporal,
    split: Option<wgpu::RenderPipeline>,
    layered: Option<LayeredOidn>,
}

// SAFETY: Exclusive access through &mut Renderer.
unsafe impl Send for ZeroCopyOidn {}

impl Drop for ZeroCopyOidn {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                denoise::studioSyncDenoise(self.device);
            }
            if let Some(layered) = self.layered.take() {
                layered.release_all(self.device);
            }
            if !self.filter.is_null() {
                denoise::studioReleaseDenoiseFilter(self.filter);
            }
            if !self.albedo_filter.is_null() {
                denoise::studioReleaseDenoiseFilter(self.albedo_filter);
            }
            if !self.normal_filter.is_null() {
                denoise::studioReleaseDenoiseFilter(self.normal_filter);
            }
            for b in &mut self.oidn_buffers {
                if !b.is_null() {
                    denoise::studioReleaseDenoiseBuffer(*b);
                    *b = std::ptr::null_mut();
                }
            }
            self.mtl_buffers = std::array::from_fn(|_| None);
            if !self.device.is_null() {
                denoise::studioReleaseDenoiseDevice(self.device);
            }
        }
    }
}

impl ZeroCopyOidn {
    pub(super) fn device(&self) -> Device {
        self.device
    }

    pub(super) fn check_device(device: Device) -> Result<(), String> {
        denoise::check(device)
    }

    fn new(r: &Renderer) -> Result<Self, String> {
        let queue_hal = unsafe { r.queue.as_hal::<wgpu::hal::api::Metal>() }
            .ok_or("Zero-copy OIDN requires Metal queue")?;
        let raw_queue: *mut c_void = (queue_hal.as_raw() as *const _ as *mut c_void).cast();
        drop(queue_hal);
        let device = denoise::device(raw_queue)?;
        let filter = unsafe { denoise::studioNewDenoiseFilter(device, false) };
        if filter.is_null() {
            unsafe {
                denoise::studioReleaseDenoiseDevice(device);
            }
            return Err("OIDN RT filter unavailable on Metal".into());
        }
        if let Err(e) = Self::check_device(device) {
            unsafe {
                denoise::studioReleaseDenoiseFilter(filter);
                denoise::studioReleaseDenoiseDevice(device);
            }
            return Err(e);
        }
        let albedo_filter = std::ptr::null_mut();
        let normal_filter = std::ptr::null_mut();

        let pack_layout = r.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oidn zero-copy pack layout"),
            entries: &[
                uniform(0),
                storage(1, true),
                storage(2, true),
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
                storage(5, false),
                storage(6, true),
                storage(7, true),
            ],
        });
        let module = r.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oidn-pack"),
            source: wgpu::ShaderSource::Wgsl(concat!(
                include_str!("../shaders/oidn-pack.wgsl"),
                include_str!("../shaders/inverse-tone.wgsl"),
                include_str!("../shaders/floor-share.wgsl"),
            ).into()),
        });
        let pipeline_layout = r.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oidn-pack layout"),
            bind_group_layouts: &[Some(&pack_layout)],
            immediate_size: 0,
        });
        let steady_glow = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("steady glow"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("steady_glow"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pack = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("oidn-pack"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pack_params = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("oidn-pack params"),
            size: std::mem::size_of::<Pack>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let prepare_layout = r.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oidn adaptive prepare layout"),
            entries: &[
                uniform(0),
                storage(1, false),
                storage(2, false),
                storage(3, false),
                storage(4, false),
                storage(5, true),
            ],
        });
        let prepare_module = r.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oidn-adaptive-prepare"),
            source: wgpu::ShaderSource::Wgsl([
                OIDN_ADAPTIVE_PREPARE_WGSL,
                include_str!("../shaders/inverse-tone.wgsl"),
                include_str!("../shaders/floor-share.wgsl"),
            ].concat().into()),
        });
        let prepare_pl = r.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oidn adaptive prepare layout"),
            bind_group_layouts: &[Some(&prepare_layout)],
            immediate_size: 0,
        });
        let prepare = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("oidn-adaptive-prepare"),
            layout: Some(&prepare_pl),
            module: &prepare_module,
            entry_point: Some("prepare_adaptive"),
            compilation_options: Default::default(),
            cache: None,
        });
        let smooth_dof_aux_h = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("oidn-smooth-dof-aux-h"),
            layout: Some(&prepare_pl),
            module: &prepare_module,
            entry_point: Some("smooth_dof_aux_h"),
            compilation_options: Default::default(),
            cache: None,
        });
        let smooth_dof_aux_v = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("oidn-smooth-dof-aux-v"),
            layout: Some(&prepare_pl),
            module: &prepare_module,
            entry_point: Some("smooth_dof_aux_v"),
            compilation_options: Default::default(),
            cache: None,
        });
        let film_pipeline = |entry| {
            r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&prepare_pl),
                module: &prepare_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let cover = ["cover_tiles", "cover_empty", "cover_h", "cover_v", "cover_unmark"].map(film_pipeline);
        let floor = ["floor_h", "floor_v", "floor_even_h", "floor_even_v", "floor_behind", "floor_back"].map(film_pipeline);
        let refine_module = r.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("refine"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/refine.wgsl").into()),
        });
        let refine_layout = r.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("refine layout"),
            entries: &[
                uniform(0),
                storage(1, false),
                storage(2, false),
                storage(3, false),
                storage(4, false),
                storage(5, true),
            ],
        });
        let refine_pl = r.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("refine layout"),
            bind_group_layouts: &[Some(&refine_layout)],
            immediate_size: 0,
        });
        let refine_args = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refine tiles"),
            size: 32,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let [refine @ .., forget] = ["gather", "choose", "fill", "collect", "finish", "mark", "forget"].map(|entry| {
            r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("refine"),
                layout: Some(&refine_pl),
                module: &refine_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let temporal_layout = r.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oidn temporal layout"),
            entries: &[
                uniform(0),
                storage(1, false),
                storage(2, true),
                storage(3, true),
                storage(4, true),
                storage(5, true),
                storage(6, false),
                storage(7, false),
            ],
        });
        let temporal_module = r.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oidn-temporal"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/oidn-temporal.wgsl").into()),
        });
        let temporal_pl = r.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oidn temporal layout"),
            bind_group_layouts: &[Some(&temporal_layout)],
            immediate_size: 0,
        });
        let temporal_pipeline = |entry: &str| {
            r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("oidn-temporal"),
                layout: Some(&temporal_pl),
                module: &temporal_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let motion = r.hardware_rt.then(|| {
            let layout = r.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("oidn motion layout"),
                entries: &[
                    uniform(0),
                    storage(1, true),
                    storage(2, true),
                    storage(3, true),
                    storage(4, false),
                    wgpu::BindGroupLayoutEntry {
                        binding: 5,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::AccelerationStructure { vertex_return: false },
                        count: None,
                    },
                ],
            });
            let module = r.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("oidn-motion"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/oidn-motion.wgsl").into()),
            });
            let pl = r.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("oidn motion layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("oidn-motion"),
                layout: Some(&pl),
                module: &module,
                entry_point: Some("motion"),
                compilation_options: Default::default(),
                cache: None,
            });
            (pipeline, layout)
        });
        let temporal = ExportTemporal {
            motion,
            energy: ["energy_sum", "energy_gain", "energy_apply"].map(temporal_pipeline),
            tiles: None,
            spike: ["spike_find", "spike_apply"].map(temporal_pipeline),
            reproject: temporal_pipeline("reproject"),
            change: ["change_sum", "change_trust"].map(temporal_pipeline),
            blend: temporal_pipeline("blend"),
            apply: temporal_pipeline("apply"),
            layout: temporal_layout,
            params: r.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("oidn temporal params"),
                size: std::mem::size_of::<TemporalParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            history: None,
            size: (0, 0),
            previous_camera: None,
            previous_worlds: Vec::new(),
        };
        let prepare_params = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("oidn adaptive prepare params"),
            size: std::mem::size_of::<AdaptivePrepare>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            device,
            filter,
            albedo_filter,
            normal_filter,
            mtl_buffers: std::array::from_fn(|_| None),
            oidn_buffers: [std::ptr::null_mut(); 4],
            output: None,
            bound_ptrs: [std::ptr::null_mut(); 3],
            bound_size: (0, 0),
            bound_quality: -1,
            bound_clean_aux: None,
            steady_glow,
            pack,
            prepare,
            smooth_dof_aux_h,
            smooth_dof_aux_v,
            cover,
            floor,
            prepare_layout,
            refine,
            forget,
            refine_layout,
            refine_args,
            prepare_params,
            pack_layout,
            pack_params,
            pack_groups: std::array::from_fn(|_| None),
            frame_images: std::array::from_fn(|_| None),
            frame_slot: OIDN_FRAME_RING - 1,
            temporal,
            split: None,
            layered: None,
        })
    }

    /// The filtered picture of the last frame.
    pub(super) fn output(&self) -> &wgpu::Buffer {
        self.output.as_ref().unwrap()
    }

    fn make_frame_image(device: &wgpu::Device, w: u32, h: u32) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oidn zero-copy frame"),
            size: wgpu::Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    pub(super) fn unbind_shared_buffers(&mut self) {
        let has_any = self.oidn_buffers.iter().any(|b| !b.is_null())
            || self.mtl_buffers.iter().any(Option::is_some);
        if has_any && !self.device.is_null() {
            unsafe {
                denoise::studioSyncDenoise(self.device);
                for name in [c"color", c"albedo", c"normal", c"output"] {
                    denoise::studioUnsetDenoiseImage(self.filter, name.as_ptr());
                }
                if !self.albedo_filter.is_null() {
                    for name in [c"albedo", c"output"] {
                        denoise::studioUnsetDenoiseImage(self.albedo_filter, name.as_ptr());
                    }
                }
                if !self.normal_filter.is_null() {
                    for name in [c"normal", c"output"] {
                        denoise::studioUnsetDenoiseImage(self.normal_filter, name.as_ptr());
                    }
                }
            }
        }
        for b in &mut self.oidn_buffers {
            if !b.is_null() {
                unsafe { denoise::studioReleaseDenoiseBuffer(*b) };
                *b = std::ptr::null_mut();
            }
        }
        self.mtl_buffers = std::array::from_fn(|_| None);
        self.bound_ptrs = [std::ptr::null_mut(); 3];
        self.output = None;
        self.bound_size = (0, 0);
        self.bound_clean_aux = None;
        self.release_transient();
    }

    /// Filters the bound film, its guides first with `neural_guides`, and waits.
    /// A picture that can be dropped is asked about all along.
    fn filter_native(&self, neural_guides: bool, cancelled: Option<&dyn Fn() -> bool>) -> Result<(), String> {
        unsafe extern "C" fn goes_on(user: *mut c_void, _: f64) -> bool {
            // SAFETY: Set below for as long as `cancelled` is borrowed there.
            let cancelled = unsafe { &*user.cast::<&dyn Fn() -> bool>() };
            !cancelled()
        }
        let guides = [self.albedo_filter, self.normal_filter];
        let guides = guides.into_iter().filter(|_| neural_guides && !guides.contains(&std::ptr::null_mut()));
        for filter in guides.chain([self.filter]) {
            // SAFETY: The filters are bound, and the monitor goes before `cancelled`.
            unsafe {
                if let Some(cancelled) = &cancelled {
                    denoise::studioSetDenoiseMonitor(filter, Some(goes_on), std::ptr::from_ref(cancelled).cast_mut().cast());
                }
                denoise::studioExecuteDenoise(filter);
                if cancelled.is_some() {
                    denoise::studioSyncDenoise(self.device);
                    denoise::studioSetDenoiseMonitor(filter, None, std::ptr::null_mut());
                }
            }
            if cancelled.is_some_and(|c| c()) {
                let _ = Self::check_device(self.device);
                return Err(crate::SUPERSEDED.into());
            }
        }
        // SAFETY: The device lives as long as `self`.
        unsafe { denoise::studioSyncDenoise(self.device) };
        Self::check_device(self.device)
    }

    pub(super) fn invalidate_pack_groups(&mut self) {
        self.pack_groups = std::array::from_fn(|_| None);
    }

    fn ensure_bound(
        &mut self,
        w: u32,
        h: u32,
        quality: i32,
        clean_aux: bool,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        shared: &[Option<SharedMetalBuffer>; 3],
    ) -> Result<(), String> {
        let bufs = [
            shared[0].as_ref().ok_or("Missing shared Metal accum buffer")?,
            shared[1].as_ref().ok_or("Missing shared Metal bgsum buffer")?,
            shared[2].as_ref().ok_or("Missing shared Metal gbuf buffer")?,
        ];
        let ptrs = [bufs[0].as_raw(), bufs[1].as_raw(), bufs[2].as_raw()];
        let bufs_changed = self.bound_size != (w, h) || self.bound_ptrs != ptrs;
        if bufs_changed {
            self.unbind_shared_buffers();
            // Keep the path tracer's unfiltered accumulation available for
            // diagnostics and progressive rendering after this frame.
            let (output, handle) = create_shared_buffer(
                device, queue, "OIDN result", u64::from(w) * u64::from(h) * 16,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            );
            let handle = handle.ok_or("Missing shared Metal output buffer")?;
            self.output = Some(output);
            for (i, buf) in bufs.into_iter().chain([&handle]).enumerate() {
                let obuf = unsafe { denoise::studioNewDenoiseBuffer(self.device, buf.as_raw()) };
                if obuf.is_null() {
                    self.unbind_shared_buffers();
                    Self::check_device(self.device)?;
                    return Err("oidnNewSharedBufferFromMetal returned null".into());
                }
                self.mtl_buffers[i] = Some(buf.clone());
                self.oidn_buffers[i] = obuf;
            }
            self.bound_ptrs = ptrs;
        }
        let config_changed = self.bound_quality != quality || self.bound_clean_aux != Some(clean_aux);
        let stride = 16usize;
        let row = (w as usize) * stride;
        if bufs_changed || config_changed {
            let bindings = [
                ("color", self.oidn_buffers[0]),
                ("albedo", self.oidn_buffers[1]),
                ("normal", self.oidn_buffers[2]),
                ("output", self.oidn_buffers[3]),
            ];
            for (name, buf) in bindings {
                unsafe {
                    denoise::studioSetDenoiseImage(
                        self.filter,
                        cname(name).as_ptr(),
                        buf,
                        w as usize,
                        h as usize,
                        0,
                        stride,
                        row,
                    );
                }
            }
            unsafe {
                // On Quality::High stills (!clean_aux && quality >= 6), run OIDN's
                // neural albedo/normal prefilters in-place. On Quality::Balanced
                // video frames (quality < 6), release any idle neural aux filters
                // (~800 MB GPU RAM) and use our <0.5 ms GPU DoF-aware aux smooth
                // pass before beauty denoising with cleanAux=true.
                let use_neural_aux = !clean_aux && quality >= 6;
                if use_neural_aux {
                    if self.albedo_filter.is_null() {
                        self.albedo_filter = denoise::studioNewDenoiseFilter(self.device, false);
                    }
                    if self.normal_filter.is_null() {
                        self.normal_filter = denoise::studioNewDenoiseFilter(self.device, false);
                    }
                    for (aux_filter, aux_name, aux_buf) in [
                        (self.albedo_filter, "albedo", self.oidn_buffers[1]),
                        (self.normal_filter, "normal", self.oidn_buffers[2]),
                    ] {
                        if !aux_filter.is_null() {
                            denoise::studioSetDenoiseImage(
                                aux_filter,
                                cname(aux_name).as_ptr(),
                                aux_buf,
                                w as usize,
                                h as usize,
                                0,
                                stride,
                                row,
                            );
                            denoise::studioSetDenoiseImage(
                                aux_filter,
                                cname("output").as_ptr(),
                                aux_buf,
                                w as usize,
                                h as usize,
                                0,
                                stride,
                                row,
                            );
                            denoise::commit(aux_filter, Work::Alone, 4, Some(64));
                        }
                    }
                } else if !self.albedo_filter.is_null() || !self.normal_filter.is_null() {
                    denoise::studioSyncDenoise(self.device);
                    if !self.albedo_filter.is_null() {
                        denoise::studioReleaseDenoiseFilter(self.albedo_filter);
                        self.albedo_filter = std::ptr::null_mut();
                    }
                    if !self.normal_filter.is_null() {
                        denoise::studioReleaseDenoiseFilter(self.normal_filter);
                        self.normal_filter = std::ptr::null_mut();
                    }
                }
                let high_res = u64::from(w) * u64::from(h) > 2_500_000;
                let max_mem = if use_neural_aux || high_res { 128 } else { 256 };
                denoise::commit(self.filter, Work::Beauty(true), quality, Some(max_mem));
            }
            if let Err(error) = Self::check_device(self.device) {
                // A failed quality switch leaves the filter uncommitted even
                // if the next request asks for the previous quality again.
                self.unbind_shared_buffers();
                return Err(error);
            }
            self.bound_size = (w, h);
            self.bound_quality = quality;
            self.bound_clean_aux = Some(clean_aux);
        }
        Ok(())
    }

    fn ensure_layered(
        &mut self,
        w: u32,
        h: u32,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<(), String> {
        if self.layered.is_none() {
            let albedo = unsafe { denoise::studioNewDenoiseFilter(self.device, false) };
            let normal = unsafe { denoise::studioNewDenoiseFilter(self.device, false) };
            let beauty = unsafe { denoise::studioNewDenoiseFilter(self.device, false) };
            let shade = unsafe { denoise::studioNewDenoiseFilter(self.device, false) };
            let dev_err = Self::check_device(self.device).err();
            if albedo.is_null() || normal.is_null() || beauty.is_null() || shade.is_null() || dev_err.is_some() {
                unsafe {
                    for f in [beauty, shade, albedo, normal] {
                        if !f.is_null() {
                            denoise::studioReleaseDenoiseFilter(f);
                        }
                    }
                }
                return Err(dev_err.unwrap_or_else(|| "OIDN layered Metal filters unavailable".into()));
            }
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("oidn layered layout"),
                entries: &[
                    uniform(0),
                    storage(1, false),
                    storage(2, false),
                    storage(3, true),
                    storage(4, false),
                    storage(5, false),
                    storage(6, false),
                    storage(7, false),
                    storage(8, false),
                ],
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("oidn-layered"),
                source: wgpu::ShaderSource::Wgsl(LAYERED_OIDN_WGSL.into()),
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("oidn layered layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipelines = ["layered_prepare", "layered_stage_shade", "layered_merge", "layered_aux_down", "layered_aux_up", "layered_shade_down", "layered_shade_up"].map(|entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pl),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            });
            let params = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("oidn layered params"),
                size: std::mem::size_of::<LayeredParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let status = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("OIDN variation, bounds and validity flags"),
                size: 64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.layered = Some(LayeredOidn {
                status,
                albedo,
                normal,
                beauty,
                shade,
                wgpu_buffers: std::array::from_fn(|_| None),
                mtl_buffers: std::array::from_fn(|_| None),
                oidn_buffers: [std::ptr::null_mut(); 4],
                size: (0, 0),
                beauty_cfg: std::cell::Cell::new(None),
                shade_cfg: std::cell::Cell::new(None),
                aux_cfg: std::cell::Cell::new(None),
                pipelines,
                layout,
                params,
            });
        }
        let layered = self.layered.as_mut().unwrap();
        if layered.size == (w, h) && layered.oidn_buffers.iter().all(|b| !b.is_null()) {
            return Ok(());
        }
        layered.release_buffers(self.device);
        let bytes = u64::from(w) * u64::from(h) * 16;
        let labels = [
            "oidn layered color",
            "oidn layered albedo",
            "oidn layered normal",
            "oidn layered output",
        ];
        for (i, label) in labels.into_iter().enumerate() {
            let (buf, mtl) = create_shared_buffer(
                device,
                queue,
                label,
                bytes.max(16),
                wgpu::BufferUsages::STORAGE,
            );
            let Some(mtl) = mtl else {
                layered.release_buffers(self.device);
                return Err("Missing shared Metal layered OIDN buffer".into());
            };
            let obuf = unsafe { denoise::studioNewDenoiseBuffer(self.device, mtl.as_raw()) };
            if obuf.is_null() {
                layered.release_buffers(self.device);
                Self::check_device(self.device)?;
                return Err("oidnNewSharedBufferFromMetal returned null".into());
            }
            layered.wgpu_buffers[i] = Some(buf);
            layered.mtl_buffers[i] = Some(mtl);
            layered.oidn_buffers[i] = obuf;
        }
        if let Err(error) = Self::check_device(self.device) {
            layered.release_buffers(self.device);
            return Err(error);
        }
        layered.size = (w, h);
        Ok(())
    }

    /// Lets go of all that the next frame makes again. Its history is gone, so
    /// it starts a new shot.
    pub(super) fn rest(&mut self) {
        self.unbind_shared_buffers();
        self.temporal.release();
        denoise::release_idle(self.device);
    }

    pub(super) fn release_transient(&mut self) {
        if let Some(layered) = self.layered.take() {
            layered.release_all(self.device);
        }
        if self.frame_images.iter().all(Option::is_none)
            && self.pack_groups.iter().all(Option::is_none)
        {
            return;
        }
        self.frame_images = std::array::from_fn(|_| None);
        self.pack_groups = std::array::from_fn(|_| None);
    }

    /// Even out the light seen directly along the edges of what glows, into the
    /// spent albedo guide. The pack parameters must be written.
    fn even_glow(&self, enc: &mut wgpu::CommandEncoder, slot: usize, w: u32, h: u32) {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.steady_glow);
        pass.set_bind_group(0, self.pack_groups[slot].as_ref().unwrap(), &[]);
        pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
    }

    fn ensure_pack_slot(
        &mut self,
        device: &wgpu::Device,
        slot: usize,
        w: u32,
        h: u32,
        emission: &wgpu::Buffer,
        packed: &wgpu::Buffer,
        [scratch, film, normals]: [&wgpu::Buffer; 3],
    ) {
        if self.frame_images[slot].as_ref().is_none_or(|t| t.width() < w || t.height() < h) {
            self.frame_images[slot] = Some(Self::make_frame_image(device, w, h));
            self.pack_groups[slot] = None;
        }
        if self.pack_groups[slot].is_none() {
            let frame_view = self.frame_images[slot]
                .as_ref()
                .unwrap()
                .create_view(&Default::default());
            self.pack_groups[slot] = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("oidn zero-copy pack group"),
                layout: &self.pack_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.pack_params.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.output.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: emission.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: packed.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&frame_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: scratch.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry { binding: 6, resource: film.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 7, resource: normals.as_entire_binding() },
                ],
            }));
        }
    }
}

/// Policy for stream-compacted adaptive zero-copy Metal GPU OIDN stills.
#[derive(Clone, Copy, Debug)]
pub struct AdaptiveConfig {
    pub min_samples: u32,
    pub max_samples: u32,
    pub relative_error: f32,
    pub absolute_error: f32,
    /// Optional wall-clock tracing ceiling in ms (0 = run deterministically to
    /// convergence or `max_samples`).
    pub budget_ms: u64,
    /// When true (interactive Full Quality viewer), relaxes smooth-interior
    /// convergence thresholds for responsiveness; when false (offline stills),
    /// honors the exact authored relative/absolute thresholds without a floor.
    pub fast_adaptive: bool,
}

impl Default for AdaptiveConfig {
    fn default() -> Self {
        Self {
            min_samples: 8,
            max_samples: 128,
            relative_error: 0.09,
            absolute_error: 0.010,
            budget_ms: 0,
            fast_adaptive: false,
        }
    }
}

/// Which part of a native frame to render.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Whole,
    /// Only the rays, for one moment of an exposure.
    Trace,
    /// Everything after the rays.
    Filter,
}

impl Renderer {
    /// Returns true if native zero-copy Metal GPU OIDN is available on this Mac.
    pub fn has_zero_copy_oidn(&mut self) -> bool {
        if self.oidn_zc_failed || self.oidn_mtl.iter().any(Option::is_none) {
            return false;
        }
        match self.ensure_zero_copy_oidn() {
            Ok(()) => true,
            Err(error) => {
                eprintln!("Studio zero-copy Metal OIDN unavailable: {error}");
                false
            }
        }
    }

    fn ensure_zero_copy_oidn(&mut self) -> Result<(), String> {
        if self.oidn_zc_failed {
            return Err("Studio zero-copy Metal OIDN previously failed to initialize".into());
        }
        if self.oidn_zc.is_none() {
            self.oidn_zc = Some(ZeroCopyOidn::new(self).inspect_err(|_| self.oidn_zc_failed = true)?);
        }
        Ok(())
    }

    /// Native-resolution still. High-quality product shots use compact
    /// sampling and separate beauty and shadow denoising. Other requests
    /// retain inline adaptive sampling and zero-copy Metal GPU OIDN.
    pub fn render_instant_cycles(
        &mut self,
        sample_scale: u32,
        bounces: u32,
        quality: crate::oidn::Quality,
    ) -> Result<(Vec<u8>, f64), String> {
        if self.product_still(quality) && !self.adaptive_enabled
            && (1..=self.detail_samples.min(128)).contains(&sample_scale)
        {
            let start = Instant::now();
            let previous = (self.live, self.instant_neural, self.instant_cycles);
            (self.live, self.instant_neural, self.instant_cycles) = (false, false, false);
            self.trace_batches(
                self.detail_samples.min(128), bounces, true, 64, sample_scale, 0,
                &|| false, false, None, true,
            );
            self.ensure_post();
            self.ensure_aovs(true);
            let prepared = self.prepare_product_filter();
            self.wait();
            self.timings.trace_deferred = false;
            self.timings.trace_ms = start.elapsed().as_secs_f64() * 1000.;
            let resolved = prepared.and_then(|host| self.finish_product(host, true, &|| false));
            (self.live, self.instant_neural, self.instant_cycles) = previous;
            let pixels = resolved?;
            if std::env::var_os("STUDIO_IC_TIMINGS").is_some() {
                eprintln!("[IC_PRODUCT] {}", serde_json::json!(self.timings));
            }
            return Ok((pixels, start.elapsed().as_secs_f64() * 1000.));
        }
        let (bytes, _, ms) = self.render_instant_cycles_impl(sample_scale, bounces, quality, false, false, None, None, Stage::Whole)?;
        Ok((bytes, ms))
    }

    /// The product still of [`Self::render_instant_cycles`], filtered by a
    /// denoiser the caller supplies once the trace has finished. A program that
    /// renders one picture can compile that denoiser on another thread meanwhile.
    /// Returns `None`, having traced nothing, when this frame is no product still.
    pub fn render_product_still(
        &mut self, sample_scale: u32, bounces: u32,
        denoiser: impl FnOnce() -> Result<crate::oidn::Denoiser, String>,
    ) -> Option<Result<(Vec<u8>, f64), String>> {
        if !self.product_still(crate::oidn::Quality::High) || self.adaptive_enabled
            || !(1..=self.detail_samples.min(128)).contains(&sample_scale)
        {
            return None;
        }
        let start = Instant::now();
        let previous = (self.live, self.instant_neural, self.instant_cycles);
        (self.live, self.instant_neural, self.instant_cycles) = (false, false, false);
        self.trace_batches(
            self.detail_samples.min(128), bounces, true, 64, sample_scale, 0,
            &|| false, false, None, true,
        );
        self.ensure_post();
        self.ensure_aovs(true);
        self.wait();
        self.timings.trace_deferred = false;
        self.timings.trace_ms = start.elapsed().as_secs_f64() * 1000.;
        let pixels = denoiser().and_then(|d| self.resolve_product(&d, &|| false, true));
        (self.live, self.instant_neural, self.instant_cycles) = previous;
        Some(pixels.map(|p| (p, start.elapsed().as_secs_f64() * 1000.)))
    }

    fn product_still(&self, quality: crate::oidn::Quality) -> bool {
        matches!(quality, crate::oidn::Quality::High)
            && self.refine && self.uses_hardware_rt() && self.precompute_caustics
            && self.has_shadow_catcher() && self.backdrop[3] > 0.5
            && self.output_layer.is_none() && self.output_include_void
            && self.base.cam_pos[3] == 0. && !self.export_temporal && !self.quality_temporal
            && self.detail_samples >= 64
    }

    // The device and full-resolution High filters can be committed while
    // the last trace submission is running. Retain CPU selection and fallback.
    fn prepare_product_filter(&mut self) -> Result<Option<crate::oidn::Denoiser>, String> {
        if std::env::var("PM_STUDIO_OIDN_DEVICE").as_deref() != Ok("cpu")
            && self.ensure_zero_copy_oidn().is_ok()
        {
            let zc = self.oidn_zc.as_mut().unwrap();
            match zc.ensure_layered(self.width, self.height, &self.device, &self.queue) {
                Ok(()) => return Ok(None),
                Err(e) => {
                    zc.release_transient();
                    eprintln!("Studio shared product filter unavailable: {e}");
                }
            }
        }
        let d = crate::oidn::Denoiser::new()?;
        d.prepare_final(self.width, self.height);
        Ok(Some(d))
    }

    fn finish_product(
        &mut self, host: Option<crate::oidn::Denoiser>, readback: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>, String> {
        if cancelled() { return Err(crate::SUPERSEDED.into()); }
        if let Some(d) = host {
            return self.resolve_product(&d, cancelled, readback);
        }
        self.last_zc_oidn_timings = None;
        let layers = std::cell::Cell::new(0);
        let filter = |r: &Self, enc: &mut wgpu::CommandEncoder, times: &mut super::PipelineTimings| {
            layers.set(r.filter_product(enc, times, cancelled)?);
            Ok(())
        };
        match self.post_with_filter(0, readback, None, None, Some(&filter)) {
            Ok((pixels, _)) => {
                if cancelled() { return Err(crate::SUPERSEDED.into()); }
                self.last_zc_oidn_timings = Some(crate::oidn::FilterTimings {
                    backend: crate::oidn::Backend::Metal,
                    guide_scale: 1,
                    total_ms: self.timings.denoise_ms,
                    beauty_pixels: u64::from(self.width) * u64::from(self.height) * layers.get(),
                    ..Default::default()
                });
                Ok(pixels)
            },
            Err(e) if e == crate::SUPERSEDED => Err(e),
            Err(e) => {
                eprintln!("Studio shared product filter failed, retrying with host buffers: {e}");
                self.oidn_zc.as_mut().unwrap().release_transient();
                self.resolve_product(&crate::oidn::Denoiser::new()?, cancelled, readback)
            }
        }
    }

    fn filter_product(
        &self, enc: &mut wgpu::CommandEncoder, timings: &mut super::PipelineTimings,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<u64, String> {
        let guide_start = Instant::now();
        let (w, h) = (self.width, self.height);
        let zc = self.oidn_zc.as_ref().unwrap();
        let layered = zc.layered.as_ref().unwrap();
        let layered_params = LayeredParams {
            dims: [w, h, 0, 0],
            params: [self.base.env_horizon[3], 0., 0., 0.],
        };
        let layered_group = {
            self.queue.write_buffer(&layered.params, 0, bytemuck::bytes_of(&layered_params));
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("oidn layered group"),
                layout: &layered.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: layered.params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: self.display[0].as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: self.display[1].as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: self.aov.as_entire_binding() },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: layered.wgpu_buffers[0].as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: layered.wgpu_buffers[1].as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: layered.wgpu_buffers[2].as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: layered.wgpu_buffers[3].as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry { binding: 8, resource: layered.status.as_entire_binding() },
                ],
            })
        };

        let submit = |enc: &mut wgpu::CommandEncoder, index: usize, roi: (u32, u32, u32, u32), mode: u32| {
            let lp = LayeredParams {
                dims: [w, h, roi.0, roi.1],
                params: [self.base.env_horizon[3], roi.2 as f32, roi.3 as f32, mode as f32],
            };
            self.queue.write_buffer(&layered.params, 0, bytemuck::bytes_of(&lp));
            {
                let mut pass = enc.begin_compute_pass(&super::named_pass("Studio layered OIDN"));
                pass.set_pipeline(&layered.pipelines[index]);
                pass.set_bind_group(0, &layered_group, &[]);
                let (dw, dh) = if index == 3 || index == 4 {
                    (roi.2, roi.3)
                } else if index == 5 {
                    (w.div_ceil(2), h.div_ceil(2))
                } else {
                    (w, h)
                };
                pass.dispatch_workgroups(dw.div_ceil(8), dh.div_ceil(8), 1);
            }
            let next = self.device.create_command_encoder(&Default::default());
            self.queue.submit([std::mem::replace(enc, next).finish()]);
        };
        if !self.shutter_guides { self.encode_guides(enc, None, true); }
        let init_status: [u32; 16] = [0, 0, 0, w, h, 0, 0, w, h, 0, 0, 0, w, h, 0, 0];
        self.queue.write_buffer(&layered.status, 0, bytemuck::cast_slice(&init_status));
        submit(enc, 0, (0, 0, w, h), 0);
        // The host path leaves constant layers untouched. Only transfer
        // variation flags, tight ROIs and an error bit, never full images.
        let status = || self.with_readback(&layered.status, 64, |s: &[u32]| {
            let mut out = [0u32; 16];
            out.copy_from_slice(&s[..16]);
            out
        });
        let st = status();
        let [beauty, shade, invalid] = [st[0], st[1], st[2]];
        let aux_varies = st[11] != 0;
        if invalid != 0 { return Err("Non-finite layered OIDN input".into()); }
        timings.guides_ms = guide_start.elapsed().as_secs_f64() * 1000.;
        if cancelled() { return Err(crate::SUPERSEDED.into()); }
        if beauty == 0 && shade == 0 { return Ok(0); }

        let pad_roi = |min_x: u32, min_y: u32, max_x: u32, max_y: u32| -> (u32, u32, u32, u32) {
            if min_x > max_x || min_y > max_y {
                return (0, 0, w, h);
            }
            let pad = 32u32;
            let x0 = min_x.saturating_sub(pad) & !15u32;
            let y0 = min_y.saturating_sub(pad) & !15u32;
            let x1 = (max_x + 1 + pad).min(w);
            let y1 = (max_y + 1 + pad).min(h);
            let rw = x1 - x0;
            let rh = y1 - y0;
            // If ROI covers >88% of frame, run full frame to reuse committed graph.
            if u64::from(rw) * u64::from(rh) * 100 > u64::from(w) * u64::from(h) * 88 {
                (0, 0, w, h)
            } else {
                (x0, y0, rw, rh)
            }
        };
        let b_roi = if beauty != 0 { pad_roi(st[3], st[4], st[5], st[6]) } else { (0, 0, 0, 0) };
        let s_roi = if shade != 0 { pad_roi(st[7], st[8], st[9], st[10]) } else { (0, 0, 0, 0) };
        let a_roi = if aux_varies { pad_roi(st[12], st[13], st[14], st[15]) } else { (0, 0, 0, 0) };

        let commit_roi = |filter: Filter, cache: &std::cell::Cell<Option<((u32, u32, u32, u32), i32, bool)>>, roi: (u32, u32, u32, u32), quality: i32, clean_aux: bool| {
            if cache.get() == Some((roi, quality, clean_aux)) {
                return;
            }
            let stride = 16usize;
            let row = (w as usize) * stride;
            let byte_off = ((roi.1 as usize) * (w as usize) + (roi.0 as usize)) * stride;
            unsafe {
                for (param, buf) in [
                    ("color", layered.oidn_buffers[0]),
                    ("albedo", layered.oidn_buffers[1]),
                    ("normal", layered.oidn_buffers[2]),
                    ("output", layered.oidn_buffers[3]),
                ] {
                    denoise::studioSetDenoiseImage(
                        filter,
                        cname(param).as_ptr(),
                        buf,
                        roi.2 as usize,
                        roi.3 as usize,
                        byte_off,
                        stride,
                        row,
                    );
                }
                denoise::commit(filter, Work::Beauty(clean_aux), quality, None);
            }
            cache.set(Some((roi, quality, clean_aux)));
        };

        let start = Instant::now();
        // Outside `a_roi`, albedo and normal are proven identical to pixel (0, 0)
        // (constant flat floor/void). Pack and prefilter albedo/normal contiguously
        // on `a_roi` at FAST quality (4) whenever guides vary — covering both
        // beauty and shade layers even if beauty itself is constant.
        let aux_q = 4i32;
        if aux_varies {
            let aw = a_roi.2;
            let ah = a_roi.3;
            let roi_area = u64::from(aw) * u64::from(ah);
            let full_area = u64::from(w) * u64::from(h);
            let dual_packed = roi_area * 2 <= full_area && aw >= 64 && ah >= 64;
            let single_packed = !dual_packed && roi_area * 100 <= full_area * 80 && aw >= 64 && ah >= 64;
            if dual_packed {
                let key = (0, 0, aw, ah);
                if layered.aux_cfg.get() != Some((key, aux_q)) {
                    let stride = 16usize;
                    let row = (aw as usize) * stride;
                    let nrm_off = (aw as usize) * (ah as usize) * stride;
                    unsafe {
                        denoise::studioSetDenoiseImage(layered.albedo, cname("albedo").as_ptr(), layered.oidn_buffers[3], aw as usize, ah as usize, 0, stride, row);
                        denoise::studioSetDenoiseImage(layered.albedo, cname("output").as_ptr(), layered.oidn_buffers[3], aw as usize, ah as usize, 0, stride, row);
                        denoise::commit(layered.albedo, Work::Alone, aux_q, None);
                        denoise::studioSetDenoiseImage(layered.normal, cname("normal").as_ptr(), layered.oidn_buffers[3], aw as usize, ah as usize, nrm_off, stride, row);
                        denoise::studioSetDenoiseImage(layered.normal, cname("output").as_ptr(), layered.oidn_buffers[3], aw as usize, ah as usize, nrm_off, stride, row);
                        denoise::commit(layered.normal, Work::Alone, aux_q, None);
                    }
                    layered.aux_cfg.set(Some((key, aux_q)));
                }
                submit(enc, 3, a_roi, 0);
                unsafe {
                    denoise::studioExecuteDenoise(layered.albedo);
                    denoise::studioExecuteDenoise(layered.normal);
                }
                submit(enc, 4, a_roi, 0);
            } else if single_packed {
                let key = (1, 0, aw, ah);
                if layered.aux_cfg.get() != Some((key, aux_q)) {
                    let stride = 16usize;
                    let row = (aw as usize) * stride;
                    unsafe {
                        for (filter, param) in [(layered.albedo, "albedo"), (layered.normal, "normal")] {
                            denoise::studioSetDenoiseImage(filter, cname(param).as_ptr(), layered.oidn_buffers[3], aw as usize, ah as usize, 0, stride, row);
                            denoise::studioSetDenoiseImage(filter, cname("output").as_ptr(), layered.oidn_buffers[3], aw as usize, ah as usize, 0, stride, row);
                            denoise::commit(filter, Work::Alone, aux_q, None);
                        }
                    }
                    layered.aux_cfg.set(Some((key, aux_q)));
                }
                submit(enc, 3, a_roi, 1);
                unsafe { denoise::studioExecuteDenoise(layered.albedo); }
                submit(enc, 4, a_roi, 1);
                submit(enc, 3, a_roi, 2);
                unsafe { denoise::studioExecuteDenoise(layered.normal); }
                submit(enc, 4, a_roi, 2);
            } else {
                let full = (2, 0, w, h);
                if layered.aux_cfg.get() != Some((full, aux_q)) {
                    let stride = 16usize;
                    let row = (w as usize) * stride;
                    unsafe {
                        for (filter, param, buf) in [
                            (layered.albedo, "albedo", layered.oidn_buffers[1]),
                            (layered.normal, "normal", layered.oidn_buffers[2]),
                        ] {
                            denoise::studioSetDenoiseImage(filter, cname(param).as_ptr(), buf, w as usize, h as usize, 0, stride, row);
                            denoise::studioSetDenoiseImage(filter, cname("output").as_ptr(), buf, w as usize, h as usize, 0, stride, row);
                            denoise::commit(filter, Work::Alone, aux_q, None);
                        }
                    }
                    layered.aux_cfg.set(Some((full, aux_q)));
                }
                unsafe {
                    denoise::studioExecuteDenoise(layered.albedo);
                    denoise::studioExecuteDenoise(layered.normal);
                }
            }
        }
        if beauty != 0 {
            commit_roi(layered.beauty, &layered.beauty_cfg, b_roi, 6, true);
            unsafe { denoise::studioExecuteDenoise(layered.beauty); }
        }
        submit(enc, 1, b_roi, 0);
        // For large frames (>1.2 MP), filter the low-frequency monochrome floor
        // shadow at half resolution (4x fewer pixels, zero extra memory: all 3
        // half-res planes fit inside oidn_color[0..3*hw*hh] <= 0.75*w*h).
        // Close-ups (<=1.2 MP) stay full-res HIGH.
        let hw = w.div_ceil(2);
        let hh = h.div_ceil(2);
        let half_shade = shade != 0
            && u64::from(w) * u64::from(h) > 1_200_000
            && 3 * u64::from(hw) * u64::from(hh) <= u64::from(w) * u64::from(h);
        if shade != 0 {
            if half_shade {
                let key = ((u32::MAX, 0, hw, hh), 6, true);
                if layered.shade_cfg.get() != Some(key) {
                    let stride = 16usize;
                    let row = (hw as usize) * stride;
                    let plane = (hw as usize) * (hh as usize) * stride;
                    unsafe {
                        denoise::studioSetDenoiseImage(layered.shade, cname("color").as_ptr(), layered.oidn_buffers[0], hw as usize, hh as usize, 0, stride, row);
                        denoise::studioSetDenoiseImage(layered.shade, cname("albedo").as_ptr(), layered.oidn_buffers[0], hw as usize, hh as usize, plane, stride, row);
                        denoise::studioSetDenoiseImage(layered.shade, cname("normal").as_ptr(), layered.oidn_buffers[0], hw as usize, hh as usize, 2 * plane, stride, row);
                        denoise::studioSetDenoiseImage(layered.shade, cname("output").as_ptr(), layered.oidn_buffers[3], hw as usize, hh as usize, 0, stride, row);
                        denoise::commit(layered.shade, Work::Beauty(true), 6, None);
                    }
                    layered.shade_cfg.set(Some(key));
                }
                submit(enc, 5, (0, 0, hw, hh), 0);
                unsafe { denoise::studioExecuteDenoise(layered.shade); }
            } else {
                commit_roi(layered.shade, &layered.shade_cfg, s_roi, 6, true);
                unsafe { denoise::studioExecuteDenoise(layered.shade); }
            }
        }
        unsafe { denoise::studioSyncDenoise(zc.device); }
        ZeroCopyOidn::check_device(zc.device)?;
        if cancelled() { return Err(crate::SUPERSEDED.into()); }
        if half_shade {
            submit(enc, 6, (0, 0, w, h), 0);
        } else {
            submit(enc, 2, s_roi, 0);
        }
        if status()[2] != 0 { return Err("Non-finite Metal OIDN output".into()); }
        timings.denoise_ms = start.elapsed().as_secs_f64() * 1000.;
        Ok(u64::from(beauty + shade))
    }

    // Baking the floor into noisy HDR radiance before denoising creates
    // halos at chrome/ground boundaries. Filter each plane independently,
    // then compose by coverage using the same guides and film as Final.
    fn resolve_product(
        &mut self, denoiser: &crate::oidn::Denoiser, cancelled: &dyn Fn() -> bool, readback: bool,
    ) -> Result<Vec<u8>, String> {
        self.last_zc_oidn_timings = None;
        let (w, h) = (self.width as usize, self.height as usize);
        let (pixels, _) = self.prepare_output(0, Some(&|color, shade, albedo, normal| {
            if cancelled() { return Err(crate::SUPERSEDED.into()); }
            denoiser.run_layers_interruptible(&mut [color, shade], albedo, normal, 4, w, h, None)
        }), readback)?;
        if cancelled() { return Err(crate::SUPERSEDED.into()); }
        self.last_zc_oidn_timings = Some(denoiser.timings());
        Ok(pixels)
    }

    /// Zero-copy GPU texture variant of `render_instant_cycles` for native compositor & export.
    pub fn render_instant_cycles_texture(
        &mut self,
        sample_scale: u32,
        bounces: u32,
        quality: crate::oidn::Quality,
        flip_y: bool,
    ) -> Result<(wgpu::Texture, f64), String> {
        let (_, tex, ms) = self.render_instant_cycles_impl(sample_scale, bounces, quality, true, flip_y, None, None, Stage::Whole)?;
        Ok((tex.unwrap(), ms))
    }

    /// Interruptible variant of [`Self::render_instant_cycles_texture`] for
    /// paused viewport previews and moving video export frames.
    pub fn render_instant_cycles_texture_interruptible(
        &mut self,
        sample_scale: u32,
        bounces: u32,
        quality: crate::oidn::Quality,
        flip_y: bool,
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> Result<(wgpu::Texture, f64), String> {
        let (_, tex, ms) = self.render_instant_cycles_impl(sample_scale, bounces, quality, true, flip_y, None, cancelled, Stage::Whole)?;
        Ok((tex.unwrap(), ms))
    }

    /// Variable stream-compacted adaptive zero-copy Metal GPU OIDN still renderer
    /// for Full Quality viewer frames and offline stills, honoring caller sample
    /// bounds and noise threshold.
    pub fn render_instant_cycles_adaptive_texture_interruptible(
        &mut self,
        sample_scale: u32,
        bounces: u32,
        quality: crate::oidn::Quality,
        flip_y: bool,
        adaptive: AdaptiveConfig,
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> Result<(wgpu::Texture, f64), String> {
        let (_, tex, ms) = self.render_instant_cycles_impl(sample_scale, bounces, quality, true, flip_y, Some(adaptive), cancelled, Stage::Whole)?;
        Ok((tex.unwrap(), ms))
    }

    /// Divide a frame from [`Self::render_instant_cycles_texture`] into the
    /// pixels that show geometry and those that show only the background.
    /// `owners`: which of the two shows the background; at most one. Stacking both
    /// then restores the frame. Adaptive frames only with [`Self::keep_first_hits`]:
    /// the denoiser's guides take the place of the first-hit distance.
    pub fn split_background(&mut self, frame: &wgpu::Texture, flip_y: bool, owners: [bool; 2]) -> [wgpu::Texture; 2] {
        let (w, h) = (self.width, self.height);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let device = self.device.clone();
        let zc = self.oidn_zc.as_mut().expect("a native frame was rendered");
        let pipeline = zc.split.get_or_insert_with(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("split-background.wgsl"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/split-background.wgsl").into()),
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Studio split background"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into()), Some(format.into())],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        });
        let flags = u32::from(flip_y)
            | u32::from(owners[0]) << 1
            | u32::from(owners[1]) << 2;
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Studio split background"),
            contents: bytemuck::cast_slice(&[w, h, flags, 0]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Studio split background"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&frame.create_view(&Default::default())),
                },
                wgpu::BindGroupEntry { binding: 2, resource: self.first_hits.as_ref().unwrap_or(&self.bgsum).as_entire_binding() },
            ],
        });
        let parts = ["Studio geometry", "Studio background"].map(|label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        });
        let views = parts.each_ref().map(|t| t.create_view(&Default::default()));
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Studio split background"),
                color_attachments: &views.each_ref().map(|view| {
                    Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })
                }),
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
        self.first_hits = None;
        parts
    }

    /// Forget the stabilised history, e.g. at a cut or a new export.
    pub fn reset_export_temporal(&mut self) {
        self.noisy_shot = false;
        if let Some(zc) = self.oidn_zc.as_mut() {
            zc.temporal.previous_camera = None;
        }
        self.reset_floor_light();
    }

    /// Give the pixels the denoiser cannot settle by itself more samples. See
    /// refine.wgsl. Costs next to nothing where a frame is already clean.
    fn refine_native(&mut self, cancelled: Option<&dyn Fn() -> bool>) -> Result<(), String> {
        let mut done = true;
        if let Some(noted) = self.refine_noted.take() {
            self.choose_refined(noted.0);
            done = self.trace_refined(noted, cancelled);
        }
        self.forget_doubt();
        if !done {
            // Some tiles have their samples and others do not.
            self.film_reset = true;
            return Err(crate::SUPERSEDED.into());
        }
        Ok(())
    }

    /// A frame may note its doubt and then do without the second look. What is
    /// left of it beside the coverage would pass for more floor than there is.
    fn forget_doubt(&mut self) {
        if !std::mem::take(&mut self.doubt_in_film) { return }
        let (w, h) = (self.width, self.height);
        let zc = self.oidn_zc.as_ref().unwrap();
        let params = AdaptivePrepare { dims: [w, h, 0, 0], backdrop: [0.; 4], exposure: [0.; 4] };
        self.queue.write_buffer(&zc.prepare_params, 0, bytemuck::bytes_of(&params));
        let group = self.refine_group();
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&zc.forget);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        self.queue.submit([enc.finish()]);
    }

    fn refine_group(&self) -> wgpu::BindGroup {
        let zc = self.oidn_zc.as_ref().unwrap();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("refine"),
            layout: &zc.refine_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: zc.prepare_params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: zc.output.as_ref().unwrap().as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.accum.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: self.ebuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: zc.refine_args.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: self.gbuf.as_entire_binding() },
            ],
        })
    }

    /// Whether the frame's exposure so far asks for a second look, given with
    /// [`Self::refine_exposure`] for each of its moments in turn.
    pub fn wants_second_look(&self) -> bool {
        self.refine_noted.is_some()
    }

    /// Trace one moment of a frame with motion blur: its scene is current, and
    /// `moment` of `moments` counts from 0. Every moment gets an equal share of
    /// one frame's rays, so a blurred frame costs what a sharp one does.
    /// [`Self::finish_exposure`] denoises them together.
    pub fn trace_exposure(&mut self, moment: u32, moments: u32, sample_scale: u32, bounces: u32) -> Result<(), String> {
        self.moment = Some((moment, moments));
        let result = self.render_instant_cycles_impl(
            sample_scale, bounces, crate::oidn::Quality::Balanced, true, false, None, None, Stage::Trace,
        );
        self.moment = None;
        result.map(drop)
    }

    /// Trace one moment of a frame with motion blur the way High traces a sharp
    /// one. The moments are gone through [`Self::exposure_rounds`] times at most; the
    /// film shows after each `round` who needs the next. False where nobody does.
    /// [`Self::finish_whole_exposure`] makes a picture of them.
    pub fn trace_whole_exposure(&mut self, round: u32, moment: u32, moments: u32, bounces: u32, sampling: AdaptiveConfig) -> Result<bool, String> {
        self.moment = Some((moment, moments));
        self.whole_round = round;
        let result = self.render_instant_cycles_impl(
            1, bounces, crate::oidn::Quality::Balanced, true, false, Some(sampling), None, Stage::Trace,
        );
        self.moment = None;
        self.whole_round = 0;
        result.map(|_| self.whole_active > 0)
    }

    /// How often [`Self::trace_whole_exposure`] may go through the moments.
    pub fn exposure_rounds(moments: u32, sampling: AdaptiveConfig) -> u32 {
        super::compact::exposure_shares(moments, sampling.min_samples, sampling.max_samples).len() as u32
    }

    /// Give this moment its share of the second look.
    pub fn refine_exposure(&mut self, moment: u32, moments: u32) {
        let Some(noted) = self.refine_noted else { return };
        if moment == 0 {
            self.choose_refined(noted.0);
        }
        // Going back to an earlier moment does not ask for its photons again.
        // The last map stands in: it is a fraction of a frame away.
        self.photons_emitted = self.exposure_photons;
        self.moment = Some((moment, moments));
        self.trace_refined(noted, None);
        self.moment = None;
    }

    /// Denoise the traced moments as one frame. The last moment's scene must
    /// be current.
    pub fn finish_exposure(&mut self, quality: crate::oidn::Quality, flip_y: bool) -> Result<wgpu::Texture, String> {
        self.finish_moments(quality, flip_y, None)
    }

    /// The same for the moments of [`Self::trace_whole_exposure`].
    pub fn finish_whole_exposure(&mut self, flip_y: bool, sampling: AdaptiveConfig) -> Result<wgpu::Texture, String> {
        self.finish_moments(crate::oidn::Quality::Balanced, flip_y, Some(sampling))
    }

    fn finish_moments(&mut self, quality: crate::oidn::Quality, flip_y: bool, sampling: Option<AdaptiveConfig>) -> Result<wgpu::Texture, String> {
        self.refine_noted = None;
        self.moment = Some((0, 1));
        let result = self.render_instant_cycles_impl(1, 1, quality, true, flip_y, sampling, None, Stage::Filter);
        self.moment = None;
        Ok(result?.1.unwrap())
    }

    /// `spp`: how much longer than usual the first look was.
    fn choose_refined(&mut self, spp: u32) {
        self.doubt_in_film = false;
        let (w, h) = (self.width, self.height);
        let zc = self.oidn_zc.as_ref().unwrap();
        // Only a frame that goes on to the film window gets its detail back.
        // More than these take long where detail is all over, and hardly show:
        // the frames beside it bring theirs. The takes of a High still have none,
        // and are looked at for longer.
        let most = match (self.centred, self.takes > 1 && w * h <= super::frame_doubt::LARGE) {
            (false, _) => 0.,
            (true, false) => 4.,
            (true, true) => 12.,
        } / self.takes.max(1) as f32;
        // Rays spread over the whole filter borrow nothing from the pixels
        // around them, which hid part of their noise: see the film's weight below.
        let spread = self.ebuf_full && !self.can_trace_opaque_native() && !self.use_native_guides();
        let rays = if spread { self.pixel_filter.spread_rays() } else { 1. };
        let params = AdaptivePrepare {
            // Allow for up to 16 first-pass rays. Complete 16-point
            // patterns keep the subpixel coverage balanced on both paths.
            dims: [w, h, 16, (self.detail_samples.saturating_sub(16) / 16 * 24).min(32)],
            backdrop: [spp as f32, 1.5 / 255., 16. / 255., most],
            exposure: [0.004, 0.006, rays, 0.],
        };
        self.queue.write_buffer(&zc.prepare_params, 0, bytemuck::bytes_of(&params));
        let group = self.refine_group();
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.clear_buffer(&zc.refine_args, 0, None);
        // One invocation a block, a tile three times, one in all, then one a pixel.
        let sizes = [32, 64, 64, 64, u32::MAX, 8];
        for (pipeline, size) in zc.refine.iter().zip(sizes) {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(size), h.div_ceil(size), 1);
        }
        self.queue.submit([enc.finish()]);
    }

    /// Returns false if it was cancelled before every tile had its samples.
    fn trace_refined(&mut self, (spp, bounces, clamp, mapped): (u32, u32, u32, bool), cancelled: Option<&dyn Fn() -> bool>) -> bool {
        let cycles = std::mem::replace(&mut self.instant_cycles, true);
        let live = std::mem::replace(&mut self.live, false);
        let kernel = self.prepare_trace(3, self.uses_photons(false), bounces, false);
        self.frame = self.frame.wrapping_add(1);
        let mut p = self.trace_params(&kernel, spp, bounces, clamp, false, mapped);
        p.ambient[3] = self.moment.map_or(-2., |(moment, moments)| {
            -((4 + moment + 32 * moments + 1024) as f32)
        });
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let group = self.trace_group().clone();
        // Draw on the reservoirs of the first look, and leave them as the history
        // of the next frame: these only cover the marked tiles.
        let reservoirs = kernel.uses_reservoirs().then(|| {
            let held = self.resampling.as_ref().unwrap().history();
            let available = self.timings.gi_history_available;
            let transport = super::resampling::IndirectTransport { bounces, clamp, photons: mapped };
            let group = self.reservoir_group(3, kernel.di, kernel.gi, transport);
            self.resampling.as_mut().unwrap().set_history(held);
            self.timings.gi_history_available = available;
            group
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        let mut done = true;
        match (cancelled.filter(|_| self.parts.is_some()), &self.oidn_zc) {
            (Some(cancelled), Some(zc)) => {
                let listed = self.with_readback(&zc.refine_args, 4, |count: &[u32]| count[0]);
                done = self.trace_in_parts(enc, &kernel, &group, reservoirs.as_ref(), spp.max(16), Some(listed), cancelled).is_some();
            }
            (_, zc) => {
                let tiles = zc.as_ref().map_or(super::Area::All, |zc| super::Area::Listed(&zc.refine_args));
                self.encode_trace(&mut enc, &kernel, &group, reservoirs.as_ref(), tiles);
                self.queue.submit([enc.finish()]);
            }
        }
        self.instant_cycles = cycles;
        self.live = live;
        done
    }

    /// Whether a film traced in one pass has the backdrop behind the scene, and
    /// so covers every pixel. The kernel adds it with the floor that catches
    /// the scene's shadows; without one the coverage says where it goes.
    fn film_holds_backdrop(&self) -> bool { self.base.backdrop[3] >= 0.5 }

    /// Whether the picture stands on the plain studio floor. In High only its rays
    /// clean that, for the denoiser leaves it out: one take with few is not enough.
    pub fn on_studio_floor(&self) -> bool { self.film_holds_backdrop() }

    /// Bring a floor the tracer left as its plain shade near the light it is to
    /// have: see `floor_h`.
    fn dim_floor(&self) {
        let zc = self.oidn_zc.as_ref().unwrap();
        let scratch = zc.output.as_ref().unwrap();
        self.set_floor();
        let mut enc = self.device.create_command_encoder(&Default::default());
        for (pipeline, [written, read]) in zc.floor.iter().zip([[scratch, &self.accum], [&self.accum, scratch]]) {
            self.floor_pass(&mut enc, pipeline, [written, read]);
        }
        self.queue.submit([enc.finish()]);
    }

    fn set_floor(&self) {
        let params = AdaptivePrepare { dims: [self.width, self.height, 0, u32::from(self.even_haze)], backdrop: self.base.backdrop, exposure: [0.0; 4] };
        self.queue.write_buffer(&self.oidn_zc.as_ref().unwrap().prepare_params, 0, bytemuck::bytes_of(&params));
    }

    fn floor_pass(&self, enc: &mut wgpu::CommandEncoder, pipeline: &wgpu::ComputePipeline, [written, read]: [&wgpu::Buffer; 2]) {
        let group = self.prepare_group(written, read);
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(self.width.div_ceil(8), self.height.div_ceil(8), 1);
    }

    /// Read the floor's shade from the filtered film and even it out, for
    /// `finish_floor` in oidn-pack.wgsl.
    fn even_floor(&self, enc: &mut wgpu::CommandEncoder) {
        let zc = self.oidn_zc.as_ref().unwrap();
        self.set_floor();
        for pipeline in &zc.floor[2..4] {
            self.floor_pass(enc, pipeline, [&self.accum, zc.output.as_ref().unwrap()]);
        }
    }

    /// The film's planes for a pass that writes one buffer and reads another.
    fn prepare_group(&self, written: &wgpu::Buffer, read: &wgpu::Buffer) -> wgpu::BindGroup {
        let zc = self.oidn_zc.as_ref().unwrap();
        let buffers = [&zc.prepare_params, written, &self.bgsum, &self.gbuf, &self.ebuf, read];
        let entries = std::array::from_fn::<_, 6, _>(|i| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: buffers[i].as_entire_binding(),
        });
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("oidn film"),
            layout: &zc.prepare_layout,
            entries: &entries,
        })
    }

    /// Average the grain out of a blurred shot's coverage: see `cover_tiles`.
    /// With `floor` the film's spare channel is taken (see `floor_v`), so that the
    /// filter's output stands in for it, and what is in the film goes by the result:
    /// see `floor_behind`. It says whether the guide pass drew blurred light there.
    /// `reach`: how far to average, in shares of the blur, and how far apart two
    /// counts may be by chance, as cover_sum() has it (0: any).
    fn smooth_coverage(&self, w: u32, h: u32, [reach, grain]: [f32; 2], floor: Option<bool>) {
        let zc = self.oidn_zc.as_ref().unwrap();
        let scratch = zc.output.as_ref().unwrap();
        let params = AdaptivePrepare { dims: [w, h, 0, 0], backdrop: [0.0; 4], exposure: [reach, grain, 0., 0.] };
        self.queue.write_buffer(&zc.prepare_params, 0, bytemuck::bytes_of(&params));
        let [tiles, pixels] = [[scratch, &self.aov], [&self.accum, scratch]].map(|[written, read]| self.prepare_group(written, read));
        let mut enc = self.device.create_command_encoder(&Default::default());
        for (step, pipeline) in zc.cover.iter().enumerate() {
            let group = if step == 0 || floor.is_some() && step > 1 { &tiles } else { &pixels };
            let unit = if step == 0 { 64 } else { 8 };
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(w.div_ceil(unit), h.div_ceil(unit), 1);
        }
        self.queue.submit([enc.finish()]);
        if let Some(drawn) = floor {
            let params = AdaptivePrepare { dims: [w, h, u32::from(drawn), 0], backdrop: self.base.backdrop, exposure: [0.0; 4] };
            self.queue.write_buffer(&zc.prepare_params, 0, bytemuck::bytes_of(&params));
            let mut enc = self.device.create_command_encoder(&Default::default());
            for (pipeline, [written, read]) in zc.floor[4..].iter().zip([[scratch, &self.accum], [&self.accum, scratch]]) {
                self.floor_pass(&mut enc, pipeline, [written, read]);
            }
            self.queue.submit([enc.finish()]);
        }
    }

    /// Average the lens grain out of a blurred shot's guides: see `smooth_dof_aux_h`.
    /// With `grain`, only out of the normals, and only what may be chance (as for
    /// `smooth_coverage`): the filter then cleans both guides itself.
    fn smooth_guides(&self, w: u32, h: u32, focus: f32, grain: Option<f32>) {
        let zc = self.oidn_zc.as_ref().unwrap();
        let output_buf = zc.output.as_ref().unwrap();
        let smooth_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("oidn smooth dof aux"),
            layout: &zc.prepare_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: zc.prepare_params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: output_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.bgsum.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: self.gbuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: self.ebuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: self.aov.as_entire_binding() },
            ],
        });
        // Separable dense H + V Gaussian smooth on defocused pixels (blur_px > 1.25)
        // using distinct H (reads src, writes scratch) and V (reads scratch, writes src)
        // entry points so no buffer is both read and written in the same dispatch.
        let passes = [(0u32, false), (0u32, true), (1u32, false), (1u32, true)];
        for (is_normal, is_vert) in passes.into_iter().skip(if grain.is_some() { 2 } else { 0 }) {
            let prep = AdaptivePrepare {
                dims: [w, h, is_normal, 0],
                backdrop: [0.0; 4],
                exposure: [0.0, grain.unwrap_or(0.0), focus, 0.0],
            };
            self.queue.write_buffer(&zc.prepare_params, 0, bytemuck::bytes_of(&prep));
            let mut enc = self.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(if is_vert { &zc.smooth_dof_aux_v } else { &zc.smooth_dof_aux_h });
                pass.set_bind_group(0, &smooth_group, &[]);
                pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            }
            self.queue.submit([enc.finish()]);
        }
    }

    /// `before`: prepare the filter's input. Otherwise finish its output.
    fn encode_export_temporal(&mut self, w: u32, h: u32, before: bool) {
        let camera = [self.base.cam_pos, self.base.cam_fwd, self.base.cam_right, self.base.cam_up];
        let ortho = self.base.opts[3] & 1;
        let tuning = |name: &str, default: f32| {
            std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
        };
        let k = [
            tuning("STUDIO_TEMPORAL_SIGMA", 0.5),
            tuning("STUDIO_TEMPORAL_FRAMES", 8.0),
            tuning("STUDIO_TEMPORAL_REL", 0.01),
            tuning("STUDIO_TEMPORAL_ABS", 0.0005),
        ];
        let device = self.device.clone();
        let zc = self.oidn_zc.as_mut().unwrap();
        let t = &mut zc.temporal;
        let plane = wgpu::BufferDescriptor {
            label: Some("oidn temporal history"),
            size: (u64::from(w) * u64::from(h) * 16).max(16),
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        };
        if t.size != (w, h) || t.history.is_none() {
            t.history = Some(device.create_buffer(&plane));
            // Two planes per 16-pixel tile and three per 8-pixel tile.
            let entries = 2 * u64::from(w.div_ceil(16)) * u64::from(h.div_ceil(16))
                + 3 * u64::from(w.div_ceil(8)) * u64::from(h.div_ceil(8));
            t.tiles = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("oidn energy tiles"),
                size: (entries * 8).max(16),
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }));
            t.size = (w, h);
            t.previous_camera = None;
        }
        let previous = t.previous_camera.unwrap_or(camera);
        let tlas = self.rt.as_ref().filter(|rt| rt.group.is_some()).and_then(|rt| rt.tlas.as_ref());
        let moves = match (&t.motion, tlas) {
            (Some(motion), Some(tlas)) if !before && t.previous_camera.is_some() => {
                let deltas = super::motion::motion_deltas(
                    &t.previous_worlds,
                    &self.current_instance_worlds,
                    self.base.cam_pos,
                );
                (!deltas.is_empty()).then_some((motion, tlas, deltas))
            }
            _ => None,
        };
        // Settling the gain over time makes it trail a moving camera.
        let follows = t.previous_camera.is_some() && !self.centred;
        let params = TemporalParams {
            dims: [w, h, u32::from(follows), ortho],
            cameras: [
                camera[0], camera[1], camera[2], camera[3],
                previous[0], previous[1], previous[2], previous[3],
            ],
            k,
            energy: [tuning("STUDIO_OIDN_ENERGY", 1.0), tuning("STUDIO_OIDN_GAIN", 2.0), tuning("STUDIO_TEMPORAL_Z", 2.0), tuning("STUDIO_TEMPORAL_MAX", 0.15)],
            spike: [tuning("STUDIO_OIDN_SPIKE", 10.0), f32::from(u8::from(before)), tuning("STUDIO_TEMPORAL_BLOTCH", 0.02), f32::from(u8::from(moves.is_some()))],
        };
        self.queue.write_buffer(&t.params, 0, bytemuck::bytes_of(&params));
        let history = t.history.as_ref().unwrap();
        // Nothing in it is kept from before the filter to after it.
        let scratch = &denoiser_scratch(&device, zc.device, &plane).unwrap_or_else(|| device.create_buffer(&plane));
        let output = zc.output.as_ref().unwrap();
        let (subject, other) = if before { (&self.accum, output) } else { (output, &self.accum) };
        // `blend` reads the history around a pixel, so it cannot also write it in
        // place: it moves the reprojected history back into the first buffer.
        let [group, swapped] = [[history, scratch], [scratch, history]].map(|[from, to]| device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("oidn temporal group"),
            layout: &t.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: t.params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: subject.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: other.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: self.bgsum.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: self.gbuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: from.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: to.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 7, resource: t.tiles.as_ref().unwrap().as_entire_binding() },
            ],
        }));
        let mut enc = device.create_command_encoder(&Default::default());
        let pixels = (w.div_ceil(8), h.div_ceil(8));
        let wide = (w.div_ceil(128), h.div_ceil(128));
        let tiles = (w.div_ceil(64), h.div_ceil(64));
        if let Some(((pipeline, layout), tlas, deltas)) = &moves {
            let deltas = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("oidn instance motion"),
                contents: bytemuck::cast_slice(deltas),
                usage: wgpu::BufferUsages::STORAGE,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("oidn motion group"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: t.params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: self.bgsum.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: self.gbuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: deltas.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 4, resource: scratch.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 5, resource: tlas.as_binding() },
                ],
            });
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(pixels.0, pixels.1, 1);
        }
        let [sum, gain, restore] = &t.energy;
        let [change, trust] = &t.change;
        let [find, soften] = &t.spike;
        let input = [(sum, wide, &group), (find, pixels, &group), (soften, pixels, &group)];
        let finish = [
            (sum, wide, &group),
            (gain, wide, &group),
            (restore, pixels, &group),
            (&t.reproject, pixels, &group),
            (change, tiles, &group),
            (trust, tiles, &group),
            (&t.blend, pixels, &swapped),
            (&t.apply, pixels, &swapped),
        ];
        // A frame that is averaged with those on both sides of it later takes no
        // history. It only gets back the light it lost.
        let finish = if self.centred { &finish[..3] } else { &finish[..] };
        for (pipeline, groups, buffers) in if before { &input[..] } else { finish } {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, *buffers, &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        }
        self.queue.submit([enc.finish()]);
        if before { return; }
        t.previous_camera = Some(camera);
        t.previous_worlds.clone_from(&self.current_instance_worlds);
    }

    fn render_instant_cycles_impl(
        &mut self,
        sample_scale: u32,
        bounces: u32,
        quality: crate::oidn::Quality,
        texture_only: bool,
        flip_y: bool,
        adaptive_cfg: Option<AdaptiveConfig>,
        cancelled: Option<&dyn Fn() -> bool>,
        stage: Stage,
    ) -> Result<(Vec<u8>, Option<wgpu::Texture>, f64), String> {
        let start = Instant::now();
        // Once told to stop, it stays told. What it gave way to can be gone a
        // moment later, and half a picture would then pass for a whole one.
        let stopped = std::sync::atomic::AtomicBool::new(false);
        let ask = || {
            use std::sync::atomic::Ordering::Relaxed;
            if !stopped.load(Relaxed) && cancelled.is_some_and(|c| c()) {
                stopped.store(true, Relaxed);
            }
            stopped.load(Relaxed)
        };
        let cancelled = cancelled.is_some().then_some(&ask as &dyn Fn() -> bool);
        if cancelled.is_some_and(|c| c()) {
            return Err(crate::SUPERSEDED.into());
        }
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if let Some(fx) = &mut self.metalfx {
            fx.sit_out(&self.device);
        }
        // Release live ReSTIR reservoir buffers (up to ~530 MB at 1080p) when
        // exporting without temporal GI reuse so they never stack on OIDN.
        if !self.resampled_gi
            && let Some(r) = self.resampling.as_mut()
        {
            r.shrink(&self.device);
        }
        let ic_timings = std::env::var_os("STUDIO_IC_TIMINGS").is_some();
        let gpu_before_oidn = ic_timings.then(|| self.allocated_gpu_bytes().unwrap_or(0) as f64 / (1024.0 * 1024.0));
        self.ensure_zero_copy_oidn()?;
        if cancelled.is_some_and(|c| c()) {
            return Err(crate::SUPERSEDED.into());
        }
        // 1. Variable stream-compacted adaptive tracing fed into zero-copy Metal
        //    GPU OIDN, honoring authored sample bounds and convergence criteria.
        //    Never silently drop an explicit AdaptiveConfig onto fixed-budget
        //    mode-3 tracing: return an error so callers fall through to the
        //    policy-preserving classic OIDN path.
        let use_guides = self.use_native_guides();
        if adaptive_cfg.is_some()
            && (!self.uses_hardware_rt()
                || std::env::var_os("STUDIO_NO_ADAPTIVE_IC").is_some())
        {
            return Err(
                "Adaptive zero-copy Metal OIDN requires hardware RT".into(),
            );
        }
        let use_adaptive = adaptive_cfg.is_some();
        let prev_live = self.live;
        let prev_instant = self.instant_neural;
        let prev_cycles = self.instant_cycles;
        let t_trace = Instant::now();
        let stop = || cancelled.is_some_and(|c| c());
        let mut adaptive_stats: Option<(u32, f64, u32)> = None;
        let first_moment = self.moment.is_none_or(|(moment, _)| moment == 0);
        let mut parts = None;
        let trace_gpu_ms = if stage == Stage::Filter {
            0.
        } else if let Some(cfg) = adaptive_cfg {
            self.live = false;
            self.instant_neural = false;
            self.instant_cycles = false;
            let budget_ms = std::env::var("STUDIO_ADAPTIVE_BUDGET_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(cfg.budget_ms);
            let min_spp = cfg.min_samples.max(1);
            let max_spp = cfg.max_samples.max(min_spp);
            // Only deterministic preset stills. Budgeted viewer frames, custom
            // sampling, zero thresholds and video retain the zero-copy path.
            let product = cfg.fast_adaptive && cfg.budget_ms == 0 && budget_ms == 0
                && cfg.relative_error > 0. && max_spp >= 64 && self.product_still(quality);
            let res = self.trace_adaptive_variable(
                AdaptiveConfig { budget_ms, ..cfg }, bounces, 64, product, cancelled,
            );
            let res = res.and_then(|stats| {
                if product {
                    if stop() { return Err(crate::SUPERSEDED.into()); }
                    let host = self.prepare_product_filter()?;
                    self.finish_product(host, false, &stop)?;
                }
                Ok(stats)
            });
            self.live = prev_live;
            self.instant_neural = prev_instant;
            self.instant_cycles = prev_cycles;
            let (ms, max_spp, mean_spp, final_active) = res?;
            if product {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Studio product still"),
                    size: wgpu::Extent3d { width: self.width, height: self.height, depth_or_array_layers: 1 },
                    mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
                        | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
                    view_formats: &[],
                });
                self.present_frame(super::PresentTarget {
                    view: &texture.create_view(&Default::default()), format: texture.format(),
                    layer: None, include_void: true, flip_y,
                });
                return Ok((Vec::new(), Some(texture), start.elapsed().as_secs_f64() * 1000.));
            }
            adaptive_stats = Some((max_spp, mean_spp, final_active));
            ms
        } else {
            self.live = false;
            self.instant_neural = false;
            self.instant_cycles = true;
            self.note_doubt = self.refine;
            let follows = self.oidn_zc.as_ref().is_some_and(|zc| zc.temporal.previous_camera.is_some());
            if first_moment {
                self.begin_caustic_watch(!follows);
                self.begin_glow_aim(!follows);
            }
            self.parts = cancelled.map(|_| super::compact::Parts::new());
            self.trace_impl(sample_scale.max(1), bounces, first_moment, 64, 0, 0, &stop, ic_timings || cancelled.is_some(), None);
            parts = self.parts.take();
            let ms = t_trace.elapsed().as_secs_f64() * 1000.0;
            self.live = prev_live;
            self.instant_neural = prev_instant;
            self.instant_cycles = prev_cycles;
            ms
        };
        if cancelled.is_some_and(|c| c()) {
            return Err(crate::SUPERSEDED.into());
        }
        // 2. Bind shared accum/bgsum/gbuf MTLBuffers directly (zero copies/blits).
        let oidn_start = Instant::now();
        // Spend the saved shadow traversal time on the higher-quality
        // denoiser for simple opaque scenes with the native RT pipeline.
        let opaque_native = self.can_trace_opaque_native();
        let q_int = match quality {
            _ if opaque_native && self.base.cam_pos[3] <= 0.0 && self.light_count >= 3 && self.base.opts[1] & 1 == 0 => 6,
            // The few rays of an export leave more in some shots than the lighter
            // filter can tell from detail: it blurs small shapes, and draws the
            // soft reflections of a glaze as streaks, other ones in every frame.
            // Hair is all thin highlights, which it blurs as well, and light that
            // wanders inside wax or skin leaves scratches along its edge. Clean shots
            // look the same with either, and at 4K this one takes a second
            // longer. Keep to it for the whole shot, so that no frame stands out.
            crate::oidn::Quality::Balanced if self.export_temporal
                && (self.noisy_shot || self.scene_caps & (super::SPEC_CLEARCOAT | super::CAP_SUBSURFACE) != 0 || self.scene_caps2 & super::SPEC2_HAIR != 0) => 6,
            crate::oidn::Quality::Fast => 4,
            crate::oidn::Quality::Balanced => 5,
            crate::oidn::Quality::High => 6,
        };
        let (w, h) = (self.width, self.height);
        if !texture_only || (self.whole_paths && use_adaptive) {
            self.ensure_packed_buffer();
        }
        if !texture_only {
            self.ensure_readback_buffer();
        }
        let light_apart = !use_adaptive && self.draws_light_apart();
        let directional_film = !use_adaptive
            && opaque_native
            && !use_guides
            && self.pixel_filter == crate::film::PixelFilter::default();
        self.oidn_zc.as_mut().unwrap().ensure_bound(
            w, h, q_int, use_guides, &self.device, &self.queue, &self.oidn_mtl,
        )?;
        if stage != Stage::Filter && !self.whole_paths {
            let (moment, moments) = self.moment.unwrap_or((0, 1));
            self.light_relief(moment, moments);
        }
        if stage == Stage::Trace {
            self.exposure_photons = self.photons_emitted;
            if ic_timings {
                eprintln!("  [IC_TIMINGS] exposure={:?} trace={trace_gpu_ms:.1}ms", self.moment);
            }
            return Ok((Vec::new(), None, start.elapsed().as_secs_f64() * 1000.));
        }
        self.parts = parts;
        let refined = self.refine_native(cancelled);
        self.parts = None;
        refined?;
        if !use_adaptive {
            self.finish_caustic_watch();
            self.finish_glow_aim();
        }

        // See floor_apart() in trace.wgsl.
        let floor_apart = self.film_holds_backdrop();
        if floor_apart && !use_adaptive {
            self.dim_floor();
            // The floor's share of the film is spent: more rays cannot join it.
            self.film_reset = true;
        }

        let t_guides = Instant::now();
        // While the film still holds the spread of every pixel's rays.
        self.film_guide = None;
        self.first_hits = (use_adaptive && self.keep_first_hits).then(|| {
            let hits = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("first hits"),
                size: self.gbuf.size(),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(&self.gbuf, 0, &hits, 0, hits.size());
            self.queue.submit([enc.finish()]);
            hits
        });
        if self.whole_paths && use_adaptive {
            self.keep_traced_guide(self.has_shadow_catcher());
        }
        if use_adaptive {
            if !use_guides {
                let mut enc = self.device.create_command_encoder(&Default::default());
                self.encode_aovs_for_oidn(&mut enc, 8);
                self.queue.submit([enc.finish()]);
            }
            let prep = AdaptivePrepare {
                dims: [w, h, u32::from(!use_guides), u32::from(floor_apart)],
                backdrop: self.backdrop,
                exposure: [
                    self.exposure,
                    self.base.cam_pos[3] * self.base.iris[3].max(1.0) * h as f32 / (2.0 * self.base.cam_up[3]).max(1e-6),
                    self.base.cam_fwd[3].max(1e-5) * if self.base.opts[3] & 1 != 0 { -1.0 } else { 1.0 },
                    0.0,
                ],
            };
            let zc = self.oidn_zc.as_ref().unwrap();
            self.queue.write_buffer(&zc.prepare_params, 0, bytemuck::bytes_of(&prep));
            let prep_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("oidn adaptive prepare"),
                layout: &zc.prepare_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: zc.prepare_params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: self.accum.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: self.bgsum.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: self.gbuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 4, resource: self.ebuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 5, resource: self.aov.as_entire_binding() },
                ],
            });
            let mut enc = self.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&zc.prepare);
                pass.set_bind_group(0, &prep_group, &[]);
                pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            }
            self.queue.submit([enc.finish()]);
            if floor_apart {
                self.dim_floor();
            }
        }
        if use_guides {
            let mut enc = self.device.create_command_encoder(&Default::default());
            // Only the densest tiles use this ceiling. Keep lower tiers
            // unchanged for flat surfaces, textures and ordinary edges.
            self.encode_guides_native(&mut enc, if q_int == 6 { 128 } else { 64 }, use_adaptive, super::Guides::All);
            self.queue.submit([enc.finish()]);
        }
        if light_apart {
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_guides_native(&mut enc, 128, false, super::Guides::Light);
            self.queue.submit([enc.finish()]);
        }
        let cover_apart = !use_adaptive && self.counts_cover_apart();
        if cover_apart {
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_guides_native(&mut enc, 128, false, super::Guides::Cover);
            self.queue.submit([enc.finish()]);
        }
        if self.base.cam_pos[3] > 0.0 && !(self.whole_paths && use_adaptive)
            && (floor_apart || self.backdrop[3] < 0.5 || !self.film_holds_backdrop())
        {
            // The guide pass counts it with many rays (OUTLINE_COUNT), which leave
            // little to even out, and averaging makes every outline wider.
            // Else each step of the tracer adds 16, in clusters: they stray further.
            let reach = if use_guides || cover_apart { [0.1, 4. / 128.] } else { [0.3, 16. / (16 * sample_scale.max(1)) as f32] };
            self.smooth_coverage(w, h, reach, floor_apart.then_some(use_guides && !use_adaptive));
        }
        let use_neural_aux = !use_guides && q_int >= 6;
        if self.base.cam_pos[3] > 0.0 && !(use_neural_aux && use_adaptive) {
            // Where something far out of focus lies before what is behind it, the
            // filter takes the grain of the normals for relief, and scratches the
            // picture with it. Its own cleaning leaves enough of that.
            let grain = use_neural_aux.then(|| 4. / (16 * sample_scale.max(1)) as f32);
            self.smooth_guides(w, h, self.base.cam_fwd[3], grain);
        }
        if ic_timings { self.wait(); }
        if cancelled.is_some_and(|c| c()) {
            return Err(crate::SUPERSEDED.into());
        }
        if !use_adaptive && self.export_temporal {
            self.encode_export_temporal(w, h, true);
        }
        let guides_gpu_ms = t_guides.elapsed().as_secs_f64() * 1000.0;
        let t_oidn = Instant::now();

        // 3. Execute Intel OIDN directly on wgpu's Metal command queue and sync
        //    before checking device errors so runtime Metal/OIDN failures are
        //    always surfaced rather than silently packing stale output buffers.
        let zc = self.oidn_zc.as_ref().unwrap();
        // The guides of a still are in the film's planes by now, and are drawn
        // again for the next: the denoiser can have their first home.
        let spent = self.aov_mtl.as_ref().filter(|_| use_adaptive && !self.shutter_guides);
        // SAFETY: Taken back before `self.aov` can be replaced or used.
        unsafe { denoise::studioLendDenoiseMemory(zc.device, spent.map_or(std::ptr::null_mut(), |b| b.as_raw())) };
        let filtered = zc.filter_native(use_neural_aux, cancelled);
        unsafe { denoise::studioLendDenoiseMemory(zc.device, std::ptr::null_mut()) };
        filtered?;

        let oidn_gpu_ms = t_oidn.elapsed().as_secs_f64() * 1000.0;
        self.last_zc_oidn_timings = Some(crate::oidn::FilterTimings {
            backend: crate::oidn::Backend::Metal,
            cpu_fallback: false,
            guide_scale: 1,
            beauty_ms: oidn_gpu_ms,
            total_ms: oidn_gpu_ms,
            beauty_pixels: u64::from(w) * u64::from(h),
            ..Default::default()
        });
        if ic_timings {
            let gpu_after_oidn = self.allocated_gpu_bytes().unwrap_or(0) as f64 / (1024.0 * 1024.0);
            if let Some((max_spp, mean_spp, final_active)) = adaptive_stats {
                eprintln!(
                    "  [IC_TIMINGS] adaptive=true opaque={opaque_native} clean_aux={use_guides} q={q_int} max_spp={max_spp} mean_spp={mean_spp:.2} final_active={final_active} trace={trace_gpu_ms:.1}ms guides={guides_gpu_ms:.1}ms oidn={oidn_gpu_ms:.1}ms gpu_mb={:.1}->{gpu_after_oidn:.1}",
                    gpu_before_oidn.unwrap_or(0.0),
                );
            } else {
                eprintln!(
                    "  [IC_TIMINGS] adaptive=false opaque={opaque_native} clean_aux={use_guides} q={q_int} trace={trace_gpu_ms:.1}ms guides={guides_gpu_ms:.1}ms oidn={oidn_gpu_ms:.1}ms gpu_mb={:.1}->{gpu_after_oidn:.1}",
                    gpu_before_oidn.unwrap_or(0.0),
                );
            }
        }
        let t_pack = Instant::now();

        // 4. GPU tone-map + pack into rgba8unorm texture & packed buffer.
        if !use_adaptive && self.export_temporal {
            self.encode_export_temporal(w, h, false);
        } else if let Some(zc) = self.oidn_zc.as_mut() {
            zc.temporal.previous_camera = None;
        }
        // After the history, so that no frame hands its own to the next.
        if !self.whole_paths {
            self.restore_relief(self.oidn_zc.as_ref().unwrap().output(), self.exposure);
        }
        if self.centred && !use_adaptive {
            let denoised = self.oidn_zc.as_ref().unwrap().output().clone();
            self.keep_film_guide(&denoised, if floor_apart { 1 + u32::from(light_apart) } else { 0 });
        }
        let as_traced = self.whole_paths && use_adaptive;
        if as_traced {
            let picture = self.oidn_zc.as_ref().unwrap().output().clone();
            self.show_traced(&picture);
            if !self.centred {
                self.film_guide = None;
            }
        }
        // One pass adds the backdrop itself only where it also draws its floor.
        let mut backdrop = self.backdrop;
        if !self.film_holds_backdrop() && backdrop[3] > 0.5 {
            backdrop[3] = 2.0;
        }
        if floor_apart {
            backdrop[3] = 3.0;
        }
        // Where the guide pass draws the light seen directly it has rays of its
        // own, and stills have many more. This path spends about 16 a pixel.
        let glow_rays = if use_adaptive || use_guides || light_apart { 0.0 } else { 16.0 * sample_scale.max(1) as f32 };
        let pack_params = Pack {
            dims: [w, h, 0, 0],
            // Rays spread over the whole filter need no neighbours: see film_jitter().
            film_weight: if use_adaptive || use_guides || (self.ebuf_full && !opaque_native) {
                0.0
            } else {
                self.pixel_filter.neighbour_weight()
            },
            texture_only: u32::from(texture_only),
            flip_y: u32::from(flip_y),
            // 0 = ordinary filter, 1 = directional emitter footprint,
            // 2 = residual lens sampling noise on opaque interiors,
            // 3 = all but the light seen directly, which has the whole footprint.
            // 4 = none at all, for the picture is the film itself.
            film_mode: if as_traced {
                4
            } else if use_guides && self.base.cam_pos[3] > 0.0 {
                2
            } else if light_apart {
                3
            } else {
                u32::from(directional_film)
            },
            backdrop,
            glow_rays,
            wax: f32::from(self.scene_caps & super::CAP_SUBSURFACE != 0),
            haze: f32::from(self.even_haze),
            pad: 0.0,
        };
        let slot = {
            let zc_mut = self.oidn_zc.as_mut().unwrap();
            // CPU readback only needs an unused texture binding. A 1×1
            // placeholder keeps the full-sized ring lazy until GPU output.
            let (s, tw, th) = if texture_only {
                zc_mut.frame_slot = (zc_mut.frame_slot + 1) % OIDN_FRAME_RING;
                (zc_mut.frame_slot, w, h)
            } else {
                (0, 1, 1)
            };
            zc_mut.ensure_pack_slot(&self.device, s, tw, th, &self.ebuf, &self.packed, [&self.bgsum, &self.accum, &self.gbuf]);
            s
        };
        let zc = self.oidn_zc.as_ref().unwrap();
        let pack_group = zc.pack_groups[slot].as_ref().unwrap();
        self.queue.write_buffer(&zc.pack_params, 0, bytemuck::bytes_of(&pack_params));
        let mut enc = self.device.create_command_encoder(&Default::default());
        if floor_apart {
            self.even_floor(&mut enc);
        }
        if glow_rays > 0.0 {
            zc.even_glow(&mut enc, slot, w, h);
        }
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&zc.pack);
            pass.set_bind_group(0, pack_group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        if texture_only {
            self.queue.submit([enc.finish()]);
            // Not where it is to be cut in layers with pictures of their own.
            if as_traced && self.first_hits.is_none() {
                self.keep_rest();
            }
            self.timings.denoise_ms += oidn_start.elapsed().as_secs_f64() * 1000.0;
            let tex = self.oidn_zc.as_ref().unwrap().frame_images[slot].as_ref().unwrap().clone();
            return Ok((Vec::new(), Some(tex), start.elapsed().as_secs_f64() * 1000.0));
        }
        let readback_bytes = u64::from(w) * u64::from(h) * 4;
        enc.copy_buffer_to_buffer(&self.packed, 0, &self.readback, 0, readback_bytes);
        self.queue.submit([enc.finish()]);
        let slice = self.readback.slice(..readback_bytes);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.wait();
        let bytes = slice.get_mapped_range().unwrap().to_vec();
        self.readback.unmap();
        if ic_timings {
            let pack_gpu_ms = t_pack.elapsed().as_secs_f64() * 1000.0;
            eprintln!("  [IC_TIMINGS] opaque_native={opaque_native} q={q_int} trace={trace_gpu_ms:.1}ms guides+copy={guides_gpu_ms:.1}ms oidn={oidn_gpu_ms:.1}ms pack+rb={pack_gpu_ms:.1}ms");
        }
        self.timings.denoise_ms += oidn_start.elapsed().as_secs_f64() * 1000.0;
        Ok((bytes, None, start.elapsed().as_secs_f64() * 1000.0))
    }
}

#[cfg(test)]
#[test]
fn native_guides_match_mapped_normals_and_instance_tint() {
    use crate::{
        math::{Vec3, v3},
        mesh::Mesh,
        scene::{self, Camera, Material, Object},
    };

    let mut r = Renderer::new(32, 32).expect("GPU");
    if !r.has_hardware_rt() {
        return;
    }
    r.hardware_rt = true;
    let mut scene = scene::preset("hero", "blue", 0.).unwrap();
    scene.camera = Camera::lens(v3(0., 0., 100.), Vec3::ZERO, 48., 4.);
    scene.shadow_catcher = false;
    scene.lights.clear();
    scene.materials = vec![Material {
        emission: Vec3::splat(1.),
        ..Material::dielectric(Vec3::splat(0.8), 0.8)
    }];
    scene.objects = vec![Object {
        material: 0,
        mesh: Mesh {
            positions: vec![v3(-50., -50., 0.), v3(50., -50., 0.), v3(0., 50., 0.)],
            normals: vec![v3(0., 0., 1.); 3],
            uvs: vec![[0., 0.], [1., 0.], [0.5, 1.]],
            indices: vec![[0, 1, 2]],
            ..Default::default()
        },
    }];
    scene.exposure = 1.;
    let mut p = scene.prepare();
    p.materials[0].maps[3] = 0.;
    p.materials[0].policy[1] = 15.; // Unlit emission inherits instance color.
    let offset = 4 * p.lights.len();
    p.sdata[offset + 4][3] = 1.;
    for (i, channel) in [0.25, 0.5, 1.].into_iter().enumerate() {
        p.sdata[offset + 6 + i][3] = channel;
    }
    r.set_scene(&scene, &p);
    r.set_maps(&[255, 128, 255, 255], 1, 1, 1);
    assert!(r.use_native_guides());
    let mut encoder = r.device.create_command_encoder(&Default::default());
    r.encode_guides_native(&mut encoder, 64, false, super::Guides::All);
    r.queue.submit([encoder.finish()]);
    let center = (16 * 32 + 16) * 4;
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    for (buffer, expected) in [
        (&r.gbuf, [diagonal, 0., diagonal]),
        (&r.bgsum, [0.2, 0.4, 0.8]),
        (&r.ebuf, [0.25, 0.5, 1.]),
    ] {
        let values = r.read_f32(buffer, 32 * 32 * 16);
        let actual = &values[center..center + 3];
        assert!(
            actual.iter().zip(expected).all(|(a, b)| (a - b).abs() < 0.005),
            "guide {actual:?} vs {expected:?}"
        );
    }
}

#[cfg(test)]
#[test]
fn reflected_instances_preserve_normal_map_axes() {
    use crate::{
        math::{Vec3, v3},
        mesh::Mesh,
        scatter::Instance,
        scene::{self, Camera, GpuTextureMap, Material, Object},
    };
    let mut r = Renderer::new(32, 32).expect("GPU");
    if !r.has_hardware_rt() {
        return;
    }
    r.hardware_rt = true;
    let mut scene = scene::preset("hero", "blue", 0.).unwrap();
    scene.camera = Camera::lens(v3(0., 0., 100.), Vec3::ZERO, 48., 4.);
    scene.shadow_catcher = false;
    scene.lights.clear();
    scene.materials = vec![Material::dielectric(Vec3::splat(0.8), 0.8)];
    scene.objects = vec![Object {
        material: 0,
        mesh: Mesh {
            positions: vec![v3(-50., -50., 0.), v3(50., -50., 0.), v3(0., 50., 0.)],
            normals: vec![v3(0., 0., 1.); 3],
            uvs: vec![[0., 0.], [1., 0.], [0.5, 1.]],
            indices: vec![[0, 1, 2]],
            ..Default::default()
        },
    }];
    scene.instances = vec![Instance::default()];
    let center = (16 * 32 + 16) * 4;
    r.set_maps(&[255, 255, 255, 255], 1, 1, 1);
    for (imported, uv_y) in [(false, 1.), (true, 1.), (true, -1.)] {
        for (x, y) in [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)] {
            // Native transforms can include reflections, even though the
            // scatter tool only generates positive scale factors.
            let mut p = scene.prepare();
            let offset = 4 * p.lights.len();
            for row in [0, 3, 6] {
                p.sdata[offset + row][0] = x;
                p.sdata[offset + row + 1][1] = y;
            }
            let m = &mut p.instancing.as_mut().unwrap().placements[0].transform;
            m[0] = x;
            m[5] = y;
            let mat = &mut p.materials[0];
            mat.maps2[3] = 1.;
            if imported {
                mat.imported[5] = [1., 0., 0., 1.];
                mat.physical_maps[4] = GpuTextureMap {
                    info: [0.; 4],
                    u: [1., 0., 0., 0.],
                    v: [0., uv_y, 0., 0.],
                };
            } else {
                mat.maps[3] = 0.;
            }
            r.set_scene(&scene, &p);
            r.trace(1, 1, true, 64);
            let normal = r.read_f32(&r.gbuf, 32 * 32 * 16);
            let n = &normal[center..center + 2];
            assert!(
                (n[0] - x / 3.).abs() < 0.005 && (n[1] - uv_y * y / 3.).abs() < 0.005,
                "trace {x} {y} imported={imported}: {n:?}"
            );
            if !imported {
                assert!(r.use_native_guides());
                let mut enc = r.device.create_command_encoder(&Default::default());
                r.encode_guides_native(&mut enc, 64, false, super::Guides::All);
                r.queue.submit([enc.finish()]);
                let guide = r.read_f32(&r.gbuf, 32 * 32 * 16);
                let n = &guide[center..center + 3];
                assert!(
                    n.iter()
                        .zip([x, y, 1.])
                        .all(|(a, b)| (a - b / 3f32.sqrt()).abs() < 0.005),
                    "guide {x} {y}: {n:?}"
                );
            }
        }
    }
}

/// A picture that gives way to newer input is traced in parts. They must add up
/// to the one that is not, and leave nothing behind when it is stopped.
#[cfg(test)]
#[test]
fn a_picture_that_gives_way_is_the_same_picture() {
    use crate::{oidn::Quality, scene};
    use std::cell::Cell;
    let (w, h) = (1280, 716);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    for caustics in [false, true] {
        let scene = scene::preset("hero", "glass", 0.).unwrap();
        r.set_scene(&scene, &scene.prepare());
        r.caustics_enabled = caustics;
        let film = |r: &mut Renderer, cancelled: Option<&dyn Fn() -> bool>| {
            r.reset_export_temporal();
            r.render_instant_cycles_texture_interruptible(2, 4, Quality::High, false, cancelled)?;
            Ok::<_, String>([r.read_f32(&r.accum, u64::from(w * h) * 16), r.read_f32(&r.gbuf, u64::from(w * h) * 16)])
        };
        // The GPU adds up light in another order from one time to the next, and
        // turns a few rays the other way. Other samples show in far more pixels.
        let others = |a: &[Vec<f32>; 2], b: &[Vec<f32>; 2]| -> usize {
            let other = |(a, b): &(&[f32], &[f32])| a.iter().zip(*b).any(|(a, b)| (a - b).abs() > 0.02);
            a.iter().zip(b).map(|(a, b)| a.chunks(4).zip(b.chunks(4)).filter(other).count()).sum()
        };
        let most = (w * h / 10_000) as usize;
        film(&mut r, None).unwrap();
        let whole = film(&mut r, None).unwrap();
        let same = |film: [Vec<f32>; 2], what: &str| {
            let other = others(&film, &whole);
            eprintln!("{what}, caustics {caustics}: {other} pixels differ");
            assert!(other <= most, "{what}, caustics {caustics}: {other} pixels differ");
        };
        same(film(&mut r, None).unwrap(), "the same twice");
        let asked = Cell::new(0);
        let count = || { asked.set(asked.get() + 1); false };
        same(film(&mut r, Some(&count)).unwrap(), "in parts");
        let all = asked.get();
        // While it is traced, looked at again and filtered.
        for stop in (1..8).map(|k| all * k / 8).chain([all - 2]) {
            let asked = Cell::new(0);
            let stopped = || { asked.set(asked.get() + 1); asked.get() > stop };
            // How many parts there are goes by the time they take.
            match film(&mut r, Some(&stopped)) {
                Err(e) => assert_eq!(e, crate::SUPERSEDED),
                Ok(film) => { assert!(stop > all / 2, "not stopped at {stop} of {all}"); same(film, "done before") }
            }
            same(film(&mut r, None).unwrap(), &format!("after one stopped at {stop} of {all}"));
            // What it gave way to is gone by the next time it asks.
            let asked = Cell::new(0);
            let briefly = || { asked.set(asked.get() + 1); asked.get() == stop };
            let result = film(&mut r, Some(&briefly));
            assert_eq!(result.is_err_and(|e| e == crate::SUPERSEDED), asked.get() >= stop, "told once, at {stop} of {all}");
            same(film(&mut r, None).unwrap(), &format!("after one told once at {stop} of {all}"));
        }
    }
}

#[cfg(test)]
#[test]
fn native_planes_survive_resize_and_texture_output_without_changing_raw_samples() {
    use crate::{oidn::Quality, scene};
    let (w, h) = (130, 74);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    let scene = scene::preset("hero", "blue", 0.).unwrap();
    r.set_scene(&scene, &scene.prepare());
    r.resampled_gi = false;
    r.resampled_lighting = false;
    r.caustics_enabled = false;
    r.refine = false;
    let render = |r: &mut Renderer| r.render_instant_cycles(1, 4, Quality::High).unwrap().0;
    r.instant_cycles = true;
    r.trace(1, 4, true, 64);
    r.instant_cycles = false;
    let raw = r.read_f32(&r.accum, u64::from(w * h) * 16);
    // A texture uses the initial tiny packed buffer. An intervening
    // conventional resolve grows it outside of the native path.
    let _texture = r.render_instant_cycles_texture(1, 4, Quality::High, false).unwrap();
    r.trace(1, 4, true, 64);
    let _ = r.finish(0);
    let mixed = render(&mut r);
    r.resize(128, 72).unwrap();
    r.resize(w, h).unwrap();
    let original = render(&mut r);
    assert!(mixed == original, "stale packed buffer after conventional resolve");
    assert!(original.chunks_exact(4).any(|p| p[0] > 0 && p[0] != p[2]));
    // The floor is finished in place, so only what hides it all stays as traced.
    assert!(r.film_reset);
    let covered = r.read_f32(&r.ebuf, u64::from(w * h) * 16);
    let after = r.read_f32(&r.accum, u64::from(w * h) * 16);
    let kept = |film: &[f32]| -> Vec<[f32; 3]> {
        film.chunks_exact(4).zip(covered.chunks_exact(4)).filter(|(_, c)| c[3] == 1.).map(|(p, _)| [p[0], p[1], p[2]]).collect()
    };
    assert!(kept(&raw).len() > 1000 && kept(&raw) == kept(&after), "OIDN changed raw samples");
    let zc = r.oidn_zc.as_ref().unwrap();
    assert!(zc.frame_images.iter().flatten().all(|t| t.width() == 1));
    for i in 0..5 {
        let (tex, _) = r
            .render_instant_cycles_texture(1, 4, Quality::High, i % 2 == 1)
            .unwrap();
        assert_eq!((tex.width(), tex.height()), (w, h));
        // Exercise both pack paths while frames remain queued, wrapping the ring.
        if i == 1 {
            assert!(render(&mut r) == original);
        }
    }
    // Revisit the old size without rendering at the intermediate size.
    // Cached groups must not keep pointing at the old planes.
    r.resize(160, 90).unwrap();
    r.resize(w, h).unwrap();
    assert!(
        render(&mut r) == original,
        "stale bindings after A→B→A resize"
    );
    r.resize(128, 72).unwrap();
    assert_eq!(render(&mut r).len(), 128 * 72 * 4);
    r.resize(w, h).unwrap();
    assert!(render(&mut r) == original, "resize changed the image");
}

#[cfg(test)]
#[test]
fn smooth_dof_aux_preserves_in_focus_and_smooths_defocused_without_race() {
    let (w, h) = (32u32, 32u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_zero_copy_oidn() {
        return;
    }
    r.oidn_zc
        .as_mut()
        .unwrap()
        .ensure_bound(w, h, 5, false, &r.device, &r.queue, &r.oidn_mtl)
        .expect("bind");
    let pixels = (w * h) as usize;
    let mut alb = vec![0.0f32; pixels * 4];
    let mut nrm = vec![0.0f32; pixels * 4];
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            let checker = if (x + y) % 2 == 0 { 1.0f32 } else { 0.0f32 };
            let defocused = x >= w / 2;
            let blur = if defocused { 6.0 } else { 0.0 };
            alb[idx * 4..idx * 4 + 4].copy_from_slice(&[checker, 1.0 - checker, 0.5, 0.0]);
            let nx = if checker > 0.5 { 0.6 } else { -0.6 };
            nrm[idx * 4..idx * 4 + 4].copy_from_slice(&[nx, 0.0, 0.8, blur]);
        }
    }
    r.queue.write_buffer(&r.bgsum, 0, bytemuck::cast_slice(&alb));
    r.queue.write_buffer(&r.gbuf, 0, bytemuck::cast_slice(&nrm));
    r.smooth_guides(w, h, 0., None);
    let out_alb = r.read_f32(&r.bgsum, (pixels * 16) as u64);
    let out_nrm = r.read_f32(&r.gbuf, (pixels * 16) as u64);
    // In-focus left half must remain bit-exact untouched.
    for y in 2..h - 2 {
        for x in 2..(w / 2 - 2) {
            let idx = (y * w + x) as usize * 4;
            assert_eq!(out_alb[idx..idx + 3], alb[idx..idx + 3], "in-focus albedo altered at ({x},{y})");
            assert_eq!(out_nrm[idx..idx + 3], nrm[idx..idx + 3], "in-focus normal altered at ({x},{y})");
        }
    }
    // Defocused right half interior must converge close to the checkerboard mean (0.5, 0.5, 0.5)
    // and unit normal (0, 0, 1).
    for y in 6..h - 6 {
        for x in (w / 2 + 6)..(w - 6) {
            let idx = (y * w + x) as usize * 4;
            assert!((out_alb[idx] - 0.5).abs() < 0.08, "defocused albedo not smoothed at ({x},{y}): {:?}", &out_alb[idx..idx + 3]);
            assert!((out_nrm[idx]).abs() < 0.08 && out_nrm[idx + 2] > 0.99, "defocused normal not smoothed at ({x},{y}): {:?}", &out_nrm[idx..idx + 3]);
        }
    }
}

/// Behind something far out of focus the normals are as grainy as the few rays
/// that passed it. The filter drew that as scratches.
#[cfg(test)]
#[test]
fn normals_lose_their_grain_behind_something_blurred_and_keep_their_edges() {
    let (w, h) = (96u32, 64u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_zero_copy_oidn() {
        return;
    }
    r.oidn_zc
        .as_mut()
        .unwrap()
        .ensure_bound(w, h, 6, false, &r.device, &r.queue, &r.oidn_mtl)
        .expect("bind");
    let at = |x: u32, y: u32| (y * w + x) as usize * 4;
    let mut albedo = vec![0.0f32; (w * h) as usize * 4];
    let mut guide = albedo.clone();
    for y in 0..h {
        for x in 0..w {
            // 64 rays: some meet the veil, which faces up, the others what is
            // behind it, a wall and from column 48 the side of a box.
            let luck = ((x * 73 + y * 151).wrapping_mul(2654435761) >> 16) as f32 / 65536. - 0.5;
            let veil = 0.4 + 0.12 * luck;
            let behind = if x < 48 { [0., 1. - veil] } else { [1. - veil, 0.] };
            let n = crate::math::v3(behind[0], veil, behind[1]).normalize();
            albedo[at(x, y)..at(x, y) + 4].copy_from_slice(&[veil, veil, veil, 1.]);
            guide[at(x, y)..at(x, y) + 4].copy_from_slice(&[n.x, n.y, n.z, 60.]);
        }
    }
    r.queue.write_buffer(&r.bgsum, 0, bytemuck::cast_slice(&albedo));
    r.queue.write_buffer(&r.gbuf, 0, bytemuck::cast_slice(&guide));
    r.smooth_guides(w, h, 0.35, Some(4. / 64.));
    let out = r.read_f32(&r.gbuf, u64::from(w * h) * 16);
    let grain = |all: &[f32]| {
        let rows = (14..h - 14).flat_map(|y| (14..34).map(move |x| (x, y)));
        rows.map(|(x, y)| (all[at(x, y) + 1] - all[at(x + 1, y) + 1]).powi(2)).sum::<f32>().sqrt()
    };
    assert!(grain(&out) < 0.25 * grain(&guide), "grain left: {} of {}", grain(&out), grain(&guide));
    for y in 14..h - 14 {
        let [before, after] = [47, 48].map(|x| out[at(x, y)]);
        assert!(before < 0.02 && after > 0.75, "the edge is gone in row {y}: {before} {after}");
    }
    let colours = r.read_f32(&r.bgsum, u64::from(w * h) * 16);
    assert_eq!(colours, albedo, "the filter cleans those itself");
}

#[cfg(test)]
#[test]
fn a_blurred_edge_met_by_few_lens_samples_leaves_no_dots_in_the_guide() {
    let (w, h) = (96u32, 64u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_zero_copy_oidn() {
        return;
    }
    r.oidn_zc
        .as_mut()
        .unwrap()
        .ensure_bound(w, h, 5, false, &r.device, &r.queue, &r.oidn_mtl)
        .expect("bind");
    let at = |x: u32, y: u32| (y * w + x) as usize * 4;
    let mut albedo = vec![0.0f32; (w * h) as usize * 4];
    let mut guide = albedo.clone();
    for y in 0..h {
        for x in 0..w {
            // A white shape in front of the focus fades over a dark wall
            // behind it: fewer and fewer pixels meet it towards the top.
            let cover = ((y as f32 - 24.) / 14.).clamp(0., 1.);
            let hits = (0..16u32).filter(|k| {
                let u = ((x * 73 + y * 151 + k * 97).wrapping_mul(2654435761) >> 16) as f32 / 65536.;
                u < cover * cover
            });
            let part = hits.count() as f32 / 16.;
            let (blur, depth) = if part > 0. { (6., 0.33) } else { (2.5, 0.36) };
            let light = 0.1 + 0.9 * part;
            albedo[at(x, y)..at(x, y) + 4].copy_from_slice(&[light, light, light, depth]);
            guide[at(x, y)..at(x, y) + 4].copy_from_slice(&[0., 0., 1., blur]);
        }
    }
    r.queue.write_buffer(&r.bgsum, 0, bytemuck::cast_slice(&albedo));
    r.queue.write_buffer(&r.gbuf, 0, bytemuck::cast_slice(&guide));
    r.smooth_guides(w, h, 0.35, None);
    let out = r.read_f32(&r.bgsum, u64::from(w * h) * 16);
    let mut worst = 0f32;
    for y in 14..h - 14 {
        for x in 14..w - 14 {
            let dot = out[at(x, y)] - 0.5 * (out[at(x - 1, y)] + out[at(x + 1, y)]);
            worst = worst.max(dot.abs());
        }
    }
    assert!(worst < 0.012, "a dot of {worst} on the edge");
    // The shape still ends where it did.
    assert!(out[at(48, 14)] < 0.12 && out[at(48, 48)] > 0.95);
}

#[cfg(test)]
#[test]
fn blurred_coverage_loses_its_grain_and_sharp_coverage_stays_exact() {
    let (w, h) = (160u32, 64u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_zero_copy_oidn() {
        return;
    }
    r.oidn_zc
        .as_mut()
        .unwrap()
        .ensure_bound(w, h, 5, false, &r.device, &r.queue, &r.oidn_mtl)
        .expect("bind");
    let at = |x: u32, y: u32| (y * w + x) as usize * 4;
    let grain = |x: u32, y: u32| f32::from((x * 7 + y * 13) % 5 < 2);
    let mut emission = vec![0.0f32; (w * h) as usize * 4];
    let mut guide = emission.clone();
    for y in 0..h {
        for x in 0..w {
            // In focus on the left, out of it on the right.
            emission[at(x, y) + 3] = if x < 80 { f32::from(x < 16) } else { grain(x, y) };
            guide[at(x, y) + 3] = if x < 80 { 0. } else { 16. };
        }
    }
    r.queue.write_buffer(&r.ebuf, 0, bytemuck::cast_slice(&emission));
    r.queue.write_buffer(&r.gbuf, 0, bytemuck::cast_slice(&guide));
    r.smooth_coverage(w, h, [0.3, 0.], None);
    let out = r.read_f32(&r.ebuf, u64::from(w * h) * 16);
    for y in 14..h - 14 {
        for x in 0..40 {
            assert_eq!(out[at(x, y) + 3], emission[at(x, y) + 3], "sharp coverage changed at ({x},{y})");
        }
        for x in 104..w - 14 {
            let cover = out[at(x, y) + 3];
            assert!((cover - 0.4).abs() < 0.06, "grain left at ({x},{y}): {cover}");
        }
    }
    // The temporal filter reads the blur next, in pixels.
    let blur = r.read_f32(&r.gbuf, u64::from(w * h) * 16);
    assert!(blur.chunks(4).all(|p| p[3].abs() <= 16.), "a mark was left in the blur");
}

/// An empty pixel has the most blur of what is around it. That spread the sharp
/// outline of one thing over the empty pixels beside it, as a dark halo, wherever
/// another one far out of focus came near.
#[cfg(test)]
#[test]
fn an_outline_stays_sharp_beside_something_far_out_of_focus() {
    let (w, h) = (160u32, 64u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_zero_copy_oidn() {
        return;
    }
    r.oidn_zc
        .as_mut()
        .unwrap()
        .ensure_bound(w, h, 5, false, &r.device, &r.queue, &r.oidn_mtl)
        .expect("bind");
    let at = |x: u32, y: u32| (y * w + x) as usize * 4;
    let mut emission = vec![0.0f32; (w * h) as usize * 4];
    let mut guide = emission.clone();
    for y in 0..h {
        for x in 0..w {
            // Nearly in focus up to column 72, then nothing, then a soft edge as
            // 128 rays count it. A few of those also pass over the first.
            let ramp = (x as f32 - 76.).clamp(0., 60.) / 60.;
            let noise = ((x * 7 + y * 13) % 5) as f32 / 4. - 0.5;
            let soft = ramp + noise * 0.08 * (ramp * (1. - ramp) * 4.).sqrt();
            emission[at(x, y) + 3] = if x < 72 { 1. } else { soft.clamp(0., 1.) };
            guide[at(x, y) + 3] = match x {
                ..60 => 1.2,
                60..72 => if (x + y) % 3 == 0 { 60. } else { 1.2 },
                _ if soft > 0. => 60.,
                _ => -1e-3,
            };
        }
    }
    r.queue.write_buffer(&r.ebuf, 0, bytemuck::cast_slice(&emission));
    r.queue.write_buffer(&r.gbuf, 0, bytemuck::cast_slice(&guide));
    r.smooth_coverage(w, h, [0.1, 4. / 128.], None);
    let out = r.read_f32(&r.ebuf, u64::from(w * h) * 16);
    let grain = |all: &[f32]| (14..h - 14).map(|y| (all[at(106, y) + 3] - 0.5).abs()).sum::<f32>() / (h - 28) as f32;
    for y in 14..h - 14 {
        for x in 0..76 {
            let (cover, was) = (out[at(x, y) + 3], emission[at(x, y) + 3]);
            assert!((cover - was).abs() < 0.01, "the outline moved at ({x},{y}): {was} to {cover}");
        }
    }
    assert!(grain(&out) < 0.6 * grain(&emission), "grain left: {} of {}", grain(&out), grain(&emission));
}

#[cfg(test)]
#[test]
fn the_edge_of_a_glow_is_even_and_lettering_in_it_stays_sharp() {
    let (w, h) = (160u32, 96u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_zero_copy_oidn() {
        return;
    }
    r.oidn_zc
        .as_mut()
        .unwrap()
        .ensure_bound(w, h, 5, false, &r.device, &r.queue, &r.oidn_mtl)
        .expect("bind");
    let at = |x: u32, y: u32| (y * w + x) as usize * 4;
    // How many of 16 rays meet something that covers this share of a pixel.
    let mut seed = 1u32;
    let mut met = |share: f32| {
        let rays = (0..16).filter(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 16_777_216.0 < share
        });
        rays.count() as f32 / 16.0
    };
    // A glowing sheet from row 40 down, whose edge covers 15% of row 39, and
    // black strokes on it from row 60: one and two pixels wide, and dots.
    // From row 80 it shows a grainy picture, which is one surface.
    let picture = 80;
    let mut light = vec![0.0f32; (w * h) as usize * 4];
    for y in 0..h {
        for x in 0..w {
            let stroke = y >= 60 && match x / 40 {
                0 => false,
                1 => x % 5 == 0,
                2 => y % 6 < 2,
                _ => x % 4 == 0 && y % 4 == 0,
            };
            let lit = match y {
                39 => met(0.15),
                _ if y >= picture => met(0.5),
                _ => f32::from(y >= 40 && !stroke),
            };
            light[at(x, y)..at(x, y) + 4].copy_from_slice(&[0.7 * lit, 0.7 * lit, 0.7 * lit, 1.0]);
        }
    }
    r.queue.write_buffer(&r.ebuf, 0, bytemuck::cast_slice(&light));
    // The tracer marks where surfaces share a pixel in the distance's last bit.
    let distance = |y: u32| f32::from_bits(7.0f32.to_bits() | u32::from(y + 10 < picture));
    let depth: Vec<f32> = (0..w * h).flat_map(|i| [distance(i / w); 4]).collect();
    r.queue.write_buffer(&r.bgsum, 0, bytemuck::cast_slice(&depth));
    let params = Pack {
        dims: [w, h, 0, 0],
        film_weight: 0.0,
        texture_only: 0,
        flip_y: 0,
        film_mode: 0,
        backdrop: [0.0; 4],
        glow_rays: 16.0,
        wax: 0.0,
        haze: 0.0,
        pad: 0.0,
    };
    r.oidn_zc.as_mut().unwrap().ensure_pack_slot(&r.device, 0, 1, 1, &r.ebuf, &r.packed, [&r.bgsum, &r.accum, &r.gbuf]);
    let zc = r.oidn_zc.as_ref().unwrap();
    r.queue.write_buffer(&zc.pack_params, 0, bytemuck::bytes_of(&params));
    let mut enc = r.device.create_command_encoder(&Default::default());
    zc.even_glow(&mut enc, 0, w, h);
    r.queue.submit([enc.finish()]);
    let out = r.read_f32(&r.bgsum, u64::from(w * h) * 16);
    let spread = |row: &[f32]| {
        let edge = (8..w - 8).map(|x| row[at(x, 39)]);
        let mean = edge.clone().sum::<f32>() / edge.len() as f32;
        (edge.map(|v| (v - mean).powi(2)).sum::<f32>() / (w - 16) as f32).sqrt()
    };
    let (before, after) = (spread(&light), spread(&out));
    assert!(after < 0.4 * before, "the edge is still dotted: {before} became {after}");
    for y in 0..h {
        for x in 0..w {
            assert_eq!(out[at(x, y) + 3], distance(y), "the first-hit distance changed at ({x},{y})");
            let (was, now) = (light[at(x, y)], out[at(x, y)]);
            assert!(y < picture || now == was, "the picture changed at ({x},{y})");
            assert!(y == 39 || (now - was).abs() < 0.02, "({x},{y}) went from {was} to {now}");
        }
    }
}

#[cfg(test)]
#[test]
fn a_slightly_blurred_glowing_edge_is_even_in_video() {
    use crate::{
        environment::World,
        math::{Vec3, v3},
        mesh::Mesh,
        oidn::Quality,
        scene::{Camera, Material, Object, Scene},
    };
    let (w, h) = (128u32, 128u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    // A glowing sheet whose straight edge covers a fifth of one column, a
    // little behind the focus.
    let mut camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 50., 1.);
    camera.focus = Some(v3(0., 0., -5.));
    let edge = 0.2 * 10. * (0.5 * camera.fov.to_radians()).tan() / h as f32;
    let sheet = |right: f32, z: f32| Mesh {
        positions: vec![v3(-10., -10., z), v3(right, -10., z), v3(right, 10., z), v3(-10., 10., z)],
        normals: vec![v3(0., 0., 1.); 4],
        uvs: vec![[0., 0.]; 4],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    };
    let mut scene = Scene {
        meters_per_unit: 1.,
        world: World::default(),
        // Glass, here behind the camera, keeps the light seen directly out of
        // the guide pass, which has rays of its own to spend on it.
        objects: vec![
            Object { mesh: sheet(edge, 0.), material: 0 },
            Object { mesh: sheet(10., 20.), material: 1 },
        ],
        materials: vec![
            Material {
                emission: Vec3::splat(0.7),
                specular: 0.,
                ..Material::dielectric(Vec3::ZERO, 0.7)
            },
            Material { transmission: 1., ..Material::dielectric(Vec3::splat(1.), 0.) },
        ],
        camera,
        lights: vec![],
        extra_lights: vec![],
        backdrop: Vec3::ZERO,
        environment: (Vec3::ZERO, Vec3::ZERO),
        exposure: 1.,
        shadow_catcher: false,
        layers: None,
        instances: vec![],
        scatters: vec![],
        terrains: vec![],
        displacements: vec![],
    };
    r.set_scene(&scene, &scene.prepare());
    r.set_void(Some([0.; 3]));
    r.caustics_enabled = false;
    r.instant_cycles = true;
    let spread = |at: &dyn Fn(u32) -> f32| {
        let mean = (0..h).map(at).sum::<f32>() / h as f32;
        ((0..h).map(|y| (at(y) - mean).powi(2)).sum::<f32>() / h as f32).sqrt()
    };
    // How uneven the edge is as traced, in the film and in the picture: the
    // mean of eight frames, as one alone says as much of its own noise.
    let edge = |r: &mut Renderer, scale: u32| {
        let mut sums = [0f32; 4];
        for seed in 1..9 {
            r.set_time_seed(seed);
            let (pixels, _) = r.render_instant_cycles(scale, 4, Quality::Balanced).unwrap();
            assert_eq!(r.last_trace_mode, 3);
            assert!(!r.use_native_guides());
            let film = r.read_f32(&r.bgsum, u64::from(w * h) * 16);
            let marked = |x: u32| (0..h).filter(|y| film[((y * w + x) * 4 + 3) as usize].to_bits() & 1 != 0).count();
            assert!(marked(64) > h as usize * 4 / 5, "{} marked", marked(64));
            assert_eq!((marked(40), marked(90)), (0, 0));
            let light = r.read_f32(&r.ebuf, u64::from(w * h) * 16);
            let at = |x: &[f32], y: u32| x[((y * w + 64) * 4) as usize];
            for (sum, one) in sums.iter_mut().zip([
                spread(&|y| at(&light, y)),
                spread(&|y| at(&film, y)),
                spread(&|y| 255. * at(&light, y).powf(1. / 2.2)),
                spread(&|y| f32::from(pixels[((y * w + 64) * 4) as usize])),
            ]) {
                *sum += one / 8.;
            }
        }
        sums
    };
    let [before, after, uneven, shown] = edge(&mut r, 1);
    assert!(after < 0.5 * before, "the edge is dotted: {before} became {after}");
    assert!(shown < 0.6 * uneven, "the picture's edge is dotted: {uneven} became {shown}");
    // With the rays of a video frame it is all but even.
    let [.., video] = edge(&mut r, 8);
    assert!(video < 0.2 * uneven, "the video's edge is dotted: {uneven} became {video}");
    // Many times brighter than white, its pixels are counted evenly as traced.
    scene.materials[0].emission = Vec3::splat(12.);
    r.set_scene(&scene, &scene.prepare());
    let [bright, ..] = edge(&mut r, 1);
    let alike = before * 12. / 0.7;
    assert!(bright < 0.5 * alike, "a dazzling edge is dotted: {bright} beside {alike}");
}

/// A distant bulb smaller than a pixel keeps its light, whichever rays find it.
#[cfg(test)]
#[test]
fn a_dazzling_speck_keeps_its_light() {
    use crate::{
        environment::World,
        math::{Vec3, v3},
        mesh::Mesh,
        oidn::Quality,
        scene::{Camera, Material, Object, Scene},
    };
    let (w, h) = (96u32, 96u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    let camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 50., 0.);
    let pixel = 10. * (0.5 * camera.fov.to_radians()).tan() / h as f32;
    let mut light = |width: f32| {
        // Sixteen of them, each elsewhere in its pixel.
        let objects = (0..16).map(|i| {
            let at = |k: i32, turn: f32| pixel * ((k * 16 - 24) as f32 + (i as f32 * turn).fract());
            let (x, y, half) = (at(i % 4, 0.7549), at(i / 4, 0.5698), 0.5 * width * pixel);
            let mesh = Mesh {
                positions: vec![v3(x - half, y - half, 0.), v3(x + half, y - half, 0.), v3(x + half, y + half, 0.), v3(x - half, y + half, 0.)],
                normals: vec![v3(0., 0., 1.); 4],
                uvs: vec![[0., 0.]; 4],
                indices: vec![[0, 1, 2], [0, 2, 3]],
                ..Default::default()
            };
            Object { mesh, material: 0 }
        });
        let scene = Scene {
            meters_per_unit: 1.,
            world: World::default(),
            objects: objects.collect(),
            materials: vec![Material { emission: Vec3::splat(12.), specular: 0., ..Material::dielectric(Vec3::ZERO, 0.7) }],
            camera: camera.clone(),
            lights: vec![],
            extra_lights: vec![],
            backdrop: Vec3::ZERO,
            environment: (Vec3::ZERO, Vec3::ZERO),
            exposure: 1.,
            shadow_catcher: false,
            layers: None,
            instances: vec![],
            scatters: vec![],
            terrains: vec![],
            displacements: vec![],
        };
        r.set_scene(&scene, &scene.prepare());
        r.set_void(Some([0.; 3]));
        r.caustics_enabled = false;
        r.instant_cycles = true;
        let mut sum = 0.;
        for seed in 1..17 {
            r.set_time_seed(seed);
            r.render_instant_cycles(8, 4, Quality::Balanced).unwrap();
            let traced = r.read_f32(&r.ebuf, u64::from(w * h) * 16);
            sum += traced.chunks_exact(4).map(|p| p[0]).sum::<f32>() / 16.;
        }
        sum / (16. * width * width)
    };
    let [speck, large] = [0.3, 4.].map(&mut light);
    println!("{speck} a pixel's area in a speck, {large} in a large one");
    assert!((speck / large - 1.).abs() < 0.15, "a speck gives {speck} a pixel's area, a large one {large}");
}

#[cfg(test)]
#[test]
fn video_without_a_floor_keeps_its_backdrop() {
    use crate::{oidn::Quality, scene};
    let (w, h) = (128u32, 72u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    let mut scene = scene::preset("hero", "blue", 0.).unwrap();
    scene.shadow_catcher = false;
    for f_stop in [0., 2.8] {
        scene.camera.f_stop = f_stop;
        r.set_scene(&scene, &scene.prepare());
        r.set_void(Some([0.9, 0.8, 0.7]));
        r.caustics_enabled = false;
        r.instant_cycles = true;
        let (pixels, _) = r.render_instant_cycles(1, 4, Quality::Balanced).unwrap();
        assert_eq!(r.last_trace_mode, 3);
        for x in [1, w - 2] {
            let corner = &pixels[((w + x) * 4) as usize..][..4];
            for (got, want) in corner.iter().zip([230u8, 204, 179, 255]) {
                assert!(got.abs_diff(want) <= 2, "f/{f_stop}: {corner:?}");
            }
        }
    }
}

#[cfg(test)]
#[test]
fn a_blurred_lamp_is_as_bright_in_a_still_as_in_video() {
    use crate::{math::{Vec3, v3}, mesh::Mesh, oidn::Quality, scene::{Camera, Material, Object, Scene}};
    let (w, h) = (128u32, 72u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    let lamp = Mesh {
        positions: vec![v3(-1., 0., 0.), v3(1., 0., 0.), v3(1., 1., 0.), v3(-1., 1., 0.)],
        normals: vec![v3(0., 0., 1.); 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    };
    let scene = Scene {
        meters_per_unit: 0.1,
        world: Default::default(),
        objects: vec![Object { mesh: lamp, material: 0 }],
        materials: vec![Material { emission: Vec3::splat(0.5), specular: 0., ..Material::dielectric(Vec3::ZERO, 0.7) }],
        camera: Camera { focus: Some(v3(0., 0.5, 4.)), ..Camera::lens(v3(0., 0.5, 8.), v3(0., 0.5, 0.), 50., 0.4) },
        lights: vec![],
        extra_lights: vec![],
        backdrop: Vec3::ZERO,
        environment: (Vec3::ZERO, Vec3::ZERO),
        exposure: 1.,
        shadow_catcher: false,
        layers: None,
        instances: vec![],
        scatters: vec![],
        terrains: vec![],
        displacements: vec![],
    };
    r.set_scene(&scene, &scene.prepare());
    r.caustics_enabled = false;
    assert!(r.use_native_guides());
    let light = |r: &Renderer| r.read_f32(&r.accum, u64::from(w * h) * 16).chunks_exact(4).map(|p| p[0]).sum::<f32>();
    r.render_instant_cycles(8, 4, Quality::Balanced).unwrap();
    let video = light(&r);
    let cfg = AdaptiveConfig { min_samples: 64, max_samples: 64, ..Default::default() };
    r.render_instant_cycles_adaptive_texture_interruptible(1, 4, Quality::High, false, cfg, None).unwrap();
    let still = light(&r);
    assert!((still / video - 1.).abs() < 0.05, "{still} in a still, {video} in video");
}

#[cfg(test)]
#[test]
fn adaptive_still_honors_custom_sample_bounds_and_reports_metal_timings() {
    use crate::{oidn::{Backend, Quality}, scene};
    let (w, h) = (128, 72);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    let scene = scene::preset("hero", "blue", 0.).unwrap();
    r.set_scene(&scene, &scene.prepare());
    r.caustics_enabled = false;
    let cfg = AdaptiveConfig {
        min_samples: 12,
        max_samples: 20,
        relative_error: 0.01,
        absolute_error: 0.002,
        budget_ms: 0,
        fast_adaptive: false,
    };
    let (tex, _) = r
        .render_instant_cycles_adaptive_texture_interruptible(1, 4, Quality::High, false, cfg, None)
        .expect("adaptive render");
    assert_eq!((tex.width(), tex.height()), (w, h));
    assert!(
        (12..=20).contains(&r.samples),
        "adaptive still violated custom [12, 20] sample bounds: got {}",
        r.samples
    );
    let timings = r.last_zc_oidn_timings.expect("zero-copy Metal OIDN timings recorded");
    assert_eq!(timings.backend, Backend::Metal);
    assert_eq!(timings.beauty_pixels, u64::from(w) * u64::from(h));
    assert!(timings.total_ms > 0.0);

    // Zero noise threshold must disable adaptive early stopping so every pixel
    // runs the exact authored max_samples (verify both raw sample counts and full OIDN path).
    let (_, max_spp, mean_spp, final_active) = r
        .trace_adaptive_variable(AdaptiveConfig {
            min_samples: 4, max_samples: 16, relative_error: 0., absolute_error: 0.,
            budget_ms: 0, fast_adaptive: false,
        }, 4, 64, false, None)
        .expect("zero-threshold trace");
    assert_eq!(max_spp, 16);
    assert!((mean_spp - 16.0).abs() < 1e-3, "expected mean_spp=16.0, got {mean_spp}");
    assert_eq!(final_active, w * h, "zero noise_threshold must keep all pixels active");
    let counts = r.sample_counts();
    assert!(
        counts.iter().all(|&n| (n - 16.0).abs() < 0.5),
        "zero noise_threshold must not stop pixels early; min={:?}",
        counts.iter().copied().fold(f32::INFINITY, f32::min)
    );
    let zero_cfg = AdaptiveConfig {
        min_samples: 4,
        max_samples: 16,
        relative_error: 0.0,
        absolute_error: 0.0,
        budget_ms: 0,
        fast_adaptive: false,
    };
    r.render_instant_cycles_adaptive_texture_interruptible(1, 4, Quality::High, false, zero_cfg, None)
        .expect("zero-threshold adaptive render");
    assert_eq!(r.samples, 16, "zero noise_threshold must trace full max_samples");
}

#[cfg(test)]
#[test]
fn instant_product_preserves_detail_and_keeps_video_and_custom_sampling_separate() {
    use crate::{oidn::Quality, scene};
    let (w, h) = (128, 96);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    let mut scene = scene::preset("hero", "blue", 0.).unwrap();
    scene.shadow_catcher = true;
    scene.camera.f_stop = 0.;
    r.set_scene(&scene, &scene.prepare());
    r.set_void(Some([0.8; 3]));
    r.set_precomputed_caustics(true);
    r.caustics_enabled = false;
    r.instant_cycles = true;
    r.refine = true;
    r.detail_samples = 96;
    let (rgba, _) = r.render_instant_cycles(1, 4, Quality::High).unwrap();
    assert_eq!(rgba.len(), (w * h * 4) as usize);
    assert!(r.instant_cycles);
    assert_eq!(r.last_trace_mode, 0);
    if std::env::var("PM_STUDIO_OIDN_DEVICE").as_deref() != Ok("cpu") {
        assert!(r.oidn_zc.as_ref().unwrap().layered.is_some());
        let d = crate::oidn::Denoiser::new().unwrap();
        let host = r.resolve_product(&d, &|| false, true).unwrap();
        assert_eq!(rgba.len(), host.len());
        // GPU layered product filter uses FAST (4) auxiliary prefiltering while
        // the host fallback uses HIGH (6); verify tight RGB parity and exact alpha.
        let mut rgb_sum = 0u64;
        let mut rgb_max = 0u8;
        for (g, h) in rgba.chunks_exact(4).zip(host.chunks_exact(4)) {
            assert_eq!(g[3], h[3], "alpha must match host fallback exactly");
            for c in 0..3 {
                let diff = g[c].abs_diff(h[c]);
                rgb_sum += u64::from(diff);
                rgb_max = rgb_max.max(diff);
            }
        }
        let rgb_mean = rgb_sum as f64 / (w * h * 3) as f64;
        assert!(rgb_mean <= 0.5, "GPU vs host layered MAE drifted: {rgb_mean:.3}");
        assert!(rgb_max <= 12, "GPU vs host layered peak diff drifted: {rgb_max}");
    }
    let counts = r.sample_counts();
    assert!(counts.contains(&8.) || counts.contains(&16.), "expected quiet backdrop floor");
    assert!(counts.contains(&96.), "expected detail edge ceiling");
    assert!(counts.iter().all(|&s| (8.0..=96.0).contains(&s)));
    let (default_still, _) = r.render_instant_cycles(48, 4, Quality::High).unwrap();
    assert_eq!(r.last_trace_mode, 0);
    assert!(r.sample_counts().iter().all(|&s| s >= 48.));
    assert_eq!(rgba.len(), default_still.len());

    let cfg = AdaptiveConfig { fast_adaptive: true, max_samples: 96, ..Default::default() };
    let render = |r: &mut Renderer, config, cancel| {
        r.render_instant_cycles_adaptive_texture_interruptible(
            1, 4, Quality::High, true, config, cancel,
        )
    };
    let (texture, _) = render(&mut r, cfg, None).unwrap();
    assert_eq!((texture.width(), texture.height()), (w, h));
    // Native texture output must match the prepared film, including
    // orientation and alpha, within one RGBA8 rounding step.
    let (expected, _) = r.frame_pixels();
    let mut enc = r.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &r.readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h),
            },
        },
        texture.size(),
    );
    r.queue.submit([enc.finish()]);
    let slice = r.readback.slice(..u64::from(w * h * 4));
    slice.map_async(wgpu::MapMode::Read, |result| result.unwrap());
    r.wait();
    let stride = (w * 4) as usize;
    for (row, reference) in slice.get_mapped_range().unwrap().chunks_exact(stride)
        .zip(expected.chunks_exact(stride).rev())
    {
        assert!(row.iter().zip(reference).all(|(x, y)| x.abs_diff(*y) <= 1));
    }
    r.readback.unmap();
    assert!(r.sample_counts().iter().all(|&s| (8.0..=96.0).contains(&s)));
    assert!(r.instant_cycles);
    assert!(render(&mut r, cfg, Some(&|| true)).is_err());
    let custom = AdaptiveConfig {
        fast_adaptive: false, min_samples: 4, max_samples: 12,
        relative_error: 0., absolute_error: 0., ..cfg
    };
    render(&mut r, custom, None).unwrap();
    // Zero-copy preparation replaces accum.w with coverage. Use the
    // pre-denoise statistics for the strict custom sampling contract.
    assert_eq!(r.samples, 12);
    assert_eq!(r.timings.sample_mean, Some(12.));
    // Adaptive product renders must restore the scene's original world adaptive
    // row when no explicit override was active, so a subsequent fixed-floor
    // product still honors its full 48-sample minimum without early exit.
    assert!(r.last_adaptive.is_none());
    r.render_instant_cycles(48, 4, Quality::High).unwrap();
    assert_eq!(r.last_trace_mode, 0);
    assert!(
        r.sample_counts().iter().all(|&s| s >= 48.),
        "adaptive world settings leaked into subsequent fixed product still"
    );
    r.render_instant_cycles(1, 4, Quality::Balanced).unwrap();
    assert_eq!(r.last_trace_mode, 3);
    r.set_void(None);
    r.render_instant_cycles(1, 4, Quality::High).unwrap();
    assert_eq!(r.last_trace_mode, 3);
}


#[test]
fn product_filter_preserves_constant_planes_and_releases_buffers_on_resize() {
    let (w, h) = (65, 49);
    let mut r = Renderer::new(w, h).unwrap();
    if !r.has_zero_copy_oidn() || std::env::var("PM_STUDIO_OIDN_DEVICE").as_deref() == Ok("cpu") {
        return;
    }
    assert!(r.prepare_product_filter().unwrap().is_none());
    r.ensure_post_buffers();
    r.ensure_aov_buffer();
    r.shutter_guides = true;
    let n = (w * h) as usize;
    let guides = [[1f32; 4], [0., 1., 0., 0.]].repeat(n);
    r.queue.write_buffer(&r.aov, 0, bytemuck::cast_slice(&guides));
    for (beauty, shade) in [(true, false), (false, true), (false, false)] {
        let mut src = vec![[0.3f32, 0.5, 0.1, 0.625]; n];
        if beauty { src[n - 1][2] = 2.; }
        if shade { src[n - 1][3] = 0.; }
        r.queue.write_buffer(&r.display[0], 0, bytemuck::cast_slice(&src));
        let mut enc = r.device.create_command_encoder(&Default::default());
        let layers = r.filter_product(&mut enc, &mut Default::default(), &|| false).unwrap();
        assert_eq!(layers, u64::from(beauty) + u64::from(shade));
        let dst = r.read_f32(&r.display[0], n as u64 * 16);
        for (input, output) in src.iter().zip(dst.chunks_exact(4)) {
            if !beauty { assert_eq!(input[..3], output[..3]); }
            if !shade { assert_eq!(input[3], output[3]); }
        }
    }
    // Varying auxiliary guides with a constant beauty plane must still prefilter
    // aux guides before filtering the shade plane so cleanAux stays valid.
    let mut varying_guides = guides;
    varying_guides[2 * (n - 1)] = [0.2, 0.4, 0.8, 1.0];
    varying_guides[2 * (n - 1) + 1] = [0.0, 0.0, 1.0, 1.0];
    r.queue.write_buffer(&r.aov, 0, bytemuck::cast_slice(&varying_guides));
    let mut shade_only = vec![[0.3f32, 0.5, 0.1, 0.625]; n];
    shade_only[n - 1][3] = 0.;
    r.queue.write_buffer(&r.display[0], 0, bytemuck::cast_slice(&shade_only));
    let mut enc = r.device.create_command_encoder(&Default::default());
    let layers = r.filter_product(&mut enc, &mut Default::default(), &|| false).unwrap();
    assert_eq!(layers, 1);
    assert!(r.oidn_zc.as_ref().unwrap().layered.as_ref().unwrap().aux_cfg.get().is_some());
    let dst = r.read_f32(&r.display[0], n as u64 * 16);
    for (input, output) in shade_only.iter().zip(dst.chunks_exact(4)) {
        assert_eq!(input[..3], output[..3]);
    }
    r.resize(w + 1, h + 1).unwrap();
    assert!(r.oidn_zc.as_ref().unwrap().layered.is_none());
}

#[test]
fn product_filter_exercises_packed_aux_and_half_res_shade_on_large_odd_frames() {
    // Odd dimensions above 1.2 MP so half-res HIGH shade (641x481) and both
    // dual-packed (<=50% area) and single-packed (<=80% area) aux ROI branches run.
    let (w, h) = (1281, 961);
    let mut r = Renderer::new(w, h).unwrap();
    if !r.has_zero_copy_oidn() || std::env::var("PM_STUDIO_OIDN_DEVICE").as_deref() == Ok("cpu") {
        return;
    }
    assert!(r.prepare_product_filter().unwrap().is_none());
    r.ensure_post_buffers();
    r.ensure_aov_buffer();
    r.shutter_guides = true;
    let n = (w * h) as usize;
    let base_guides = [[1f32; 4], [0., 1., 0., 0.]].repeat(n);
    let mut shade_only = vec![[0.3f32, 0.5, 0.1, 0.85]; n];
    for y in 400..560 {
        for x in 500..780 {
            let idx = (y * w + x) as usize;
            shade_only[idx][3] = if (x + y) % 2 == 0 { 0.4 } else { 0.55 };
        }
    }
    r.queue.write_buffer(&r.display[0], 0, bytemuck::cast_slice(&shade_only));

    // 1. Small varying guide region (~15% area -> dual-packed aux mode 0) +
    //    constant beauty + varying shade -> half-res HIGH shade (641x481).
    let mut dual_guides = base_guides.clone();
    for y in 420..540 {
        for x in 520..760 {
            let idx = (y * w + x) as usize;
            dual_guides[2 * idx] = [0.2, 0.4, 0.8, 1.0];
            dual_guides[2 * idx + 1] = [0.0, 0.0, 1.0, 1.0];
        }
    }
    r.queue.write_buffer(&r.aov, 0, bytemuck::cast_slice(&dual_guides));
    let mut enc = r.device.create_command_encoder(&Default::default());
    let layers = r.filter_product(&mut enc, &mut Default::default(), &|| false).unwrap();
    assert_eq!(layers, 1);
    {
        let layered = r.oidn_zc.as_ref().unwrap().layered.as_ref().unwrap();
        let aux_cfg = layered.aux_cfg.get().expect("dual-packed aux should commit");
        assert_eq!(aux_cfg.0 .0, 0, "expected dual-packed aux key mode 0");
        assert_eq!(aux_cfg.1, 4, "expected FAST(4) aux quality");
        assert_eq!(
            layered.shade_cfg.get(),
            Some(((u32::MAX, 0, w.div_ceil(2), h.div_ceil(2)), 6, true)),
            "expected half-res HIGH shade cache key"
        );
    }
    let dst = r.read_f32(&r.display[0], n as u64 * 16);
    for (input, output) in shade_only.iter().zip(dst.chunks_exact(4)) {
        assert_eq!(input[..3], output[..3], "constant beauty must remain exact");
        assert!(output[3].is_finite(), "half-res shade output must be finite");
    }

    // 2. Larger varying guide region (~62% area -> single-packed aux mode 1)
    //    with a changing ROI re-binding on the same layered filters.
    r.queue.write_buffer(&r.display[0], 0, bytemuck::cast_slice(&shade_only));
    let mut single_guides = base_guides;
    for y in 120..820 {
        for x in 140..1140 {
            let idx = (y * w + x) as usize;
            single_guides[2 * idx] = [0.6, 0.3, 0.2, 1.0];
            single_guides[2 * idx + 1] = [0.0, 1.0, 0.0, 1.0];
        }
    }
    r.queue.write_buffer(&r.aov, 0, bytemuck::cast_slice(&single_guides));
    let mut enc = r.device.create_command_encoder(&Default::default());
    let layers = r.filter_product(&mut enc, &mut Default::default(), &|| false).unwrap();
    assert_eq!(layers, 1);
    {
        let layered = r.oidn_zc.as_ref().unwrap().layered.as_ref().unwrap();
        let aux_cfg = layered.aux_cfg.get().expect("single-packed aux should commit");
        assert_eq!(aux_cfg.0 .0, 1, "expected single-packed aux key mode 1");
    }
    let dst = r.read_f32(&r.display[0], n as u64 * 16);
    for (input, output) in shade_only.iter().zip(dst.chunks_exact(4)) {
        assert_eq!(input[..3], output[..3], "constant beauty must remain exact");
        assert!(output[3].is_finite(), "half-res shade output must be finite");
    }

    // 3. Resize invalidation releases large transient layered buffers.
    r.resize(640, 480).unwrap();
    assert!(r.oidn_zc.as_ref().unwrap().layered.is_none());
}

/// The moments of an exposure count the same however many steps each takes, and
/// together they are the frame a sharp render of each would average to.
#[cfg(test)]
#[test]
fn an_exposure_averages_its_moments() {
    use crate::{
        math::{Vec3, v3},
        mesh::Mesh,
        scene::{self, Camera, Material, Object},
    };
    let (w, h) = (128u32, 64u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    r.hardware_rt = true;
    // A glowing card over a black void, half a frame wide.
    let card = |x: f32| {
        let mut s = scene::preset("hero", "blue", 0.).unwrap();
        s.camera = Camera::lens(v3(0., 0., 100.), Vec3::ZERO, 48., 1e6);
        s.shadow_catcher = false;
        s.lights.clear();
        s.environment = (Vec3::ZERO, Vec3::ZERO);
        s.materials = vec![Material {
            emission: Vec3::splat(0.5),
            specular: 0.,
            ..Material::dielectric(Vec3::ZERO, 1.)
        }];
        s.objects = vec![Object {
            material: 0,
            mesh: Mesh {
                positions: vec![v3(x, -90., 0.), v3(x + 90., -90., 0.), v3(x + 90., 90., 0.), v3(x, 90., 0.)],
                normals: vec![v3(0., 0., 1.); 4],
                uvs: vec![[0., 0.]; 4],
                indices: vec![[0, 1, 2], [0, 2, 3]],
                ..Default::default()
            },
        }];
        s
    };
    let read = |r: &Renderer, texture: &wgpu::Texture| {
        let buffer = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(w * h * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = r.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
            },
            texture.size(),
        );
        r.queue.submit([enc.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |result| result.unwrap());
        r.wait();
        let pixels = slice.get_mapped_range().unwrap();
        let row = h as usize / 2 * w as usize * 4;
        [16, 112].map(|x| f32::from(pixels[row + x * 4 + 3]) / 255.)
    };
    // Left of the middle, then right of it: each covers its half of the time.
    // 20 moments are what an export with alpha takes at most.
    let shots = [card(-90.), card(0.)];
    for (scale, moments) in [(1, 2), (8, 2), (1, 16), (1, 20)] {
        let shots: Vec<_> = (0..moments).map(|moment| &shots[usize::from(2 * moment >= moments)]).collect();
        for (moment, shot) in shots.iter().enumerate() {
            r.set_scene(shot, &shot.prepare());
            r.set_void(None);
            r.trace_exposure(moment as u32, moments, scale, 2).unwrap();
        }
        if r.wants_second_look() {
            for (moment, shot) in shots.iter().enumerate() {
                r.set_scene(shot, &shot.prepare());
                r.set_void(None);
                r.refine_exposure(moment as u32, moments);
            }
        }
        let texture = r.finish_exposure(crate::oidn::Quality::Balanced, false).unwrap();
        let [left, right] = read(&r, &texture);
        assert!((left - 0.5).abs() < 0.03, "{scale} of {moments}: left {left}");
        assert!((right - 0.5).abs() < 0.03, "{scale} of {moments}: right {right}");
    }
}

/// The outline of a surface covers a pixel by as much however many steps its
/// rays come in, and whether or not the first of them meets it.
#[cfg(test)]
#[test]
fn an_outline_covers_as_much_in_few_rays_as_in_many() {
    use crate::{
        math::{Vec3, v3},
        mesh::Mesh,
        scene::{self, Camera, Material, Object},
    };
    let (w, h) = (128u32, 64u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    r.hardware_rt = true;
    // A lit card over a black void. Its top runs slowly down the rows.
    let mut s = scene::preset("hero", "blue", 0.).unwrap();
    s.camera = Camera::lens(v3(0., 0., 100.), Vec3::ZERO, 48., 1e6);
    s.shadow_catcher = false;
    s.lights.clear();
    s.environment = (Vec3::splat(0.5), Vec3::splat(0.5));
    s.objects = vec![Object {
        material: 0,
        mesh: Mesh {
            positions: vec![v3(-90., -90., 0.), v3(90., -90., 0.), v3(90., 3., 0.), v3(-90., -3., 0.)],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.]; 4],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        },
    }];
    // The guide pass counts the outlines of both (guides-native.wgsl): all that it
    // does for a cloth, which the tracer draws.
    for sheen in [0.8, 0.] {
        s.materials = vec![Material { specular: 0., sheen, ..Material::dielectric(Vec3::splat(0.6), 1.) }];
        r.set_scene(&s, &s.prepare());
        r.set_void(None);
        assert_eq!(r.can_trace_opaque_native(), sheen == 0.);
        let mut covers = |scale: u32| {
            r.set_time_seed(7);
            r.render_instant_cycles_texture(scale, 2, crate::oidn::Quality::Balanced, false).unwrap();
            let bytes = u64::from(w * h) * 16;
            let of = |buffer: &wgpu::Buffer| r.read_f32(buffer, bytes).chunks(4).map(|c| c[3]).collect::<Vec<_>>();
            (of(&r.ebuf), of(&r.bgsum))
        };
        let (truth, _) = covers(64);
        for scale in [4, 8, 12] {
            let (cover, distance) = covers(scale);
            // split-background.wgsl takes a pixel without a distance for empty.
            let lost = cover.iter().zip(&distance).filter(|(cover, distance)| **cover > 0. && **distance <= 0.).count();
            assert_eq!(lost, 0, "sheen {sheen}, scale {scale}");
            let outline: Vec<_> = truth.iter().zip(&cover).filter(|(truth, _)| (0.005..0.995).contains(*truth)).collect();
            assert!(outline.len() > 100, "{}", outline.len());
            let off = outline.iter().map(|(truth, cover)| **cover - **truth).sum::<f32>() / outline.len() as f32;
            assert!(off.abs() < 0.015, "sheen {sheen}, scale {scale}: off by {off}");
        }
        // Frames that are averaged look at places of their own, so what a few
        // rays miss evens out over any nine in a row.
        let mut apart = |centred: bool, stride: u32| {
            r.centred = centred;
            let mut sum = vec![0f32; truth.len()];
            for frame in 0..9 {
                r.set_time_seed(7 + stride * frame);
                r.render_instant_cycles_texture(1, 2, crate::oidn::Quality::Balanced, false).unwrap();
                let film = r.read_f32(&r.ebuf, u64::from(w * h) * 16);
                sum.iter_mut().zip(film.chunks(4)).for_each(|(sum, c)| *sum += c[3] / 9.);
            }
            r.centred = false;
            let off: Vec<_> = truth.iter().zip(&sum).filter(|(truth, _)| (0.005..0.995).contains(*truth)).map(|(truth, sum)| (sum - truth).powi(2)).collect();
            (off.iter().sum::<f32>() / off.len() as f32).sqrt()
        };
        for stride in [4, 8, 10] {
            let (same, own) = (apart(false, stride), apart(true, stride));
            // The guide pass has rays enough in every one of them.
            assert!(own.max(same) < 0.015, "sheen {sheen}, {stride} apart: {same} became {own}");
        }
    }
}
