enable wgpu_ray_query;

// What a finished video frame keeps for the frames beside it (window.wgsl):
// how far each pixel's surface is, which object it belongs to, and what the
// denoiser took out of it. That is mostly noise, but fine detail goes with it.
// display-tone.wgsl comes first.
struct Guide {
  dims: vec4u,        // width, height, partly covered pixels show a floor (2: and
                      // the full ones beside them their own light), orthographic
  pos: vec4f,
  fwd: vec4f,
  right: vec4f,       // w: horizontal tangent scale
  up: vec4f,          // w: vertical tangent scale
  ground: vec4f,      // x: how high the floor lies, y: exposure
  backdrop: vec4f,    // the light of a floor in no shade
}
@group(0) @binding(0) var<uniform> Q: Guide;
// w: first-hit distance (negative for the void).
@group(0) @binding(1) var<storage, read> guide: array<vec4f>;
@group(0) @binding(2) var<storage, read> raw: array<vec4f>;
@group(0) @binding(3) var<storage, read> denoised: array<vec4f>;
@group(0) @binding(4) var<storage, read> emission: array<vec4f>;
// detail: the change to the finished picture, as sRGB. The floor is object
// FLOOR, and what keeps still.
const FLOOR = 0xfffeu;
const FLOOR_NOISE = 0.25;
struct Kept { distance: f32, object_noise: u32, detail: u32 }
@group(0) @binding(5) var<storage, read_write> kept: array<Kept>;
@group(0) @binding(6) var tlas: acceleration_structure;
// w: how far the lens spreads what a pixel shows, in pixels (see trace_pixel).
@group(0) @binding(7) var<storage, read> lens: array<vec4f>;
const LUM = vec3f(0.2126, 0.7152, 0.0722);

fn display(light: vec3f) -> vec3f { return encode(clamp(neutral(light), vec3f(0.0), vec3f(1.0))); }

// As detail_of() in window.wgsl reads it.
fn pack_detail(c: vec3f) -> u32 {
  let most = max(abs(c.x), max(abs(c.y), abs(c.z)));
  if (!(most > 1e-4)) { return 0u; }
  let e = clamp(i32(floor(log2(most))) + 1, -14, 16);
  let q = bitcast<vec3u>(clamp(vec3i(round(c * exp2(f32(8 - e)))), vec3i(-255), vec3i(255))) & vec3u(511u);
  return q.x | (q.y << 9u) | (q.z << 18u) | (u32(e + 15) << 27u);
}

// See finish_floor() in oidn-pack.wgsl: the denoiser has no say in these.
fn beside_floor(i: u32) -> bool {
  if (Q.dims.z < 2u) { return false; }
  let x = i % Q.dims.x;
  return (x > 0u && emission[i - 1u].w < 1.) || (x + 1u < Q.dims.x && emission[i + 1u].w < 1.)
    || (i >= Q.dims.x && emission[i - Q.dims.x].w < 1.) || (i + Q.dims.x < Q.dims.x * Q.dims.y && emission[i + Q.dims.x].w < 1.);
}

// What the denoiser took out, as it would change the finished colour of what
// the pixel shows, whatever part of the pixel that covers. Noise is
// even around the truth only in linear light, so follow the slope of the
// display curve rather than the curve.
fn removed(i: u32) -> u32 {
  let cover = clamp(emission[i].w, 0.0, 1.0);
  if (cover < 1.0 || (Q.dims.z != 0u && beside_floor(i))) { return 0u; }
  // A lens leaves no fine detail in what it spreads this far: that is noise alone.
  // As in refine.wgsl.
  let focus = 1.0 - smoothstep(6.0, 14.0, abs(lens[i].w));
  if (focus <= 0.0) { return 0u; }
  let clean = max(denoised[i].xyz, vec3f(0.0));
  let shown = (clean + emission[i].xyz) / cover;
  let change = (raw[i].xyz - clean) / cover;
  let most = max(abs(change.x), max(abs(change.y), abs(change.z)));
  if (!(most > 0.0) || !(most < 1e20)) { return 0u; }
  let step = min(0.02 * (dot(shown, LUM) + 0.002) / most, 1.0);
  return pack_detail((display(max(shown + change * step, vec3f(0.0))) - display(shown)) / step * focus);
}

struct Look { origin: vec3f, direction: vec3f }
fn looks(at: vec2u) -> Look {
  let ndc = (vec2f(at) + 0.5) / vec2f(Q.dims.xy) * 2.0 - 1.0;
  let across = Q.right.xyz * ndc.x * Q.right.w - Q.up.xyz * ndc.y * Q.up.w;
  if (Q.dims.w != 0u) { return Look(Q.pos.xyz + across, Q.fwd.xyz); }
  return Look(Q.pos.xyz, normalize(Q.fwd.xyz + across));
}
// Only the object at the stored distance is the one this pixel shows.
fn object_at(view: Look, distance: f32) -> u32 {
  var rq: ray_query;
  rayQueryInitialize(&rq, tlas, RayDesc(RAY_FLAG_FORCE_OPAQUE, 3u, distance * 0.95, distance * 1.05, view.origin, view.direction));
  rayQueryProceed(&rq);
  let hit = rayQueryGetCommittedIntersection(&rq);
  if (hit.kind == RAY_QUERY_INTERSECTION_TRIANGLE) { return min(hit.instance_index, 0xffffu); }
  return 0xffffu;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  let view = looks(g.xy);
  var distance = guide[i].w;
  // The shadows on the floor have noise like everything else.
  let bare = Q.dims.z != 0u && distance <= 0.0;
  if (bare) { distance = (Q.ground.x - view.origin.y) / view.direction.y; }
  if (distance <= 0.0 || !(distance < 1e20)) {
    kept[i] = Kept(-1.0, 0u, 0u);
    return;
  }
  var variance = 0.0;
  var light = 0.0;
  let last = vec2i(Q.dims.xy) - 1;
  for (var k = 0; k < 25; k++) {
    let q = clamp(vec2i(g.xy) + vec2i(k % 5, k / 5) - 2, vec2i(0), last);
    let j = u32(q.y) * Q.dims.x + u32(q.x);
    let seen = dot(max(denoised[j].xyz, vec3f(0.0)), LUM);
    let r = dot(raw[j].xyz, LUM) - seen;
    variance += r * r;
    light += seen + dot(emission[j].xyz, LUM);
  }
  var noise = sqrt(variance / 25.0) / max(light / 25.0, 1e-4);
  // A stored floor is off by blotches (floor_light.rs), which show in no pixel.
  if (bare) { noise = max(noise, FLOOR_NOISE); }

  let spread = pack2x16float(vec2f(0.0, min(noise, 100.0))) & 0xffff0000u;
  if (bare) {
    kept[i] = Kept(distance, FLOOR | spread, 0u);
    return;
  }
  kept[i] = Kept(distance, object_at(view, distance) | spread, removed(i));
}

// How far what a pixel's rays found is likely off, in steps of the finished
// picture, squared. The planes hold sums here: raw light with the rays in w, the
// floor's in `denoised`, and after the emission the sum of squares. See
// ray_variance() in compact.wgsl.
fn off_by(p: vec2i) -> f32 {
  let q = vec2u(clamp(p, vec2i(0), vec2i(Q.dims.xy) - 1));
  let j = q.y * Q.dims.x + q.x;
  let n = max(raw[j].w, 1.0);
  let mean = (raw[j].xyz + emission[j].xyz + denoised[j].xyz) / n;
  let light = max(mean * Q.ground.y, vec3f(0.002));
  let step = 0.02 * light;
  let curve = (display(light + step) - display(light)) / step * Q.ground.y;
  let whole = max(Q.backdrop.xyz, vec3f(1e-4));
  let slope = mix(curve, display(whole * Q.ground.y) / whole, saturate(denoised[j].xyz / max(mean * n, vec3f(1e-6))));
  let spread = max(emission[Q.dims.x * Q.dims.y + j].xyz / n - mean * mean, vec3f(0.0)) / max(n - 1.0, 1.0);
  return dot(spread * slope * slope, vec3f(1.0 / 3.0)) * 255.0 * 255.0;
}

// For frames that show what their rays found: nothing was taken out of them.
@compute @workgroup_size(8, 8)
fn traced(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  let view = looks(g.xy);
  var distance = guide[i].w;
  let bare = Q.dims.z != 0u && distance <= 0.0;
  if (bare) { distance = (Q.ground.x - view.origin.y) / view.direction.y; }
  if (distance <= 0.0 || !(distance < 1e20)) {
    kept[i] = Kept(-1.0, 0u, 0u);
    return;
  }
  var noise = 0.0;
  for (var k = 0; k < 9; k++) { noise += off_by(vec2i(g.xy) + vec2i(k % 3, k / 3) - 1) / 9.0; }
  noise = sqrt(max(noise, off_by(vec2i(g.xy))));
  let spread = pack2x16float(vec2f(0.0, min(noise, 100.0))) & 0xffff0000u;
  kept[i] = Kept(distance, select(object_at(view, distance), FLOOR, bare) | spread, 0u);
}
