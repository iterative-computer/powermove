// Flat lettering and shapes, drawn over a moving picture (gpu/ink.rs).
//
// They have a colour of their own, take no light and give none, so nothing in
// them needs a path. The tracer leaves them out while the picture moves, and the
// scaler never sees them. Here each pixel of the finished size looks for them
// itself: with five rays where they fill it or miss it, with sixteen more along
// their edges, through the same lens as everything else.
struct Ink {
  size: vec4u, // the picture's width and height, the first pixel to draw
  end: vec4u,  // the pixel past the last, how far the lens blurs them, and
               // the layer they are in plus one, or 0 for all
}
@group(2) @binding(0) var<uniform> K: Ink;
@group(2) @binding(1) var ink_out: texture_storage_2d<rgba16float, write>;

const LOOK = 5u;
const TAPS = 16u;
// One tap for each row and column of the pixel.
const COLUMNS = array<u32, 16>(1u, 6u, 9u, 14u, 0u, 2u, 3u, 4u, 5u, 7u, 8u, 10u, 11u, 12u, 13u, 15u);
const ROWS = array<f32, 16>(12., 2., 8., 6., 14., 0., 10., 4., 11., 5., 15., 1., 9., 7., 13., 3.);

// How much of the light from `reach` away the things in front let through.
fn way_through(from_point: vec3f, rd: vec3f, first: f32, reach: f32) -> f32 {
  var origin = from_point;
  var minimum = first;
  var left = reach;
  var open = 1.;
  for (var i = 0u; i < 8u; i++) {
    let h = primary_intersect_from(origin, rd, minimum, left);
    if (h.tri < 0 || h.t >= left) { return open; }
    let mi = u32(tris[u32(h.tri)].uv2m.z);
    let m = materials[mi].base;
    // Rays go on through the back of a single-sided face.
    if ((u32(m.policy.y) & 4u) != 0u || dot(flat_normal(h), rd) <= 0.) { open *= 1. - hit_coverage(h, mi, m); }
    if (open < .004) { return 0.; }
    origin += rd * h.t;
    minimum = coverage_minimum(origin, h.t);
    left -= h.t;
    if (left <= minimum) { return open; }
  }
  return open;
}

fn ink_color(h: Hit, m: Material) -> vec3f {
  var color = m.emit.xyz;
  let t = tris[u32(h.tri)];
  if ((u32(m.policy.y) & 16u) != 0u) {
    let c = unpack4x8unorm(bitcast<u32>(t.n0.w)) * (1. - h.b.x - h.b.y)
          + unpack4x8unorm(bitcast<u32>(t.n1.w)) * h.b.x + unpack4x8unorm(bitcast<u32>(t.n2.w)) * h.b.y;
    color *= c.rgb;
  }
  let o = inst_base(h.inst);
  if ((u32(max(sdata[o + 4u].w, 0.)) & 1u) != 0u) { color *= vec3f(sdata[o + 6u].w, sdata[o + 7u].w, sdata[o + 8u].w); }
  return color;
}

// Their light along one ray, and how much of what lies behind they cover. What
// is in front of them is seen from `eye`.
fn ink_along(from_point: vec3f, rd: vec3f, eye: vec3f) -> vec4f {
  var origin = from_point;
  var minimum = ray_epsilon();
  var left = min(camera_limit(origin, rd), floor_t(origin, rd));
  var open = 1.;
  var ink = vec4f(0.);
  for (var i = 0u; i < 6u; i++) {
    let h = intersect_masked(origin, rd, minimum, left, false, INK);
    if (h.tri < 0 || h.t >= left) { break; }
    // Printed on something, they win.
    let to = origin + rd * h.t - eye;
    let reach = length(to);
    open = min(open, way_through(eye, to / reach, ray_epsilon(), reach * (1. - 1e-4)));
    if (open <= 0.) { break; }
    if (sdata[inst_base(h.inst) + 5u].w < .5) {
      let mi = u32(tris[u32(h.tri)].uv2m.z);
      let m = materials[mi].base;
      let covers = open * hit_coverage(h, mi, m);
      if (K.end.w == 0u || hit_object(h) + 1u == K.end.w) { ink += covers * vec4f(ink_color(h, m), 1.); }
      open -= covers;
      if (open < .004) { break; }
    }
    origin += rd * h.t;
    minimum = coverage_minimum(origin, h.t);
    left -= h.t;
  }
  return ink;
}

@compute @workgroup_size(8, 8)
fn draw_ink(@builtin(global_invocation_id) g: vec3u) {
  let pixel = K.size.zw + g.xy;
  if (any(pixel >= K.end.xy)) { return; }
  let scale = vec2f(P.dims.xy) / vec2f(K.size.xy);
  let through_lens = P.cam_pos.w > 0.;
  // The lattice of lens_shift(), the same in every frame: it must not crawl.
  let turn = vec2f(vec2u(pixel.x * 2732672943u + pixel.y * 4099503335u, pixel.x * 3181539975u + pixel.y * 1812647999u) >> vec2u(8u)) / 16777216.;
  var sum = vec4f(0.);
  var low = vec4f(1e30);
  var high = vec4f(-1.);
  var taps = 0.;
  let blur = select(0., bitcast<f32>(K.end.z), through_lens);
  // Up to here sixteen places on the lens, the same for every pixel, make an even
  // edge. Wider, they would show as so many edges.
  let own_turn = select(vec2f(0.), turn, blur > 1.5);
  for (var i = 0u; i < LOOK + TAPS; i++) {
    if (i == LOOK) {
      if (all(high - low <= vec4f(.004))) { break; }
      sum = vec4f(0.);
      taps = 0.;
    }
    let j = select(i - LOOK, i * 3u, i < LOOK);
    let column = COLUMNS[j];
    var film = (vec2f(f32(column), ROWS[column]) + .5) / f32(TAPS);
    if (i < 4u) {
      film = mix(vec2f(-blur), vec2f(1. + blur), vec2f(vec2u(i, i >> 1u) & vec2u(1u)));
    } else if (i < LOOK) {
      film = vec2f(.5);
    }
    var aim = vec3f(0.);
    var eye = vec3f(0.);
    if (through_lens) {
      let place = vec2f((f32(j) + .5) / f32(TAPS), f32(j) * .61803399);
      aim = motion_iris_sample(fract(own_turn + place));
      eye = motion_iris_sample(fract(turn + place));
      if (min(aim.z, eye.z) <= 0.) { continue; }
    }
    let at = (vec2f(pixel) + film) * scale;
    let ray = project_camera(at, aim.xy, through_lens);
    let ink = ink_along(ray[0], ray[1], project_camera(at, eye.xy, through_lens)[0]);
    sum += ink;
    low = min(low, ink);
    high = max(high, ink);
    taps += 1.;
  }
  sum /= max(taps, 1.);
  textureStore(ink_out, pixel, vec4f(min(sum.xyz * P.env_zenith.w, vec3f(60000.)), sum.w));
}
