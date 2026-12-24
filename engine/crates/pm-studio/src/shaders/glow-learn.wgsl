// Turn last frame's notes into this frame's lists: for every tile of 8x8
// pixels, the clusters of glowing triangles whose light arrived there, and
// how much of it each one brought. See glow.wgsl for the layout.
struct Learn { width: u32, height: u32, forget: u32, pad: u32 }
@group(0) @binding(0) var<uniform> Q: Learn;
@group(0) @binding(1) var<storage, read_write> glow_memory: array<vec2u>;
const ROWS: u32 = 24u;
const ROOM: u32 = 56u;
const NOTES: u32 = 5u;

@compute @workgroup_size(8, 8)
fn learn(@builtin(global_invocation_id) g: vec3u) {
  let tiles = (vec2u(Q.width, Q.height) + 7u) / 8u;
  if (any(g.xy >= tiles)) { return; }
  let list = (g.y * tiles.x + g.x) * ROWS;
  if (Q.forget != 0u) { glow_memory[list] = vec2u(0u); return; }
  var keys: array<u32, ROOM>;
  var light: array<f32, ROOM>;
  let head = glow_memory[list];
  var n = 0u;
  let old = bitcast<f32>(head.y) * .8;
  var shares = vec2f(vec2u(head.x >> 8u, head.x >> 20u) & vec2u(4095u)) / 4095.;
  var all_light = vec3f(0.);
  for (; n < min(head.x & 255u, ROWS - 1u); n++) {
    let e = glow_memory[list + 1u + n];
    keys[n] = e.x;
    light[n] = bitcast<f32>(e.y) * old;
  }
  let notes = tiles.x * tiles.y * ROWS;
  let end = min(g.xy * 8u + 8u, vec2u(Q.width, Q.height));
  for (var y = g.y * 8u; y < end.y; y++) {
    for (var x = g.x * 8u; x < end.x; x++) {
      let note = glow_memory[notes + (y * Q.width + x) * NOTES + 1u];
      let noted = unpack(note.y);
      all_light += noted;
      if (note.x == 0u) { continue; }
      var k = 0u;
      while (k < n && keys[k] != note.x) { k++; }
      if (k == n) {
        if (n == ROOM) { continue; }
        keys[n] = note.x; light[n] = 0.; n++;
      }
      light[k] += noted.x;
    }
  }
  // The brightest first, until the list is full or the rest is negligible.
  var sum = 0.;
  var kept = 0u;
  for (; kept < min(n, ROWS - 1u); kept++) {
    var best = kept;
    for (var k = kept + 1u; k < n; k++) { if (light[k] > light[best]) { best = k; } }
    let key = keys[best]; let value = light[best];
    if (!(value > sum * .002)) { break; }
    keys[best] = keys[kept]; light[best] = light[kept];
    keys[kept] = key; light[kept] = value;
    sum += value;
  }
  // Shares move as slowly as the list does.
  let now = min(all_light.xy / max(all_light.z, 1e-20), vec2f(1.));
  shares = mix(shares, now, select(.2, 1., head.x == 0u));
  let bits = vec2u(shares * 4095. + .5);
  if (!(sum > 0.) || sum > 1e30) { kept = 0u; sum = 0.; }
  glow_memory[list] = vec2u(kept | (bits.x << 8u) | (bits.y << 20u), bitcast<u32>(sum));
  for (var k = 0u; k < kept; k++) { glow_memory[list + 1u + k] = vec2u(keys[k], bitcast<u32>(light[k] / sum)); }
}
fn unpack(x: u32) -> vec3f {
  return vec3f(vec3u(x, x >> 9u, x >> 18u) & vec3u(511u)) * (exp2(f32(x >> 27u) * 2. - 30.) / 511.);
}
