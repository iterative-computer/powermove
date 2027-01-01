// Lend the light of a traced pixel to those around it (gpu/share.rs).
//
// The tracer left the light of these pixels out: accum.x is below zero there
// and holds what their surface reflects. Divide a neighbour's light by what its
// own surface reflects, and the texture stays as sharp as ever. A pixel with no
// neighbour like it goes on a list, and is traced after all.
struct Params {
  cam_pos: vec4f, cam_fwd: vec4f, cam_right: vec4f, cam_up: vec4f,
  backdrop: vec4f, env_zenith: vec4f, env_horizon: vec4f,
  dims: vec4u, counts: vec4u, opts: vec4u,
  ground: vec4f, caustic: vec4f, bounds: vec4f, iris: vec4f, ambient: vec4f,
}
@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(7) var<storage, read_write> accum: array<vec4f>;
@group(0) @binding(9) var<storage, read_write> gbuf: array<vec4f>;
@group(0) @binding(10) var<storage, read_write> ebuf: array<vec4f>;
// The arguments of a dispatch, and how many pixels are on the list.
struct Left { x: u32, y: atomic<u32>, z: u32, count: atomic<u32> }
@group(1) @binding(0) var<storage, read_write> left: Left;

fn reflects(code: f32) -> vec3f {
  let bits = u32(code);
  let c = vec3f(vec3u(bits, bits >> 8u, bits >> 16u) & vec3u(255u, 255u, 127u)) / vec3f(255., 255., 127.);
  return c * c;
}
fn oct_decode(e: vec2f) -> vec3f {
  var n = vec3f(e, 1. - abs(e.x) - abs(e.y));
  let t = max(-n.z, 0.);
  n = vec3f(n.xy - select(vec2f(-t), vec2f(t), n.xy >= vec2f(0.)), n.z);
  return n / max(length(n), 1e-9);
}
// A ray through the middle of the pixel, as long as makes its depth 1.
fn view(p: vec2i) -> vec3f {
  let ndc = (vec2f(p) + .5) / vec2f(P.dims.xy) * 2. - 1.;
  return normalize(P.cam_fwd.xyz + P.cam_right.xyz * ndc.x * P.cam_right.w - P.cam_up.xyz * ndc.y * P.cam_up.w);
}

// blur_radius_pixels() in trace.wgsl.
fn blur(depth: f32) -> f32 {
  if (P.cam_pos.w <= 0. || (P.opts.w & 1u) != 0u) { return 0.; }
  return P.cam_pos.w * abs(1. - depth / max(P.cam_fwd.w, 1e-5)) / max(depth, 1e-5) * f32(P.dims.y) / (2. * max(P.cam_up.w, 1e-6));
}

@compute @workgroup_size(8, 8)
fn share_light(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= P.dims.xy)) { return; }
  let i = g.y * P.dims.x + g.x;
  if (accum[i].x >= 0.) { return; }
  let me = gbuf[i];
  let normal = oct_decode(me.xy);
  let pixel = vec2i(g.xy);
  let near = vec2i(SHARE_ORDER[P.dims.z & 3u]) - vec2i(g.xy & vec2u(1u));
  let ray = view(pixel);
  // Through an open lens neighbours meet scattered points of a surface, and all of
  // them are averaged later on.
  let soft = blur(me.w) > 1.5;
  var sum = vec4f(0.);
  var alike = 0.;
  for (var k = 0; k < 25; k++) {
    let o = near + 2 * vec2i(k % 5 - 2, k / 5 - 2);
    let q = pixel + o;
    if (any(q < vec2i(0)) || any(q >= vec2i(P.dims.xy))) { continue; }
    let j = u32(q.y) * P.dims.x + u32(q.x);
    let its = ebuf[j].w;
    let it = gbuf[j];
    if (its < 2. || it.z != me.z) { continue; }
    // The same surface goes on there, however steep it lies.
    if (!soft && abs(it.w - me.w) > .05 * me.w && abs(dot(normal, view(q) * it.w - ray * me.w)) > .01 * me.w) { continue; }
    let same = pow(max(dot(oct_decode(it.xy), normal), 0.), 16.);
    alike = max(alike, same);
    // Several lights averaged: copies of one would leave its noise as a patch.
    let w = same / (1. + .1 * f32(o.x * o.x + o.y * o.y));
    sum += w * vec4f(accum[j].xyz / reflects(its - 2.), 1.);
  }
  if (alike >= .5) {
    accum[i] = vec4f(sum.xyz / sum.w * reflects(-accum[i].x - 1.), accum[i].w);
    return;
  }
  let slot = atomicAdd(&left.count, 1u);
  let head = P.dims.x * P.dims.y;
  // A row each: four threads that write to one row would undo each other.
  ebuf[head + 1u + slot] = vec4f(f32(i + 1u), 0., 0., 0.);
  ebuf[head] = vec4f(1., 0., 0., 0.);
  atomicMax(&left.y, slot / 512u + 1u);
}
