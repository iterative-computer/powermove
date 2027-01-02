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
@group(0) @binding(6) var<storage, read_write> indirect: array<atomic<u32>, 12>;

fn world_base() -> u32 { return 4u * P.counts.x + 9u * P.opts.z; }
fn world_on() -> bool {
  let o = world_base();
  if (arrayLength(&sdata) < o + 6u) { return false; }
  return sdata[o].x == 735031. && sdata[o].y == 1.;
}
fn world_row(i: u32) -> vec4f { return sdata[world_base() + i]; }
fn film_data() -> bool { return arrayLength(&ebuf) >= 2u * P.dims.x * P.dims.y + 256u; }

// How much the finished picture changes with the light here.
fn shown_slope(mean: f32) -> f32 {
  let light = max(mean * P.env_zenith.w, 0.002);
  return 0.4545 * pow(light, -0.5455) / (1. + light * light) * P.env_zenith.w;
}
fn mean_light(idx: u32) -> f32 {
  return dot(accum[idx].xyz + ebuf[idx].xyz + bgsum[idx].xyz, vec3f(0.2126, 0.7152, 0.0722)) / max(accum[idx].w, 1.);
}
// How much one ray more or less moves the finished picture here, squared. Go by
// all three colours: what stands before something else as bright still has an
// outline. The backdrop's shade is not on the display curve, but a share of it.
fn ray_variance(idx: u32) -> f32 {
  let n = accum[idx].w;
  if (n < 2. || !film_data()) { return 0.; }
  let mean = (accum[idx].xyz + ebuf[idx].xyz + bgsum[idx].xyz) / n;
  let light = max(mean * P.env_zenith.w, vec3f(.002));
  let curve = .4545 * pow(light, vec3f(-.5455)) / (1. + light * light) * P.env_zenith.w;
  let whole = max(P.backdrop.xyz, vec3f(1e-4));
  let floor = pow(min(whole * P.env_zenith.w, vec3f(1.)), vec3f(.4545)) / whole;
  let slope = mix(curve, floor, saturate(bgsum[idx].xyz / max(mean * n, vec3f(1e-6))));
  let spread = max(ebuf[P.dims.x * P.dims.y + idx].xyz - n * mean * mean, vec3f(0.)) / (n - 1.);
  return min(dot(spread * slope * slope, vec3f(1. / 3.)), 1.);
}
// How much of a line's contrast the frames beside this one may have wrong.
const LINE_DOUBT = .04;
// How much of its own unevenness a place may have wrong, squared, and how much of
// its grain quiet() in traced.wgsl leaves.
const DETAIL_DOUBT = .1;
const GRAIN_LEFT = .08;
// Frames that show what their rays found: rays go where they help the most, by
// how far they are apart. Ask everything around a pixel, but not itself: its own
// rays would let it stop just when they happened to agree, or to find a lamp,
// which leaves the whole picture too dark or too bright.
fn has_its_share(idx: u32) -> bool {
  let n = accum[idx].w;
  if (n < P.iris.y) { return true; }
  if (n < P.iris.z) { return false; }
  let at = vec2i(vec2u(idx % P.dims.x, idx / P.dims.x));
  var sum = 0.;
  var close = 0.;
  var least = 1e20;
  var most = 0.;
  var light = 0.;
  var squares = 0.;
  for (var i = 0; i < 25; i++) {
    if (i == 12) { continue; }
    let q = clamp(at + vec2i(i % 5, i / 5) - 2, vec2i(0), vec2i(P.dims.xy) - 1);
    let j = u32(q.y) * P.dims.x + u32(q.x);
    let there = ray_variance(j);
    sum += there;
    if (max(abs(i % 5 - 2), abs(i / 5 - 2)) < 2) {
      close += there / 8.;
      let mean = mean_light(j);
      least = min(least, mean);
      most = max(most, mean);
      light += mean / 8.;
      squares += mean * mean / 8.;
    }
  }
  // An outline is thinner than all of that.
  let variance = max(sum / 24., close);
  let slope = shown_slope(light);
  // The frames beside this one add their rays to its own, but not on lines
  // (settles() in window.wgsl). Those have to do with what they get here.
  let line = LINE_DOUBT * min((most - least) * slope, 1.);
  // A still has none.
  let helped = select(0., variance / max(variance + n * line * line, 1e-12), P.iris.w > 0.);
  let frames = 1. + 8. * helped;
  // Where there is nothing but grain, few rays do.
  let grain = variance / n;
  let detail = DETAIL_DOUBT * max((squares - light * light) * slope * slope - 1.5 * close / n, 0.);
  let left = (detail + GRAIN_LEFT * grain) / max(detail + grain, 1e-12);
  return n >= P.iris.x * sqrt(variance * left * 9. / frames) * 255.;
}

fn settled(idx: u32) -> bool {
  if (P.counts.z != 0u) { return false; }
  let w = P.dims.x;
  let h = P.dims.y;
  // High-quality Instant stills: variance-gated floors per material class.
  // Quiet backdrop exits at 8 spp; shadowed floor up to 16 spp; matte
  // interiors from 12 spp; brushed/polished metal from 32-64 spp; edges from
  // 48-96 spp (glass 64-128) with RGB standard-error convergence.
  if ((u32(P.ambient.w) & (1u << 23u)) != 0u) {
    if (!film_data()) { return false; }
    let flags = u32(ebuf[w * h + idx].w);
    let obs = flags >> 1u;
    let n = accum[idx].w;
    let background = bgsum[idx].w;
    let detail = (flags & 1u) != 0u || (background > 0. && background < n);
    let pure_bg = !detail && background == n;
    let matte = !detail && !pure_bg && obs < 16u;
    let glass = obs >= 128u;
    if (pure_bg) {
      if (n < 8.) { return false; }
      var quiet = n >= 16.;
      if (!quiet && n > 1.) {
        let mean_bg = bgsum[idx].xyz / n;
        let mean_l = dot(mean_bg, vec3f(0.2126, 0.7152, 0.0722));
        let bg_var = max(0., (ebuf[idx].w - n * mean_l * mean_l) / max(n - 1., 1.));
        let err = sqrt(bg_var / n);
        quiet = err < max(0.002, abs(mean_l) * 0.010);
      }
      if (!quiet) { return false; }
      if ((P.opts.y & 131072u) == 0u) { return true; }
    } else {
      let sample_floor = select(
        select(select(48u, 64u, glass), 16u, matte),
        64u,
        detail,
      );
      let sample_cap = select(64u, 128u, detail || glass);
      if (n < f32(sample_floor)) { return false; }
      var quiet = n >= f32(sample_cap);
      if (!quiet && n > 1.) {
        let mean_rgb = (accum[idx].xyz + ebuf[idx].xyz + bgsum[idx].xyz) / n;
        let mean = dot(mean_rgb, vec3f(0.2126, 0.7152, 0.0722));
        let variance = max(0., (ebuf[idx].w - n * mean * mean) / max(n - 1., 1.));
        let err = sqrt(variance / n);
        let rel = select(0.010, 0.020, matte);
        let abs_e = select(0.0014, 0.0025, matte);
        let limit = max(abs_e, abs(mean) * rel);
        if (err < limit) {
          let rgb_var = max(vec3f(0.), (ebuf[w * h + idx].xyz - n * mean_rgb * mean_rgb) / max(n - 1., 1.));
          quiet = all(sqrt(rgb_var / n) < max(vec3f(abs_e), abs(mean_rgb) * rel));
        }
      }
      if (!quiet) { return false; }
      // The native export preset also requires its own noise test below.
      if ((P.opts.y & 131072u) == 0u) { return true; }
    }
  }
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
        // What glass reflects is no longer left to chance and shows its noise
        // sooner, so it needs fewer paths to look the same.
        let glass = select(1., 1.6, observations >= 128u);
        relative = settings.z * 0.28 * glass;
        abs_err = settings.w * 0.25 * glass;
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

fn brightness(idx: u32) -> f32 {
  return dot(accum[idx].xyz + ebuf[idx].xyz + bgsum[idx].xyz, vec3f(0.2126, 0.7152, 0.0722)) / max(accum[idx].w, 1.);
}

// Glass and polish see some things by rare chance. A pixel whose first paths
// all missed one shows no noise, only a dot among its neighbours. An edge or a
// line has like pixels beside it and does not count.
fn stray(idx: u32) -> bool {
  let own = brightness(idx);
  let p = vec2i(vec2u(idx % P.dims.x, idx / P.dims.x));
  var above = 0u;
  var below = 0u;
  for (var i = 0u; i < 9u; i++) {
    if (i == 4u) { continue; }
    let q = p + vec2i(vec2u(i % 3u, i / 3u)) - 1;
    if (any(q < vec2i(0)) || any(q >= vec2i(P.dims.xy))) { return false; }
    let other = brightness(u32(q.y) * P.dims.x + u32(q.x));
    let gap = other - own;
    if (abs(gap) > 0.1 * max(own, other) + 0.004) {
      if (gap > 0.) { above++; } else { below++; }
    }
  }
  return max(above, below) >= 6u;
}

fn is_converged(idx: u32) -> bool {
  if ((P.opts.y & 2097152u) != 0u) { return P.counts.z == 0u && has_its_share(idx); }
  if (!settled(idx)) { return false; }
  if (accum[idx].w >= 64. || !film_data()) { return true; }
  return (u32(ebuf[P.dims.x * P.dims.y + idx].w) >> 1u) < 16u || !stray(idx);
}

// Classify active pixel into material-coherent bucket (0=bg, 1=matte, 2=specular/edge)
// or 3u if converged. Grouping homogeneous pixels eliminates Apple GPU SIMD divergence.
fn pixel_bucket(idx: u32) -> u32 {
  if (is_converged(idx)) { return 3u; }
  if (!film_data()) { return 2u; }
  let flags = u32(ebuf[P.dims.x * P.dims.y + idx].w);
  let n = accum[idx].w;
  let background = bgsum[idx].w;
  let detail = (flags & 1u) != 0u || (background > 0. && background < n);
  if (!detail && background == n) { return 0u; }
  if (!detail && (flags >> 1u) < 16u) { return 1u; }
  return 2u;
}

@compute @workgroup_size(1)
fn compact_reset() {
  for (var i = 0u; i < 12u; i++) {
    atomicStore(&indirect[i], 0u);
  }
  atomicStore(&indirect[1], 1u);
  atomicStore(&indirect[2], 1u);
}

var<workgroup> wg_b: array<u32, 64>;
var<workgroup> wg_off: array<u32, 64>;
var<workgroup> wg_base3: array<u32, 3>;

@compute @workgroup_size(8, 8)
fn compact_count(
  @builtin(global_invocation_id) gid: vec3u,
  @builtin(local_invocation_index) lid: u32,
) {
  let in_bounds = gid.x < P.dims.x && gid.y < P.dims.y;
  let idx = gid.y * P.dims.x + gid.x;
  var b = 3u;
  if (in_bounds) {
    b = pixel_bucket(idx);
  }
  wg_b[lid] = b;
  workgroupBarrier();
  if (lid == 0u) {
    var c0 = 0u;
    var c1 = 0u;
    var c2 = 0u;
    for (var i = 0u; i < 64u; i++) {
      let b = wg_b[i];
      if (b == 0u) { c0++; }
      else if (b == 1u) { c1++; }
      else if (b == 2u) { c2++; }
    }
    if (c0 > 0u) { atomicAdd(&indirect[4], c0); }
    if (c1 > 0u) { atomicAdd(&indirect[5], c1); }
    if (c2 > 0u) { atomicAdd(&indirect[6], c2); }
  }
}

@compute @workgroup_size(1)
fn compact_finalize() {
  let c0 = atomicLoad(&indirect[4]);
  let c1 = atomicLoad(&indirect[5]);
  let c2 = atomicLoad(&indirect[6]);
  let total = c0 + c1 + c2;
  atomicStore(&indirect[3], total);
  atomicStore(&indirect[8], 0u);
  atomicStore(&indirect[9], c0);
  atomicStore(&indirect[10], c0 + c1);
  let grid = queue_grid(total);
  atomicStore(&indirect[0], grid.x);
  atomicStore(&indirect[1], grid.y);
  atomicStore(&indirect[2], 1u);
}

@compute @workgroup_size(8, 8)
fn compact_pixels(
  @builtin(global_invocation_id) gid: vec3u,
  @builtin(local_invocation_index) lid: u32,
) {
  let in_bounds = gid.x < P.dims.x && gid.y < P.dims.y;
  let idx = gid.y * P.dims.x + gid.x;
  var b = 3u;
  if (in_bounds) {
    b = pixel_bucket(idx);
  }
  wg_b[lid] = b;
  workgroupBarrier();
  if (lid == 0u) {
    var c0 = 0u;
    var c1 = 0u;
    var c2 = 0u;
    for (var i = 0u; i < 64u; i++) {
      let bi = wg_b[i];
      if (bi == 0u) { wg_off[i] = c0; c0++; }
      else if (bi == 1u) { wg_off[i] = c1; c1++; }
      else if (bi == 2u) { wg_off[i] = c2; c2++; }
    }
    if (c0 > 0u) { wg_base3[0] = atomicAdd(&indirect[8], c0); }
    if (c1 > 0u) { wg_base3[1] = atomicAdd(&indirect[9], c1); }
    if (c2 > 0u) { wg_base3[2] = atomicAdd(&indirect[10], c2); }
  }
  workgroupBarrier();
  if (b < 3u) {
    active_pixels[wg_base3[b] + wg_off[lid]] = idx;
  }
}
