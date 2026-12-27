// The floor in a pixel of the film, as floor_v() leaves it in the spare channel:
// its light, in shares of the backdrop's and up to FLOOR_MOST, how much of the
// pixel it is, and how far that light is dimmed. Once floor_behind() has been to a
// blurred pixel, the light is that of a whole pixel of floor instead. The dimming
// takes the highest bits, below half its range, so that they spell a number.
const FLOOR_MOST = 4.;
const FLOOR_STEPS = vec3f(4095. / FLOOR_MOST, 127., 4013.);
struct FloorShare { light: f32, open: f32, dim: f32 }
fn floor_share(film: f32) -> FloorShare {
  let bits = bitcast<u32>(film);
  let v = vec3f(f32(bits & 4095u), f32((bits >> 12u) & 127u), f32(bits >> 19u)) / FLOOR_STEPS;
  return FloorShare(v.x, v.y, v.z);
}
fn pack_floor(floor: FloorShare) -> f32 {
  let v = vec3u(clamp(vec3f(floor.light, floor.open, floor.dim), vec3f(0.), vec3f(FLOOR_MOST, 1., 1.)) * FLOOR_STEPS + .5);
  return bitcast<f32>(v.x | (v.y << 12u) | (v.z << 19u));
}
// The shade of the floor in wide surroundings that called for such a dimming.
fn shade_around(dim: f32) -> f32 {
  let s = pow(clamp((dim - .2) / .8, 0., .99), 1. / 1.5);
  return s / pow(1. - pow(s, 8.), .125);
}
