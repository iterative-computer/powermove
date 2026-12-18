// Temporal stabilisation for sequential native (OIDN) export frames.
//
// Each video frame is denoised on its own from a handful of paths, so the
// small residual blotches OIDN leaves behind differ from frame to frame and
// crawl. This pass reprojects the previous stabilised frame through the
// camera, keeps it only where the same surface is visible, and clamps it to the
// current frame's local noise level, so a genuine change in lighting, texture
// or an uncovered surface can never lag by more than the noise it hides.
struct Temporal {
  dims: vec4u,        // width, height, history valid, orthographic
  cur_pos: vec4f,
  cur_fwd: vec4f,
  cur_right: vec4f,   // w: horizontal tangent scale
  cur_up: vec4f,      // w: vertical tangent scale
  prev_pos: vec4f,
  prev_fwd: vec4f,
  prev_right: vec4f,
  prev_up: vec4f,
  k: vec4f,           // x: noise multiple kept, y: frames averaged, z: relative floor, w: absolute floor
}
@group(0) @binding(0) var<uniform> T: Temporal;
@group(0) @binding(1) var<storage, read_write> denoised: array<vec4f>;  // written only by `apply`
@group(0) @binding(2) var<storage, read> raw: array<vec4f>;
// xyz: albedo guide, w: first-hit distance (negative for the void).
@group(0) @binding(3) var<storage, read> guide: array<vec4f>;
// xyz: normal guide.
@group(0) @binding(4) var<storage, read> normals: array<vec4f>;
@group(0) @binding(5) var<storage, read> hist_in: array<vec4u>;
@group(0) @binding(6) var<storage, read_write> hist_out: array<vec4u>;

const LUM = vec3f(0.2126, 0.7152, 0.0722);

fn oct_encode(n: vec3f) -> vec2f {
  let p = n.xy / max(abs(n.x) + abs(n.y) + abs(n.z), 1e-9);
  if (n.z >= 0.0) { return p; }
  return (1.0 - abs(p.yx)) * select(vec2f(-1.0), vec2f(1.0), p >= vec2f(0.0));
}

fn oct_decode(e: vec2f) -> vec3f {
  var n = vec3f(e, 1.0 - abs(e.x) - abs(e.y));
  if (n.z < 0.0) {
    n = vec3f((1.0 - abs(n.yx)) * select(vec2f(-1.0), vec2f(1.0), n.xy >= vec2f(0.0)), n.z);
  }
  return normalize(n);
}

fn store(i: u32, color: vec3f, count: f32, normal: vec3f, distance: f32) {
  let c = max(color, vec3f(0.0));
  hist_out[i] = vec4u(
    pack2x16float(c.xy),
    pack2x16float(vec2f(c.z, count)),
    pack2x16snorm(oct_encode(normal)),
    bitcast<u32>(distance),
  );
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

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= T.dims.x || g.y >= T.dims.y) { return; }
  let w = T.dims.x;
  let h = T.dims.y;
  let i = g.y * w + g.x;
  let source = denoised[i];
  let cur = max(source.xyz, vec3f(0.0));
  let distance = guide[i].w;
  let nraw = normals[i].xyz;
  let nlen = length(nraw);
  if (distance <= 0.0 || nlen < 0.5 || !(distance < 1e20)) {
    store(i, cur, 1.0, vec3f(0.0, 0.0, 1.0), -1.0);
    return;
  }
  let normal = nraw / nlen;
  // Lens samples spread a defocused pixel over many depths and normals.
  // Its nearest-hit distance jitters from frame to frame, so judge it by
  // colour alone; a pixel-by-pixel geometric verdict there reads as grain.
  let blur = max(normals[i].w, 0.0);
  let depth_tolerance = 0.02 + 0.06 * clamp(blur - 1.0, 0.0, 8.0);
  let facing = select(0.9, -2.0, blur > 1.5);
  if (T.dims.z == 0u) {
    store(i, cur, 1.0, normal, distance);
    return;
  }

  // Where the previous camera saw this surface point.
  let ortho = T.dims.w != 0u;
  let dims = vec2f(f32(w), f32(h));
  let ndc = (vec2f(g.xy) + 0.5) / dims * 2.0 - 1.0;
  var origin = T.cur_pos.xyz;
  var direction = normalize(T.cur_fwd.xyz + T.cur_right.xyz * ndc.x * T.cur_right.w - T.cur_up.xyz * ndc.y * T.cur_up.w);
  if (ortho) {
    origin += T.cur_right.xyz * ndc.x * T.cur_right.w - T.cur_up.xyz * ndc.y * T.cur_up.w;
    direction = T.cur_fwd.xyz;
  }
  let point = origin + direction * distance;
  let v = point - T.prev_pos.xyz;
  let z = dot(v, T.prev_fwd.xyz);
  if (z <= 1e-4) {
    store(i, cur, 1.0, normal, distance);
    return;
  }
  let scale = select(z, 1.0, ortho);
  let pn = vec2f(dot(v, T.prev_right.xyz) / (scale * T.prev_right.w), -dot(v, T.prev_up.xyz) / (scale * T.prev_up.w));
  let pp = (pn * 0.5 + 0.5) * dims - 0.5;
  let expected = select(length(v), z, ortho);
  let base = vec2i(floor(pp));
  let f = pp - vec2f(base);

  // Bilinear history over the taps that saw the same surface.
  var hist = vec3f(0.0);
  var count = 0.0;
  var weight = 0.0;
  for (var t = 0u; t < 4u; t++) {
    let o = vec2i(i32(t & 1u), i32(t >> 1u));
    let q = base + o;
    if (any(q < vec2i(0)) || q.x >= i32(w) || q.y >= i32(h)) { continue; }
    let e = hist_in[u32(q.y) * w + u32(q.x)];
    let hd = bitcast<f32>(e.w);
    if (hd <= 0.0 || abs(hd - expected) > depth_tolerance * expected + 1e-3) { continue; }
    if (dot(oct_decode(unpack2x16snorm(e.z)), normal) < facing) { continue; }
    let bw = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1);
    if (bw <= 0.0) { continue; }
    let rg = unpack2x16float(e.x);
    let bn = unpack2x16float(e.y);
    hist += vec3f(rg, bn.x) * bw;
    count += bn.y * bw;
    weight += bw;
  }
  if (weight < 0.5) {
    store(i, cur, 1.0, normal, distance);
    return;
  }
  hist /= weight;
  count /= weight;
  // Resampling history bilinearly every frame softens it a little more each
  // time. Where the whole 4x4 footprint saw the same surface, resample with
  // Catmull-Rom instead, bounded by the four nearest taps so it cannot ring.
  if (weight > 0.999) {
    let wx = catmull_rom(f.x);
    let wy = catmull_rom(f.y);
    var sharp = vec3f(0.0);
    var lo4 = vec3f(1e30);
    var hi4 = vec3f(-1e30);
    var ok = true;
    for (var ty = 0; ty < 4 && ok; ty++) {
      for (var tx = 0; tx < 4; tx++) {
        let q = clamp(base + vec2i(tx - 1, ty - 1), vec2i(0), vec2i(i32(w) - 1, i32(h) - 1));
        let e = hist_in[u32(q.y) * w + u32(q.x)];
        let hd = bitcast<f32>(e.w);
        if (hd <= 0.0 || abs(hd - expected) > depth_tolerance * expected + 1e-3) { ok = false; break; }
        let rg = unpack2x16float(e.x);
        let c = vec3f(rg, unpack2x16float(e.y).x);
        sharp += c * (wx[tx] * wy[ty]);
        if (tx >= 1 && tx <= 2 && ty >= 1 && ty <= 2) {
          lo4 = min(lo4, c);
          hi4 = max(hi4, c);
        }
      }
    }
    if (ok) { hist = clamp(sharp, lo4, hi4); }
  }

  // The residual between this frame's paths and its denoised result is the
  // noise OIDN had to remove. Only differences inside that band are noise;
  // anything larger is a real change and keeps the current frame.
  var variance = 0.0;
  var taps = 0.0;
  for (var dy = -2; dy <= 2; dy++) {
    for (var dx = -2; dx <= 2; dx++) {
      let q = clamp(vec2i(g.xy) + vec2i(dx, dy), vec2i(0), vec2i(i32(w) - 1, i32(h) - 1));
      let j = u32(q.y) * w + u32(q.x);
      let r = dot(raw[j].xyz - denoised[j].xyz, LUM);
      variance += r * r;
      taps += 1.0;
    }
  }
  let sigma = sqrt(variance / taps);
  let lum = dot(cur, LUM);
  // History may differ from this frame only by a fraction of the noise OIDN
  // removed here: its residual blotches are far smaller than the raw path
  // noise and are what history averages. Clamping per pixel (not to the
  // neighbourhood's range) keeps animated textures and screens, whose
  // content moves on a still surface, from smearing: a noise-free emissive
  // screen has almost no band at all.
  let band = T.k.x * sigma + T.k.z * lum + T.k.w;
  let clipped = clamp(hist, cur - vec3f(band), cur + vec3f(band));
  let n = min(count + 1.0, T.k.y);
  let result = mix(clipped, cur, 1.0 / n);
  store(i, result, n, normal, distance);
}

// Neighbouring invocations of `main` still read the unfiltered frame, so the
// stabilised colour is written back in a second pass.
@compute @workgroup_size(8, 8)
fn apply(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= T.dims.x || g.y >= T.dims.y) { return; }
  let i = g.y * T.dims.x + g.x;
  let e = hist_out[i];
  if (bitcast<f32>(e.w) <= 0.0) { return; }
  let rg = unpack2x16float(e.x);
  let bn = unpack2x16float(e.y);
  denoised[i] = vec4f(rg, bn.x, denoised[i].w);
}
