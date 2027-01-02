// High quality shows what the rays found: the denoiser takes fine detail for noise.
// Only the grain goes, which is what the two pictures differ by from one pixel to
// the next. What they differ by over several was in the light.
// display-tone.wgsl comes first.
struct Traced {
  dims: vec4u,        // width, height
}
@group(0) @binding(0) var<uniform> Q: Traced;
@group(0) @binding(1) var<storage, read> raw: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> picture: array<vec4f>;
@group(0) @binding(3) var<storage, read> clean: array<vec4f>;
@group(0) @binding(4) var<storage, read> emission: array<vec4f>;
struct Kept { distance: f32, object_noise: u32, detail: u32 }
@group(0) @binding(5) var<storage, read_write> guide: array<Kept>;
@group(0) @binding(6) var<storage, read> rest: array<u32>;
@group(0) @binding(7) var<storage, read_write> kept: array<Kept>;

const REACH = 4;           // pixels
const SPREAD = 2.5;        // pixels, how fast one further off counts for less
const ALIKE = 12.;         // levels of 255, the same for how far off its shade is
const LINE_DOUBT = .1;     // the part of a line that may be the denoiser's

// Two noises in one guide's place for one: see noise_of() in window.wgsl.
fn pack_noise(n: vec2f) -> u32 {
  let q = vec2u(clamp(round(log2(max(n, vec2f(1e-9))) * 16. + 128.), vec2f(0.), vec2f(255.)));
  return (q.x | (q.y << 8u)) << 16u;
}

// The guide keeps what the picture lost to its 8 bits.
@compute @workgroup_size(8, 8)
fn keep_rest(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  kept[i].detail = rest[i];
}

fn display(light: vec3f) -> vec3f { return encode(clamp(neutral(max(light, vec3f(0.))), vec3f(0.), vec3f(1.))) * 255.; }
fn at(p: vec2i) -> u32 {
  let q = vec2u(clamp(p, vec2i(0), vec2i(Q.dims.xy) - 1));
  return q.y * Q.dims.x + q.x;
}
fn level(i: u32) -> vec3f { return display(clean[i].xyz + emission[i].xyz); }

@compute @workgroup_size(8, 8)
fn show(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let p = vec2i(g.xy);
  let i = at(p);
  let here = level(i);
  let bright = max(clean[i].xyz, vec3f(0.)) + .01;
  var back = vec3f(0.);
  var whole = 0.;
  var line = 0.;
  var noise = 0.;
  var left = 0.;
  for (var y = -REACH; y <= REACH; y++) {
    for (var x = -REACH; x <= REACH; x++) {
      let j = at(p + vec2i(x, y));
      let there = level(j);
      let apart = there - here;
      let same = exp(-f32(x * x + y * y) / (2. * SPREAD * SPREAD) - dot(apart, apart) / (ALIKE * ALIKE));
      back += same * (raw[j].xyz - clean[j].xyz) / (max(clean[j].xyz, vec3f(0.)) + .01);
      whole += same;
      let off = unpack2x16float(guide[j].object_noise).y;
      left += same * same * off * off;
      if (max(abs(x), abs(y)) <= 1) {
        noise += off * off / 9.;
        let q = p + vec2i(x, y);
        let bend = there * 4. - level(at(q + vec2i(1, 0))) - level(at(q - vec2i(1, 0))) - level(at(q + vec2i(0, 1))) - level(at(q - vec2i(0, 1)));
        line = max(line, dot(bend, bend) / 48.);
      }
    }
  }
  let doubt = bitcast<f32>(Q.dims.w);
  let trust = doubt * doubt / (doubt * doubt + left / (whole * whole));
  let calm = max(clean[i].xyz + trust * back / whole * bright, vec3f(0.));
  // Not on a line: there the pixels around are something else.
  line *= LINE_DOUBT;
  let own = line / (line + noise + 1e-6);
  picture[i] = vec4f(mix(calm, raw[i].xyz, own), clean[i].w);
  // The frames beside this one (window.wgsl) have to know how much of the noise
  // the pixels around still share, and how much at most each may have by itself.
  guide[i].detail = pack_noise(vec2f((1. - own) * sqrt(left) / whole, unpack2x16float(guide[i].object_noise).y));
}

// Once no pixel needs the noise of its rays any more.
@compute @workgroup_size(8, 8)
fn keep_noise(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  kept[i].object_noise = (kept[i].object_noise & 0xffffu) | kept[i].detail;
  kept[i].detail = 0u;
}
