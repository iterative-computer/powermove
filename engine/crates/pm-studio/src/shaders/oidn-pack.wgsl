struct Pack {
  dims: vec4u,
  film_weight: f32,
  texture_only: u32,
  flip_y: u32,
  film_mode: u32,
  // w: 0 for nothing behind the scene, 1 where the film already holds the
  // backdrop, 2 where it is still to be put behind what the scene covers, 3
  // where the film holds it by its plain shade: see finish_floor().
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

// Only for a floor held by its shade. Beside the film, from floor_v(): how much
// of the floor shows, in shares of FLOOR_MOST, and how far its light is dimmed.
// In its second channel, where only floor shows, the clean shade.
// Beside the normal: the blur.
@group(0) @binding(6) var<storage, read> film: array<vec4f>;
@group(0) @binding(7) var<storage, read> normals: array<vec4f>;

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

// What a pixel takes from the neighbour on side i. Both use the brighter
// emitter's outgoing weight, so a transfer conserves linear energy.
fn film_amount(i: u32, idx: u32, k: u32, weight: f32) -> f32 {
  let plane = Q.dims.x * Q.dims.y;
  var amount = weight;
  if (Q.film_mode == 2u) {
    amount = min(weight, 0.075 * emission_cov[plane + k].z);
  } else if (Q.film_mode == 1u) {
    let delta = dot(emission_cov[k].xyz - emission_cov[idx].xyz, vec3f(.2126, .7152, .0722));
    if (abs(delta) > 1e-8) {
      let transfer = emission_cov[plane + select(idx, k, delta > 0.)];
      // Four neighbours at most, leaving a nonnegative centre weight. Opposite
      // directions are paired.
      if (any(transfer > vec4f(0.))) { amount = min(transfer[select(i, i ^ 1u, delta > 0.)], .25); }
    }
  }
  return amount;
}
const FILM_SIDES = array<vec2i, 4>(vec2i(-1,0), vec2i(1,0), vec2i(0,-1), vec2i(0,1));

// Complete the film footprint in linear light. The native subpixel rays
// already integrate the centre pixel. Only exchange energy between opaque
// neighbours, keeping coverage and premultiplied silhouettes intact:
// finish_floor() exchanges those together.
fn film_color(xy: vec2i, idx: u32) -> vec3f {
  let center = filtered(xy, idx) + direct(idx);
  // Limit residual lens noise to the out-of-focus part of a surface.
  // A symmetric exchange preserves linear energy and cannot carry light
  // across a focused boundary, even on a tiny printed legend.
  let plane = Q.dims.x * Q.dims.y;
  var weight = Q.film_weight;
  if (Q.film_mode == 2u) { weight = 0.075 * emission_cov[plane + idx].z; }
  if (weight == 0.0 || emission_cov[idx].w < 1.0) { return center; }
  var result = center;
  for (var i = 0u; i < 4u; i++) {
    let p = clamp(xy + FILM_SIDES[i], vec2i(0), vec2i(Q.dims.xy) - 1);
    let k = u32(p.y) * Q.dims.x + u32(p.x);
    if (emission_cov[k].w == 1.0) {
      result += film_amount(i, idx, k, weight) * (filtered(p, k) + direct(k) - center);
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

fn floor_blur(k: u32) -> f32 { return abs(normals[k].w); }

fn backdrop_light(shade: f32) -> vec3f {
  return inv_neutral(decode_srgb(clamp(Q.backdrop.xyz * clamp(shade, 0., 1.), vec3f(0.), vec3f(1.))));
}

fn display(light: vec3f) -> vec3f { return encode(clamp(neutral(light), vec3f(0.), vec3f(1.))); }

// The backdrop is a finished colour, not a light: mix what stands before it by
// how much of the pixel it covers, as the viewer and compositor do. Mixed as
// light, a pale backdrop's many times stronger one eats into every outline.
fn over_backdrop(light: vec3f, cover: f32, shade: f32) -> vec3f {
  let own = display(light / max(cover, 1e-3));
  return own * cover + Q.backdrop.xyz * clamp(shade, 0., 1.) * (1. - cover);
}

fn floor_dim(k: u32) -> f32 { return unpack2x16unorm(bitcast<u32>(film[k].w)).y / .49; }

// The film holds the floor as its shade times a light dimmed to suit the shade
// around it (floor_v() in oidn_zero_copy.rs), which keeps noise from making a
// shadow lighter. Now that it is clean, take it out from behind what covers it
// and show the backdrop under that very shade instead.
const FLOOR_MOST = 4.;
// What a partly covered pixel shows in front of the floor. In focus take what
// was traced: the filter mixes in the far brighter floor, and an outline can be
// much lighter than the surface beside it. Out of focus that is too noisy.
fn front_light(p: vec2i, k: u32, full: vec3f, hidden: f32, focused: bool) -> vec3f {
  if (!focused) { return max(filtered(p, k) + direct(k) - full * (floor_dim(k) * hidden), vec3f(0.)); }
  // Few rays land on the sliver a pixel shows. Keep a stray one from standing
  // out from the rest of the outline.
  let far = vec2i(Q.dims.xy) - 1;
  let cover = clamp(emission_cov[k].w, 0., 1.);
  var own = vec3f(0.);
  var least = vec3f(1e9);
  var most = vec3f(0.);
  var beside = 0;
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      let q = clamp(p + vec2i(x, y), vec2i(0), far);
      let j = u32(q.y) * Q.dims.x + u32(q.x);
      let c = clamp(emission_cov[j].w, 0., 1.);
      if (c <= .05 && j != k) { continue; }
      let floor = unpack2x16unorm(bitcast<u32>(film[j].w));
      let light = max(film[j].xyz - full * (floor.y / .49 * FLOOR_MOST * floor.x), vec3f(0.)) / max(c, 1e-4);
      if (j == k) { own = light; continue; }
      least = min(least, light);
      most = max(most, light);
      beside++;
    }
  }
  if (beside > 1) { own = clamp(own, least, most); }
  return own * cover + direct(k);
}
const FLOOR_REACH = 3;
fn finish_floor(xy: vec2i, idx: u32, light: vec3f) -> vec3f {
  let far = vec2i(Q.dims.xy) - 1;
  let cover = clamp(emission_cov[idx].w, 0., 1.);
  var beside = array<f32, 4>();
  var least = cover;
  var most = cover;
  for (var i = 0u; i < 4u; i++) {
    let p = clamp(xy + FILM_SIDES[i], vec2i(0), far);
    beside[i] = clamp(emission_cov[u32(p.y) * Q.dims.x + u32(p.x)].w, 0., 1.);
    least = min(least, beside[i]);
    most = max(most, beside[i]);
  }
  if (least >= 1.) { return display(light); }
  // Nothing else shows here: take the shade floor_even_v() left.
  if (most <= 0.) { return display(direct(idx) + backdrop_light(film[idx].y)); }

  let full = backdrop_light(1.);
  let dim = floor_dim(idx);
  let own = filtered(xy, idx) + direct(idx);
  let plain = dot(own, vec3f(1.)) / max(dot(full, vec3f(1.)) * dim, 1e-6);
  var open = 0.;
  var sum = 0.;
  var blur = floor_blur(idx);
  var clear = vec2f(0.);
  for (var y = -FLOOR_REACH; y <= FLOOR_REACH; y++) {
    for (var x = -FLOOR_REACH; x <= FLOOR_REACH; x++) {
      let p = clamp(xy + vec2i(x, y), vec2i(0), far);
      let k = u32(p.y) * Q.dims.x + u32(p.x);
      let kernel = f32((FLOOR_REACH + 1 - abs(x)) * (FLOOR_REACH + 1 - abs(y)));
      let c = clamp(emission_cov[k].w, 0., 1.);
      if (c <= 0.) { clear += kernel * vec2f(film[k].y, 1.); }
      open += kernel * (1. - c);
      sum += kernel * FLOOR_MOST * unpack2x16unorm(bitcast<u32>(film[k].w)).x;
      blur = max(blur, select(0., floor_blur(k), c > 0.));
    }
  }
  // What else a covered pixel shows hides how much of it is floor. Take that
  // from the floor around it.
  var shade = film[idx].y;
  if (cover > 0.) {
    var near = sum / max(open, 1e-6);
    if (clear.y > 0.) { near = clear.x / clear.y; }
    shade = mix(plain, near, smoothstep(0., .1, cover));
    // Out of focus there is no clear floor within reach. What floor_v() saw
    // of it all around is free of what is in front, and just as smooth.
    let s = pow(clamp((dim - .2) / .8, 0., .99), 1. / 1.5);
    let wide = s / pow(1. - pow(s, 8.), .125);
    shade = mix(shade, mix(plain, wide, smoothstep(0., .03, cover)), smoothstep(1., 2., blur));
  }
  let share = 1. - cover;
  let focused = blur <= 1.;
  // What stands before the floor, by itself, and how much of the pixel it
  // covers. The film's footprint spreads the two alike.
  var front = direct(idx);
  if (cover >= 1.) { front = own; } else if (cover > 0.) { front = front_light(xy, idx, full, shade * share, focused); }
  let whole = vec4f(front, 1. - share);
  var spread = whole;
  if (Q.film_weight > 0.) {
    for (var i = 0u; i < 4u; i++) {
      let p = clamp(xy + FILM_SIDES[i], vec2i(0), far);
      let k = u32(p.y) * Q.dims.x + u32(p.x);
      var there = vec4f(direct(k), 0.);
      if (beside[i] > 0.) {
        there = vec4f(filtered(p, k) + direct(k), beside[i]);
        if (beside[i] < 1.) { there = vec4f(front_light(p, k, full, shade * (1. - beside[i]), focused), beside[i]); }
      }
      spread += film_amount(i, idx, k, Q.film_weight) * (there - whole);
    }
  }
  return over_backdrop(spread.xyz, spread.w, shade);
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
  if (Q.backdrop.w > 2.5) {
    c = vec4f(finish_floor(vec2i(g.xy), idx, linear), 1.);
  } else if (Q.backdrop.w > 1.5) {
    c = vec4f(over_backdrop(linear, cov, 1.), 1.);
  } else if (Q.backdrop.w < 0.5 || Q.dims.z != 0u) {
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
