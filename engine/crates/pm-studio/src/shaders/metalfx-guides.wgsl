// Native-only inputs to MTLFXTemporalDenoisedScaler. Appended to the common
// tracer so geometry, material maps and first-hit normals use the same code.
// Supports exact per-object + camera motion vectors, specular/refraction guide
// propagation, reactive mask (diffuse.w), and denoise-strength mask (specular.w).
struct FX {
  previous_pos: vec4f,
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

// A foreground occluder may cover the jittered ray but leave the
// emitter visible within this pixel. Include the adjacent light samples.
fn nearby_light(g: vec2u) -> bool {
  let stride = P.dims.x;
  let x0 = max(1u,g.x) - 1u;
  let x1 = min(stride - 1u,g.x + 1u);
  let y0 = (max(1u,g.y) - 1u) * stride;
  let y1 = min(P.dims.y - 1u,g.y + 1u) * stride;
  let y = g.y * stride;
  let top = max(ebuf[y0+x0].xyz,max(ebuf[y0+g.x].xyz,ebuf[y0+x1].xyz));
  let bottom = max(ebuf[y1+x0].xyz,max(ebuf[y1+g.x].xyz,ebuf[y1+x1].xyz));
  let side = max(ebuf[y+x0].xyz,ebuf[y+x1].xyz);
  return any(max(side,max(top,bottom)) > vec3f(0.));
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

// Only primary emission is replaced. Reflections and indirect light
// still use the path estimator. The host excludes glass and backfaces.
fn resolve_emission(g: vec2u) -> vec2f {
  var rgb = vec3f(0.);
  var color = array<vec3f, 4>();
  for (var j = 0u; j < 16u; j++) {
    let px = vec2f(g) + (vec2f(f32(j), WINDOW_ROWS[j]) + 0.5) / 16.;
    let ray = project_camera(px, vec2f(0.), false);
    let light = visible_emission(ray[0], ray[1]);
    if (light.x < 0.) { return vec2f(0.); }
    rgb += light;
    let q = select(0u, 1u, j >= 8u) + select(0u, 2u, WINDOW_ROWS[j] >= 8.);
    color[q] += light;
  }
  let average = clamp(rgb * (P.env_zenith.w / 16.), vec3f(0.), vec3f(60000.));
  if (all(average == vec3f(0.))) { return vec2f(0., 1.); }
  if (F.flags.y == 2u) {
    let rg = pack2x16float(average.xy);
    let blue = pack2x16float(vec2f(0., average.z)) | 0x4444u;
    return bitcast<vec2f>(vec2u(rg, blue) + 0x01000000u);
  }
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
  if (camera_clip_on()) {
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
  for (var step = 0u; step < 16u; step++) {
    let h = primary_intersect_from(ro_g, ray1, min_g, rem_g);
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
    if (specular_distance == 0.0 && (roughness < 0.55 || tr > 0.5 || m.spec.y > 0.1)) {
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

  var motion = vec2f(0.0);
  if (!is_flat_backdrop) {
    var v = (P.cam_pos.xyz - F.previous_pos.xyz) + relative_hit;
    if (found_hit) { v += previous_displacement(hit.inst, relative_hit); }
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
    }
  }
  // Keep reactive subtle on surfaces with exact per-object/camera motion vectors
  // so MetalFX accumulates full temporal history instead of passing through raw
  // single-frame noise; reserve stronger reactivity for emissives and caustics.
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
    // The jittered guide uses a hard threshold. If a path can see
    // through its foreground, verify the entire ray before replacing
    // the stochastic emission, including when that path sampled zero.
    var eligible = true;
    if (stochastic_coverage || traversed > 0.) {
      let through = visible_emission(ray0, ray1);
      eligible = through.x >= 0.;
      on_emitter = any(through > vec3f(0.));
    }
    if (eligible && (on_emitter || nearby_light(g.xy))) { stroke = resolve_emission(g.xy); }
    if (on_emitter && any(stroke != vec2f(0.))) {
      denoise_ignore = 0.;
      reactive = 0.;
      diffuse = base_diffuse;
      skip_direct = true;
    }
  }
  let emission = select(ebuf[i].xyz, vec3f(0.), skip_direct);
  let color = (a.xyz + emission) / n_s * P.env_zenith.w + bg_linear * (1.0 - coverage);
  // Pack reactive into diffuse.w, denoise_ignore into specular.w, specular_distance into normal.w.
  textureStore(fx_color, pixel, vec4f(min(max(color, vec3f(0.0)), vec3f(60000.0)), 1.0));
  textureStore(fx_depth, pixel, vec4f(depth));
  textureStore(fx_motion, pixel, vec4f(motion, 0.0, 0.0));
  textureStore(fx_diffuse, pixel, vec4f(diffuse, reactive));
  textureStore(fx_specular, pixel, vec4f(specular, denoise_ignore));
  textureStore(fx_normal, pixel, vec4f(normal, specular_distance));
  textureStore(fx_roughness, pixel, vec4f(roughness));
  textureStore(fx_mask, pixel, vec4f(coverage, stroke.x, gbuf[i].z, stroke.y));
}
