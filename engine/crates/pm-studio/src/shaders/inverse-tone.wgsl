// The light that the display curve turns into a given colour, for a backdrop
// that is to keep its own and still mix with the scene as light does.
fn decode_srgb(c: vec3f) -> vec3f {
  return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}

fn inv_neutral(y0: vec3f) -> vec3f {
  let y = max(y0, vec3f(0.0));
  let np_raw = max(y.x, max(y.y, y.z));
  let np = min(np_raw, 0.975);
  let y_clamped = y * (np / max(np_raw, 1e-6));
  var c1 = y_clamped;
  if (np >= 0.76) {
    let peak = 0.52 + 0.0576 / max(1.0 - np, 1e-4);
    let d = 1.0 - 1.0 / (0.15 * (peak - np) + 1.0);
    c1 = max(vec3f(0.0), (y_clamped - vec3f(np) * d) / max(1.0 - d, 1e-5)) * (peak / np);
  }
  if (np_raw > 0.975) {
    c1 += vec3f((np_raw - 0.975) * 80.0);
  }
  let m1 = min(c1.x, min(c1.y, c1.z));
  let x = select(m1 + 0.04, sqrt(max(m1, 0.0) / 6.25), m1 < 0.04);
  return c1 + vec3f(x - m1);
}
