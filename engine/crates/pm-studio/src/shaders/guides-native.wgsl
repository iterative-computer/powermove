enable wgpu_ray_query;

struct Params {
  cam_pos: vec4f,
  cam_fwd: vec4f,
  cam_right: vec4f,
  cam_up: vec4f,
  backdrop: vec4f,
  env_zenith: vec4f,
  env_horizon: vec4f,
  dims: vec4u,
  counts: vec4u,
  opts: vec4u,
  ground: vec4f,
  caustic: vec4f,
  bounds: vec4f,
  iris: vec4f,
  ambient: vec4f,
}

struct Tri {
  n0: vec4f, n1: vec4f, n2: vec4f,
  uv01: vec4f, uv2m: vec4f, tangent: vec4f,
  uv01_secondary: vec4f, uv2_secondary: vec4f, tangent_secondary: vec4f,
}
struct Material {
  base: vec4f, spec: vec4f, emit: vec4f, extra: vec4f,
  maps: vec4f, layers: vec4f, policy: vec4f, maps2: vec4f,
}
struct Imported {
  specular_color: vec4f, sheen_color: vec4f, volume: vec4f,
  physical: vec4f, physical2: vec4f, physical3: vec4f,
}
struct TextureMap { info: vec4f, u: vec4f, v: vec4f }
struct MaterialRecord {
  base: Material,
  imported: Imported,
  physical_maps: array<TextureMap, 18>,
}

@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read> tris: array<Tri>;
@group(0) @binding(3) var<storage, read> materials: array<MaterialRecord>;
@group(0) @binding(4) var<storage, read> sdata: array<vec4f>;
@group(0) @binding(5) var maps: texture_2d_array<f32>;
@group(0) @binding(6) var map_samp: sampler;
@group(0) @binding(7) var<storage, read_write> accum: array<vec4f>;
@group(0) @binding(8) var<storage, read_write> bgsum: array<vec4f>;
@group(0) @binding(9) var<storage, read_write> gbuf: array<vec4f>;
@group(0) @binding(10) var<storage, read_write> ebuf: array<vec4f>;
@group(0) @binding(11) var<storage, read> pos: array<vec4f>;
@group(1) @binding(0) var tlas: acceleration_structure;

const PI: f32 = 3.14159265;
const BIG: f32 = 1e30;
const LEGACY_EPS: f32 = 0.004;

fn pcg(v: u32) -> u32 {
  let s = v * 747796405u + 2891336453u;
  let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
  return (w >> 22u) ^ w;
}

fn safe_normalize(v: vec3f) -> vec3f {
  let scale = max(max(abs(v.x), abs(v.y)), abs(v.z));
  if (any(v != v) || scale == 0.0 || scale > BIG) { return vec3f(0.0); }
  return normalize(v / scale);
}

fn decode_srgb(c: vec3f) -> vec3f {
  return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}

fn fresnel_dielectric(cosi: f32, eta: f32) -> f32 {
  let s2 = (1.0 - cosi * cosi) / (eta * eta);
  if (s2 >= 1.0) { return 1.0; }
  let ct = sqrt(1.0 - s2);
  let rs = (cosi - eta * ct) / (cosi + eta * ct);
  let rp = (eta * cosi - ct) / (eta * cosi + ct);
  return 0.5 * (rs * rs + rp * rp);
}

// Keep both guide tiers on the same lens and clipping planes as camera_ray.
fn guide_ray(idx: u32, k: u32, pixel: vec2f, has_film: bool) -> array<vec3f, 2> {
  let su = film_sample(idx, k);
  let jitter = select(su, vec2f(0.5) + vec2f(film_offset(su.x), film_offset(su.y)), has_film);
  var aperture = vec2f(0.);
  if (P.cam_pos.w > 0.) { aperture = lens_aperture(idx, k); }
  return project_camera(pixel + jitter, aperture, P.cam_pos.w > 0.);
}

fn normal_to_world(i: u32, n: vec3f) -> vec3f {
  let o = 4u * P.counts.x + 9u * i + 3u;
  return safe_normalize(vec3f(dot(sdata[o].xyz, n), dot(sdata[o + 1u].xyz, n), dot(sdata[o + 2u].xyz, n)));
}

fn floor_t(ro: vec3f, rd: vec3f) -> f32 {
  let y = ro.y - P.ground.w;
  if (P.backdrop.w <= 0.0 || rd.y >= -1e-6 || y <= 0.0) { return BIG; }
  return -y / rd.y;
}

struct Hit { t: f32, tri: i32, b: vec2f, inst: u32 }

fn trace_primary(ro: vec3f, rd: vec3f) -> Hit {
  let far = camera_limit(ro, rd);
  let h = Hit(far, -1, vec2f(0.0), 0u);
  if (far <= ray_epsilon()) { return h; }
  if (arrayLength(&pos) < 3u || P.opts.z == 0u) { return h; }
  var rq: ray_query;
  rayQueryInitialize(&rq, tlas, RayDesc(RAY_FLAG_FORCE_OPAQUE, 3u, ray_epsilon(), far, ro, rd));
  rayQueryProceed(&rq);
  let x = rayQueryGetCommittedIntersection(&rq);
  if (x.kind != RAY_QUERY_INTERSECTION_TRIANGLE) { return h; }
  return Hit(x.t, i32(x.primitive_index + x.instance_custom_data), x.barycentrics, x.instance_index);
}

// The nearest thing that ends a ray from the camera: one passes the back of a
// one-sided surface, as in trace.wgsl. Its distance, or nothing's.
fn trace_solid(ro: vec3f, rd: vec3f) -> f32 {
  var start = ro;
  var gone = 0.;
  for (var i = 0; i < 8; i++) {
    let hit = trace_primary(start, rd);
    if (hit.tri < 0) { return BIG; }
    let tri = u32(hit.tri);
    if ((u32(materials[u32(tris[tri].uv2m.z)].base.policy.y) & 4u) != 0u) { return gone + hit.t; }
    let p0 = pos[3u * tri].xyz;
    if (dot(rd, normal_to_world(hit.inst, cross(pos[3u * tri + 1u].xyz - p0, pos[3u * tri + 2u].xyz - p0))) < 0.) { return gone + hit.t; }
    gone += hit.t;
    start = ro + rd * gone;
  }
  return BIG;
}

struct GuideSurface {
  albedo: vec3f, normal: vec3f, emission: vec3f, blurred: vec3f, object: u32,
}

// Both sampling tiers must see the same material, even when a tiny
// feature is first hit during refinement.
fn guide_surface(hit: Hit, rd: vec3f, blur: f32) -> GuideSurface {
  let tri_i = u32(hit.tri);
  let inst = hit.inst;
  let bw = 1.0 - hit.b.x - hit.b.y;
  let p0 = pos[3u * tri_i].xyz;
  let ng = normal_to_world(inst, cross(pos[3u * tri_i + 1u].xyz - p0, pos[3u * tri_i + 2u].xyz - p0));
  let t = tris[tri_i];
  let offset = 4u * P.counts.x + 9u * inst;
  let flags = u32(max(sdata[offset + 4u].w, 0.));
  let layer = flags >> 1u;
  let obj = select(u32(t.uv2m.w) + 1u, layer, layer > 0u);
  var n = normal_to_world(inst, t.n0.xyz * bw + t.n1.xyz * hit.b.x + t.n2.xyz * hit.b.y);
  if (dot(n, n) < 0.5) { n = ng; }
  if (dot(n, ng) < 0.0) { n = -n; }
  let front = dot(rd, ng) < 0.0;

  let uv = t.uv01.xy * bw + t.uv01.zw * hit.b.x + t.uv2m.xy * hit.b.y;
  let mi = u32(t.uv2m.z);
  let m = materials[mi].base;
  let map_uv = select(uv, vec2f(uv.x, 1.0 - uv.y), (u32(m.policy.y) & 128u) != 0u);
  // Match the tangent frame and UV origin used by surface() in trace.wgsl.
  // Imported physical maps use the inline path and never enter this pass.
  if (m.maps.w >= 0.) {
    let v = t.tangent.xyz;
    let x = sdata[offset+6u].xyz;
    let y = sdata[offset+7u].xyz;
    let z = sdata[offset+8u].xyz;
    let tangent = vec3f(dot(x, v), dot(y, v), dot(z, v));
    if (dot(tangent, tangent) > 0.) {
      let tex = textureSampleLevel(maps, map_samp, fract(map_uv), i32(m.maps.w), 0.).xyz * 2. - 1.;
      let tn = vec3f(tex.xy * m.maps2.w, tex.z);
      let tg = safe_normalize(tangent - n * dot(n, tangent));
      let handed = select(t.tangent.w, -t.tangent.w, dot(x, cross(y, z)) < 0.);
      let bt = cross(n, tg) * handed;
      let mapped = safe_normalize(tg * tn.x + bt * tn.y + n * tn.z);
      if (dot(mapped, ng) > 0.) { n = mapped; }
    }
  }
  if (m.layers.w > 0.) { n = droplets(n, uv, m.layers.w); }
  if (dot(n, -rd) * select(-1., 1., front) <= 0.) { n = ng; }
  n = select(-n, n, front);
  var base = m.base.xyz;
  if (m.maps.x >= 0.0) {
    base *= decode_srgb(textureSampleLevel(maps, map_samp, fract(map_uv), i32(m.maps.x), 0.0).rgb);
  }
  var emit = m.emit.xyz;
  if (m.maps.y >= 0.0) {
    emit *= decode_srgb(textureSampleLevel(maps, map_samp, fract(map_uv), i32(m.maps.y), 0.0).rgb);
  }
  if ((flags & 1u) != 0u) {
    let tint = vec3f(sdata[offset+6u].w, sdata[offset+7u].w, sdata[offset+8u].w);
    base *= tint;
    if ((u32(m.policy.y) & 8u) != 0u) { emit *= tint; }
  }
  var emitted = vec3f(0.);
  var blurred = vec3f(0.);
  if (any(emit > vec3f(0.0)) && (front || (u32(m.policy.y) & 4u) != 0u)) {
    let nv = max(dot(n, -rd), 1e-4);
    emitted = emit * (1.0 - m.spec.y * fresnel_dielectric(nv, 1.5));
    let filtered = smoothstep(0.7, 1.8, blur);
    blurred = emitted * filtered;
    base = mix(base, vec3f(1.0), filtered);
  }
  return GuideSurface(base, n, emitted, blurred, obj);
}

const LUMA = vec3f(0.2126, 0.7152, 0.0722);
// Draw only the light seen directly, for a film whose tracer kept all else.
override light_only = false;
// Count only how much of each pixel an outline covers, for a film whose tracer
// kept all else, out of focus.
override cover_only = false;
// The colour of the surfaces in a pixel, for surface_colour() in oidn-pack.wgsl.
// Bits that make an ordinary number.
fn pack_colour(c: vec3f) -> f32 {
  let q = vec3u(round(sqrt(clamp(c, vec3f(0.), vec3f(1.))) * vec3f(1023., 1023., 511.)));
  return bitcast<f32>(0x40000000u | (q.x << 19u) | (q.y << 9u) | q.z);
}
const RIM_COUNT = 256u;
const OUTLINE_COUNT = 128u;

var<workgroup> wg_obj_min: atomic<u32>;
var<workgroup> wg_obj_max: atomic<u32>;
var<workgroup> wg_obj_mixed: atomic<u32>;
// Whether rays of the tile met something, passed it by, and met it out of focus.
var<workgroup> wg_outline: atomic<u32>;

@compute @workgroup_size(8, 8)
fn guides_native(
  @builtin(global_invocation_id) gid: vec3u,
  @builtin(local_invocation_index) lidx: u32,
) {
  let w = P.dims.x;
  let h = P.dims.y;
  let in_bounds = gid.x < w && gid.y < h;
  if (lidx == 0u) {
    atomicStore(&wg_obj_min, 0xffffffffu);
    atomicStore(&wg_obj_max, 0u);
    atomicStore(&wg_obj_mixed, 0u);
    atomicStore(&wg_outline, 0u);
  }
  workgroupBarrier();

  let idx = select(0u, gid.y * w + gid.x, in_bounds);
  let max_count = max(P.dims.w, 16u);
  let edge_count = min(max_count, 32u);
  let tex_count = min(max_count, 24u);
  let has_film = arrayLength(&ebuf) >= 2u * w * h + 256u;

  var albedo_sum = vec3f(0.0);
  var normal_sum = vec3f(0.0);
  var emit_sum = vec3f(0.0);
  var defocused_emit = vec3f(0.0);
  var hits = 0.0;
  // How blurred the nearest surface is. Below nothing where no ray meets any, which
  // the tracer's may have: cover_empty() then goes by what is around.
  var lens_blur = -1e-3;
  var shallowest = BIG;
  var first_obj = 0u;
  var first_n = vec3f(0.0);
  var albedo_min = vec3f(1e9);
  var albedo_max = vec3f(-1e9);
  var emit_min = vec3f(1e9);
  var emit_max = vec3f(-1e9);
  var normal_min_dot = 1.0;
  var obj_mixed = false;
  var taken = 0u;
  var nearest = BIG;

  // Phase 1: 8 stratified Blackman-Harris + DoF rays for every in-bounds pixel.
  let init_count = min(8u, max_count);
  if (in_bounds) {
    for (var k = 0u; k < init_count; k++) {
      let ray = guide_ray(idx, k, vec2f(gid.xy), has_film);
      let ro = ray[0];
      let rd = ray[1];
      let hit = trace_primary(ro, rd);
      let tf = floor_t(ro, rd);
      var base = decode_srgb(P.backdrop.xyz);
      var n = select(-rd, vec3f(0.0, 1.0, 0.0), tf < BIG);
      var emitted = vec3f(0.0);
      var obj = 0u;
      if (hit.tri >= 0 && hit.t <= tf) {
        let depth = dot(ro - P.cam_pos.xyz, P.cam_fwd.xyz) + hit.t * dot(rd, P.cam_fwd.xyz);
        let blur = blur_radius_pixels(depth);
        if (depth < shallowest) { shallowest = depth; lens_blur = blur; }
        hits += 1.0;
        nearest = min(nearest, hit.t);
        let sf = guide_surface(hit, rd, blur);
        base = sf.albedo;
        n = sf.normal;
        emitted = sf.emission;
        defocused_emit += sf.blurred;
        obj = sf.object;
      }
      albedo_sum += base;
      normal_sum += n;
      emit_sum += emitted;
      taken = k + 1u;
      if (k == 0u) {
        first_obj = obj;
        first_n = n;
      } else if (obj != first_obj) {
        obj_mixed = true;
      }
      albedo_min = min(albedo_min, base);
      albedo_max = max(albedo_max, base);
      emit_min = min(emit_min, emitted);
      emit_max = max(emit_max, emitted);
      normal_min_dot = min(normal_min_dot, dot(first_n, n));
    }
    atomicOr(&wg_outline, select(0u, 1u, hits > 0.) | select(0u, 2u, hits < f32(init_count)) | select(0u, 4u, lens_blur > 1.));
    atomicMin(&wg_obj_min, first_obj);
    atomicMax(&wg_obj_max, first_obj);
    // Multiple key walls or embossed marks can share a single mesh ID.
    if (obj_mixed || normal_min_dot < 0.92 || any(emit_max - emit_min >= vec3f(0.05))) {
      atomicAdd(&wg_obj_mixed, 1u);
    }
  }
  workgroupBarrier();

  if (!in_bounds) { return; }

  if (cover_only) {
    // The whole tile takes the rays, or what the first ones found would decide.
    if ((atomicLoad(&wg_outline) & 3u) != 3u) { return; }
    hits = 0.;
    nearest = BIG;
    for (var k = 0u; k < OUTLINE_COUNT; k++) {
      let ray = guide_ray(idx, k, vec2f(gid.xy), has_film);
      let t = trace_solid(ray[0], ray[1]);
      if (t >= BIG || t > floor_t(ray[0], ray[1])) { continue; }
      hits += 1.;
      if (t < nearest) {
        nearest = t;
        lens_blur = blur_radius_pixels(dot(ray[0] - P.cam_pos.xyz + t * ray[1], P.cam_fwd.xyz));
      }
    }
    ebuf[idx].w = hits / f32(OUTLINE_COUNT);
    // As below: the tracer's rays all passed by what one of these met.
    if (hits > 0. && !(bgsum[idx].w > 0.)) {
      bgsum[idx].w = bitcast<f32>(bitcast<u32>(nearest) & ~1u);
      gbuf[idx].w = lens_blur * max(1., P.iris.w);
    }
    return;
  }

  // Phase 2:
  // - Dense micro-geometry tiles (speaker grilles, dense keycaps, foliage; >=10
  //   mixed pixels per 8x8 tile) refine to the requested ceiling.
  // - Any tile straddling an object boundary refines to 32 rays across the tile
  //   (eliminating early-out edge notches on slanted screens/bezels).
  // - Textured/curved interior pixels refine to 24 rays; smooth interiors keep 8.
  let mixed_px = atomicLoad(&wg_obj_mixed);
  let dense_micro = mixed_px >= 10u;
  let tile_edge = mixed_px > 0u || atomicLoad(&wg_obj_min) != atomicLoad(&wg_obj_max);
  let pixel_detail = normal_min_dot <= 0.97 ||
      any(albedo_max - albedo_min >= vec3f(0.05)) ||
      any(emit_max - emit_min >= vec3f(0.05));
  let base_target = select(select(init_count, tex_count, pixel_detail), edge_count, tile_edge);
  // The finished picture is put right by the colours that this pass finds, and
  // one ray too many beside a blazing rim shows: see print_luck() in oidn-pack.wgsl.
  var target_count = select(base_target, max_count, dense_micro || (light_only && base_target > init_count));
  // Along the rim of a light far brighter than white, one stray ray still
  // shows as a grey dot, and nothing smooths direct light later.
  var glow_min = dot(emit_min, LUMA);
  var glow_max = dot(emit_max, LUMA);

  for (var k = init_count; k < target_count; k++) {
    let ray = guide_ray(idx, k, vec2f(gid.xy), has_film);
    let ro = ray[0];
    let rd = ray[1];
    let hit = trace_primary(ro, rd);
    let tf = floor_t(ro, rd);
    var base = decode_srgb(P.backdrop.xyz);
    var n = select(-rd, vec3f(0.0, 1.0, 0.0), tf < BIG);
    var emitted = vec3f(0.0);
    if (hit.tri >= 0 && hit.t <= tf) {
      let depth = dot(ro - P.cam_pos.xyz, P.cam_fwd.xyz) + hit.t * dot(rd, P.cam_fwd.xyz);
      let blur = blur_radius_pixels(depth);
      if (depth < shallowest) { shallowest = depth; lens_blur = blur; }
      hits += 1.0;
      nearest = min(nearest, hit.t);
      let sf = guide_surface(hit, rd, blur);
      base = sf.albedo;
      n = sf.normal;
      emitted = sf.emission;
      defocused_emit += sf.blurred;
    }
    albedo_sum += base;
    normal_sum += n;
    emit_sum += emitted;
    taken = k + 1u;
    glow_min = min(glow_min, dot(emitted, LUMA));
    glow_max = max(glow_max, dot(emitted, LUMA));
    if (taken == target_count && glow_min * P.env_zenith.w < 0.5 && glow_max * P.env_zenith.w > 2.0) {
      target_count = max(target_count, RIM_COUNT);
    }
  }

  // Light far brighter than white shows where only the skirt of the window lies
  // on it, and hardly one of the rays above lands there.
  if (P.counts.z > 1u && has_film) {
    var sharp = vec3f(0.);
    var blurred = vec3f(0.);
    var weight = 0.;
    var first = vec3f(0.);
    var rays = RIM_LOOKS;
    for (var k = 0u; k < rays; k++) {
      let look = rim_look(k);
      var aperture = vec2f(0.);
      if (P.cam_pos.w > 0.) { aperture = rim_aperture(idx, k); }
      let ray = project_camera(vec2f(gid.xy) + look.xy, aperture, P.cam_pos.w > 0.);
      let hit = trace_primary(ray[0], ray[1]);
      var found = vec3f(0.);
      if (hit.tri >= 0 && hit.t <= floor_t(ray[0], ray[1])) {
        let sf = guide_surface(hit, ray[1], blur_radius_pixels(dot(ray[0] - P.cam_pos.xyz + hit.t * ray[1], P.cam_fwd.xyz)));
        found = sf.emission;
        sharp += look.z * found;
        blurred += look.z * sf.blurred;
      }
      weight += look.z;
      if (k == 0u) { first = found; }
      else if (rays == RIM_LOOKS && any(abs(found - first) * P.env_zenith.w > vec3f(.05))) {
        // What these looks met made the choice, so they must not count as well.
        rays = k + 1u + RIM_RAYS;
        weight = 0.;
        sharp = vec3f(0.);
        blurred = vec3f(0.);
      }
    }
    // All alike: a few looks through a lens cannot rule out a little of the rest.
    if (rays > RIM_LOOKS) {
      emit_sum = sharp * (f32(taken) / weight);
      defocused_emit = blurred * (f32(taken) / weight);
    }
  }

  if (light_only) {
    ebuf[idx] = vec4f(emit_sum / f32(taken) * P.env_zenith.w, ebuf[idx].w);
    let seen = f32(taken);
    // And how much of the pixel anything covers under the whole footprint: see
    // finish_floor() in oidn-pack.wgsl.
    if ((atomicLoad(&wg_outline) & 3u) == 3u) {
      for (; taken < OUTLINE_COUNT; taken++) {
        let ray = guide_ray(idx, taken, vec2f(gid.xy), has_film);
        let hit = trace_primary(ray[0], ray[1]);
        if (hit.tri >= 0 && hit.t <= floor_t(ray[0], ray[1])) { hits += 1.; }
      }
    }
    if (has_film) {
      // None where something else is there: see pack_shares() in trace.wgsl.
      let none = vec2f(bitcast<f32>(0x0d0d0d0du));
      let shares = select(ebuf[w * h + idx].xy, none, P.caustic.w > 0.);
      ebuf[w * h + idx] = vec4f(shares, pack_colour(albedo_sum / seen), hits / f32(taken));
    }
    return;
  }
  // Focused emission stays exact. A large lens footprint can cross many
  // texels, so send the noisy out-of-focus portion through the HDR filter.
  let inv_n = 1.0 / f32(taken);
  if (any(defocused_emit > vec3f(0.0))) {
    let color = accum[idx];
    if (P.counts.w == 0u) { accum[idx] = vec4f(color.xyz + defocused_emit * inv_n * P.env_zenith.w, color.w); }
    emit_sum = max(emit_sum - defocused_emit, vec3f(0.0));
  }
  // Where the film holds the floor too, its light is measured against the rays
  // that drew it. Only in what the lens blurs, and later passes even out, do
  // more rays tell the two apart any better.
  var cov = clamp(hits * inv_n, 0.0, 1.0);
  // Out of focus an outline is as wide as the blur, and too few rays leave it
  // grainy. Ones that only ask whether something is there cost next to nothing.
  // The whole tile takes them, or what the first ones found would decide.
  if (atomicLoad(&wg_outline) == 7u) {
    for (var k = taken; k < OUTLINE_COUNT; k++) {
      let ray = guide_ray(idx, k, vec2f(gid.xy), has_film);
      let hit = trace_primary(ray[0], ray[1]);
      if (hit.tri >= 0 && hit.t <= floor_t(ray[0], ray[1])) { hits += 1.; }
    }
    cov = clamp(hits / f32(max(taken, OUTLINE_COUNT)), 0., 1.);
  }
  if (P.backdrop.w >= .5) { cov = mix(ebuf[idx].w, cov, smoothstep(1., 2., lens_blur)); }
  if (P.cam_pos.w > 0. && has_film) {
    let drawn = defocused_emit * inv_n * P.env_zenith.w;
    ebuf[w*h+idx] = vec4f(drawn.xy, smoothstep(0.35, 1.6, lens_blur), drawn.z);
  }
  // Where the few traced rays all passed an outline by, one of these did not:
  // without a distance split-background.wgsl would take the pixel for empty.
  var distance_away = bgsum[idx].w;
  if (hits > 0.0 && !(distance_away > 0.0)) { distance_away = bitcast<f32>(bitcast<u32>(nearest) & ~1u); }
  bgsum[idx] = vec4f(clamp(albedo_sum * inv_n, vec3f(0.0), vec3f(1.0)), distance_away);
  gbuf[idx] = vec4f(safe_normalize(normal_sum), lens_blur * max(1., P.iris.w));
  ebuf[idx] = vec4f(emit_sum * inv_n * P.env_zenith.w, cov);
}
