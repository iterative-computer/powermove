struct Pack {
  dims: vec4u,
  film_weight: f32,
  texture_only: u32,
  flip_y: u32,
  film_mode: u32,
  // w: 0 for nothing behind the scene, 1 where the film already holds the
  // backdrop, 2 where it is still to be put behind what the scene covers.
  backdrop: vec4f,
  // Rays through each pixel where light seen directly has been evened out
  // (`steady_glow`), else 0.
  glow_rays: f32,
}
@group(0) @binding(0) var<uniform> Q: Pack;
@group(0) @binding(1) var<storage, read> denoised: array<vec4f>;
@group(0) @binding(2) var<storage, read> emission_cov: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> packed: array<u32>;
@group(0) @binding(4) var frame_image: texture_storage_2d<rgba8unorm, write>;

// After OIDN has consumed the albedo guide, its plane holds the two pairs
// of horizontal (received, unoccluded) irradiance sums for one dispatch, or
// the light seen directly beside the first-hit distance.
@group(0) @binding(5) var<storage, read_write> horizontal: array<vec4f>;

fn neutral(c0: vec3f) -> vec3f {
  var c = c0;
  let x = min(c.x, min(c.y, c.z));
  c -= select(0.04, x - 6.25 * x * x, x < 0.08);
  let peak = max(c.x, max(c.y, c.z));
  if (peak < 0.76) { return c; }
  let np = 1.0 - 0.24 * 0.24 / (peak + 0.24 - 0.76);
  c *= np / peak;
  return mix(c, vec3f(np), 1.0 - 1.0 / (0.15 * (peak - np) + 1.0));
}

fn encode(c: vec3f) -> vec3f {
  return select(1.055 * pow(max(c, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308));
}

// The filter sees nothing past the frame and tints its outermost pixels.
// The light just inside is the better guess there.
fn filtered(xy: vec2i, idx: u32) -> vec3f {
  let inside = min(clamp(xy, vec2i(1), max(vec2i(Q.dims.xy) - 2, vec2i(1))), vec2i(Q.dims.xy) - 1);
  let k = u32(inside.y) * Q.dims.x + u32(inside.x);
  let same = emission_cov[k].w == emission_cov[idx].w;
  return max(denoised[select(idx, k, same)].xyz, vec3f(0.));
}

fn direct(k: u32) -> vec3f {
  if (Q.glow_rays > 0.) { return horizontal[k].xyz; }
  return emission_cov[k].xyz;
}

// Light seen directly skips the denoiser to stay crisp, so the edge of
// something that glows is as even as the few rays that drew it: a dotted line.
// Average each pixel with those around it whose own surroundings look the
// same but for that noise, which are the ones further along the edge. The
// tracer marks where two surfaces share a pixel: a picture on a lit screen is
// one surface, and all of its detail is meant to be there.
const GLOW_REACH = 3;
const GLOW_SPAN = 2 * GLOW_REACH + 3;
var<private> glow_around: array<f32, 81>;

// The mean and the noise of the 3x3 pixels around one of the window's.
fn glow_noise(at: i32, low: f32, range: f32) -> f32 {
  var sum = 0.;
  for (var j = 0; j < 9; j++) { sum += glow_around[at + (j / 3 - 1) * GLOW_SPAN + j % 3 - 1]; }
  let share = clamp((sum / 9. - low) / range, 0., 1.);
  return share * (1. - share) / Q.glow_rays * range * range;
}

@compute @workgroup_size(8, 8)
fn steady_glow(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let idx = g.y * Q.dims.x + g.x;
  let own = emission_cov[idx].xyz;
  let far = vec2i(Q.dims.xy) - 1;
  var outline = false;
  for (var j = 0; j < 9; j++) {
    let p = clamp(vec2i(g.xy) + vec2i(j % 3, j / 3) - 1, vec2i(0), far);
    outline = outline || (bitcast<u32>(horizontal[u32(p.y) * Q.dims.x + u32(p.x)].w) & 1u) != 0u;
  }
  if (!outline) {
    horizontal[idx] = vec4f(own, horizontal[idx].w);
    return;
  }
  var low = 1e30;
  var high = 0.;
  for (var j = 0; j < 25; j++) {
    let p = clamp(vec2i(g.xy) + vec2i(j % 5, j / 5) - 2, vec2i(0), far);
    let l = dot(emission_cov[u32(p.y) * Q.dims.x + u32(p.x)].xyz, vec3f(.2126, .7152, .0722));
    low = min(low, l);
    high = max(high, l);
  }
  let range = high - low;
  let amount = smoothstep(.02, .1, range / (high + .18));
  if (!(amount > 0.)) {
    horizontal[idx] = vec4f(own, horizontal[idx].w);
    return;
  }
  for (var j = 0; j < GLOW_SPAN * GLOW_SPAN; j++) {
    let p = clamp(vec2i(g.xy) + vec2i(j % GLOW_SPAN, j / GLOW_SPAN) - GLOW_REACH - 1, vec2i(0), far);
    glow_around[j] = dot(emission_cov[u32(p.y) * Q.dims.x + u32(p.x)].xyz, vec3f(.2126, .7152, .0722));
  }
  let middle = GLOW_SPAN * GLOW_SPAN / 2;
  let noise = glow_noise(middle, low, range);
  var sum = vec3f(0.);
  var total = 0.;
  for (var y = -GLOW_REACH; y <= GLOW_REACH; y++) {
    for (var x = -GLOW_REACH; x <= GLOW_REACH; x++) {
      let there = middle + y * GLOW_SPAN + x;
      var apart = 0.;
      for (var j = 0; j < 9; j++) {
        let step = (j / 3 - 1) * GLOW_SPAN + j % 3 - 1;
        let d = glow_around[there + step] - glow_around[middle + step];
        apart += d * d / 9.;
      }
      let both = noise + glow_noise(there, low, range);
      let weight = exp(-max(apart - both, 0.) / (.5 * both + 1e-9));
      let p = clamp(vec2i(g.xy) + vec2i(x, y), vec2i(0), far);
      sum += weight * emission_cov[u32(p.y) * Q.dims.x + u32(p.x)].xyz;
      total += weight;
    }
  }
  horizontal[idx] = vec4f(mix(own, sum / total, amount), horizontal[idx].w);
}

// Complete the film footprint in linear light. The native subpixel rays
// already integrate the centre pixel. Only exchange energy between opaque
// neighbours, keeping coverage and premultiplied silhouettes intact.
fn film_color(xy: vec2i, idx: u32) -> vec3f {
  let center = filtered(xy, idx) + direct(idx);
  // Limit residual lens noise to the out-of-focus part of a surface.
  // A symmetric exchange preserves linear energy and cannot carry light
  // across a focused boundary, even on a tiny printed legend.
  let plane = Q.dims.x * Q.dims.y;
  var weight = Q.film_weight;
  if (Q.film_mode == 2u) { weight = 0.075 * emission_cov[plane + idx].z; }
  if (weight == 0.0 || emission_cov[idx].w < 1.0) { return center; }
  let offsets = array<vec2i, 4>(vec2i(-1,0), vec2i(1,0), vec2i(0,-1), vec2i(0,1));
  var result = center;
  for (var i = 0u; i < 4u; i++) {
    let p = clamp(xy + offsets[i], vec2i(0), vec2i(Q.dims.xy) - 1);
    let k = u32(p.y) * Q.dims.x + u32(p.x);
    let neighbour = emission_cov[k];
    if (neighbour.w == 1.0) {
      let value = filtered(p, k) + direct(k);
      var amount = weight;
      if (Q.film_mode == 2u) {
        amount = min(weight, 0.075 * emission_cov[plane + k].z);
      } else if (Q.film_mode == 1u) {
        // Both pixels use the brighter emitter's outgoing weight. Opposite
        // directions are paired so a transfer conserves linear energy.
        let delta = dot(neighbour.xyz - emission_cov[idx].xyz, vec3f(.2126, .7152, .0722));
        if (abs(delta) > 1e-8) {
          let size = Q.dims.x * Q.dims.y;
          let source = select(idx, k, delta > 0.);
          let side = select(i, i ^ 1u, delta > 0.);
          let transfer = emission_cov[size + source];
          // Four neighbours at most, leaving a nonnegative centre weight.
          if (any(transfer > vec4f(0.))) { amount = min(transfer[side], .25); }
        }
      }
      result += amount * (value - center);
    }
  }
  return result;
}

fn reflected(i: i32, count: u32) -> u32 {
  let edge = i32(count) - 1;
  return u32(max(0, edge - abs(edge - abs(i))));
}

// Separable tent kernels with unit area. Keep the numerator and denominator
// together through both axes so partial foreground coverage never darkens
// the reconstructed floor. The narrow pair protects contact shadows.
fn receiver_weight(offset: i32) -> vec4f {
  let width = vec2f(Q.dims.zw) + 1.;
  let w = max(width - f32(abs(offset)), vec2f(0.)) / (width * width);
  return w.xxyy;
}

@compute @workgroup_size(8, 8)
fn receiver_horizontal(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let base = Q.dims.x * Q.dims.y + g.y * Q.dims.x;
  let extent = i32(Q.dims.w);
  var sum = vec4f(0.);
  for (var dx = -extent; dx <= extent; dx++) {
    let p = base + reflected(i32(g.x) + dx, Q.dims.x);
    sum += receiver_weight(dx) * emission_cov[p].xyxy;
  }
  horizontal[g.y * Q.dims.x + g.x] = sum;
}

struct Receiver { shade: f32, foreground: vec4f }

fn receiver_shade(xy: vec2i, idx: u32, color: vec3f) -> Receiver {
  let size = Q.dims.x * Q.dims.y;
  let center = emission_cov[size + idx];
  let extent = i32(Q.dims.w);
  var sum = vec4f(0.);
  for (var dy = -extent; dy <= extent; dy++) {
    let p = reflected(xy.y + dy, Q.dims.y) * Q.dims.x + u32(xy.x);
    sum += receiver_weight(dy) * horizontal[p];
  }
  // Reconstruct premultiplied radiance and coverage with identical weights.
  // Only exchange energy between blurred samples. Empty pixels can receive
  // their blurred neighbours, but an in-focus silhouette remains sharp.
  let origin = vec4f(select(vec3f(0.), color, center.w > 0.), center.w);
  let blur = select(center.z, 1., center.w == 0.);
  var foreground = origin;
  var coverage = 0.;
  var focused = 0.;
  var local = vec2f(0.);
  for (var y = -2; y <= 2; y++) {
    let row = size + reflected(xy.y + y, Q.dims.y) * Q.dims.x;
    for (var x = -2; x <= 2; x++) {
      let kernel = f32((3 - abs(x)) * (3 - abs(y)));
      let k = row + reflected(xy.x + x, Q.dims.x);
      let sample = emission_cov[k];
      coverage += kernel * sample.w;
      focused += sample.w * (1. - sample.z);
      local += kernel * sample.xy;
      let amount = min(blur, select(sample.z, 1., sample.w == 0.));
      if (amount > 0. && (center.w + sample.w) > 0.) {
        var rgb = vec3f(0.);
        if (sample.w > 0.) {
          let j = k - size;
          rgb = max(denoised[j].xyz, vec3f(0.)) + emission_cov[j].xyz;
        }
        foreground += (amount * kernel / 81.) * (vec4f(rgb, sample.w) - origin);
      }
    }
  }
  coverage /= 81.;
  let contact = smoothstep(0., 0.18, coverage);
  // An in-focus boundary can cut across a much wider lens footprint
  // at infinity. Use the local tent there to preserve the contact line.
  let sharp = smoothstep(0., 2., focused);
  let energy = mix(mix(sum.zw, sum.xy, contact), local / 81., sharp);
  let shade = select(1., energy.x / max(energy.y, 1e-9), energy.y > 0.);
  return Receiver(shade, foreground);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let idx = g.y * Q.dims.x + g.x;
  var linear = film_color(vec2i(g.xy), idx);
  var cov = clamp(emission_cov[idx].w, 0.0, 1.0);
  var shade = 1.;
  if (Q.dims.z != 0u && Q.backdrop.w > 0.5 && (cov < 1. || emission_cov[Q.dims.x * Q.dims.y + idx].z > 0.)) {
    let receiver = receiver_shade(vec2i(g.xy), idx, linear);
    shade = clamp(receiver.shade, 0., 1.);
    cov = clamp(receiver.foreground.w, 0., 1.);
    linear = max(receiver.foreground.xyz, vec3f(0.));
  }
  var c = vec4f(0.0);
  if (Q.backdrop.w > 1.5) {
    // As light, like the other films: a bright backdrop eats into a dark edge.
    linear += inv_neutral(decode_srgb(Q.backdrop.xyz)) * (1. - cov);
  }
  if (Q.backdrop.w < 0.5 || Q.dims.z != 0u) {
    if (cov > 0.001) {
      let straight = linear / max(cov, 0.001);
      let scene_srgb = encode(clamp(neutral(straight), vec3f(0.0), vec3f(1.0)));
      c = vec4f(scene_srgb * cov, cov);
    }
    if (Q.dims.z != 0u && Q.backdrop.w > 0.5) {
      c = vec4f(c.xyz + Q.backdrop.xyz * (1. - cov) * shade, 1.);
    }
  } else {
    c = vec4f(encode(clamp(neutral(linear), vec3f(0.0), vec3f(1.0))), 1.0);
  }
  if (Q.texture_only != 0u) {
    let y = select(g.y, Q.dims.y - 1u - g.y, Q.flip_y > 0u);
    textureStore(frame_image, vec2u(g.x, y), clamp(c, vec4f(0.0), vec4f(1.0)));
    return;
  }
  let q = vec4u(clamp(c, vec4f(0.0), vec4f(1.0)) * 255.0 + 0.5);
  packed[idx] = q.x | (q.y << 8u) | (q.z << 16u) | (q.w << 24u);
}
