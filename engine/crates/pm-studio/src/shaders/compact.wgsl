// GPU active-pixel stream compaction for adaptive path tracing.
// Eliminates SIMD warp divergence once easy pixels converge by packing only
// unconverged pixel indices into a dense buffer for indirect compute dispatch.

struct Params {
  cam_pos: vec4f,
  cam_fwd: vec4f,
  cam_right: vec4f,
  cam_up: vec4f,
  backdrop: vec4f,
  env_zenith: vec4f,
  env_horizon: vec4f,
  dims: vec4u,
  counts: vec4u,
  opts: vec4u,
  ground: vec4f,
  caustic: vec4f,
  bounds: vec4f,
  iris: vec4f,
  ambient: vec4f,
}

@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read> sdata: array<vec4f>;
@group(0) @binding(2) var<storage, read> accum: array<vec4f>;
@group(0) @binding(3) var<storage, read> bgsum: array<vec4f>;
@group(0) @binding(4) var<storage, read> ebuf: array<vec4f>;
@group(0) @binding(5) var<storage, read_write> active_pixels: array<u32>;
@group(0) @binding(6) var<storage, read_write> indirect: array<atomic<u32>, 4>;

fn world_base() -> u32 { return 4u * P.counts.x + 9u * P.opts.z; }
fn world_on() -> bool {
  let o = world_base();
  if (arrayLength(&sdata) < o + 6u) { return false; }
  return sdata[o].x == 735031. && sdata[o].y == 1.;
}
fn world_row(i: u32) -> vec4f { return sdata[world_base() + i]; }
fn film_data() -> bool { return arrayLength(&ebuf) >= 2u * P.dims.x * P.dims.y + 256u; }

fn is_converged(idx: u32) -> bool {
  if (P.counts.z != 0u) { return false; }
  let w = P.dims.x;
  let h = P.dims.y;
  if (!world_on()) { return false; }
  let settings = world_row(5u);
  let a = accum[idx];
  var minimum = max(settings.y, select(0., 512., settings.x < 1.5 && P.caustic.z > .5 && P.caustic.z < 1.5));
  let full_film = film_data();
  let fast_adaptive = (P.opts.y & 131072u) != 0u;
  var observations = 0u;
  var is_edge = false;
  if (full_film) {
    let flags = u32(ebuf[w * h + idx].w);
    observations = flags >> 1u;
    is_edge = (flags & 1u) != 0u;
    if (!fast_adaptive) {
      minimum = max(minimum, f32(observations));
    }
  }
  let detail = fast_adaptive && (is_edge || observations >= 16u);
  if (fast_adaptive) {
    if (detail) {
      minimum = max(minimum, max(settings.y * 2., 16.));
    }
  } else if (is_edge) {
    let edge = u32(P.ambient.w) & 15u;
    minimum = max(minimum, settings.y * f32(select(4u, edge, edge > 0u)));
  }
  if (settings.x > 0.5 && a.w >= minimum && a.w > 1.) {
    let mean_rgb = (a.xyz + ebuf[idx].xyz + bgsum[idx].xyz) / a.w;
    let mean = dot(mean_rgb, vec3f(0.2126, 0.7152, 0.0722));
    let variance = max(0., (ebuf[idx].w - a.w * mean * mean) / max(a.w - 1., 1.));
    var relative = select(settings.z, min(settings.z, .06), observations == 32u);
    var abs_err = settings.w;
    if (fast_adaptive) {
      if (detail) {
        // Tight convergence on edges, micro-bevels, knurling, and glossy metal
        // so close-up detail climbs from 16 -> 1024 spp at 100% SIMD occupancy.
        relative = settings.z * 0.28;
        abs_err = settings.w * 0.25;
      } else {
        // Smooth diffuse interiors (no geometry/normal/contrast edge and matte)
        // denoise cleanly via OIDN cleanAux=true right at min_samples (8 spp).
        relative = max(settings.z * 3.0, 0.28);
        abs_err = max(settings.w * 2.5, 0.025);
      }
    }
    let error = sqrt(variance / a.w);
    let limit = max(abs_err, abs(mean) * relative);
    var quiet = error < limit;
    if (full_film && (!fast_adaptive || detail)) {
      let rgb_variance = max(vec3f(0.), (ebuf[w * h + idx].xyz - a.w * mean_rgb * mean_rgb) / max(a.w - 1., 1.));
      let rgb_error = sqrt(rgb_variance / a.w);
      if ((u32(P.ambient.w) & (1u << 22u)) != 0u) {
        quiet = quiet && all(rgb_error * vec3f(.2126, .7152, .0722) < vec3f(limit));
      } else {
        quiet = quiet && all(rgb_error < max(vec3f(abs_err), abs(mean_rgb) * relative));
      }
    }
    return quiet;
  }
  return false;
}

@compute @workgroup_size(1)
fn compact_reset() {
  atomicStore(&indirect[0], 0u);
  atomicStore(&indirect[1], 1u);
  atomicStore(&indirect[2], 1u);
  atomicStore(&indirect[3], 0u);
}

var<workgroup> wg_count: atomic<u32>;
var<workgroup> wg_base: u32;

@compute @workgroup_size(8, 8)
fn compact_pixels(
  @builtin(global_invocation_id) gid: vec3u,
  @builtin(local_invocation_index) lid: u32,
) {
  if (lid == 0u) { atomicStore(&wg_count, 0u); }
  workgroupBarrier();
  let in_bounds = gid.x < P.dims.x && gid.y < P.dims.y;
  let idx = gid.y * P.dims.x + gid.x;
  let need_sample = in_bounds && !is_converged(idx);
  var local_slot = 0u;
  if (need_sample) { local_slot = atomicAdd(&wg_count, 1u); }
  workgroupBarrier();
  if (lid == 0u) {
    let n = atomicLoad(&wg_count);
    if (n > 0u) { wg_base = atomicAdd(&indirect[3], n); }
  }
  workgroupBarrier();
  if (need_sample) {
    active_pixels[wg_base + local_slot] = idx;
  }
}

@compute @workgroup_size(1)
fn compact_finalize() {
  let count = atomicLoad(&indirect[3]);
  let grid = queue_grid(count);
  atomicStore(&indirect[0], grid.x);
  atomicStore(&indirect[1], grid.y);
  atomicStore(&indirect[2], 1u);
}
