// List the triangles that shine brighter than `limit` (see glow.rs), with the
// mean color of their glow. Emission maps are read in a mip close to the size
// of one of the sixteen taps.
@group(0) @binding(1) var<storage, read> tris: array<Tri>;
@group(0) @binding(3) var<storage, read> materials: array<MaterialRecord>;
@group(0) @binding(5) var maps: texture_2d_array<f32>;
@group(0) @binding(6) var map_samp: sampler;
@group(0) @binding(11) var<storage, read> pos: array<vec4f>;
struct Scan { count: u32, room: u32, limit: f32, width: u32 }
struct Found { a: vec4f, b: vec4f, c: vec4f, color: vec4f }
@group(1) @binding(0) var<uniform> Q: Scan;
@group(1) @binding(1) var<storage, read_write> found_count: atomic<u32>;
@group(1) @binding(2) var<storage, read_write> found: array<Found>;

fn wrapped(x: f32, kind: f32) -> f32 {
  if (kind < .5) { return fract(x); }
  if (kind < 1.5) { return clamp(x, 0., 1.); }
  return 1. - abs(2. * fract(x * .5) - 1.);
}
fn linear(c: vec3f) -> vec3f {
  return select(pow((c + .055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(.04045));
}

@compute @workgroup_size(64)
fn scan(@builtin(global_invocation_id) id: vec3u) {
  let i = id.x + id.y * Q.width;
  if (i >= Q.count) { return; }
  let t = tris[i];
  let record = u32(t.uv2m.z);
  let m = materials[record].base;
  let flags = u32(m.policy.y);
  // Layers above the glow, unlit surfaces (which instances can tint), parts
  // that bounces skip and single-sided ones are left to the bounce ray.
  if (all(m.emit.xyz <= vec3f(0.)) || m.spec.y > 0. || m.layers.x > 0. || m.policy.w > 0.
      || (flags & 4u) == 0u || (flags & 40u) != 0u) { return; }
  var layer = m.maps.y;
  var uv = array<vec2f, 3>(t.uv01.xy, t.uv01.zw, t.uv2m.xy);
  var wrap = vec2f(0.);
  if (materials[record].imported.physical3.w > .5) {
    let map = materials[record].physical_maps[1];
    layer = map.info.x;
    if (map.info.y > .5) { uv = array<vec2f, 3>(t.uv01_secondary.xy, t.uv01_secondary.zw, t.uv2_secondary.xy); }
    for (var k = 0; k < 3; k++) {
      let q = vec3f(uv[k], 1.);
      uv[k] = vec2f(dot(map.u.xyz, q), dot(map.v.xyz, q));
    }
    wrap = map.info.zw;
  } else if ((flags & 128u) != 0u) {
    for (var k = 0; k < 3; k++) { uv[k].y = 1. - uv[k].y; }
  }
  var tint = vec3f(1.);
  if (layer >= 0.) {
    let size = vec2f(textureDimensions(maps));
    let e = (uv[1] - uv[0]) * size;
    let f = (uv[2] - uv[0]) * size;
    let level = clamp(.5 * log2(max(abs(e.x * f.y - e.y * f.x) / 32., 1.)), 0., 3.);
    tint = vec3f(0.);
    for (var k = 0u; k < 16u; k++) {
      // Sixteen equal similar triangles.
      let row = u32(sqrt(f32(k)));
      let column = k - row * row;
      let y = (f32(row) + select(1. / 3., 2. / 3., (column & 1u) == 0u)) / 4.;
      let x = (f32(column) * .5 + .5) / 4.;
      let at = uv[0] + (uv[1] - uv[0]) * (y - x) + (uv[2] - uv[0]) * x;
      tint += linear(textureSampleLevel(maps, map_samp, vec2f(wrapped(at.x, wrap.x), wrapped(at.y, wrap.y)), i32(layer), level).rgb);
    }
    tint /= 16.;
  }
  let color = m.emit.xyz * tint;
  if (dot(color, vec3f(.2126, .7152, .0722)) <= Q.limit) { return; }
  let slot = atomicAdd(&found_count, 1u);
  if (slot >= Q.room) { return; }
  found[slot] = Found(vec4f(pos[3u * i].xyz, bitcast<f32>(i)), pos[3u * i + 1u], pos[3u * i + 2u], vec4f(color, 0.));
}
