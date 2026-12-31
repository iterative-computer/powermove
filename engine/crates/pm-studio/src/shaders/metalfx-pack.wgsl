@group(0) @binding(0) var<uniform> Q: Pack;
@group(0) @binding(1) var color: texture_2d<f32>;
@group(0) @binding(2) var masks: texture_2d<f32>;
@group(0) @binding(3) var<storage, read_write> packed: array<u32>;
@group(0) @binding(4) var frame_image: texture_storage_2d<rgba8unorm, write>;
// Lettering, premultiplied, and how much of the picture it covers (ink.wgsl).
@group(0) @binding(5) var ink: texture_2d<f32>;
// Coverage along outlines, or -1, and whose it is (outline.wgsl).
@group(0) @binding(6) var outlines: texture_2d<f32>;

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

struct Matte { coverage: f32, owner: f32, emission: vec3f }

fn sample_mask_coverage(g: vec2u) -> Matte {
  // MetalFX already corrects color for the camera sample offset. Coverage
  // bypasses the scaler and must be read at the same input position.
  let uv = (vec2f(g) + 0.5) * vec2f(Q.dims.zw) / vec2f(Q.dims.xy) - 0.5 + Q.mask_offset.xy;
  let lo = vec2i(floor(uv));
  let f = fract(uv);
  let mx = vec2i(Q.dims.zw) - vec2i(1);
  let p00 = clamp(lo, vec2i(0), mx);
  let p10 = clamp(lo + vec2i(1, 0), vec2i(0), mx);
  let p01 = clamp(lo + vec2i(0, 1), vec2i(0), mx);
  let p11 = clamp(lo + vec2i(1, 1), vec2i(0), mx);
  let m00 = textureLoad(masks, p00, 0);
  let m10 = textureLoad(masks, p10, 0);
  let m01 = textureLoad(masks, p01, 0);
  let m11 = textureLoad(masks, p11, 0);
  let cov = mix(mix(m00.x, m10.x, f.x), mix(m01.x, m11.x, f.x), f.y);
  let owner_pixel = select(vec2i(g * Q.dims.zw / Q.dims.xy), vec2i(floor(uv + 0.5)), Q.backdrop.w < 0.5);
  let nearest = textureLoad(masks, clamp(owner_pixel, vec2i(0), mx), 0);
  // A bilinear silhouette can cover part of a pixel whose nearest tap
  // is empty. Give the entire filtered contribution to one layer so it
  // survives masking exactly once. Visible sky and opaque backgrounds
  // still use the usual owner, including the layer assigned the void.
  var owner = nearest.z;
  if (Q.mask.x != 0u && Q.backdrop.w < 0.5 && owner < 0.5 && nearest.x == 0. && cov > 0.001) {
    let a = vec2f(1. - f.x, f.x);
    let top = vec2f(m00.x, m10.x) * a * (1. - f.y);
    let bottom = vec2f(m01.x, m11.x) * a * f.y;
    let first = select(m00.z, m10.z, top.y > top.x);
    let second = select(m01.z, m11.z, bottom.y > bottom.x);
    owner = select(first, second, max(bottom.x, bottom.y) > max(top.x, top.y));
  }
  return Matte(cov, owner, stroke_emission(m00, m10, m01, m11, f));
}

// Symmetric pairs preserve a linear ramp, including the penumbra of a soft
// shadow. Prefer neighbors along a ridge to avoid blending across its edges.
// Bound the contribution in each color channel independently of exposure.
fn clean_residual(pixel: vec2i, center: vec3f) -> vec3f {
  let hi = vec2i(Q.dims.xy) - 1;
  // Reject the entire footprint at a partial silhouette. Color there
  // can contain a premultiplied background or a shadow catcher.
  let mask_hi = vec2i(Q.dims.zw) - 1;
  let coord = vec2i((vec2f(pixel) + 0.5) * vec2f(Q.dims.zw) / vec2f(Q.dims.xy));
  for (var y = -2; y <= 2; y++) {
    for (var x = -2; x <= 2; x++) {
      if (textureLoad(masks, clamp(coord + vec2i(x, y), vec2i(0), mask_hi), 0).x < 0.999) {
        return center;
      }
    }
  }
  let scale = 1.0 / (0.005 + 0.080 * sqrt(center));
  var delta = vec3f(0.);
  var total = 1.;
  let axes = array<vec2i, 4>(vec2i(1,0), vec2i(0,1), vec2i(1,1), vec2i(1,-1));
  for (var i = 0u; i < 4u; i++) {
    var support = 1.;
    for (var r = 1; r <= 2; r++) {
      let offset = axes[i] * r;
      let a = textureLoad(color, clamp(pixel + offset, vec2i(0), hi), 0).xyz - center;
      let b = textureLoad(color, clamp(pixel - offset, vec2i(0), hi), 0).xyz - center;
      let diff = max(abs(a), abs(b)) * scale;
      let distance = max(diff.x, max(diff.y, diff.z));
      support *= 1. - smoothstep(0.25, 1., distance);
      let weight = support * select(0.55, 1., r == 1);
      delta += weight * (a + b);
      total += 2. * weight;
    }
  }
  return max(center + delta / total, vec3f(0.));
}

// The colour of what an outline belongs to, from the covered pixels beside it.
// The scaler's own share of the background there is not quite this one.
fn inside(pixel: vec2i, own: vec3f, cov: f32) -> vec3f {
  let hi = vec2i(Q.dims.xy) - 1;
  var sum = vec3f(0.);
  var total = 0.;
  for (var y = -2; y <= 2; y++) {
    for (var x = -2; x <= 2; x++) {
      let at = clamp(pixel + vec2i(x, y), vec2i(0), hi);
      var there = textureLoad(outlines, at, 0).x;
      if (there < 0.) {
        let coarse = vec2i((vec2f(at) + .5) * vec2f(Q.dims.zw) / vec2f(Q.dims.xy));
        there = textureLoad(masks, coarse, 0).x;
      }
      if (there < .999) { continue; }
      let weight = 1. / f32(x * x + y * y);
      sum += weight * max(textureLoad(color, at, 0).xyz, vec3f(0.));
      total += weight;
    }
  }
  return select(own, sum / max(total, 1e-6) * cov, total > 0.);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let pixel = vec2i(g.xy);
  var m = sample_mask_coverage(g.xy);
  var linear = max(textureLoad(color, pixel, 0).xyz, vec3f(0.0));
  var cov = clamp(m.coverage, 0.0, 1.0);
  if ((Q.mask.w & 4u) != 0u && cov >= 0.999 && all(m.emission <= vec3f(0.0))) {
    linear = clean_residual(pixel, linear);
  }
  if ((Q.mask.w & 8u) == 0u) {
    linear += m.emission;
  }
  if ((Q.mask.w & 32u) != 0u) {
    let outline = textureLoad(outlines, pixel, 0);
    if (outline.x >= 0.) {
      cov = outline.x;
      if (cov > 0.) { m.owner = outline.y; }
      if (cov < .999) { linear = inside(pixel, linear, cov); }
    }
  }
  // Whether what the models leave of this pixel is this layer's.
  var mine = true;
  if (Q.mask.x == 0xffffffffu) {
    mine = m.owner > 0.5 || Q.mask.y != 0u;
  } else if (Q.mask.x > 0u && u32(m.owner + 0.5) != Q.mask.x) {
    mine = m.owner <= 0.5 && Q.mask.y != 0u;
  }
  if (!mine) {
    linear = vec3f(0.);
    cov = 0.;
  }
  if ((Q.mask.w & 16u) != 0u) {
    let over = textureLoad(ink, pixel, 0);
    linear = linear * (1. - over.w) + over.xyz;
    cov += over.w * (1. - cov);
  }
  var c = vec4f(0.0);
  if (!mine || Q.backdrop.w < 0.5) {
    if (cov > 0.001) {
      let straight = linear / max(cov, 0.001);
      let scene_srgb = encode(clamp(neutral(straight), vec3f(0.0), vec3f(1.0)));
      c = vec4f(scene_srgb * cov, cov);
    }
  } else if ((Q.mask.w & 1u) != 0u) {
    c = vec4f(encode(clamp(neutral(linear), vec3f(0.0), vec3f(1.0))), 1.0);
  } else {
    let scene_srgb = encode(clamp(neutral(linear), vec3f(0.0), vec3f(1.0)));
    let bg_srgb = encode(clamp(linear, vec3f(0.0), vec3f(1.0)));
    c = vec4f(mix(bg_srgb, scene_srgb, cov), 1.0);
  }
  let output_pixel = vec2i(i32(g.x), select(i32(g.y), i32(Q.dims.y - 1u - g.y), Q.mask.z > 0u));
  textureStore(frame_image, output_pixel, clamp(c, vec4f(0.0), vec4f(1.0)));
  if ((Q.mask.w & 2u) == 0u) {
    let q = vec4u(clamp(c, vec4f(0.0), vec4f(1.0)) * 255.0 + 0.5);
    packed[g.y * Q.dims.x + g.x] = q.x | (q.y << 8u) | (q.z << 16u) | (q.w << 24u);
  }
}
