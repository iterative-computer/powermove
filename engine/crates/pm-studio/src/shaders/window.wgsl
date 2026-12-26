// One picture out of three finished frames of a video export.
//
// Each frame is traced and denoised by itself, so what the denoiser leaves
// behind differs from frame to frame. Laying the frames beside it over this one
// averages that out. Light slides over a surface as the camera or the object
// turns, and a history of earlier frames alone trails behind it. Here one
// frame lies on either side: what slides one way in the first slides the other
// way in the second, and their mean stays where this frame has it.
struct View {
  pos: vec4f,
  fwd: vec4f,
  right: vec4f,       // w: horizontal tangent scale
  up: vec4f,          // w: vertical tangent scale
}
struct Window {
  dims: vec4u,        // width, height, rows run bottom up, orthographic
  k: vec4f,           // x: noise multiple kept, y: smallest band
  views: array<View, 3>, // this frame's, the one before, the one after
}
struct Move { x: vec4f, y: vec4f, z: vec4f }
@group(0) @binding(0) var<uniform> Q: Window;
@group(0) @binding(1) var<storage, read> now: array<vec2u>;
@group(0) @binding(2) var<storage, read> before: array<vec2u>;
@group(0) @binding(3) var<storage, read> after: array<vec2u>;
// Change of placement of each instance from this frame to the one before, and
// then to the one after, relative to the eye. One empty entry: nothing moved.
@group(0) @binding(4) var<storage, read> moves: array<Move>;
@group(0) @binding(5) var picture: texture_2d<f32>;
@group(0) @binding(6) var picture_before: texture_2d<f32>;
@group(0) @binding(7) var picture_after: texture_2d<f32>;
@group(0) @binding(8) var result: texture_storage_2d<rgba8unorm, write>;

fn row(y: i32) -> i32 { return select(y, i32(Q.dims.y) - 1 - y, Q.dims.z != 0u); }

fn shown(side: u32, p: vec2i) -> vec4f {
  let q = vec2i(p.x, row(p.y));
  if (side == 1u) { return textureLoad(picture_before, q, 0); }
  return textureLoad(picture_after, q, 0);
}

fn depth(side: u32, p: vec2i) -> f32 {
  let i = u32(p.y) * Q.dims.x + u32(p.x);
  if (side == 1u) { return bitcast<f32>(before[i].x); }
  return bitcast<f32>(after[i].x);
}

fn catmull_rom(t: f32) -> vec4f {
  let t2 = t * t;
  let t3 = t2 * t;
  return vec4f(
    -0.5 * t3 + t2 - 0.5 * t,
    1.5 * t3 - 2.5 * t2 + 1.0,
    -1.5 * t3 + 2.0 * t2 + 0.5 * t,
    0.5 * t3 - 0.5 * t2,
  );
}

struct Found { color: vec4f, ok: bool }

// The surface at `point` as the frame on that side shows it.
fn look(side: u32, point: vec3f, object: u32) -> Found {
  var none: Found;
  var p = point;
  let count = arrayLength(&moves) / 2u;
  if (count > 0u) {
    // Which way an unknown object went is unknown too.
    if (object >= count) { return none; }
    let m = moves[(side - 1u) * count + object];
    let local = vec4f(point - Q.views[0].pos.xyz, 1.0);
    p += vec3f(dot(m.x, local), dot(m.y, local), dot(m.z, local));
  }
  let view = Q.views[side];
  let ortho = Q.dims.w != 0u;
  let v = p - view.pos.xyz;
  let z = dot(v, view.fwd.xyz);
  if (z <= 1e-4) { return none; }
  let scale = select(z, 1.0, ortho);
  let at = (vec2f(dot(v, view.right.xyz) / view.right.w, -dot(v, view.up.xyz) / view.up.w) / scale * 0.5 + 0.5)
    * vec2f(Q.dims.xy) - 0.5;
  let last = vec2i(Q.dims.xy) - 1;
  let near = vec2i(round(at));
  if (any(near < vec2i(0)) || any(near > last)) { return none; }
  let expected = select(length(v), z, ortho);
  // Next to each other on a floor seen from low down, two pixels are far apart.
  let there = depth(side, near);
  var slope = vec2f(1e20);
  for (var k = 0; k < 4; k++) {
    let q = near + vec2i(select(0, (k & 1) * 2 - 1, k < 2), select((k & 1) * 2 - 1, 0, k < 2));
    if (any(q < vec2i(0)) || any(q > last)) { continue; }
    let step = abs(depth(side, q) - there);
    if (k < 2) { slope.x = min(slope.x, step); } else { slope.y = min(slope.y, step); }
  }
  let within = 0.003 * expected + min(0.6 * (slope.x + slope.y), 0.05 * expected);
  if (abs(there - expected) > within) { return none; }
  let base = vec2i(floor(at));
  let f = at - vec2f(base);
  let wx = catmull_rom(f.x);
  let wy = catmull_rom(f.y);
  var sum = vec4f(0.0);
  for (var k = 0; k < 16; k++) {
    let q = clamp(base + vec2i(k % 4, k / 4) - 1, vec2i(0), last);
    sum += shown(side, q) * (wx[k % 4] * wy[k / 4]);
  }
  return Found(clamp(sum, vec4f(0.0), vec4f(1.0)), true);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let at = vec2i(vec2u(g.x, u32(row(i32(g.y)))));
  let own = textureLoad(picture, at, 0);
  let kept = now[g.y * Q.dims.x + g.x];
  let distance = bitcast<f32>(kept.x);
  var out = own;
  if (distance > 0.0) {
    let view = Q.views[0];
    let ndc = (vec2f(g.xy) + 0.5) / vec2f(Q.dims.xy) * 2.0 - 1.0;
    let across = view.right.xyz * ndc.x * view.right.w - view.up.xyz * ndc.y * view.up.w;
    var origin = view.pos.xyz;
    var direction = normalize(view.fwd.xyz + across);
    if (Q.dims.w != 0u) {
      origin += across;
      direction = view.fwd.xyz;
    }
    let point = origin + direction * distance;
    let object = kept.y & 0xffffu;
    let a = look(1u, point, object);
    let b = look(2u, point, object);
    // One side alone would trail, or run ahead.
    if (a.ok && b.ok) {
      // Only what may be noise is averaged. A picture on a screen or a clear
      // reflection has none, and may change as it likes.
      let noise = unpack2x16float(kept.y).y;
      let light = dot(own.xyz, vec3f(0.2126, 0.7152, 0.0722));
      let band = Q.k.x * noise * light / 2.2 + Q.k.y;
      let change = (a.color + b.color) * 0.5 - own;
      // Something seen through glass or in a mirror moves its own way. It
      // changes by more than the noise, and must leave no trace at all.
      let most = max(max(abs(change.x), abs(change.y)), max(abs(change.z), abs(change.w)));
      out = own + change * ((2.0 / 3.0) * (1.0 - smoothstep(1.0, 2.0, most / band)));
    }
  }
  textureStore(result, at, clamp(out, vec4f(0.0), vec4f(1.0)));
}
