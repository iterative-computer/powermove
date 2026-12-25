// Native-only inputs to MTLFXTemporalDenoisedScaler. Appended to the common
// tracer so geometry, material maps and first-hit normals use the same code.
// Supports exact per-object + camera motion vectors, specular/refraction guide
// propagation, reactive mask (diffuse.w), and denoise-strength mask (specular.w).
struct FX {
  cam_delta: vec4f, // P.cam_pos.xyz - previous_pos.xyz (precomputed on CPU to avoid fast-math reassociation)
  previous_fwd: vec4f,
  previous_right: vec4f,
  previous_up: vec4f,
  misc: vec4f, // near, far, jitter_x, jitter_y
  flags: vec4u, // x: motion_deltas_count (>0 enables per-object motion), y: 0 live / 1 scaled / 2 native-size neural, zw: sky rotation sin/cos
  backdrop: vec4f, // resolved output color and opacity, including set_void overrides
}
@group(2) @binding(0) var fx_color: texture_storage_2d<rgba16float, write>;
@group(2) @binding(1) var fx_depth: texture_storage_2d<r32float, write>;
@group(2) @binding(2) var fx_motion: texture_storage_2d<rg32float, write>;
@group(2) @binding(3) var fx_diffuse: texture_storage_2d<rgba16float, write>;
@group(2) @binding(4) var fx_specular: texture_storage_2d<rgba16float, write>;
@group(2) @binding(5) var fx_normal: texture_storage_2d<rgba16float, write>;
@group(2) @binding(6) var fx_roughness: texture_storage_2d<r32float, write>;
@group(2) @binding(7) var fx_mask: texture_storage_2d<rgba32float, write>;
@group(2) @binding(8) var<uniform> F: FX;
@group(2) @binding(9) var<storage, read> motion_deltas: array<vec4f>;

fn inv_neutral(y0: vec3f) -> vec3f {
  let y = max(y0, vec3f(0.0));
  let np_raw = max(y.x, max(y.y, y.z));
  // Cap the asymptotic 1/(1-np) knee at 0.975 and continue with a gentle linear
  // slope so bright floor caustics stay well-conditioned in MetalFX while
  // studio backdrops (e.g. #F6F5F8 at linear ~0.939) invert to machine precision.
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

// Zero rows for a stationary object, even when other objects move.
fn previous_displacement(inst: u32, relative_hit: vec3f) -> vec3f {
  if (inst >= F.flags.x) { return vec3f(0.); }
  let b = inst * 3u;
  let r0 = motion_deltas[b];
  let r1 = motion_deltas[b + 1u];
  let r2 = motion_deltas[b + 2u];
  return vec3f(
    dot(r0.xyz, relative_hit) + r0.w,
    dot(r1.xyz, relative_hit) + r1.w,
    dot(r2.xyz, relative_hit) + r2.w,
  );
}

// Pinhole emission is deterministic. Resolve tiny luminous strokes separately
// from the noisy indirect signal, using the current pose and real occlusion.
// Each of the four quadrants gets four rays. Every row and column is sampled once.
const STROKE_ROWS = array<f32, 16>(3., 11., 7., 15., 1., 9., 5., 13., 2., 10., 6., 14., 0., 8., 4., 12.);
// Long strokes expose the same edge over many pixels. Use a stratified
// pattern with twelve taps in each quadrant, chosen for low integrated
// half-plane error over all directions. Counts still fit in four bits.
const LONG_ROWS = array<f32, 48>(
    21., 41., 7., 31., 14., 0., 37., 26., 46., 20., 6., 12.,
    36., 30., 43., 23., 16., 2., 8., 34., 40., 28., 19., 47.,
    13., 3., 24., 39., 33., 10., 17., 5., 25., 45., 32., 38.,
    15., 1., 22., 9., 44., 29., 35., 18., 4., 11., 42., 27.,
);
fn simple_emitter(m: Material) -> bool {
  return m.maps.y < 0. && m.spec.y == 0. && (u32(m.policy.y) & 20u) == 4u;
}

// Bright markings also reflect incident light. For matte, unmapped surfaces
// use the same visibility samples for diffuse reflectance as for emission.
fn stroke_matte(m: Material) -> bool {
  return m.base.w == 0. && m.spec.w == 0. && m.spec.y == 0. && m.spec.x >= .5
      && (u32(m.policy.y) & 28u) == 4u && all(m.maps < vec4f(0.)) && all(m.maps2.xyz < vec3f(0.));
}
fn stroke_coverage(pixel: vec2u, center: vec3f, n: vec3f, radius: f32, guide: ptr<function, vec3f>) -> vec2f {
  // Reject depth discontinuities, including a matte occluder in front of
  // the marking. A failed survey leaves the center ray's guide intact.
  var matte = radius > 0.;
  var albedo = vec3f(0.);
  var luminous = vec3f(0.);
  var first = vec3f(0.);
  var uniform_color = true;
  var hits = 0u;
  let extended = ebuf[pixel.y * P.dims.x + pixel.x].w < -1.5;
  let count = select(16u, 48u, extended);
  for (var j = 0u; j < count; j++) {
    var row: f32;
    if (extended) { row = LONG_ROWS[j]; } else { row = STROKE_ROWS[j]; }
    let cell = (vec2f(f32(j), row) + 0.5) / f32(count);
    let px = vec2f(pixel) + cell;
    let uv = px * (2. / vec2f(P.dims.xy)) - 1.;
    let d = safe_normalize(P.cam_fwd.xyz + P.cam_right.xyz * uv.x * P.cam_right.w
                                         - P.cam_up.xyz * uv.y * P.cam_up.w);
    let h = primary_intersect(P.cam_pos.xyz, d, floor_t(P.cam_pos.xyz, d));
    if (h.tri < 0) { matte = false; continue; }
    let m = tri_material(h.tri);
    // A one-sided face may hide a second intersection. Leave the full
    // material path in charge of that case and of layered / mapped light.
    if ((u32(m.policy.y) & 4u) == 0u) { return vec2f(0.); }
    if (matte) {
      let plane_offset = dot((P.cam_pos.xyz + d * h.t) - center, n);
      matte = abs(plane_offset) <= radius && stroke_matte(m);
      albedo += m.base.xyz;
    }
    if (all(m.emit.xyz <= vec3f(0.))) { continue; }
    if (!simple_emitter(m)) { return vec2f(0.); }
    if (hits == 0u) { first = m.emit.xyz; }
    uniform_color = uniform_color && all(m.emit.xyz == first);
    let quadrant = select(0u, 1u, cell.x >= 0.5) + select(0u, 2u, cell.y >= 0.5);
    hits += 1u << (quadrant * 4u);
    luminous += m.emit.xyz;
  }
  if (matte && hits != 0u) { *guide = albedo / f32(count); }
  // Pack three half floats and four 4-bit counts in the two unused mask
  // lanes. Keep both words in the normal finite range of rgba32float.
  // Mixed colors carry the integrated RGB instead of a shared stroke color.
  // The packer divides quadrant counts by four. Compensate here for
  // the denser survey, leaving integrated mixed colors at unit weight.
  let color = select(luminous / f32(count), first, uniform_color);
  let scale = select(1., 1. / 3., extended && uniform_color);
  let rgb = clamp(color * P.env_zenith.w, vec3f(0.), vec3f(60000.)) * scale;
  let rg = pack2x16float(rgb.xy);
  let blue = pack2x16float(vec2f(0., rgb.z)) | select(0x4444u, hits, uniform_color);
  let words = bitcast<vec2f>(vec2u(rg, blue) + 0x01000000u);
  // A zero-hit resolve must suppress jittered emission too. Keep a marker
  // in the second word, while letting the packer skip empty footprints.
  return vec2f(select(0., words.x, hits != 0u), words.y);
}

// Stratify both axes into 16 equal steps. Consecutive columns alternate
// between upper and lower halves, and rows alternate between left and right.
// This keeps narrow vertical and horizontal edges balanced after upscaling.
const WINDOW_ROWS = array<f32, 16>(12., 2., 8., 6., 14., 0., 10., 4., 11., 5., 15., 1., 9., 7., 13., 3.);

// Share one visibility estimate across the entire footprint. Flat lamps,
// letters and coloured trim can occlude a textured display in the same pixel.
fn can_resolve_emitter(mi: u32) -> bool {
  let m = materials[mi].base;
  if (!any(m.emit.xyz > vec3f(0.)) || m.spec.y != 0. || m.layers.x != 0. ||
      m.extra.z < 1. || (u32(m.policy.y) & 20u) != 4u) { return false; }
  // The glTF importer also mirrors the emissive slot into maps.y. Only
  // legacy-only maps lack the physical UV transform used by emitter_light.
  return m.maps.y < 0. || (materials[mi].imported.physical3.w > 0.5 &&
      materials[mi].physical_maps[1].info.x >= 0.);
}

fn emitter_light(i: u32, mi: u32, b: vec2f) -> vec3f {
  let color = materials[mi].base.emit.xyz;
  if (materials[mi].imported.physical3.w <= 0.5 ||
      materials[mi].physical_maps[1].info.x < 0.) {
    return color;
  }
  var ab = tris[i].uv01;
  var c = tris[i].uv2m.xy;
  if (materials[mi].physical_maps[1].info.y > 0.5) {
    ab = tris[i].uv01_secondary;
    c = tris[i].uv2_secondary.xy;
  }
  let uv = ab.xy * (1. - b.x - b.y) + ab.zw * b.x + c * b.y;
  return color * decode_srgb(imported_texel(mi, 1u, uv, uv).xyz);
}

// Follow the same sequence of coverage tests as a pinhole path. The
// expected visible fraction behind independent blockers is the product
// of their open fractions. A negative result retains the path estimate.
fn visible_emission(ro: vec3f, rd: vec3f) -> vec3f {
  var origin = ro;
  var minimum = ray_epsilon();
  var weight = 1.;
  for (var step = 0u; step <= min(P.counts.y + 2u, 15u); step++) {
    let limit = min(camera_limit(origin, rd), floor_t(origin, rd));
    let h = primary_intersect_from(origin, rd, minimum, limit);
    if (h.tri < 0 || h.t >= limit) { return vec3f(0.); }
    let i = u32(h.tri);
    let mi = u32(tris[i].uv2m.z);
    if (spec_on(67108864u)) {
      let m = materials[mi].base;
      let alpha = hit_coverage(h, mi, m);
      if (alpha < 0.999) {
        if (alpha > 0. && any(m.emit.xyz > vec3f(0.))) { return vec3f(-1.); }
        weight *= 1. - alpha;
        origin += h.t * rd;
        minimum = coverage_minimum(origin, h.t);
        continue;
      }
    }
    if (can_resolve_emitter(mi)) { return weight * emitter_light(i, mi, h.b); }
    if (weight < 1. && any(materials[mi].base.emit.xyz > vec3f(0.))) { return vec3f(-1.); }
    return vec3f(0.);
  }
  return vec3f(-1.);
}

// The tracer noted which triangle each pixel sees. Together, the triangles
// around a pixel nearly always fill it, and telling which of them a tap hits
// takes no ray. Seen from a pinhole, the weights of a triangle's three corners
// change linearly over the image, and their sum is one over the depth.
struct Cover { origin: vec3f, x: vec3f, y: vec3f, tri: u32, inst: u32, kind: u32 }
// What a tap on a triangle needs to know: it may have holes; it glows.
const COVER_CUT: u32 = 1u;
const COVER_GLOWS: u32 = 2u;
const COVER_NEW: u32 = 4u;
const COVERS: u32 = 8u;
var<private> covers: array<Cover, 8>;
var<private> cover_count: u32;
// Whether the gaps between the triangles show the sky.
var<private> cover_sky: bool;

fn cover_of(g: vec2u, tri: u32, inst: u32) -> Cover {
  var c = Cover(vec3f(-1.), vec3f(0.), vec3f(0.), tri, inst, COVER_NEW);
  let o = inst_base(inst);
  let shift = vec3f(sdata[o].w, sdata[o + 1u].w, sdata[o + 2u].w);
  let rows = mat3x3f(sdata[o + 6u].xyz, sdata[o + 7u].xyz, sdata[o + 8u].xyz);
  let p0 = pos[3u * tri].xyz;
  let a = (p0 - shift) * rows - P.cam_pos.xyz;
  let b = a + (pos[3u * tri + 1u].xyz - p0) * rows;
  let d = a + (pos[3u * tri + 2u].xyz - p0) * rows;
  let inverse_rows = mat3x3f(cross(b, d), cross(d, a), cross(a, b));
  let size = dot(a, inverse_rows[0]);
  if (size == 0.) { return c; }
  let right = P.cam_right.xyz * (2. * P.cam_right.w / f32(P.dims.x));
  let down = P.cam_up.xyz * (-2. * P.cam_up.w / f32(P.dims.y));
  let corner = P.cam_fwd.xyz + right * (f32(g.x) - .5 * f32(P.dims.x)) + down * (f32(g.y) - .5 * f32(P.dims.y));
  c.x = (right * inverse_rows) / size;
  c.y = (down * inverse_rows) / size;
  c.origin = (corner * inverse_rows) / size;
  return c;
}

fn add_cover(g: vec2u, seen: vec2u) {
  for (var j = 0u; j < cover_count; j++) {
    if (covers[j].tri == seen.x && covers[j].inst == seen.y) { return; }
  }
  covers[cover_count] = cover_of(g, seen.x, seen.y);
  cover_count++;
}
// Five stratified taps spanning [0.03, 0.97] with max 0.24 px gap on both axes,
// catching thin wires, mullions and posts even when straddling a pixel edge.
const SCOUT = array<vec2f, 5>(vec2f(.03, .50), vec2f(.27, .03), vec2f(.50, .97), vec2f(.73, .27), vec2f(.97, .73));
const SCOUTS: u32 = 5u;
const CROWD: u32 = 8u;

// False where only rays can tell: for cameras other than a pinhole.
fn gather_covers(g: vec2u) -> bool {
  cover_count = 0u;
  cover_sky = false;
  if ((P.opts.w & 1u) != 0u) { return false; }
  // The pixel itself first, then its sides, then its corners.
  var order = array<vec2i, 9>(vec2i(0), vec2i(1, 0), vec2i(-1, 0), vec2i(0, 1), vec2i(0, -1),
                              vec2i(1), vec2i(-1), vec2i(1, -1), vec2i(-1, 1));
  for (var k = 0u; k < 9u && cover_count < COVERS; k++) {
    let at = vec2i(g) + order[k];
    if (any(at < vec2i(0)) || any(at >= vec2i(P.dims.xy))) { continue; }
    let seen = glow_seen_at(u32(at.y) * P.dims.x + u32(at.x));
    if (seen.x == GLOW_NONE) { cover_sky = true; continue; }
    add_cover(g, seen);
  }
  // In a crowd of them, rays are quicker.
  if (cover_count >= CROWD) { return false; }
  // When a non-emitting occluder sits next to a glowing surface, its partner
  // triangles (e.g., the other half of a thin subpixel quad post) can fall
  // between the 3x3 jitter taps; use exact ray resolution on silhouette edges.
  for (var j = 0u; j < cover_count; j++) {
    if (!can_resolve_emitter(u32(tris[covers[j].tri].uv2m.z))) { return false; }
  }
  // Wires, mullions and far road markings are thinner than a pixel, and
  // stacked translucent veils can hide layers behind the front sheet.
  // If a scout discovers a triangle unseen by the 3x3 neighborhood (such as
  // one half of a subpixel quad post), fall back to exact ray resolution so
  // its partner triangles are never dropped.
  let neighbor_covers = cover_count;
  for (var k = 0u; k < SCOUTS && cover_count < COVERS; k++) {
    let turn = vec2f(vec2u(P.dims.z & 1u, (P.dims.z >> 1u) & 1u));
    let ray = project_camera(vec2f(g) + mix(SCOUT[k], 1. - SCOUT[k], turn), vec2f(0.), false);
    var origin = ray[0];
    var min_t = ray_epsilon();
    for (var layer = 0u; layer < 4u && cover_count < COVERS; layer++) {
      let limit = min(camera_limit(origin, ray[1]), floor_t(origin, ray[1]));
      let h = primary_intersect_from(origin, ray[1], min_t, limit);
      if (h.tri < 0 || h.t >= limit) { cover_sky = true; break; }
      add_cover(g, vec2u(u32(h.tri), h.inst));
      if (cover_count > neighbor_covers) { return false; }
      let mi = u32(tris[u32(h.tri)].uv2m.z);
      if (!spec_on(67108864u) || !may_be_cut(mi)) { break; }
      origin += h.t * ray[1];
      min_t = coverage_minimum(origin, h.t);
    }
  }
  return cover_count > 0u;
}

// Whether hit_coverage() can be below one anywhere on a material.
fn may_be_cut(mi: u32) -> bool {
  let m = materials[mi].base;
  if (m.extra.z < .999 || (u32(m.policy.y) & 16u) != 0u) { return true; }
  let p3 = materials[mi].imported.physical3;
  if (p3.w > .5) { return (u32(p3.z) & 1u) != 0u; }
  return m.maps.x >= 0.;
}

// The light a tap sees, or -1 in a gap too small for any pixel to have hit.
// Like visible_emission(), but among the gathered triangles.
fn covered_emission(tap: vec2f) -> vec3f {
  var weight = 1.;
  var beyond = 1e30;
  if (camera_clip_on()) { beyond = 1. / max(camera_near(), 1e-30); }
  for (var layer = 0u; layer < 4u; layer++) {
    var nearest = 0.;
    var found = GLOW_NONE;
    var at = vec3f(0.);
    for (var k = 0u; k < cover_count; k++) {
      let w = covers[k].origin + covers[k].x * tap.x + covers[k].y * tap.y;
      let sum = w.x + w.y + w.z;
      if (all(w >= vec3f(0.)) && sum > nearest && sum < beyond) { nearest = sum; found = k; at = w; }
    }
    if (found == GLOW_NONE) { return vec3f(select(-1., 0., cover_sky || weight < 1.)); }
    var kind = covers[found].kind;
    if (kind == 0u) { return vec3f(0.); }
    let tri = covers[found].tri;
    let mi = u32(tris[tri].uv2m.z);
    if (kind == COVER_NEW) {
      kind = select(0u, COVER_CUT, spec_on(67108864u) && may_be_cut(mi)) | select(0u, COVER_GLOWS, can_resolve_emitter(mi));
      covers[found].kind = kind;
      if (kind == 0u) { return vec3f(0.); }
    }
    let b = at.yz / nearest;
    if ((kind & COVER_CUT) != 0u) {
      let alpha = hit_coverage(Hit(0., i32(tri), b, covers[found].inst), mi, materials[mi].base);
      if (alpha < .999) {
        weight *= 1. - alpha;
        beyond = nearest;
        continue;
      }
    }
    if ((kind & COVER_GLOWS) == 0u) { return vec3f(0.); }
    return weight * emitter_light(tri, mi, b);
  }
  return vec3f(0.);
}

// Sixteen taps settle the edge of a lamp or the print of a sign. Light that
// is even around a pixel, or too dim to see, needs none.
fn emission_varies(g: vec2u) -> bool {
  var low = vec3f(1e30);
  var high = vec3f(0.);
  let center_idx = g.y * P.dims.x + g.x;
  let note = glow_note_at(center_idx);
  if ((note.y & GLOW_VEILED) != 0u) { return true; }
  for (var k = 0u; k < 9u; k++) {
    let x = min(max(g.x + k % 3u, 1u) - 1u, P.dims.x - 1u);
    let y = min(max(g.y + k / 3u, 1u) - 1u, P.dims.y - 1u);
    let light = ebuf[y * P.dims.x + x].xyz;
    low = min(low, light);
    high = max(high, light);
  }
  let thresh = vec3f(FAINT_STEP / P.env_zenith.w);
  if (any(high - low > max(.1 * high, thresh))) { return true; }
  // A thin subpixel wire or post in front of a uniform emitter can fall between
  // the shared frame jitter of all 9 neighbors. Probe with closest-hit scout
  // rays and trigger only when a scout hits a different material than the
  // center emitter (never false-triggering on oblique parts of the same card).
  let center_light = ebuf[center_idx].xyz;
  if (any(center_light > thresh) && (P.opts.w & 1u) == 0u) {
    let seen = note & vec2u(GLOW_NONE, ~GLOW_MARKS);
    if (seen.x != GLOW_NONE) {
      let center_mi = u32(tris[seen.x].uv2m.z);
      if (can_resolve_emitter(center_mi)) {
        let turn = vec2f(vec2u(P.dims.z & 1u, (P.dims.z >> 1u) & 1u));
        for (var k = 0u; k < SCOUTS; k++) {
          let ray = project_camera(vec2f(g) + mix(SCOUT[k], 1. - SCOUT[k], turn), vec2f(0.), false);
          let limit = min(camera_limit(ray[0], ray[1]), floor_t(ray[0], ray[1]));
          let h = primary_intersect_from(ray[0], ray[1], ray_epsilon(), limit);
          if (h.tri >= 0 && u32(tris[u32(h.tri)].uv2m.z) != center_mi) {
            return true;
          }
        }
      }
    }
  }
  return false;
}
const FAINT_STEP: f32 = .01;

// The packed form of light that fills all four quadrants alike.
fn even_emission(average: vec3f) -> vec2f {
  if (all(average == vec3f(0.))) { return vec2f(0., 1.); }
  let light = clamp(average, vec3f(0.), vec3f(60000.));
  let rg = pack2x16float(light.xy);
  let blue = pack2x16float(vec2f(0., light.z)) | 0x4444u;
  return bitcast<vec2f>(vec2u(rg, blue) + 0x01000000u);
}

// Only primary emission is replaced. Reflections and indirect light
// still use the path estimator. The host excludes glass and backfaces.
fn resolve_emission(g: vec2u, covered: bool) -> vec2f {
  var rgb = vec3f(0.);
  var color = array<vec3f, 4>();
  var counts = vec4f(0.);
  for (var j = 0u; j < 16u; j++) {
    let tap = (vec2f(f32(j), WINDOW_ROWS[j]) + .5) / 16.;
    var light: vec3f;
    if (covered) {
      light = covered_emission(tap);
      if (light.x < 0.) { continue; }
    } else {
      let ray = project_camera(vec2f(g) + tap, vec2f(0.), false);
      light = visible_emission(ray[0], ray[1]);
      if (light.x < 0.) { return vec2f(0.); }
    }
    let q = select(0u, 1u, j >= 8u) + select(0u, 2u, WINDOW_ROWS[j] >= 8.);
    color[q] += light;
    counts[q] += 1.;
    rgb += light;
  }
  let taps = dot(counts, vec4f(1.));
  if (taps < 1.) { return vec2f(0.); }
  if (taps < 16.) {
    // A gap shows what the rest of its quarter does, or of the pixel.
    let mean = rgb / taps;
    rgb = vec3f(0.);
    for (var q = 0u; q < 4u; q++) {
      if (counts[q] > 0.) { color[q] *= 4. / counts[q]; } else { color[q] = 4. * mean; }
      rgb += color[q];
    }
  }
  let average = clamp(rgb * (P.env_zenith.w / 16.), vec3f(0.), vec3f(60000.));
  if (all(average == vec3f(0.))) { return vec2f(0., 1.); }
  if (F.flags.y == 2u) { return even_emission(average); }
  // Single-hue edges have a shared 2x2 footprint. Keep their diagonal
  // detail. Only use separate colour centroids when the channels disagree.
  let total = max(dot(rgb, vec3f(1.)), 1e-15);
  let energy = vec4f(dot(color[0], vec3f(1.)), dot(color[1], vec3f(1.)),
                     dot(color[2], vec3f(1.)), dot(color[3], vec3f(1.)));
  let x = color[1] + color[3];
  let y = color[2] + color[3];
  let dx = abs(x - rgb * ((energy.y + energy.w) / total));
  let dy = abs(y - rgb * ((energy.z + energy.w) / total));
  if (all(max(dx, dy) <= vec3f(total * 0.01))) {
    let high = max(max(energy.x, energy.y), max(energy.z, energy.w));
    let counts = vec4u(round(15. * energy / max(high, 1e-16)));
    let scale = 16. / max(dot(vec4f(counts), vec4f(1.)), 1.);
    let tint = min(average * scale, vec3f(60000.));
    let weights = counts.x | (counts.y << 4u) | (counts.z << 8u) | (counts.w << 12u);
    let rg = pack2x16float(tint.xy);
    let blue = pack2x16float(vec2f(0., tint.z)) | weights;
    return bitcast<vec2f>(vec2u(rg, blue) + 0x01000000u);
  }
  // Each channel has 5 bits per axis for its right/bottom half's share.
  // 28 makes quarters, halves and sevenths exact.
  let norm = 28. / max(rgb, vec3f(1e-15));
  let right = vec3u(round(x * norm));
  let lower = vec3u(round(y * norm));
  let index = right | (lower << vec3u(5u));
  let mass = index.r | (index.g << 10u) | (index.b << 20u);
  // A negative second word selects the per-channel layout in stroke_tap.
  // Both float words are biased into the finite normal range.
  let peak = max(max(average.r, average.g), average.b);
  let k = clamp(ceil(log2(peak)), -30., 30.);
  let amplitude = pack4x8unorm(vec4f(average * exp2(-k), 0.)) | (u32(k + 31.) << 24u);
  return bitcast<vec2f>(vec2u(amplitude + 0x00800000u, mass + 0x80800000u));
}

// Out of focus, light goes through the scaler: see metalfx-lens.wgsl.
fn out_of_focus(depth: f32) -> bool {
  return F.flags.y != 0u && spec_on(32768u) && P.cam_pos.w > 0. &&
      (depth <= 0. || blur_radius_pixels(max(depth, 1e-4)) * max(1., P.iris.w) >= .6);
}
fn through_blur(g: vec2u) -> bool {
  let met = gbuf[g.y * P.dims.x + g.x];
  return met.z > .5 && out_of_focus(met.w);
}

// Whether the light seen directly is very uneven around a blurred pixel, as in
// bright letters. One lens ray a pixel makes dots of it.
fn glow_is_dotted(g: vec2u) -> bool {
  var low = vec3f(1e30);
  var high = vec3f(0.);
  for (var k = 0u; k < 9u; k++) {
    let x = min(max(g.x + k % 3u, 1u) - 1u, P.dims.x - 1u);
    let y = min(max(g.y + k / 3u, 1u) - 1u, P.dims.y - 1u);
    let at = y * P.dims.x + x;
    let light = ebuf[at].xyz / max(accum[at].w, 1.);
    low = min(low, light);
    high = max(high, light);
  }
  return any(high - low > max(.7 * high, vec3f(FAINT_STEP / P.env_zenith.w)));
}
const LENS_TAPS: u32 = 4u;
// What surface() and path_core() make of a hit's own light, without the rest
// of its material. -1 for what is left to them.
fn glow_of(h: Hit, rd: vec3f) -> vec3f {
  let i = u32(h.tri);
  let mi = u32(tris[i].uv2m.z);
  let m = materials[mi].base;
  let flags = u32(m.policy.y);
  let tinted = (flags & 8u) != 0u && ((flags & 16u) != 0u || spec_on(33554432u));
  let facing = dot(flat_normal(h), rd);
  // Rays go on through the back of a single-sided face, dark or not.
  if (facing >= 0. && (flags & 4u) == 0u) { return vec3f(-1.); }
  if (looks_on() && any(looks_of(h.tri) != vec2u(0u))) { return vec3f(-1.); }
  if (all(m.emit.xyz <= vec3f(0.))) { return vec3f(0.); }
  if (tinted || m.layers.x > 0.) { return vec3f(-1.); }
  var light = emitter_light(i, mi, h.b);
  if (spec_on(524288u) && materials[mi].imported.physical3.w <= .5 && m.maps.y >= 0.) {
    let uv = tris[i].uv01.xy * (1. - h.b.x - h.b.y) + tris[i].uv01.zw * h.b.x + tris[i].uv2m.xy * h.b.y;
    light *= decode_srgb(map_texel(m.maps.y, select(uv, vec2f(uv.x, 1. - uv.y), (flags & 128u) != 0u)).rgb);
  }
  return light * (1. - m.spec.y * fresnel_dielectric(max(abs(facing), 1e-4), 1.5));
}
// That light through the whole lens, or -1 where only the full path can tell.
fn glow_through_lens(g: vec2u) -> vec3f {
  let turn = qmc_point(g.y * P.dims.x + g.x, 41u, P.dims.z);
  var sum = vec3f(0.);
  var taps = 0.;
  for (var j = 0u; j < LENS_TAPS; j++) {
    let film = fract(vec2f((f32(j) + .5) / f32(LENS_TAPS), f32(j) * .75487767) + turn);
    // Equal parts of the disk, a golden angle apart.
    let at = motion_iris_sample(vec2f((f32(j) + turn.y) / f32(LENS_TAPS), fract(f32(j) * .61803399 + turn.x)));
    if (at.z <= 0.) { continue; }
    let ray = project_camera(vec2f(g) + film, at.xy, true);
    let limit = min(camera_limit(ray[0], ray[1]), floor_t(ray[0], ray[1]));
    let h = primary_intersect_from(ray[0], ray[1], ray_epsilon(), limit);
    taps += 1.;
    if (h.tri < 0 || h.t >= limit) { continue; }
    if (spec_on(67108864u) && may_be_cut(u32(tris[u32(h.tri)].uv2m.z))) { return vec3f(-1.); }
    let light = glow_of(h, ray[1]);
    if (light.x < 0.) { return light; }
    sum += light;
  }
  return select(sum / max(taps, 1.), vec3f(-1.), taps == 0.);
}

// Resolving a pixel takes as long as tracing a few, and the pixels that need
// it lie scattered along edges. Collect those of a block first, so that no
// part of the GPU waits on pixels with nothing to do.
// Leaves the packed light in a pixel's third note, and in the fourth 0 where
// there was nothing to resolve, or whether the traced ray itself sees
// a way through (1: cannot tell, 2: to no light, 3: to a light).
var<workgroup> resolve_count: atomic<u32>;
var<workgroup> resolve_list: array<u32, 256>;
@compute @workgroup_size(16, 16)
fn fx_resolve(@builtin(global_invocation_id) g: vec3u, @builtin(local_invocation_index) lid: u32) {
  if (cap_mask == 0xffffffffu || !spec_on(536870912u)) { return; }
  if (lid == 0u) { atomicStore(&resolve_count, 0u); }
  workgroupBarrier();
  if (all(g.xy < P.dims.xy)) {
    if (!through_blur(g.xy) && emission_varies(g.xy)) { resolve_list[atomicAdd(&resolve_count, 1u)] = g.x | (g.y << 16u); }
    else { glow_write_resolved(g.y * P.dims.x + g.x, 0u); }
  }
  workgroupBarrier();
  if (lid >= atomicLoad(&resolve_count)) { return; }
  let pixel = vec2u(resolve_list[lid] & 0xffffu, resolve_list[lid] >> 16u);
  let covered = gather_covers(pixel);
  let pixel_idx = pixel.y * P.dims.x + pixel.x;
  let seen = metalfx_jitter(P.dims.z);
  var through: vec3f;
  if (covered) { through = covered_emission(seen); } else {
    let ray = project_camera(vec2f(pixel) + seen, vec2f(0.), false);
    through = visible_emission(ray[0], ray[1]);
  }
  glow_write_stroke(pixel_idx, bitcast<vec2u>(resolve_emission(pixel, covered)));
  glow_write_resolved(pixel_idx, select(select(2u, 3u, any(through > vec3f(0.))), 1u, through.x < 0.));
}

@compute @workgroup_size(8, 8)
fn fx_guides(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= P.dims.x || g.y >= P.dims.y) { return; }
  let i = g.y * P.dims.x + g.x;
  let pixel = vec2i(g.xy);
  let px = vec2f(g.xy) + 0.5 - F.misc.zw;
  // Match the color path's RNG consumption before camera_ray (pinhole guide ray).
  seed = pcg(i ^ pcg(P.dims.z * 9781u + 1u));
  let unused_jitter = rnd2();
  let saved_lens = P.cam_pos.w;
  // Use pinhole primary ray for deterministic sharp guide geometry (depth/motion).
  let dims = vec2f(f32(P.dims.x), f32(P.dims.y));
  let ndc_ray = (px / dims) * 2.0 - 1.0;
  let ortho = (P.opts.w & 1u) != 0u;
  var relative_origin = vec3f(0.);
  var ray1 = safe_normalize(P.cam_fwd.xyz + P.cam_right.xyz * ndc_ray.x * P.cam_right.w - P.cam_up.xyz * ndc_ray.y * P.cam_up.w);
  if (ortho) {
    relative_origin = P.cam_right.xyz * ndc_ray.x * P.cam_right.w - P.cam_up.xyz * ndc_ray.y * P.cam_up.w;
    ray1 = P.cam_fwd.xyz;
  }
  // Keep intersection rounding identical to project_camera, but carry the
  // unrounded relative offset separately for screen-space calculations.
  var ray0 = P.cam_pos.xyz + relative_origin;
  // Out of focus, the pinhole sees surfaces the colour never met. Follow the
  // ray of its first sample instead; metalfx-lens.wgsl averages what they find.
  let lens = F.flags.y != 0u && spec_on(32768u) && saved_lens > 0.0;
  if (lens) {
    cur_pixel_idx = i;
    let ray = camera_ray(px);
    ray0 = ray[0];
    ray1 = ray[1];
    relative_origin = ray0 - P.cam_pos.xyz;
  } else if (camera_clip_on()) {
    let shift = ray1 * max(0.0, camera_near() - dot(ray0 - P.cam_pos.xyz, P.cam_fwd.xyz)) / max(dot(ray1, P.cam_fwd.xyz), 1e-6);
    ray0 += shift;
    relative_origin += shift;
  }
  let tf = floor_t(ray0, ray1);
  let max_dist = min(camera_limit(ray0, ray1), tf);
  var ro_g = ray0;
  var min_g = ray_epsilon();
  var rem_g = max_dist;
  var traversed = 0.;
  var stochastic_coverage = false;
  var hit = Hit(BIG, -1, vec2f(0.0), 0u);
  var sf_hit: Surface;
  var found_hit = false;
  var seen = vec2u(0u);
  if (glow_notes_on()) { seen = glow_note_at(i); }
  let noted = glow_notes_on() && (seen.y & GLOW_CHANCE) == 0u;
  if (noted && seen.x != GLOW_NONE) { stochastic_coverage = (seen.y & GLOW_VEILED) != 0u; }
  for (var step = 0u; step < 16u; step++) {
    var h: Hit;
    if (step == 0u && noted) {
      // The tracer found it along this very ray.
      if (seen.x == GLOW_NONE) { break; }
      h = noted_hit(ro_g, ray1, seen & vec2u(GLOW_NONE, ~GLOW_MARKS));
    } else {
      h = primary_intersect_from(ro_g, ray1, min_g, rem_g);
    }
    if (h.tri < 0 || h.t >= rem_g) { break; }
    let sf = surface(ro_g, ray1, h);
    let front = dot(ray1, sf.ng) < 0.0;
    let skip_alpha = spec_on(67108864u) && sf.m.extra.z < 0.5;
    let skip_back = !front && (u32(sf.m.policy.y) & 4u) == 0u;
    if (spec_on(67108864u) && sf.m.extra.z > 0. && sf.m.extra.z < 0.999) {
      stochastic_coverage = true;
    }
    if (skip_alpha || skip_back) {
      min_g = coverage_minimum(sf.p, h.t);
      ro_g = sf.p;
      rem_g -= h.t;
      traversed += h.t;
      if (rem_g <= min_g) { break; }
      continue;
    }
    hit = h;
    sf_hit = sf;
    if (looks_on() && looks_of(h.tri).y != 0u) { sf_hit.m = look_plain(sf.m, sf.m.base.xyz, sf.m.base.xyz); }
    found_hit = true;
    break;
  }

  // Denoise premultiplied foreground over black on transparent layers.
  // A hidden studio backdrop would otherwise leak into every partial pixel.
  let backdrop_lin = decode_srgb(F.backdrop.xyz);
  let visible_sky = map_count() > 0u && world_row(1u).z > 0.5;
  var normal = vec3f(0.0, 1.0, 0.0);
  var diffuse = select(backdrop_lin, vec3f(0.82), visible_sky);
  var specular = vec3f(0.04);
  var roughness = 0.85;
  var depth = 0.0;
  var specular_distance = 0.0;
  var point = ray0 + ray1 * 1e5;
  var travel = 1e5;
  var is_flat_backdrop = false;
  var reactive_kind = 0u; // 0: diffuse, 1: emissive, 2: glass, 3: polished metal, 4: thin-film, 5: floor caustics
  var denoise_ignore = 0.0;

  var base_diffuse = vec3f(0.);
  if (found_hit) {
    let sf = sf_hit;
    point = sf.p;
    travel = traversed + hit.t;
    normal = sf.n;
    let m = sf.m;
    let tr = m.spec.w * (1.0 - m.base.w);
    diffuse = m.base.xyz * (1.0 - m.base.w) * (1.0 - tr);
    base_diffuse = diffuse;
    let emit_lum = dot(m.emit.xyz, vec3f(0.2126, 0.7152, 0.0722));
    if (emit_lum > 0.01) {
      // Carry bounded emissive screen/artwork color in the diffuse guide so
      // MetalFX preserves crisp textured screen detail while still denoising
      // glossy or clearcoated reflections over that surface.
      diffuse = max(diffuse, clamp(m.emit.xyz, vec3f(0.0), vec3f(1.0)));
    }
    // Keep transmissive glass albedo near its optical throughput (m.base.xyz)
    // instead of dielectric F0 (0.04) so MetalFX albedo demodulation does not
    // amplify refracted radiance and noise by 25x.
    specular = max(mix(fresnel_base(m, 1.0), m.base.xyz, tr), vec3f(0.04 * m.spec.y));
    roughness = m.spec.x;
    if (m.spec.y > 0.3 && m.spec.z < roughness) {
      roughness = mix(roughness, m.spec.z, m.spec.y * 0.5);
    }
    // Only exempt purely unlit or matte non-reflective emissives from denoising.
    // Glossy/clearcoated emissive screens (monitors, laptops) carry strong
    // Monte Carlo reflection variance at oblique angles and must stay denoised.
    let unlit = (u32(m.policy.y) & 8u) != 0u;
    let reflective_emissive = !unlit && (m.spec.y > 0.05 || m.base.w > 0.2 || roughness < 0.5);
    if (emit_lum > 0.05 && (unlit || (m.maps.y >= 0.0 && !reflective_emissive))) {
      denoise_ignore = clamp(emit_lum * 2.0, 0.0, 0.90);
      reactive_kind = 1u;
    }
    // Keep smooth primary surface guides on glass so MetalFX's spatial/temporal
    // edge-stopping filter stays continuous across curved lenses, while still
    // tracing the secondary specular/refracted hit distance for parallax.
    let n = select(sf.n, -sf.n, dot(sf.n, ray1) > 0.0);
    var direction = reflect(ray1, n);
    if (tr > 0.5) {
      reactive_kind = 2u;
      // In Instant Neural mode, smooth glass refracts noisy diffuse/glossy
      // surfaces behind the lens; give MetalFX a modest roughness floor so it
      // denoises refracted diffuse shading while preserving crisp edges.
      if (F.flags.y != 0u) { roughness = max(roughness, 0.25); }
      let eta = select(m.extra.x, 1.0 / m.extra.x, dot(sf.ng, ray1) < 0.0);
      let transmitted = refract(ray1, n, eta);
      if (dot(transmitted, transmitted) > 0.5) {
        direction = transmitted;
        if (m.spec.x < 0.075) {
          var ro2 = point + direction * ray_epsilon();
          var rd2 = direction;
          var total_dist = 0.0;
          for (var step = 0u; step < 3u; step++) {
            let h2 = secondary_intersect(ro2, rd2, BIG);
            let tf2 = floor_t(ro2, rd2);
            if (tf2 < h2.t) {
              specular_distance = min(total_dist + tf2, 60000.0);
              break;
            }
            if (h2.tri < 0) { break; }
            total_dist += h2.t;
            let sf2 = surface(ro2, rd2, h2);
            let tr2 = sf2.m.spec.w * (1.0 - sf2.m.base.w);
            if (tr2 > 0.5 && sf2.m.spec.x < 0.075) {
              let f2 = dot(rd2, sf2.ng) < 0.0;
              let n2 = select(-sf2.n, sf2.n, f2);
              let e2 = select(sf2.m.extra.x, 1.0 / sf2.m.extra.x, f2);
              let r2 = refract(rd2, n2, e2);
              if (dot(r2, r2) > 0.5) { rd2 = r2; ro2 = sf2.p + rd2 * ray_epsilon(); continue; }
            }
            specular_distance = min(total_dist, 60000.0);
            break;
          }
        }
      }
    } else if (m.base.w > 0.5 && m.spec.x < 0.15) {
      reactive_kind = 3u;
    }
    if (specular_distance == 0.0 && (roughness < select(0.55, 0.1, F.flags.y != 0u) || tr > 0.5 || m.spec.y > 0.1)) {
      let ng_front = select(sf.ng, -sf.ng, dot(sf.ng, ray1) > 0.0);
      let origin = point + select(ng_front, direction, tr > 0.5) * ray_epsilon();
      let secondary = secondary_intersect(origin, direction, BIG);
      let secondary_distance = min(secondary.t, floor_t(origin, direction));
      if (secondary_distance < BIG) { specular_distance = min(secondary_distance, 60000.0); }
    }
    if (m.layers.y > 0.0 && reactive_kind == 0u) { reactive_kind = 4u; }
  } else if (tf < BIG) {
    point = ray0 + ray1 * tf;
    travel = tf;
    diffuse = backdrop_lin;
    reactive_kind = 5u;
  } else if (!visible_sky) {
    is_flat_backdrop = true;
  }
  if (dot(normal, ray1) > 0.0) { normal = -normal; }
  // Retain the camera-relative ray for depth and reprojection. Adding the
  // city origin and subtracting it again loses subpixel motion.
  let relative_hit = relative_origin + ray1 * travel;
  let viewz = dot(relative_hit, P.cam_fwd.xyz);
  let near = F.misc.x;
  let far = F.misc.y;
  // Reversed-Z depth (1.0 at near, 0.0 at far) keeps full 23-bit mantissa
  // precision across distant product surfaces so MetalFX never sees depth steps.
  let persp_z = near * (far - max(viewz, near)) / ((far - near) * max(viewz, near));
  let ortho_z = (far - viewz) / (far - near);
  depth = select(clamp(select(persp_z, ortho_z, ortho), 0.0, 1.0), 0.0, is_flat_backdrop);

  // An open lens mixes the ground and blurred objects into the sky next to
  // them. MetalFX leaves a pixel at depth zero alone and keeps more noise
  // where a surface turns away, so that mix flickered in a band of specks.
  if (saved_lens > 0.0 && !found_hit && tf >= BIG) {
    depth = max(depth, 1e-6);
    normal = -ray1;
  }

  var obj_disp = vec3f(0.0);
  var motion = vec2f(0.0);
  if (!is_flat_backdrop) {
    if (found_hit) { obj_disp = previous_displacement(hit.inst, relative_hit); }
    var v = F.cam_delta.xyz + relative_hit + obj_disp;
    if (!found_hit && tf >= BIG && !ortho) {
      // A visible panorama follows direction only, never camera translation.
      let sc = bitcast<vec2f>(F.flags.zw);
      v = vec3f(ray1.x * sc.y + ray1.z * sc.x, ray1.y, ray1.z * sc.y - ray1.x * sc.x);
    }
    let z = dot(v, F.previous_fwd.xyz);
    if (z > 1e-4 && (!ortho || found_hit || tf < BIG)) {
      let scale = select(z, 1.0, ortho);
      let ndc = vec2f(
        dot(v, F.previous_right.xyz) / (scale * F.previous_right.w),
        -dot(v, F.previous_up.xyz) / (scale * F.previous_up.w),
      );
      motion = (ndc * 0.5 + 0.5) * vec2f(P.dims.xy) - px;
      if (lens) {
        // Where the lens put it is no motion: compare two pinhole pictures.
        let now = select(relative_hit, ray1, !found_hit && tf >= BIG);
        let now_scale = select(max(dot(now, P.cam_fwd.xyz), 1e-6), 1.0, ortho);
        let now_ndc = vec2f(
          dot(now, P.cam_right.xyz) / (now_scale * P.cam_right.w),
          -dot(now, P.cam_up.xyz) / (now_scale * P.cam_up.w),
        );
        motion = (ndc - now_ndc) * 0.5 * vec2f(P.dims.xy);
      }
    }
  }
  if (glow_on() && found_hit && (reactive_kind == 0u || reactive_kind == 3u) && denoise_ignore == 0.) {
    var level = smooth_normal(hit);
    if (dot(level, ray1) > 0.) { level = -level; }
    if (dot(level, normal) < .99999) {
      let want_lamp_motion = F.flags.y != 0u && !ortho && roughness < 0.36
          && dot(motion, motion) > 2.25 && dot(obj_disp, obj_disp) < 1e-10;
      let gd = glow_detail(point, normal, level, -ray1, sf_hit.m, g.xy, want_lamp_motion);
      // Keep static wet-road albedo modulation bounded so per-8x8-tile learned
      // emissive shares never strobe MetalFX's specular demodulation, while
      // leaving moving car bodies at full detail.
      let gd_gain = select(gd.x, clamp(gd.x, 0.25, 3.0), dot(obj_disp, obj_disp) < 1e-10);
      specular *= gd_gain;
      diffuse *= gd_gain;
      if (want_lamp_motion && gd.y > 0.0) {
        let v_refl = F.cam_delta.xyz + relative_origin + ray1 * (travel + gd.y);
        let z_refl = dot(v_refl, F.previous_fwd.xyz);
        if (z_refl > 1e-4) {
          let ndc_refl = vec2f(
            dot(v_refl, F.previous_right.xyz) / (z_refl * F.previous_right.w),
            -dot(v_refl, F.previous_up.xyz) / (z_refl * F.previous_up.w),
          );
          let motion_refl = (ndc_refl * 0.5 + 0.5) * vec2f(P.dims.xy) - px;
          let parallax = length(motion - motion_refl);
          let glossy = smoothstep(0.36, 0.14, roughness);
          let diff_guard = 1.0 - smoothstep(0.10, 0.30, dot(base_diffuse, vec3f(0.2126, 0.7152, 0.0722)));
          let blend = clamp(glossy * diff_guard * smoothstep(1.0, 5.0, parallax) * smoothstep(0.14, 0.55, gd.z) * 0.90, 0.0, 0.90);
          motion = mix(motion, motion_refl, blend);
        }
      }
    }
  }
  // Keep reactive subtle on surfaces with exact per-object/camera motion vectors
  // so MetalFX accumulates full temporal history instead of passing through raw
  // single-frame noise; reserve stronger reactivity for emissives, caustics,
  // and dynamic moving reflections over static wet surfaces.
  // Legacy Live mode (F.flags.y == 0u) keeps neutral zero masks so MetalFX's
  // async pipeline optimization matches waited/queued invariance gates.
  let motion_mag = length(motion);
  var reactive = 0.0;
  if (F.flags.y != 0u) {
    if (reactive_kind == 1u) {
      reactive = clamp(0.12 + motion_mag * 0.04, 0.12, 0.45);
    } else if (reactive_kind == 2u) {
      reactive = clamp(0.02 + motion_mag * 0.01, 0.02, 0.12);
    } else if (reactive_kind == 3u) {
      reactive = clamp(0.01 + motion_mag * 0.01, 0.01, 0.10);
    } else if (reactive_kind == 4u) {
      reactive = clamp(0.02 + motion_mag * 0.01, 0.02, 0.12);
    } else if (reactive_kind == 5u) {
      let base_floor = select(0.02, 0.06, P.caustic.z > 0.5);
      reactive = clamp(base_floor + motion_mag * 0.015, base_floor, 0.18);
    }
    if (found_hit && dot(obj_disp, obj_disp) > 1e-4 && (roughness < 0.35 || sf_hit.m.spec.y > 0.1)) {
      reactive = max(reactive, clamp(0.08 + length(obj_disp) * 0.06, 0.08, 0.25));
    }
  } else {
    denoise_ignore = 0.0;
  }

  let a = accum[i];
  let b = bgsum[i];
  let n_s = max(a.w, 1.0);
  let coverage = max(a.w - b.w, 0.0) / n_s;
  var shade = 1.0;
  if (b.w > 0.0 && P.backdrop.w > 0.) {
    shade = dot(b.xyz / b.w, vec3f(1.0)) / max(dot(P.backdrop.xyz, vec3f(1.0)), 1e-6);
  }
  // A complete linear image in unified neutral()-preimage HDR space when an
  // opaque studio backdrop is active in Instant Neural mode, so MetalFX
  // upscales silhouettes without any low-resolution coverage seam while
  // preserving the exact display backdrop color.
  let bg_target = decode_srgb(clamp(F.backdrop.xyz * min(shade, 1.), vec3f(0.0), vec3f(1.0)));
  let bg_linear = select(bg_target, inv_neutral(bg_target), F.backdrop.w >= 0.5 && F.flags.y != 0u);
  // The host marks only simple opaque scenes (capability bits 1..12
  // clear). Fold away the extra ray queries in other specializations.
  var stroke = vec2f(0.);
  if (mode() == 2u && (cap_mask & 0x1ffeu) == 0u && ebuf[i].w < 0. && F.backdrop.w >= 0.5) {
    // surface() reuses maps for specular tint. Only the source material
    // still carries the emission texture index.
    if (!found_hit || all(sf_hit.m.emit.xyz <= vec3f(0.)) || simple_emitter(tri_material(hit.tri))) {
      var radius = 0.;
      if (F.flags.y == 2u && found_hit && stroke_matte(tri_material(hit.tri))) {
        radius = .25 * hit.t * P.cam_up.w / f32(P.dims.y);
      }
      var guide = vec3f(-1.);
      stroke = stroke_coverage(g.xy, point, normal, radius, &guide);
      if (guide.x >= 0.) {
        diffuse = guide;
        denoise_ignore = 0.;
        reactive = 0.;
      }
    }
  }
  var skip_direct = stroke.y > 0.;
  if (cap_mask != 0xffffffffu && spec_on(536870912u) && P.counts.z == 1u && F.backdrop.w >= 0.5
      && (!spec_on(67108864u) || traversed == 0. || found_hit)) {
    var on_emitter = found_hit && can_resolve_emitter(u32(tris[u32(hit.tri)].uv2m.z));
    let resolved = glow_resolved_at(i);
    if (resolved != 0u) {
      // The jittered guide uses a hard threshold. If a path can see
      // through its foreground, verify the entire ray before replacing
      // the stochastic emission, including when that path sampled zero.
      var eligible = true;
      if (stochastic_coverage || traversed > 0.) {
        eligible = resolved != 1u;
        on_emitter = resolved == 3u;
      }
      if (eligible) { stroke = bitcast<vec2f>(glow_stroke_at(i)); }
    } else if (on_emitter) {
      stroke = even_emission(ebuf[i].xyz * (P.env_zenith.w / max(accum[i].w, 1.)));
    }
    if (on_emitter && any(stroke != vec2f(0.))) {
      denoise_ignore = 0.;
      reactive = 0.;
      diffuse = base_diffuse;
      skip_direct = true;
    }
  }
  var emission = ebuf[i].xyz;
  if (out_of_focus(viewz)) {
    // The strokes are drawn as sharp as through a pinhole.
    skip_direct = false;
    if (mode() == 2u && glow_is_dotted(g.xy)) {
      let light = glow_through_lens(g.xy);
      if (light.x >= 0.) {
        emission = light * n_s;
        if (found_hit && any(sf_hit.m.emit.xyz > vec3f(0.))) {
          diffuse = max(base_diffuse, min(light, vec3f(1.)));
        }
      }
    }
    stroke = vec2f(0.);
    denoise_ignore = 0.;
  }
  // Demodulate sharp direct-shadow edges (sun, spots, small lamps) through
  // MetalFX's diffuse albedo guide on multi-sample exports (n_s >= 4) so
  // crisp foliage/architectural shadows survive spatial denoising without
  // leaking Monte Carlo noise.
  if (mode() == 2u && F.flags.y != 0u && found_hit && !skip_direct && n_s >= 3.5 && roughness >= 0.35 && ebuf[i].w >= 0.0) {
    let shadow_vis = clamp(ebuf[i].w / n_s, 0.0, 1.0);
    diffuse *= mix(0.38, 1.0, shadow_vis);
  }
  if (skip_direct) { emission = vec3f(0.); }
  let color = (a.xyz + emission) / n_s * P.env_zenith.w + bg_linear * (1.0 - coverage);
  // Pack reactive into diffuse.w, denoise_ignore into specular.w, specular_distance into normal.w.
  // metalfx-lens.wgsl adds the light left out here where it needs filtering.
  let whole = select(1.0, 0.0, lens && skip_direct);
  textureStore(fx_color, pixel, vec4f(min(max(color, vec3f(0.0)), vec3f(60000.0)), whole));
  textureStore(fx_depth, pixel, vec4f(depth));
  textureStore(fx_motion, pixel, vec4f(motion, 0.0, 0.0));
  textureStore(fx_diffuse, pixel, vec4f(diffuse, reactive));
  textureStore(fx_specular, pixel, vec4f(specular, denoise_ignore));
  // Preserve fine metallic normal-map micro-detail (e.g. bead-blasted aluminum)
  // in MetalFX's bilateral normal guide without blowing up normal-mapped wet
  // asphalt/dielectrics (which keep their true unboosted shading normal).
  var guide_normal = normal;
  if (found_hit && F.flags.y != 0u && sf_hit.m.base.w > 0.5) {
    var base_n = smooth_normal(hit);
    if (dot(base_n, ray1) > 0.) { base_n = -base_n; }
    let dn = normal - base_n;
    let dn2 = dot(dn, dn);
    if (dn2 > 1e-6 && dn2 < 0.02) {
      guide_normal = safe_normalize(base_n + dn * 3.0);
    }
  }
  textureStore(fx_normal, pixel, vec4f(guide_normal, specular_distance));
  var guide_roughness = roughness;
  if (found_hit && F.flags.y != 0u && spec_on(32768u) && saved_lens > 0.0) {
    let dof_blur = blur_radius_pixels(max(viewz, 1e-4)) * max(1.0, P.iris.w);
    guide_roughness = max(guide_roughness, smoothstep(1.5, 8.0, dof_blur) * 0.35);
  }
  textureStore(fx_roughness, pixel, vec4f(guide_roughness));
  textureStore(fx_mask, pixel, vec4f(coverage, stroke.x, gbuf[i].z, stroke.y));
}
