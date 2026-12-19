enable wgpu_ray_query;

// Where objects that moved since the last frame were in it. Runs before
// `reproject` in oidn-temporal.wgsl and leaves its answer in the history slot
// that `reproject` is about to write.
struct Temporal {
  dims: vec4u,        // width, height, history valid, orthographic
  cur_pos: vec4f,
  cur_fwd: vec4f,
  cur_right: vec4f,   // w: horizontal tangent scale
  cur_up: vec4f,      // w: vertical tangent scale
}
struct Move { x: vec4f, y: vec4f, z: vec4f }
@group(0) @binding(0) var<uniform> T: Temporal;
@group(0) @binding(1) var<storage, read> guide: array<vec4f>;
@group(0) @binding(2) var<storage, read> normals: array<vec4f>;
// Change of placement of each instance, back in time and relative to the eye.
@group(0) @binding(3) var<storage, read> moves: array<Move>;
@group(0) @binding(4) var<storage, read_write> hist_out: array<vec4u>;
@group(0) @binding(5) var tlas: acceleration_structure;

const STILL: u32 = 0xffffffffu;

fn oct_encode(n: vec3f) -> vec2f {
  let p = n.xy / max(abs(n.x) + abs(n.y) + abs(n.z), 1e-9);
  if (n.z >= 0.0) { return p; }
  return (1.0 - abs(p.yx)) * select(vec2f(-1.0), vec2f(1.0), p >= vec2f(0.0));
}

@compute @workgroup_size(8, 8)
fn motion(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= T.dims.x || g.y >= T.dims.y) { return; }
  let i = g.y * T.dims.x + g.x;
  hist_out[i].x = STILL;
  let distance = guide[i].w;
  if (distance <= 0.0 || !(distance < 1e20)) { return; }
  let ndc = (vec2f(g.xy) + 0.5) / vec2f(T.dims.xy) * 2.0 - 1.0;
  let across = T.cur_right.xyz * ndc.x * T.cur_right.w - T.cur_up.xyz * ndc.y * T.cur_up.w;
  var origin = T.cur_pos.xyz;
  var direction = normalize(T.cur_fwd.xyz + across);
  if (T.dims.w != 0u) {
    origin += across;
    direction = T.cur_fwd.xyz;
  }
  // Only the object at the stored distance is the one this pixel shows.
  var rq: ray_query;
  rayQueryInitialize(&rq, tlas, RayDesc(RAY_FLAG_FORCE_OPAQUE, 0xffu, distance * 0.95, distance * 1.05, origin, direction));
  rayQueryProceed(&rq);
  let hit = rayQueryGetCommittedIntersection(&rq);
  if (hit.kind != RAY_QUERY_INTERSECTION_TRIANGLE || hit.instance_index >= arrayLength(&moves)) { return; }
  let m = moves[hit.instance_index];
  if (all(m.x == vec4f(0.0)) && all(m.y == vec4f(0.0)) && all(m.z == vec4f(0.0))) { return; }
  let point = origin + direction * distance;
  let local = vec4f(point - T.cur_pos.xyz, 1.0);
  let before = point + vec3f(dot(m.x, local), dot(m.y, local), dot(m.z, local));
  let n = normals[i].xyz;
  let turned = n + vec3f(dot(m.x.xyz, n), dot(m.y.xyz, n), dot(m.z.xyz, n));
  hist_out[i] = vec4u(bitcast<vec3u>(before), pack2x16snorm(oct_encode(turned / max(length(turned), 1e-9))));
}
