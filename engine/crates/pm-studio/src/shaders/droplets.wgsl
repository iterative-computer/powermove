// Shared by the path tracer and the native primary guide pass.
fn basis(n: vec3f) -> mat3x3f {
  let s = select(-1.0, 1.0, n.z >= 0.0);
  let a = -1.0 / (s + n.z);
  let b = n.x * n.y * a;
  return mat3x3f(vec3f(1.0 + s * n.x * n.x * a, s * b, -s * n.x), vec3f(b, s + n.y * n.y * a, -n.y), n);
}

fn hash2(c: vec2f) -> vec2f {
  let h = vec2u(pcg((bitcast<u32>(c.x) * 1597334677u) ^ pcg(bitcast<u32>(c.y))), pcg((bitcast<u32>(c.y) * 3812015801u) ^ bitcast<u32>(c.x)));
  return vec2f(h) * (1.0 / 4294967296.0);
}

// Water droplets on a surface: beads in a jittered grid over UV space. Inside
// a bead the normal tilts like a lens, so it bends reflections and the content
// behind it. `amount` sets how many cells carry a bead and how large they are.
fn droplets(n: vec3f, uv: vec2f, amount: f32) -> vec3f {
  let scale = 36.0;
  let q = uv * scale;
  let cell = floor(q);
  var best = vec3f(0.0, 0.0, 1e9); // offset xy, distance²
  var radius = 0.0;
  for (var j = -1; j <= 1; j++) {
    for (var i = -1; i <= 1; i++) {
      let c = cell + vec2f(f32(i), f32(j));
      let h = hash2(c);
      if (h.x > amount) { continue; }
      let centre = c + 0.2 + 0.6 * hash2(c + 17.0);
      let r = 0.18 + 0.32 * h.y * amount;
      let d = q - centre;
      let d2 = dot(d, d);
      if (d2 < r * r && d2 < best.z) { best = vec3f(d / r, d2); radius = r; }
    }
  }
  if (radius <= 0.0) { return n; }
  // A spherical cap: the slope grows toward the bead's rim.
  let off = best.xy;
  let h = sqrt(max(1.0 - dot(off, off), 0.02));
  let tb = basis(n);
  return safe_normalize(tb * vec3f(off.x * 0.9, off.y * 0.9, h));
}

// ── Shared camera and film ──────────────────────────────

// Scale the tolerance with geometry, regardless of the lighting rig.
// A fixed 0.004 skips the back of a millimetre pane in metre units.
// Keep the historical upper bound and support hosts without bounds.
fn ray_epsilon() -> f32 {
  let magnitude = max(P.bounds.w, max(max(abs(P.bounds.x), abs(P.bounds.y)), abs(P.bounds.z)));
  let scene = select(LEGACY_EPS, clamp(magnitude * 4e-6, 1e-6, LEGACY_EPS), P.bounds.w > 0.);
  return min(scene, near_epsilon);
}
// A tolerance for a whole city is as wide as a hand. Rays that leave a surface
// only need the rounding error of that point, see surface().
var<private> near_epsilon: f32 = 1e30;
fn note_epsilon(p: vec3f, distance: f32, span: f32) {
  near_epsilon = max(max(max(abs(p.x), abs(p.y)), max(abs(p.z), max(distance, span))) * 4e-6, 1e-6);
}

fn blur_radius_pixels(depth: f32) -> f32 {
  let focus = max(P.cam_fwd.w, 1e-5);
  // Orthographic pixel pitch stays constant with depth.
  let scale = select(max(depth, 1e-5), 1., (P.opts.w & 1u) != 0u);
  return P.cam_pos.w * abs(1. - depth / focus) / scale
      * f32(P.dims.y) / max(2. * P.cam_up.w, 1e-6);
}

fn film_offset(u: f32) -> f32 {
  let at = clamp(u, 0.0, 1.0) * 1023.0;
  let lo = u32(at);
  let hi = min(lo + 1u, 1023u);
  let base = 2u * P.dims.x * P.dims.y;
  return mix(ebuf[base + lo / 4u][lo % 4u], ebuf[base + hi / 4u][hi % 4u], fract(at));
}

// The Blackman-Harris window by the cosine of the turn, 1.5 pixels to either side.
fn film_window(turn: vec3f) -> vec3f {
  // The window's three cosines as powers of the first.
  return vec3f(.21747) + turn * (vec3f(.45325) + turn * (vec3f(.28256) + turn * .04672));
}
// Even looks at the whole window, each with its weight, in place of many more
// where the window weighs most: see count_rim() in trace.wgsl.
const RIM_LOOKS = 24u;
const RIM_RAYS = 256u;
fn rim_look(k: u32) -> vec3f {
  let turn = fract(f32(P.dims.z % 65536u) * vec2f(.7548777, .5698403));
  let place = 3. * fract(vec2f(k * vec2u(3242174889u, 2447445414u) >> vec2u(8u)) * (1. / 16777216.) + turn);
  let window = film_window(cos(2. * PI / 3. * (vec3f(place, 1.5) - 1.5)));
  return vec3f(place - 1., window.x * window.y);
}
fn rim_aperture(pixel: u32, k: u32) -> vec2f {
  return lens_aperture(pixel ^ 0x5bd1e995u, k + P.dims.z * RIM_RAYS);
}

fn sobol_y(index: u32) -> u32 {
  // Direction i is Pascal row i modulo two, with its bits reversed.
  // XOR each input bit into its submasks in five parallel stages. This
  // also handles the high indices used to scramble each panel light.
  var bits = index;
  bits ^= (bits >> 1u) & 0x55555555u;
  bits ^= (bits >> 2u) & 0x33333333u;
  bits ^= (bits >> 4u) & 0x0f0f0f0fu;
  bits ^= (bits >> 8u) & 0x00ff00ffu;
  bits ^= bits >> 16u;
  return reverseBits(bits);
}

// Digitally shifted Sobol points stratify the film across dispatches.
fn film_sample(pixel: u32, index: u32) -> vec2f {
  let y = sobol_y(index);
  let salt = P.dims.z / 4099u;
  return vec2f(
    f32((reverseBits(index) ^ pcg(pixel ^ pcg(salt + 0x51633e2du))) >> 8u),
    f32((y ^ pcg(pixel ^ pcg(salt + 0x68bc21ebu))) >> 8u),
  ) * (1.0 / 16777216.0);
}

// Kronecker steps sqrt(2) and sqrt(3) in fixed point. Keep the
// aperture independent of the film Sobol points and R2 lighting samples.
fn lens_qmc(pixel: u32, index: u32) -> vec2f {
  let key = pixel ^ pcg(P.dims.z / 4099u + 0x306fbacdu);
  let shift = vec2u(pcg(key ^ 0x517cc1b7u), pcg(key ^ 0x243f6a88u));
  let point = shift + index * vec2u(0x6a09e667u, 0xbb67ae85u);
  return vec2f(point >> vec2u(8u)) * (1. / 16777216.);
}

// Equal-area concentric square-to-disc map, in polar coordinates.
fn concentric_polar(u: vec2f) -> vec2f {
  let p = u * 2. - 1.;
  let horizontal = abs(p.x) > abs(p.y);
  let r = select(p.y, p.x, horizontal);
  if (r == 0.) { return vec2f(0.); }
  let octant = select(2. - p.x / r, p.y / r, horizontal);
  return vec2f(abs(r), PI * (0.25 * octant + select(0., 1., r < 0.)));
}

// opts.w keeps the legacy projection bit; its high bit enables clipping.
// The remaining bits are the positive f32 near plane (one mantissa bit unused).
fn camera_clip_on() -> bool { return (P.opts.w & 0x80000000u) != 0u; }
fn camera_near() -> f32 { return bitcast<f32>(P.opts.w & 0x7ffffffeu); }

fn camera_limit(ro:vec3f, rd:vec3f) -> f32 {
  if (!camera_clip_on()) { return BIG; }
  return max(0.0, (abs(P.backdrop.w) - dot(ro - P.cam_pos.xyz, P.cam_fwd.xyz)) / max(dot(rd, P.cam_fwd.xyz), 1e-6));
}

// One equal-area sector per blade. Straight blades form triangles.
// For curved blades tightly enclose the sector in a scaled disc wedge,
// then reject only the thin sliver beyond the actual blade.
fn lens_aperture(pixel: u32, index: u32) -> vec2f {
  var u = lens_qmc(pixel, index);
  let blades = round(P.iris.x);
  if (blades < 3. || P.iris.z >= 1.) {
    let polar = concentric_polar(u);
    return polar.x * vec2f(cos(polar.y), sin(polar.y));
  }
  let half_angle = PI / blades;
  let c = cos(half_angle);
  let s = sin(half_angle);
  // r(theta) = a + b / cos(theta). The ellipse touches the blade
  // at its centre and ends. Its equation evaluated on this boundary
  // is convex in cos(theta), so the arc lies inside the ellipse.
  let a = max(P.iris.z, 0.);
  let b = (1. - a) * c;
  let m = a + b;
  let ratio = sqrt(a * (m + c) / (1. + c));
  let span = atan(s * ratio / c);
  for (var attempt = 0u; attempt < 64u; attempt++) {
    let edge = u.y * blades;
    let t = 2. * fract(edge) - 1.;
    var p = sqrt(u.x) * vec2f(c, t * s);
    if (a > 0.) {
      let phi = t * span;
      p = (m * sqrt(u.x)) * vec2f(cos(phi), sin(phi) / ratio);
      if (length(p) * (p.x - b) > a * p.x) {
        u = lens_qmc(pixel ^ pcg(attempt + 1u), index);
        continue;
      }
    }
    let angle = (2. * floor(edge) + 1.) * half_angle;
    let axis = vec2f(cos(angle), sin(angle));
    return p.x * axis + p.y * vec2f(-axis.y, axis.x);
  }
  return vec2f(0.);
}

// Use the exact same optical ray for light transport and native guides.
fn project_camera(px: vec2f, aperture: vec2f, use_lens: bool) -> array<vec3f, 2> {
  let ndc = px / vec2f(P.dims.xy) * 2. - 1.;
  let fwd = P.cam_fwd.xyz;
  let right = P.cam_right.xyz * ndc.x * P.cam_right.w;
  let up = P.cam_up.xyz * ndc.y * P.cam_up.w;
  var ro = P.cam_pos.xyz;
  var rd = safe_normalize(fwd + right - up);
  if ((P.opts.w & 1u) != 0u) {
    ro += right - up;
    rd = fwd;
  }
  if (use_lens) {
    // Intersect the actual ray with the focal plane, including parallel projections.
    let focus = ro + rd * (P.cam_fwd.w / dot(rd, fwd));
    let c = cos(P.iris.y);
    let s = sin(P.iris.y);
    let x = (c * aperture.x - s * aperture.y) * max(P.iris.w, 0.1);
    let y = s * aperture.x + c * aperture.y;
    ro += P.cam_pos.w * (P.cam_right.xyz * x + P.cam_up.xyz * y);
    rd = safe_normalize(focus - ro);
  }
  if (camera_clip_on()) {
    ro += rd * max(0., camera_near() - dot(ro - P.cam_pos.xyz, fwd)) / max(dot(rd, fwd), 1e-6);
  }
  return array<vec3f, 2>(ro, rd);
}
