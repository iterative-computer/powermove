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
  // x: share of the lost energy restored, y: largest gain, z: standard errors
  // of change that still count as noise, w: largest band, relative.
  energy: vec4f,
  spike: vec4f,       // x: brightest pixel kept, as a multiple of its surroundings,
                      // y: before the filter, z: share of blotches in its output,
                      // w: objects moved, see oidn-motion.wgsl
}
@group(0) @binding(0) var<uniform> T: Temporal;
@group(0) @binding(1) var<storage, read_write> denoised: array<vec4f>;
@group(0) @binding(2) var<storage, read> raw: array<vec4f>;
// xyz: albedo guide, w: first-hit distance (negative for the void).
@group(0) @binding(3) var<storage, read> guide: array<vec4f>;
// xyz: normal guide.
@group(0) @binding(4) var<storage, read> normals: array<vec4f>;
@group(0) @binding(5) var<storage, read> hist_in: array<vec4u>;
@group(0) @binding(6) var<storage, read_write> hist_out: array<vec4u>;
// Two planes of one entry per 16-pixel tile: luminance sums (raw, denoised),
// then (smoothed gain, pixels never denoised). Then three planes of one entry
// per 8-pixel tile: (change, path noise) sums, (pixels, light) sums, and
// (trust, path noise).
@group(0) @binding(7) var<storage, read_write> tiles: array<vec2f>;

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

// A denoiser trained to look right returns something near the median of noisy
// paths, not their mean, so noisy areas come out several percent too dark.
// The raw paths are unbiased over an area: compare the two over wide,
// similarly lit neighbourhoods and give back what went missing.
const TILE = 16u;

fn tile_count() -> vec2u { return (T.dims.xy + TILE - 1u) / TILE; }

// A surface that draws its own colour is never denoised, so the filter's
// picture is black there. The filter bleeds light from around it into the
// black, which would count as light gained and dim what is around it.
fn holds_nothing(i: u32) -> bool {
  return guide[i].w > 0.0 && all(raw[i].xyz <= vec3f(0.0))
    && all(guide[i].xyz == vec3f(0.0)) && all(normals[i].xyz == vec3f(0.0));
}

@compute @workgroup_size(8, 8)
fn energy_sum(@builtin(global_invocation_id) g: vec3u) {
  let n = tile_count();
  if (any(g.xy >= n)) { return; }
  // Before the filter runs this holds its input, afterwards its output.
  var sum = 0.0;
  var nothing = 0.0;
  let end = min((g.xy + 1u) * TILE, T.dims.xy);
  for (var y = g.y * TILE; y < end.y; y++) {
    for (var x = g.x * TILE; x < end.x; x++) {
      let i = y * T.dims.x + x;
      if (T.spike.y == 0.0 && holds_nothing(i)) {
        denoised[i] = vec4f(vec3f(0.0), denoised[i].w);
        nothing += 1.0;
      }
      sum += dot(max(denoised[i].xyz, vec3f(0.0)), LUM);
    }
  }
  let slot = g.y * n.x + g.x;
  if (T.spike.y != 0.0) { tiles[slot] = vec2f(sum, 0.0); return; }
  tiles[slot].y = sum;
  // Beside the gain: how much of the tile such a surface covers, below zero
  // where that has just changed and the gain of the frame before is no guide.
  let kept = n.x * n.y + slot;
  let changed = abs(nothing - tiles[kept].y) > 12.0;
  tiles[kept].y = select(nothing, -1.0 - nothing, changed);
}

// A lone path that found a tiny bright source leaves one blazing pixel. The
// filter keeps it as a speck. Bring it down to its surroundings, judged
// without the surface colour; `energy_apply` returns the light to the area.
fn light_at(i: u32) -> f32 {
  return dot(denoised[i].xyz / max(guide[i].xyz, vec3f(0.05)), LUM);
}

@compute @workgroup_size(8, 8)
fn spike_find(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= T.dims.x || g.y >= T.dims.y) { return; }
  let i = g.y * T.dims.x + g.x;
  let own = light_at(i);
  var sum = 0.0;
  var top = 0.0;
  var taken = 0.0;
  for (var dy = -2; dy <= 2; dy++) {
    for (var dx = -2; dx <= 2; dx++) {
      let q = vec2i(g.xy) + vec2i(dx, dy);
      if ((dx == 0 && dy == 0) || any(q < vec2i(0)) || any(q >= vec2i(T.dims.xy))) { continue; }
      let v = light_at(u32(q.y) * T.dims.x + u32(q.x));
      sum += v;
      top = max(top, v);
      taken += 1.0;
    }
  }
  let limit = T.spike.x * (sum - top) / max(taken - 1.0, 1.0) + T.k.w;
  var keep = 1.0;
  if (own > limit) { keep = limit / own; }
  hist_out[i].x = bitcast<u32>(keep);
}

@compute @workgroup_size(8, 8)
fn spike_apply(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= T.dims.x || g.y >= T.dims.y) { return; }
  let i = g.y * T.dims.x + g.x;
  let keep = bitcast<f32>(hist_out[i].x);
  if (keep < 1.0) { denoised[i] = vec4f(denoised[i].xyz * keep, denoised[i].w); }
}

@compute @workgroup_size(8, 8)
fn energy_gain(@builtin(global_invocation_id) g: vec3u) {
  let n = tile_count();
  if (any(g.xy >= n)) { return; }
  let own = tiles[g.y * n.x + g.x].y;
  var sum = vec2f(0.0);
  for (var dy = -4; dy <= 4; dy++) {
    for (var dx = -4; dx <= 4; dx++) {
      let q = vec2i(g.xy) + vec2i(dx, dy);
      if (any(q < vec2i(0)) || any(q >= vec2i(n))) { continue; }
      let t = tiles[u32(q.y) * n.x + u32(q.x)];
      // Only tiles of similar brightness say anything about this one.
      let ratio = min(own, t.y) / max(max(own, t.y), 1e-9);
      sum += t * ratio * ratio * exp(-f32(dx * dx + dy * dy) / 8.0);
    }
  }
  var gain = 1.0;
  if (sum.y > 1e-6 && sum.x > 0.0) { gain = clamp(sum.x / sum.y, 1.0 / T.energy.y, T.energy.y); }
  gain = mix(1.0, gain, T.energy.x);
  // The gain covers a wide area and changes slowly: settle it over time.
  let slot = n.x * n.y + g.y * n.x + g.x;
  let covered = tiles[slot].y;
  if (T.dims.z != 0u && covered >= 0.0) { gain = mix(tiles[slot].x, gain, 0.2); }
  tiles[slot] = vec2f(gain, select(covered, -1.0 - covered, covered < 0.0));
}

@compute @workgroup_size(8, 8)
fn energy_apply(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= T.dims.x || g.y >= T.dims.y) { return; }
  let n = tile_count();
  let p = clamp((vec2f(g.xy) + 0.5) / f32(TILE) - 0.5, vec2f(0.0), vec2f(n - 1u));
  let a = vec2u(p);
  let b = min(a + 1u, n - 1u);
  let f = p - vec2f(a);
  let base = n.x * n.y;
  let gain = mix(
    mix(tiles[base + a.y * n.x + a.x].x, tiles[base + a.y * n.x + b.x].x, f.x),
    mix(tiles[base + b.y * n.x + a.x].x, tiles[base + b.y * n.x + b.x].x, f.x), f.y);
  let i = g.y * T.dims.x + g.x;
  denoised[i] = vec4f(denoised[i].xyz * gain, denoised[i].w);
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

// Turned by this much, in radians, a surface keeps half its history.
const TURN = 0.006;

@compute @workgroup_size(8, 8)
fn reproject(@builtin(global_invocation_id) g: vec3u) {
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
    store(i, cur, 0.0, normal, distance);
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
  var point = origin + direction * distance;
  var normal_before = normal;
  var most = T.k.y;
  if (T.spike.w != 0.0) {
    let moved = hist_out[i];
    if (moved.x != 0xffffffffu) {
      point = bitcast<vec3f>(moved.xyz);
      normal_before = oct_decode(unpack2x16snorm(moved.w));
      // Reflections do not travel with the surface that shows them.
      most = min(most, 2.0);
    }
  }
  let v = point - T.prev_pos.xyz;
  let z = dot(v, T.prev_fwd.xyz);
  // What a surface reflects or lets through slides over it as it is seen from
  // another side, and history would trail behind. The further it has turned
  // since the last frame, the less of that frame still holds.
  let seen_from = select(normalize(v), T.prev_fwd.xyz, ortho);
  let turned = length(direction - seen_from) + length(normal - normal_before);
  most = min(most, (T.k.y - 1.0) / (1.0 + turned / TURN));
  if (z <= 1e-4) {
    store(i, cur, 0.0, normal, distance);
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
    if (dot(oct_decode(unpack2x16snorm(e.z)), normal_before) < facing) { continue; }
    let bw = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1);
    if (bw <= 0.0) { continue; }
    let rg = unpack2x16float(e.x);
    let bn = unpack2x16float(e.y);
    hist += vec3f(rg, bn.x) * bw;
    count += bn.y * bw;
    weight += bw;
  }
  if (weight < 0.5) {
    store(i, cur, 0.0, normal, distance);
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

  store(i, hist, min(count, most), normal, distance);
}

// Has the light here changed, or is it only noise? One pixel cannot tell, an
// area can: path noise averages out over it while a moving shadow, lamp or
// reflection shifts the whole area one way. Compare the mean change with the
// error the raw paths leave on that mean.
const CHANGE_TILE = 8u;

fn change_count() -> vec2u { return (T.dims.xy + CHANGE_TILE - 1u) / CHANGE_TILE; }
fn change_base() -> u32 { let n = tile_count(); return 2u * n.x * n.y; }

@compute @workgroup_size(8, 8)
fn change_sum(@builtin(global_invocation_id) g: vec3u) {
  let n = change_count();
  if (any(g.xy >= n)) { return; }
  var sum = vec2f(0.0);
  var taken = vec2f(0.0);
  let end = min((g.xy + 1u) * CHANGE_TILE, T.dims.xy);
  for (var y = g.y * CHANGE_TILE; y < end.y; y++) {
    for (var x = g.x * CHANGE_TILE; x < end.x; x++) {
      let i = y * T.dims.x + x;
      let e = hist_out[i];
      let bn = unpack2x16float(e.y);
      if (bitcast<f32>(e.w) <= 0.0 || bn.y <= 0.0) { continue; }
      let now = dot(max(denoised[i].xyz, vec3f(0.0)), LUM);
      let r = dot(raw[i].xyz, LUM) - now;
      sum += vec2f(now - dot(vec3f(unpack2x16float(e.x), bn.x), LUM), r * r);
      taken += vec2f(1.0, now);
    }
  }
  let slot = change_base() + g.y * n.x + g.x;
  tiles[slot] = sum;
  tiles[slot + n.x * n.y] = taken;
}

@compute @workgroup_size(8, 8)
fn change_trust(@builtin(global_invocation_id) g: vec3u) {
  let n = change_count();
  if (any(g.xy >= n)) { return; }
  let base = change_base();
  let plane = n.x * n.y;
  var sum = vec2f(0.0);
  var taken = 0.0;
  var taken2 = 0.0;
  var light = 0.0;
  for (var dy = -2; dy <= 2; dy++) {
    for (var dx = -2; dx <= 2; dx++) {
      let q = vec2i(g.xy) + vec2i(dx, dy);
      if (any(q < vec2i(0)) || any(q >= vec2i(n))) { continue; }
      let k = base + u32(q.y) * n.x + u32(q.x);
      let a = exp(-f32(dx * dx + dy * dy) / 2.5);
      sum += tiles[k] * a;
      taken += tiles[k + plane].x * a;
      taken2 += tiles[k + plane].x * a * a;
      light += tiles[k + plane].y * a;
    }
  }
  var trust = 0.0;
  var sigma = 0.0;
  if (taken > 0.0) {
    sigma = sqrt(sum.y / taken);
    // The filter's own blotches are larger than the error of the mean.
    let error = sigma * sqrt(taken2) / taken + T.spike.z * light / taken;
    let z = abs(sum.x / taken) / (error + T.k.w);
    trust = 1.0 - smoothstep(T.energy.z, 2.0 * T.energy.z, z);
  }
  tiles[base + 2u * plane + g.y * n.x + g.x] = vec2f(trust, sigma);
}

// How far out of focus a pixel is: 0 where it can show detail, 1 where it cannot.
fn softness(i: u32) -> f32 { return smoothstep(1.0, 2.5, normals[i].w); }

// The host swaps the history buffers for `blend` and `apply`: neighbours read
// the reprojected history in hist_in while hist_out takes the blended one.
@compute @workgroup_size(8, 8)
fn blend(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= T.dims.x || g.y >= T.dims.y) { return; }
  let w = T.dims.x;
  let h = T.dims.y;
  let i = g.y * w + g.x;
  let e = hist_in[i];
  let bn = unpack2x16float(e.y);
  if (bitcast<f32>(e.w) <= 0.0) { hist_out[i] = e; return; }
  let soft = softness(i);
  if (bn.y <= 0.0 && soft <= 0.0) {
    // Nothing to lean on: this frame starts the history.
    hist_out[i] = vec4u(e.x, pack2x16float(vec2f(bn.x, 1.0)), e.z, e.w);
    return;
  }
  let cur = max(denoised[i].xyz, vec3f(0.0));
  let hist = vec3f(unpack2x16float(e.x), bn.x);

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
  let n = change_count();
  let p = clamp((vec2f(g.xy) + 0.5) / f32(CHANGE_TILE) - 0.5, vec2f(0.0), vec2f(n - 1u));
  let a = vec2u(p);
  let b = min(a + 1u, n - 1u);
  let f = p - vec2f(a);
  let base = change_base() + 2u * n.x * n.y;
  let area = mix(
    mix(tiles[base + a.y * n.x + a.x], tiles[base + a.y * n.x + b.x], f.x),
    mix(tiles[base + b.y * n.x + a.x], tiles[base + b.y * n.x + b.x], f.x), f.y);
  // One stray bright path must not open the band for the square around it.
  let sigma = min(sqrt(variance / taps), 1.5 * area.y);
  let lum = dot(cur, LUM);
  // History may differ from this frame only by a fraction of the noise OIDN
  // removed here: its residual blotches are far smaller than the raw path
  // noise and are what history averages. Clamping per pixel (not to the
  // neighbourhood's range) keeps animated textures and screens, whose
  // content moves on a still surface, from smearing: a noise-free emissive
  // screen has almost no band at all.
  let band = min(T.k.x * sigma, T.energy.w * lum) + T.k.z * lum + T.k.w;
  let clipped = clamp(hist, cur - vec3f(band), cur + vec3f(band));
  var correction = select(vec3f(0.0), clipped - cur, bn.y > 0.0);
  var seen = max(bn.y, 0.0);
  var share = select(0.0, 1.0, bn.y > 0.0);
  if (soft > 0.0) {
    // Out of focus, lens samples give neighbours the distance, and so the
    // history, of different surfaces. Taken pixel by pixel that is grain on
    // what should be smooth. Nothing here is finer than the blur, so what
    // history has to say is not either: take it from the pixels around.
    let reach = clamp(i32(normals[i].w * 0.4), 1, 3);
    var sum = vec3f(0.0);
    var frames = 0.0;
    var found = 0.0;
    var all = 0.0;
    for (var dy = -2; dy <= 2; dy++) {
      for (var dx = -2; dx <= 2; dx++) {
        let q = vec2i(g.xy) + vec2i(dx, dy) * reach;
        if (any(q < vec2i(0)) || q.x >= i32(w) || q.y >= i32(h)) { continue; }
        let j = u32(q.y) * w + u32(q.x);
        let a = softness(j) * exp(-f32(dx * dx + dy * dy) / 4.0);
        let t = hist_in[j];
        let tn = unpack2x16float(t.y);
        all += a;
        if (bitcast<f32>(t.w) <= 0.0 || tn.y <= 0.0) { continue; }
        sum += a * clamp(vec3f(unpack2x16float(t.x), tn.x) - max(denoised[j].xyz, vec3f(0.0)), vec3f(-band), vec3f(band));
        frames += a * tn.y;
        found += a;
      }
    }
    if (found > 0.0) {
      correction = mix(correction, sum / found, soft);
      seen = mix(seen, frames / found, soft);
      share = mix(share, found / all, soft);
    }
  }
  let count = min(mix(1.0, seen + 1.0, area.x * share), T.k.y);
  let result = max(cur + correction * (1.0 - 1.0 / count), vec3f(0.0));
  hist_out[i] = vec4u(pack2x16float(result.xy), pack2x16float(vec2f(result.z, count)), e.z, e.w);
}

// Neighbouring invocations of `blend` still read the unfiltered frame, so the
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
