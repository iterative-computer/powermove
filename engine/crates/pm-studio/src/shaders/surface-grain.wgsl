// Gives a surface back the fine relief that a denoiser takes for noise. What the
// relief does to the light comes from relief.wgsl. Part of it can survive the
// denoiser, so measure how much is there and add only the rest.
struct Grain { size: vec2u, exposure: f32, unused: f32 }
@group(0) @binding(0) var<uniform> G: Grain;
@group(0) @binding(1) var<storage, read_write> denoised: array<vec4f>;
// Light the relief adds (three halves) and light of the smooth surface, then,
// as shares of the light in the picture: the finest part of the first,
// three times 10 bits, and that of the picture itself.
@group(0) @binding(2) var<storage, read_write> relief: array<vec4u>;

const LUM = vec3f(0.2126, 0.7152, 0.0722);
// The finest part is what differs from the mean of this many pixels around.
const AROUND = 2;
const REACH = 6;
const MOST = 0.7;

fn inside(p: vec2i) -> bool { return all(p >= vec2i(0)) && all(p < vec2i(G.size)); }
fn at(p: vec2i) -> u32 { return u32(p.y) * G.size.x + u32(p.x); }
fn light_at(i: u32) -> vec4f {
  let v = relief[i].xy;
  return vec4f(unpack2x16float(v.x), unpack2x16float(v.y)) * G.exposure;
}

@compute @workgroup_size(8, 8)
fn sift(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= G.size.x || g.y >= G.size.y) { return; }
  let i = at(vec2i(g.xy));
  relief[i].z = 0u;
  relief[i].w = 0u;
  let own = light_at(i);
  if (own.w == 0.0) { return; }
  let level = dot(max(denoised[i].xyz, vec3f(0.0)), LUM);
  if (level <= 1e-6) { return; }
  var gain = vec3f(0.0);
  var there = 0.0;
  var n = 0.0;
  for (var y = -AROUND; y <= AROUND; y++) {
    for (var x = -AROUND; x <= AROUND; x++) {
      let p = vec2i(g.xy) + vec2i(x, y);
      // Opposite pixels together, so that a slope of light is no relief.
      let q = vec2i(g.xy) - vec2i(x, y);
      if (!inside(p) || !inside(q)) { continue; }
      let a = light_at(at(p));
      if (a.w * own.w <= 0.0 || light_at(at(q)).w * own.w <= 0.0) { continue; }
      gain += a.xyz;
      there += dot(denoised[at(p)].xyz, LUM);
      n += 1.0;
    }
  }
  // Where the lamps are hidden the picture is darker than the smooth surface
  // should be, and its relief weaker in proportion.
  let fine = clamp((own.xyz - gain / n) / max(abs(own.w), level), vec3f(-MOST), vec3f(MOST));
  let q = vec3u(vec3i(round(fine * (511.0 / MOST))) + 512);
  relief[i].z = q.x | (q.y << 10u) | (q.z << 20u) | 0x40000000u;
  relief[i].w = bitcast<u32>((level - there / n) / level);
}

fn fine_at(i: u32) -> vec3f {
  let q = relief[i].z;
  return (vec3f(vec3u(q, q >> 10u, q >> 20u) & vec3u(1023u)) - 512.0) * (MOST / 511.0);
}

@compute @workgroup_size(8, 8)
fn restore(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= G.size.x || g.y >= G.size.y) { return; }
  let i = at(vec2i(g.xy));
  if (relief[i].z == 0u) { return; }
  var own = 0.0;
  var both = 0.0;
  for (var y = -REACH; y <= REACH; y++) {
    for (var x = -REACH; x <= REACH; x++) {
      let p = vec2i(g.xy) + vec2i(x, y);
      if (!inside(p)) { continue; }
      let j = at(p);
      if (relief[j].z == 0u) { continue; }
      let fine = dot(fine_at(j), LUM);
      let w = exp(-f32(x * x + y * y) / f32(REACH * REACH));
      own += w * fine * fine;
      both += w * fine * clamp(bitcast<f32>(relief[j].w), -MOST, MOST);
    }
  }
  if (own < 1e-6) { return; }
  let kept = clamp(both / own, 0.0, 1.0);
  let there = denoised[i];
  let level = dot(max(there.xyz, vec3f(0.0)), LUM);
  denoised[i] = vec4f(max(there.xyz + (1.0 - kept) * level * fine_at(i), vec3f(0.0)), there.w);
}
