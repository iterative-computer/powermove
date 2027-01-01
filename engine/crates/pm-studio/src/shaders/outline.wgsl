// How much of a pixel things cover, along their outlines (gpu/outline.rs).
//
// The scaler makes a sharp picture of a coarse one, but not of how much of it is
// there: over another layer, outlines showed the steps of the coarse picture, a
// different one each frame. Here the finished pixels that meet an outline look
// for themselves, with eight rays each.
struct Outline {
  size: vec4u,    // the picture's width and height, and the coarse one's
  offset: vec4f,  // where the coarse one was looked at from
}
@group(2) @binding(0) var<uniform> O: Outline;
@group(2) @binding(1) var masks: texture_2d<f32>;
// Coverage, or -1 to take the coarse one, and whose it is as `masks` has it.
@group(2) @binding(2) var outline_out: texture_storage_2d<rgba16float, write>;

const TAPS = 8u;
const ROWS = array<f32, 8>(5., 2., 7., 0., 4., 1., 6., 3.);

@compute @workgroup_size(8, 8)
fn draw_outline(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= O.size.xy)) { return; }
  let at = (vec2f(g.xy) + .5) * vec2f(O.size.zw) / vec2f(O.size.xy) - .5 + O.offset.xy;
  let lo = vec2i(floor(at));
  let mx = vec2i(O.size.zw) - 1;
  var least = 1.;
  var most = 0.;
  for (var y = -1; y <= 2; y++) {
    for (var x = -1; x <= 2; x++) {
      let c = textureLoad(masks, clamp(lo + vec2i(x, y), vec2i(0), mx), 0).x;
      least = min(least, c);
      most = max(most, c);
    }
  }
  if (most - least < .004) {
    textureStore(outline_out, g.xy, vec4f(-1., 0., 0., 0.));
    return;
  }
  let scale = vec2f(P.dims.xy) / vec2f(O.size.xy);
  var covered = 0.;
  var owner = 0.;
  var nearest = BIG;
  var clear = false;
  for (var i = 0u; i < TAPS; i++) {
    let film = (vec2f(f32(i), ROWS[i]) + .5) / f32(TAPS);
    let ray = project_camera((vec2f(g.xy) + film) * scale, vec2f(0.), false);
    var origin = ray[0];
    var minimum = ray_epsilon();
    var left = camera_limit(origin, ray[1]);
    var open = 1.;
    var gone = 0.;
    for (var k = 0u; k < 8u; k++) {
      let h = primary_intersect_from(origin, ray[1], minimum, left);
      if (h.tri < 0 || h.t >= left) { break; }
      let mi = u32(tris[u32(h.tri)].uv2m.z);
      let m = materials[mi].base;
      gone += h.t;
      clear = clear || m.spec.w > 0.;
      // Rays go on through the back of a single-sided face.
      if ((u32(m.policy.y) & 4u) != 0u || dot(flat_normal(h), ray[1]) <= 0.) {
        let alpha = hit_coverage(h, mi, m);
        if (alpha > .001 && gone < nearest) {
          nearest = gone;
          owner = f32(hit_object(h)) + 1.;
        }
        open *= 1. - alpha;
      }
      if (open < .004) { open = 0.; break; }
      origin += ray[1] * h.t;
      minimum = coverage_minimum(origin, h.t);
      left -= h.t;
      if (left <= minimum) { break; }
    }
    covered += 1. - open;
  }
  // The coarse picture has what shows through glass, and how a lens softens what
  // is out of focus.
  if (clear || (P.cam_pos.w > 0. && nearest < BIG && blur_radius_pixels(nearest) * max(1., P.iris.w) / scale.y > 1.)) {
    textureStore(outline_out, g.xy, vec4f(-1., 0., 0., 0.));
    return;
  }
  textureStore(outline_out, g.xy, vec4f(covered / f32(TAPS), owner, 0., 0.));
}
