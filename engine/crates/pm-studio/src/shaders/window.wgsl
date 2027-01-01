// One picture out of three finished frames of a video export, or more.
//
// Each frame is traced and denoised by itself, so what the denoiser leaves
// behind differs from frame to frame. Laying the frames beside it over this one
// averages that out. Light slides over a surface as the camera or the object
// turns, and a history of earlier frames alone trails behind it. Here one
// frame lies on either side: what slides one way in the first slides the other
// way in the second, and their mean stays where this frame has it.
//
// The denoiser also takes fine detail for noise: the texture of a metal, small
// print, the rim of a lens. What it took out of each frame (window-guide.wgsl)
// tells them apart: detail is the same in all three frames, and noise is not. Put
// back what is most likely right (a Wiener filter).
struct View {
  pos: vec4f,
  fwd: vec4f,
  right: vec4f,       // w: horizontal tangent scale
  up: vec4f,          // w: vertical tangent scale
}
struct Window {
  dims: vec4u,        // width, height, flags: rows run bottom up, there is a frame
                      // before, and one after, whole paths, all of one
                      // instant, orthographic
  k: vec4f,           // x: noise multiple kept, y: smallest band, z: how much
                      // stronger than chance the frames must agree on detail,
                      // w: what two frames are of all laid so far, these included
  backdrop: vec4f,    // how bright a floor may show
  views: array<View, 3>, // this frame's, the one before, the one after
}
struct Move { x: vec4f, y: vec4f, z: vec4f }
struct Kept { distance: f32, object_noise: u32, detail: u32 }
@group(0) @binding(0) var<uniform> Q: Window;
@group(0) @binding(1) var<storage, read> now: array<Kept>;
@group(0) @binding(2) var<storage, read> before: array<Kept>;
@group(0) @binding(3) var<storage, read> after: array<Kept>;
// Change of placement of each instance from this frame to the one before, and
// then to the one after, relative to the eye. One empty entry: nothing moved.
@group(0) @binding(4) var<storage, read> moves: array<Move>;
@group(0) @binding(5) var picture: texture_2d<f32>;
@group(0) @binding(6) var picture_before: texture_2d<f32>;
@group(0) @binding(7) var picture_after: texture_2d<f32>;
@group(0) @binding(8) var result: texture_storage_2d<rgba8unorm, write>;
// The averaged picture, how far the frames were from it, squared and summed, with
// how many of them count, and what was taken out of each frame at this pixel.
struct Laid { rg: u32, ba: u32, spread: u32, detail: array<u32, 3> }
@group(0) @binding(9) var<storage, read_write> laid: array<Laid>;
// For every TILE x TILE pixels, in the finest detail (x) and the rest (y), what
// the denoiser took from the luminance, squared: in this frame, in this frame
// times beside it, the square of that, and beside it. Then how many pixels tell,
// and how many of them both, and what was taken from all of them, in this frame
// and beside it.
struct Tile { own: vec2f, agreed: vec2f, spread: vec2f, beside: vec2f, count: vec2f, level: array<f32, 6> }
@group(0) @binding(10) var<storage, read_write> tiles: array<Tile>;
@group(0) @binding(11) var<storage, read_write> around: array<Tile>;
const LUM = vec3f(0.2126, 0.7152, 0.0722);

// See window-guide.wgsl.
const FLOOR = 0xfffeu;
const TILE = 4u;
// No detail here: the frame does not show this surface.
const HIDDEN = 0x400u;

// Signed 9 bits each and a power of two for the three. Cutting off what is far
// too bright would leave the darkness around it in every frame, for detail.
fn detail_of(q: u32) -> vec3f {
  let v = bitcast<i32>(q);
  return vec3f(f32(extractBits(v, 0u, 9u)), f32(extractBits(v, 9u, 9u)), f32(extractBits(v, 18u, 9u))) * exp2(f32(q >> 27u) - 23.0);
}
fn pack_detail(c: vec3f) -> u32 {
  let most = max(abs(c.x), max(abs(c.y), abs(c.z)));
  if (!(most > 1e-4)) { return 0u; }
  let e = clamp(i32(floor(log2(most))) + 1, -14, 16);
  let q = bitcast<vec3u>(clamp(vec3i(round(c * exp2(f32(8 - e)))), vec3i(-255), vec3i(255))) & vec3u(511u);
  return q.x | (q.y << 9u) | (q.z << 18u) | (u32(e + 15) << 27u);
}

fn row(y: i32) -> i32 { return select(y, i32(Q.dims.y) - 1 - y, (Q.dims.z & 1u) != 0u); }

fn shown(side: u32, p: vec2i) -> vec4f {
  let q = vec2i(p.x, row(p.y));
  let i = u32(p.y) * Q.dims.x + u32(p.x);
  if (side == 1u) { return textureLoad(picture_before, q, 0) + rest(before[i]); }
  return textureLoad(picture_after, q, 0) + rest(after[i]);
}

fn depth(side: u32, p: vec2i) -> f32 {
  let i = u32(p.y) * Q.dims.x + u32(p.x);
  if (side == 1u) { return before[i].distance; }
  return after[i].distance;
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

fn traced() -> bool { return (Q.dims.z & 8u) != 0u; }
// What an 8-bit picture lost of a frame of whole paths. See keep_rest().
fn rest(kept: Kept) -> vec4f {
  if (!traced()) { return vec4f(0.0); }
  return unpack4x8snorm(kept.detail) / 510.0;
}
fn taken(side: u32, p: vec2i) -> vec3f {
  if (traced()) { return vec3f(0.0); }
  let i = u32(p.y) * Q.dims.x + u32(p.x);
  if (side == 1u) { return detail_of(before[i].detail); }
  return detail_of(after[i].detail);
}

struct Found { color: vec4f, detail: vec3f, ok: bool, part: vec2f }

// The surface at `point` as the frame on that side shows it.
fn look(side: u32, point: vec3f, object: u32) -> Found {
  var none: Found;
  if ((Q.dims.z & (1u << side)) == 0u) { return none; }
  var p = point;
  let count = arrayLength(&moves) / 2u;
  if (count > 0u && object != FLOOR) {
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
  // Where a soft outline lies, whole paths tell by their colour: see settles().
  if (!traced() && abs(there - expected) > within) { return none; }
  let base = vec2i(floor(at));
  let f = at - vec2f(base);
  let wx = catmull_rom(f.x);
  let wy = catmull_rom(f.y);
  var sum = vec4f(0.0);
  var detail = vec3f(0.0);
  for (var k = 0; k < 16; k++) {
    let q = clamp(base + vec2i(k % 4, k / 4) - 1, vec2i(0), last);
    let w = wx[k % 4] * wy[k / 4];
    sum += shown(side, q) * w;
    detail += taken(side, q) * w;
  }
  return Found(clamp(sum, vec4f(0.0), vec4f(1.0)), detail, true, f);
}

// What this frame's pixel shows, `distance` from the eye.
fn place(p: vec2u, distance: f32) -> vec3f {
  let view = Q.views[0];
  let ndc = (vec2f(p) + 0.5) / vec2f(Q.dims.xy) * 2.0 - 1.0;
  let across = view.right.xyz * ndc.x * view.right.w - view.up.xyz * ndc.y * view.up.w;
  if (Q.dims.w != 0u) { return view.pos.xyz + across + view.fwd.xyz * distance; }
  return view.pos.xyz + normalize(view.fwd.xyz + across) * distance;
}

// An outline, or the edge of a light, is where the few rays of each frame put it,
// give or take a part of a pixel. So let it differ by that share of the contrast
// around here. One that slides by no more keeps its place: see above.
const ON_LINES = 0.06;
fn contrast(at: vec2i) -> f32 {
  let last = vec2i(Q.dims.xy) - 1;
  var least = vec4f(1.0);
  var most = vec4f(0.0);
  for (var k = 0; k < 9; k++) {
    let c = textureLoad(picture, clamp(at + vec2i(k % 3, k / 3) - 1, vec2i(0), last), 0);
    least = min(least, c);
    most = max(most, c);
  }
  let range = most - least;
  return max(max(range.x, range.y), max(range.z, range.w));
}

// Reading a frame between its pixels softens every line in it. Give the lines
// here what this frame would lose by it: read it there and back, and it loses
// that twice.
fn there_and_back(f: f32) -> array<f32, 7> {
  let there = catmull_rom(f);
  let back = catmull_rom(1.0 - f);
  var w = array<f32, 7>();
  for (var k = 0; k < 16; k++) { w[k % 4 + k / 4] += there[k % 4] * back[k / 4]; }
  return w;
}
fn lost(at: vec2i, part: vec2f) -> vec4f {
  let wx = there_and_back(part.x);
  // Rows of the picture may run bottom up. The weights are the same both ways.
  let wy = there_and_back(part.y);
  let last = vec2i(Q.dims.xy) - 1;
  var sum = vec4f(0.0);
  for (var k = 0; k < 49; k++) {
    sum += wx[k % 7] * wy[k / 7] * textureLoad(picture, clamp(at + vec2i(k % 7, k / 7) - 3, vec2i(0), last), 0);
  }
  return 0.5 * (textureLoad(picture, at, 0) - sum);
}
// The mean of the frames on either side, as sharp as this one, and how much of
// that they did not have.
struct Both { color: vec4f, sharpened: f32 }
fn both(at: vec2i, a: Found, b: Found, lines: f32) -> Both {
  let mean = (a.color + b.color) * 0.5;
  let much = smoothstep(2.0, 6.0, lines * UNIT);
  if (much <= 0.0) { return Both(mean, 0.0); }
  let more = 0.5 * (lost(at, a.part) + lost(at, b.part));
  return Both(mean + much * more, max(max(abs(more.x), abs(more.y)), max(abs(more.z), abs(more.w))));
}

// Whether a pixel is far from everything around it, and what the frames beside it
// show here is not: a ray that got lucky, or never met what the others did.
fn stray(at: vec2i, own: vec4f, there: vec4f, sigma: f32) -> bool {
  let last = vec2i(Q.dims.xy) - 1;
  var least = vec4f(1.0);
  var most = vec4f(0.0);
  for (var k = 0; k < 9; k++) {
    if (k == 4) { continue; }
    let c = textureLoad(picture, clamp(at + vec2i(k % 3, k / 3) - 1, vec2i(0), last), 0);
    least = min(least, c);
    most = max(most, c);
  }
  let out = max(least - own, own - most);
  let there_out = max(least - there, there - most);
  return max(max(out.x, out.y), max(out.z, out.w)) > 2.0 * sigma
    && max(max(there_out.x, there_out.y), max(there_out.z, there_out.w)) <= sigma;
}

// Whether `change` from this frame's colour may be noise, from 0 to 1. A
// picture on a screen or a clear reflection has none, and may change as it likes.
fn settles(at: vec2i, own: vec4f, there: Both, slide: vec4f, kept: Kept, lines: f32) -> f32 {
  let noise = unpack2x16float(kept.object_noise).y;
  let change = there.color - own;
  let band = Q.k.x * noise * dot(own.xyz, LUM) / 2.2 + Q.k.y;
  // Something seen through glass or in a mirror moves its own way. It
  // changes by more than the noise, and must leave no trace at all.
  let most = max(max(abs(change.x), abs(change.y)), max(abs(change.z), abs(change.w)));
  // On a line go by whether it slides, too: a reflection's edge that does would
  // be smeared, though the frames on either side make up for each other.
  // A picture on a screen has none of that luck, and stays as sharp as it is.
  let luck = ON_LINES * smoothstep(0.01, 0.05, noise);
  let apart = max(most, max(max(abs(slide.x), abs(slide.y)), max(abs(slide.z), abs(slide.w))));
  return 1.0 - min(smoothstep(1.0, 2.0, most / band), smoothstep(1.0, 2.0, apart / (band + luck * lines)));
}

@compute @workgroup_size(8, 8)
fn lay(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let at = vec2i(vec2u(g.x, u32(row(i32(g.y)))));
  let index = g.y * Q.dims.x + g.x;
  let kept = now[index];
  let own = textureLoad(picture, at, 0) + rest(kept);
  var out = own;
  var spread = vec2f(0.0, 1.0);
  var detail = array<u32, 3>(kept.detail, HIDDEN, HIDDEN);
  if (traced()) { detail = array<u32, 3>(0u, 0u, 0u); }
  if (kept.distance > 0.0) {
    let point = place(g.xy, kept.distance);
    let object = kept.object_noise & 0xffffu;
    let a = look(1u, point, object);
    let b = look(2u, point, object);
    if (a.ok) { detail[1] = pack_detail(a.detail); }
    if (b.ok) { detail[2] = pack_detail(b.detail); }
    // One side alone would trail, or run ahead.
    if (a.ok && b.ok) {
      let lines = contrast(at);
      let there = both(at, a, b, lines);
      if (traced()) {
        detail = apart(there, own, lines);
      } else {
        spread = add(&out, spread, there.color, settles(at, own, there, (a.color - b.color) * 0.5, kept, lines));
      }
    }
  }
  laid[index] = Laid(pack2x16float(out.xy), pack2x16float(out.zw), pack2x16float(spread), detail);
}

// The same with frames further off, bound in their place, from near to far. What
// the denoiser took out of them joins that of the nearest one on their side.
@compute @workgroup_size(8, 8)
fn widen(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let index = g.y * Q.dims.x + g.x;
  if (traced()) { laid[index].detail = array<u32, 3>(0u, 0u, 0u); }
  let kept = now[index];
  if (kept.distance <= 0.0) { return; }
  let point = place(g.xy, kept.distance);
  let object = kept.object_noise & 0xffffu;
  let a = look(1u, point, object);
  let b = look(2u, point, object);
  if (!a.ok || !b.ok) { return; }
  let at = vec2i(vec2u(g.x, u32(row(i32(g.y)))));
  let own = textureLoad(picture, at, 0) + rest(kept);
  var out = vec4f(unpack2x16float(laid[index].rg), unpack2x16float(laid[index].ba));
  let lines = contrast(at);
  let there = both(at, a, b, lines);
  if (traced()) {
    laid[index].detail = apart(there, own, lines);
    return;
  }
  laid[index].spread = pack2x16float(add(&out, unpack2x16float(laid[index].spread), there.color, settles(at, own, there, (a.color - b.color) * 0.5, kept, lines)));
  laid[index].rg = pack2x16float(out.xy);
  laid[index].ba = pack2x16float(out.zw);
  let share = 1.0 / max(1.0 / Q.k.w - 0.5, 1.0);
  laid[index].detail[1] = join(laid[index].detail[1], a.detail, share);
  laid[index].detail[2] = join(laid[index].detail[2], b.detail, share);
}

// Frames of whole paths tell their true noise, but not whether what differs beside
// it is noise: a shadow that moves, or a line read between its pixels. One pixel
// cannot say. So write down how far the pair is from this frame, and how much of
// that reading may be, and judge by what is around: noise cancels there.
fn apart(there: Both, own: vec4f, lines: f32) -> array<u32, 3> {
  let change = there.color - own;
  let soft = Q.k.x * lines + 2.0 * there.sharpened;
  return array<u32, 3>(pack2x16float(change.xy * UNIT), pack2x16float(change.zw * UNIT), pack2x16float(vec2f(1.0, soft * UNIT)));
}
const JUDGED = 2;
// The least of either: the denoiser adds a little of its own, most of it on lines.
const SHARED = 0.1;
const SINGLE = 1.0;
// What is left of a frame's noise, in steps of its picture: what the pixels
// around share (x), and the most that each has by itself (y), which its rays had.
// As traced.wgsl leaves it.
fn noise_of(kept: Kept) -> vec2f {
  let q = vec2u(extractBits(kept.object_noise, 16u, 8u), kept.object_noise >> 24u);
  return select(exp2((vec2f(q) - 128.0) / 16.0), vec2f(0.0), q == vec2u(0u));
}
@compute @workgroup_size(8, 8)
fn judge(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let index = g.y * Q.dims.x + g.x;
  let found = unpack2x16float(laid[index].detail[2]);
  if (found.x <= 0.0) { return; }
  var close = vec4f(0.0);
  var wide = vec4f(0.0);
  var squares = 0.0;
  var chances = vec2f(0.0);
  var alike = vec2f(0.0);
  var count = vec2f(0.0);
  var sigma = 0.0;
  var change = vec4f(0.0);
  for (var y = -JUDGED; y <= JUDGED; y++) {
    for (var x = -JUDGED; x <= JUDGED; x++) {
      let q = vec2i(g.xy) + vec2i(x, y);
      if (any(q < vec2i(0)) || any(q >= vec2i(Q.dims.xy))) { continue; }
      let i = u32(q.y) * Q.dims.x + u32(q.x);
      let there = laid[i].detail;
      if (unpack2x16float(there[2]).x <= 0.0) { continue; }
      let d = vec4f(unpack2x16float(there[0]), unpack2x16float(there[1]));
      let parts = noise_of(now[i]) + vec2f(SHARED, SINGLE);
      let v = parts.y * parts.y;
      wide += d;
      chances.y += v;
      alike.y += parts.x;
      count.y += 1.0;
      if (max(abs(x), abs(y)) < 2) {
        close += d;
        squares += dot(d.xyz, d.xyz) / 3.0 + d.w * d.w;
        chances.x += v;
        alike.x += parts.x;
        count.x += 1.0;
      }
      if (x == 0 && y == 0) { sigma = parts.x; change = d; }
    }
  }
  let at = vec2i(vec2u(g.x, u32(row(i32(g.y)))));
  let own = textureLoad(picture, at, 0) + rest(now[index]);
  let all = vec3f(1.0 / 3.0);
  // Noise of its own makes each pixel differ from the next. Light that slides by
  // does not, or far less: so much of it there is, and no more.
  let varies = squares - (dot(close.xyz * close.xyz, all) + close.w * close.w) / count.x;
  let single = clamp(varies / max(count.x - 1.0, 1.0) / 1.5, SINGLE * SINGLE, max(chances.x / count.x, SINGLE * SINGLE));
  let noise = sigma * sigma + single;
  sigma = sqrt(noise);
  let each = 1.5 * count.x * noise;
  // Of this frame, and of the mean of two.
  chances = 1.5 * (min(chances, count * single) + alike * alike);
  var bias = max(dot(close.xyz * close.xyz, all) + close.w * close.w - chances.x, 0.0) / (count.x * count.x);
  bias = max(bias, max(dot(wide.xyz * wide.xyz, all) + wide.w * wide.w - chances.y, 0.0) / (count.y * count.y));
  bias = max(bias, max(squares - Q.k.y * each, 0.0) / count.x);
  bias = max(bias, 0.5 * found.y * found.y);
  let far = max(max(abs(change.x), abs(change.y)), max(abs(change.z), abs(change.w)));
  var counts = (1.0 - smoothstep(3.0, 6.0, far / sigma)) * noise / (noise + 4.0 * bias);
  // Takes of one instant differ by nothing but noise.
  if ((Q.dims.z & 16u) != 0u || stray(at, own, own + change / UNIT, sigma / UNIT)) { counts = 1.0; }
  var out = vec4f(unpack2x16float(laid[index].rg), unpack2x16float(laid[index].ba));
  laid[index].spread = pack2x16float(add(&out, unpack2x16float(laid[index].spread), own + change / UNIT, counts));
  laid[index].rg = pack2x16float(out.xy);
  laid[index].ba = pack2x16float(out.zw);
}

// Lay the mean of two more frames over what there is, for as much as they count.
fn add(out: ptr<function, vec4f>, spread: vec2f, there: vec4f, counts: f32) -> vec2f {
  let weight = 2.0 * counts;
  let away = (there - *out) * UNIT;
  let all = spread.y + weight;
  *out += (there - *out) * (weight / all);
  return vec2f(spread.x + weight * (1.0 - weight / all) * dot(away.xyz, away.xyz) / 3.0, all);
}

fn join(had: u32, more: vec3f, share: f32) -> u32 {
  if (had == HIDDEN) { return HIDDEN; }
  return pack_detail(mix(detail_of(had), more, share));
}

// Of this frame, and the mean of those beside it that show the same.
struct Taken { fine: array<vec3f, 2>, rest: array<vec3f, 2>, beside: bool }

// What was taken out at a pixel, split in the finest detail and the rest.
fn split(p: vec2i) -> Taken {
  var t: Taken;
  let own = laid[u32(p.y) * Q.dims.x + u32(p.x)].detail;
  var sums = array<vec3f, 3>();
  var counts = vec3f(0.0);
  let last = vec2i(Q.dims.xy) - 1;
  for (var k = 0; k < 9; k++) {
    let q = clamp(p + vec2i(k % 3, k / 3) - 1, vec2i(0), last);
    let there = laid[u32(q.y) * Q.dims.x + u32(q.x)].detail;
    for (var i = 0; i < 3; i++) {
      if (there[i] == HIDDEN) { continue; }
      sums[i] += detail_of(there[i]);
      counts[i] += 1.0;
    }
  }
  t.rest[0] = sums[0] / max(counts[0], 1.0);
  t.fine[0] = detail_of(own[0]) - t.rest[0];
  var n = 0.0;
  for (var i = 1; i < 3; i++) {
    if (own[i] == HIDDEN) { continue; }
    let rest = sums[i] / counts[i];
    t.rest[1] += rest;
    t.fine[1] += detail_of(own[i]) - rest;
    n += 1.0;
  }
  t.beside = n > 0.0;
  t.rest[1] /= max(n, 1.0);
  t.fine[1] /= max(n, 1.0);
  return t;
}

@compute @workgroup_size(8, 8)
fn compare(@builtin(global_invocation_id) g: vec3u) {
  let size = (Q.dims.xy + TILE - 1u) / TILE;
  if (any(g.xy >= size)) { return; }
  var tile: Tile;
  for (var k = 0u; k < TILE * TILE; k++) {
    let p = g.xy * TILE + vec2u(k % TILE, k / TILE);
    if (any(p >= Q.dims.xy)) { continue; }
    let t = split(vec2i(p));
    let own = vec2f(dot(t.fine[0], LUM), dot(t.rest[0], LUM));
    tile.own += own * own;
    tile.count.x += 1.0;
    for (var c = 0u; c < 3u; c++) { tile.level[c] += t.rest[0][c]; }
    if (t.beside) {
      for (var c = 0u; c < 3u; c++) { tile.level[c + 3u] += t.rest[1][c]; }
      let beside = vec2f(dot(t.fine[1], LUM), dot(t.rest[1], LUM));
      tile.agreed += own * beside;
      tile.spread += own * beside * own * beside;
      tile.beside += beside * beside;
      tile.count.y += 1.0;
    }
  }
  tiles[g.y * size.x + g.x] = tile;
}

// What was taken from all of a tile alike: in this frame, or in those beside it.
fn level_of(t: Tile, side: u32) -> vec3f {
  let i = side * 3u;
  return vec3f(t.level[i], t.level[i + 1u], t.level[i + 2u]);
}

@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) g: vec3u) {
  let size = (Q.dims.xy + TILE - 1u) / TILE;
  if (any(g.xy >= size)) { return; }
  var sum: Tile;
  for (var y = -2; y <= 2; y++) {
    for (var x = -2; x <= 2; x++) {
      let q = vec2i(g.xy) + vec2i(x, y);
      if (any(q < vec2i(0)) || any(q >= vec2i(size))) { continue; }
      let there = tiles[u32(q.y) * size.x + u32(q.x)];
      let w = f32((3 - abs(x)) * (3 - abs(y)));
      sum.own += w * there.own;
      sum.agreed += w * there.agreed;
      sum.spread += w * w * there.spread;
      sum.beside += w * there.beside;
      sum.count += w * there.count;
      for (var c = 0u; c < 6u; c++) { sum.level[c] += w * there.level[c]; }
    }
  }
  sum.own /= max(sum.count.x, 1.0);
  sum.agreed /= max(sum.count.y, 1.0);
  sum.beside /= max(sum.count.y, 1.0);
  // Where little light finds its way, most rays of every frame miss it, and a few
  // hit it hard. All frames then agree that it is darker here than the denoiser
  // has it. That is no detail: detail differs from what is around it.
  for (var c = 0u; c < 3u; c++) {
    sum.level[c] /= max(sum.count.x, 1.0);
    sum.level[c + 3u] /= max(sum.count.y, 1.0);
  }
  let level = vec2f(dot(level_of(sum, 0u), LUM), dot(level_of(sum, 1u), LUM));
  sum.own.y = max(sum.own.y - level.x * level.x, 0.0);
  sum.agreed.y -= level.x * level.y;
  sum.beside.y = max(sum.beside.y - level.y * level.y, 0.0);
  // Noise agrees a little too, by chance: the fewer pixels that rests on, the
  // more. Nine of them share the rest of the detail. What is the same in every
  // frame is no chance.
  let chance = Q.k.z * vec2f(1.0, 3.0) * sqrt(sum.spread) / max(sum.count.y, 1.0);
  let alike = clamp(sum.agreed * sum.agreed / max(sum.own * sum.beside, vec2f(1e-20)), vec2f(0.0), vec2f(1.0));
  sum.agreed = max(sum.agreed - chance * (1.0 - alike), vec2f(0.0));
  around[g.y * size.x + g.x] = sum;
}

// How much of what was taken out of this frame (x) and of those beside it (y)
// makes the best guess at the detail that was there.
fn shares(own: f32, agreed: f32, beside: f32, both: bool) -> vec2f {
  if (own <= 1e-10) { return vec2f(0.0); }
  if (both) {
    // No more than either has, which also keeps the shares within one.
    let detail = min(agreed, min(own, beside));
    let d = own * beside - detail * detail;
    if (d > 1e-3 * own * beside) { return vec2f(detail * (beside - detail), detail * (own - detail)) / d; }
  }
  return vec2f(min(agreed, own) / own, 0.0);
}

@compute @workgroup_size(8, 8)
fn restore(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let own = laid[g.y * Q.dims.x + g.x];
  var out = vec4f(unpack2x16float(own.rg), unpack2x16float(own.ba));
  if (out.w > 0.0) {
    let t = split(vec2i(g.xy));
    let size = vec2i((Q.dims.xy + TILE - 1u) / TILE);
    let at = (vec2f(g.xy) + 0.5) / f32(TILE) - 0.5;
    let base = vec2i(floor(at));
    let f = at - vec2f(base);
    var near: Tile;
    for (var k = 0; k < 4; k++) {
      let step = vec2i(k & 1, k >> 1u);
      let q = clamp(base + step, vec2i(0), size - 1);
      let there = around[u32(q.y * size.x + q.x)];
      let w = mix(1.0 - f.x, f.x, f32(step.x)) * mix(1.0 - f.y, f.y, f32(step.y));
      near.own += w * there.own;
      near.agreed += w * there.agreed;
      near.beside += w * there.beside;
      for (var c = 0u; c < 6u; c++) { near.level[c] += w * there.level[c]; }
    }
    let fine = shares(near.own.x, near.agreed.x, near.beside.x, t.beside);
    let rest = shares(near.own.y, near.agreed.y, near.beside.y, t.beside);
    let back = t.fine[0] * fine.x + t.fine[1] * fine.y + (t.rest[0] - level_of(near, 0u)) * rest.x + (t.rest[1] - level_of(near, 1u)) * rest.y;
    // Each layer of the scene has a picture of its own, clear where another
    // one shows.
    out = vec4f(clamp(out.xyz + back * out.w, vec3f(0.0), vec3f(out.w)), out.w);
  }
  let i = g.y * Q.dims.x + g.x;
  laid[i].rg = pack2x16float(out.xy);
  laid[i].ba = pack2x16float(out.zw);
}

// The denoiser takes noise on a thin or busy thing for a part of it, and nine
// frames leave a third of that. How far they were from each other tells how much
// it is. So average every pixel with those around it that differ from it, and
// whose neighbours differ from its own, by no more than chance: detail does.
const REACH = 3;
// A step of an 8-bit picture. Less than a fifth of one is nothing.
const UNIT = 255.0;
const STEP = 0.05;

fn laid_at(p: vec2i) -> u32 {
  let q = clamp(p, vec2i(0), vec2i(Q.dims.xy) - 1);
  return u32(q.y) * Q.dims.x + u32(q.x);
}
fn color_at(i: u32) -> vec4f { return vec4f(unpack2x16float(laid[i].rg), unpack2x16float(laid[i].ba)) * UNIT; }

// How far the mean of the frames may be off, squared.
@compute @workgroup_size(8, 8)
fn weigh(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  var sum = 0.0;
  for (var k = 0; k < 9; k++) {
    let spread = unpack2x16float(laid[laid_at(vec2i(g.xy) + vec2i(k % 3, k / 3) - 1)].spread);
    // Pairs of frames: that many sums of two, and this frame, less their mean.
    let free = (spread.y - 1.0) * 0.5;
    if (free > 0.5) { sum += spread.x / (free * spread.y); }
  }
  laid[g.y * Q.dims.x + g.x].detail[0] = bitcast<u32>(sum / 9.0);
}
fn chance(i: u32) -> f32 { return bitcast<f32>(laid[i].detail[0]); }

@compute @workgroup_size(8, 8)
fn calm(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let at = vec2i(g.xy);
  let i = g.y * Q.dims.x + g.x;
  let own = color_at(i);
  var out = own;
  if (chance(i) > STEP) {
    var colors: array<vec4f, 9>;
    var chances: array<f32, 9>;
    for (var k = 0; k < 9; k++) {
      let j = laid_at(at + vec2i(k % 3, k / 3) - 1);
      colors[k] = color_at(j);
      chances[k] = chance(j);
    }
    var sum = own;
    var total = 1.0;
    for (var y = -REACH; y <= REACH; y++) {
      for (var x = -REACH; x <= REACH; x++) {
        if (x == 0 && y == 0) { continue; }
        var apart = 0.0;
        for (var k = 0; k < 9; k++) {
          let j = laid_at(at + vec2i(x, y) + vec2i(k % 3, k / 3) - 1);
          let d = color_at(j) - colors[k];
          let there = chance(j);
          apart += (dot(d.xyz, d.xyz) / 3.0 + d.w * d.w - chances[k] - min(chances[k], there)) / (STEP + chances[k] + there);
        }
        let w = exp(-max(apart / 9.0, 0.0));
        sum += w * color_at(laid_at(at + vec2i(x, y)));
        total += w;
      }
    }
    out = sum / total;
  }
  // No frame of whole paths does this by itself: see finish_floor().
  if (traced() && (now[i].object_noise & 0xffffu) == FLOOR) { out = min(out, Q.backdrop * UNIT); }
  textureStore(result, vec2u(g.x, u32(row(i32(g.y)))), clamp(out / UNIT, vec4f(0.0), vec4f(1.0)));
}
