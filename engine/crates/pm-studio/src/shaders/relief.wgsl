// What fine relief does to the light of a surface, without noise.
//
// A blasted metal or a leather has relief about as fine as a pixel, and its light
// looks to a denoiser just like the noise of a few paths: the surface comes out
// as smooth as plastic. The relief itself is known exactly, though. So light the
// mean normal of each pixel and the smooth mesh below it by the same points of
// the same lamps. All but their difference cancels. surface-grain.wgsl adds it to
// the denoised picture. Follows trace.wgsl; the points are the same in every
// pixel and frame, so what they miss stays still.
// Light from around is not in this: where it is most of the light, the share of
// the lamps in the picture is small, and so is what the relief adds to it.
@group(2) @binding(0) var<storage, read_write> relief: array<vec4u>;
override grooves: bool = false;
// The sign of the last half float marks a pixel with grooves.
const GROOVED = 0x80000000u;

const RELIEF_RAYS = 16u;
// Grooves are the finer of the two, and with fewer rays make false patterns.
const GROOVE_RAYS = 64u;
// The least tilt, in radians, that counts as a groove of the mesh.
const GROOVE = .006;
const LAMP_POINTS = 16u;
// Lamps that bring less than this share of the light are left out, and those
// that bring less than the second get a quarter of the points.
const FAINT = .003;
const DIM = .1;
// The same for each ray to a groove, and rays along its reflection.
const SIDE_POINTS = 1u;
const MIRROR_POINTS = 4u;

// The normal of the mesh at a hit, without the maps that surface() adds.
fn mesh_normal(h: Hit) -> vec3f {
  let t = tris[u32(h.tri)];
  return normal_to_world(h.inst, t.n0.xyz * (1. - h.b.x - h.b.y) + t.n1.xyz * h.b.x + t.n2.xyz * h.b.y);
}

// Whether surface() can tilt the normal of a material at all.
fn has_relief(material: u32) -> bool {
  let m = materials[material].base;
  if (m.maps.w >= 0. || m.policy.w > 0. || m.layers.w > 0.) { return true; }
  let imported = materials[material].imported.physical3;
  return imported.w > .5 && (u32(imported.z) & 16u) != 0u;
}

// What a pixel shows behind clear covers, without its maps.
struct Solid { n: vec3f, depth: f32, material: u32 }
fn solid_at(at: vec2f) -> Solid {
  let ray = project_camera(at, vec2f(0.), false);
  var ro = ray[0];
  var h = primary_intersect_from(ro, ray[1], ray_epsilon(), camera_limit(ro, ray[1]));
  for (var layer = 0u; layer < 8u && h.tri >= 0 && tri_material(h.tri).extra.z < .5; layer++) {
    ro += ray[1] * h.t;
    h = primary_intersect_from(ro, ray[1], coverage_minimum(ro, h.t), camera_limit(ro, ray[1]));
  }
  if (h.tri < 0) { return Solid(); }
  let n = safe_normalize(mesh_normal(h));
  return Solid(select(n, -n, dot(n, ray[1]) > 0.), distance(ro + ray[1] * h.t, ray[0]), u32(tris[u32(h.tri)].uv2m.z) + 1u);
}
fn normal_beside(at: vec2f, here: Solid) -> vec3f {
  let there = solid_at(at);
  return select(vec3f(0.), there.n, there.material == here.material && abs(there.depth - here.depth) < .02 * here.depth);
}

// Whether the mesh has grooves about as fine as a map would draw them: along a
// short line through the pixel its normal swings one way and back. A plain
// curve does not swing, and an edge swings once.
fn has_grooves(middle: vec2f) -> bool {
  let here = solid_at(middle);
  // Only metal shows them (see light_relief), and a map makes it no more metal.
  if (here.material == 0u || materials[here.material - 1u].base.base.w < .5) { return false; }
  for (var axis = 0u; axis < 2u; axis++) {
    let step = select(vec2f(1.2, .3), vec2f(-.3, 1.2), axis == 1u);
    var line: array<vec3f, 7>;
    line[3] = here.n;
    line[2] = normal_beside(middle - step, here);
    line[4] = normal_beside(middle + step, here);
    // Most of a surface is flat.
    if (distance(line[2], here.n) + distance(line[4], here.n) < GROOVE) { continue; }
    var whole = any(line[2] != vec3f(0.)) && any(line[4] != vec3f(0.));
    for (var k = 0u; k < 7u && whole; k++) {
      if (k > 1u && k < 5u) { continue; }
      line[k] = normal_beside(middle + step * (f32(k) - 3.), here);
      whole = any(line[k] != vec3f(0.));
    }
    if (!whole) { continue; }
    var turns = 0u;
    var last = vec3f(0.);
    for (var k = 1u; k < 6u; k++) {
      let swing = line[k] - .5 * (line[k - 1u] + line[k + 1u]);
      if (length(swing) < GROOVE) { continue; }
      if (dot(swing, last) < 0.) { turns++; }
      last = swing;
    }
    if (turns >= 2u) { return true; }
  }
  return false;
}

// Whether another lamp's panel stands before a point of a lamp: it hides those
// behind it from bounced light. See rig_odds().
fn lamp_hidden(p: vec3f, s: LightSample) -> bool {
  let limit = s.dist * .999;
  for (var i = 0u; i < P.counts.x; i++) {
    if (!light_links_surface(i, shading.prev_light_group)) { continue; }
    let l = light_at(i);
    if (light_kind(l) == 0u && hit_light(p, s.dir, l) < limit) { return true; }
  }
  return false;
}

// About how bright a lamp makes a surface, with its relief or without.
fn lamp_share(i: u32, bumpy: GlowReceiver, flat_r: GlowReceiver) -> f32 {
  if (!light_links_surface(i, shading.light_group)) { return 0.; }
  let s = sample_light_uv(light_at(i), bumpy.p, vec2f(.5));
  if (!(s.pdf > 0.)) { return 0.; }
  let size = min(inverseSqrt(PI * s.pdf), 1.);
  let cosine = vec2f(dot(bumpy.n, s.dir), dot(flat_r.n, s.dir)) + size;
  let light = dot(s.radiance, vec3f(.2126, .7152, .0722)) / s.pdf;
  return light * max(
    select(0., glow_response(bumpy, s.dir, min(cosine.x, 1.), size), cosine.x > 0.),
    select(0., glow_response(flat_r, s.dir, min(cosine.y, 1.), size), cosine.y > 0.));
}

// The lamps' light off one side of a groove, by points on the lamps and by
// following the reflection, which in polished metal meets few of those points.
fn side_light(m: Material, side: vec3f, ng: vec3f, v: vec3f, p: vec3f, turn: u32) -> vec3f {
  var n = side;
  if (m.base.w > 0. || m.extra.y > 0.) { n = ensure_valid_reflection(ng, v, n); }
  let nv = max(dot(n, v), 1e-4);
  let lobes = lobe_probs(m, nv, nv);
  shading.coat_normal = n;
  shading.level = packed_level(side);
  receiver_normal = n;
  let mirrors = lobes.spec > .2 && m.spec.x < .35;
  let guess = glow_receiver(p, n, v, m);
  var whole = 0.;
  var sum = vec3f(0.);
  for (var i = 0u; i < P.counts.x; i++) {
    if (!light_links_surface(i, shading.light_group)) { continue; }
    let lamp = light_at(i);
    for (var k = 0u; k < SIDE_POINTS; k++) {
      let s = sample_light_uv(lamp, p, fract((f32(turn * SIDE_POINTS + k) + .5) * vec2f(.75487767, .56984029)));
      if (s.pdf <= 0. || dot(ng, s.dir) <= 0. || dot(n, s.dir) <= 0.) { continue; }
      // Few of a rig's lamps show in any one side.
      let size = min(inverseSqrt(PI * s.pdf), 1.);
      let about = dot(s.radiance, vec3f(.2126, .7152, .0722)) * glow_response(guess, s.dir, dot(n, s.dir), size) / s.pdf;
      whole += about;
      if (about <= FAINT * whole || lamp_hidden(p, s)) { continue; }
      let light = s.radiance * eval_reflect_pdf(m, lobes, n, v, s.dir).total / (s.pdf * f32(SIDE_POINTS));
      var share = 1.;
      if (mirrors && !shadowless(lamp)) {
        let other = polished_response(m, n, v, s.dir).w;
        share = s.pdf * s.pdf / (s.pdf * s.pdf + other * other);
      }
      sum += light * share;
    }
  }
  if (!mirrors) { return sum; }
  let frame = basis(n);
  let local = transpose(frame) * v;
  for (var k = 0u; k < MIRROR_POINTS; k++) {
    let u = fract((f32(turn * MIRROR_POINTS + k) + .5) * vec2f(.75487767, .56984029));
    let d = reflect(-v, frame * sample_vndf(local, m.spec.x * m.spec.x, u));
    if (dot(d, n) <= 0. || dot(d, ng) <= 0.) { continue; }
    let hits = light_hits(p, d, BIG);
    var hit = hits.panel;
    if (hits.bulb.t < hit.t) { hit = hits.bulb; }
    if (hit.t >= BIG || !light_links_surface(hit.light, shading.light_group)) { continue; }
    let lamp = light_at(hit.light);
    if (shadowless(lamp)) { continue; }
    let own = polished_response(m, n, v, d).w;
    let other = light_pdf(lamp, p, d, hit.t);
    sum += eval_reflect_pdf(m, lobes, n, v, d).total * incident_light(lamp, p, d, hit.t)
         * (own / max(own * own + other * other, 1e-12) / f32(MIRROR_POINTS));
  }
  return sum;
}

@compute @workgroup_size(8, 8)
fn light_relief(@builtin(global_invocation_id) gid: vec3u, @builtin(local_invocation_index) lane: u32) {
  load_wg_lights(lane);
  let w = P.dims.x;
  if (gid.x >= w || gid.y >= P.dims.y) { return; }
  let idx = gid.y * w + gid.x;
  // Grooves have a pass of their own, first, and few pixels.
  let first = P.dims.z == 0u;
  if (grooves) {
    if (first) {
      relief[idx] = vec4u(0u, select(0u, GROOVED, has_grooves(vec2f(gid.xy) + .5)), 0u, 0u);
    }
    if (relief[idx].y < GROOVED) { return; }
  } else if (relief[idx].y >= GROOVED) { return; }
  // The moments of an exposure share the rays: P.dims.z of P.dims.w.
  let moments = max(P.dims.w, 1u);
  let all_rays = select(RELIEF_RAYS, GROOVE_RAYS, grooves);
  let rays = max(all_rays / moments, 4u);
  cur_pixel_idx = idx;
  seed = pcg(idx);
  sampling_lobes = vec2f(1.);
  var bumpy = vec3f(0.);
  var flat_sum = vec3f(0.);
  var ng = vec3f(0.);
  var v = vec3f(0.);
  var p = vec3f(0.);
  var m: Material;
  var material = 0u;
  var found = 0.;
  var seen = 0.;
  var sides: array<vec3f, 64>;
  for (var k = 0u; k < rays; k++) {
    let place = (k * moments + P.dims.z) % all_rays;
    // No two share a row or a column: a grid makes false patterns of upright and
    // level grooves about as wide as its steps.
    let within = (vec2f(f32(place), f32((place * select(5u, 19u, grooves)) % all_rays)) + .5) / f32(all_rays);
    let ray = project_camera(vec2f(gid.xy) + film_jitter(within), vec2f(0.), false);
    let rd = ray[1];
    var ro = ray[0];
    var h = primary_intersect_from(ro, rd, ray_epsilon(), camera_limit(ro, rd));
    var sf: Surface;
    // Look through clear covers, such as the one of a camera flash.
    var through = 1.;
    for (var layer = 0u; layer < 8u && h.tri >= 0; layer++) {
      if (floor_t(ro, rd) < h.t) { h.tri = -1; break; }
      sf = surface(ro, rd, h);
      let front = dot(rd, sf.ng) < 0.;
      if (front && sf.m.extra.z >= .5) { through *= sf.m.extra.z; break; }
      if (front || (u32(sf.m.policy.y) & 4u) != 0u) { through *= 1. - sf.m.extra.z; }
      ro = sf.p;
      h = primary_intersect_from(ro, rd, coverage_minimum(sf.p, h.t), camera_limit(ro, rd));
    }
    if (h.tri < 0 || through < .02) { continue; }
    let mi = u32(tris[u32(h.tri)].uv2m.z) + 1u;
    if (found > 0. && mi != material) { continue; }
    if (!grooves && !has_relief(mi - 1u)) { break; }
    if (dot(rd, sf.ng) >= 0. || sf.m.extra.z < .5 || sf.m.emit.w > 0. || sf.m.spec.w > .5 || thin_leaf(sf.m) || is_hair(sf.m) || (u32(sf.m.policy.y) & 8u) != 0u) { continue; }
    // Polished metal shows its grooves by the lamps they mirror. Anything else
    // has much of its light from around it, which side_light() does not know.
    if (grooves && first && found == 0. && (sf.m.base.w < .5 || sf.m.spec.x > .35)) {
      relief[idx] = vec4u(0u);
      return;
    }
    var flat_n = mesh_normal(h);
    if (dot(flat_n, flat_n) < .5) { flat_n = sf.ng; }
    if (dot(flat_n, sf.ng) < 0.) { flat_n = -flat_n; }
    if (found == 0.) {
      m = sf.m;
      p = sf.p + sf.ng * ray_epsilon();
      v = -rd;
      material = mi;
      if (cap_on(2048u) || cap_on(64u)) { shading.sheen = shading.sampled_sheen; }
      shading.light_group = shading.sampled_light_group;
      shading.level = shading.sampled_level;
      if (spec_on(262144u) || spec2_on(1u)) { shading.tangent = shading.sampled_tangent; }
      if (spec_on(134217728u)) { shading.coat_normal = shading.sampled_coat_normal; }
    }
    if (grooves) { sides[u32(found)] = sf.n; }
    ng += sf.ng;
    bumpy += sf.n;
    flat_sum += flat_n;
    found += 1.;
    seen += through;
    // Most surfaces have no relief at all.
    if (!grooves && k == 1u && distance(bumpy, flat_sum) < 1e-4) { break; }
  }
  var gain = vec3f(0.);
  var even = 0.;
  // A lens melts relief sooner than shapes.
  var share = seen / f32(rays);
  if (P.cam_pos.w > 0.) { share *= 1. - smoothstep(.4, 1.5, blur_radius_pixels(dot(p - P.cam_pos.xyz, P.cam_fwd.xyz))); }
  if (share > 0. && grooves) {
    // The sides of a groove fit into a pixel, and the light of their mean is not
    // the mean of their light. The sum is all their light: surface-grain.wgsl
    // takes the mean around it away.
    ng = safe_normalize(ng);
    shading.prev_light_group = shading.light_group;
    for (var k = 0u; k < u32(found); k++) { gain += side_light(m, safe_normalize(sides[k]), ng, v, p, k * moments) / found; }
    even = dot(gain, vec3f(.2126, .7152, .0722));
  } else if (share > 0. && distance(bumpy, flat_sum) >= 1e-4) {
    ng = safe_normalize(ng);
    let flat_n = safe_normalize(flat_sum);
    var n = safe_normalize(bumpy);
    if (m.base.w > 0. || m.extra.y > 0.) { n = ensure_valid_reflection(ng, v, n); }
    let nv = vec2f(max(dot(n, v), 1e-4), max(dot(flat_n, v), 1e-4));
    var coat = nv.y;
    if (spec_on(134217728u)) {
      if (m.spec.y > 0.) { shading.coat_normal = ensure_valid_reflection(ng, v, shading.coat_normal); }
      coat = max(dot(shading.coat_normal, v), 1e-4);
    }
    let lobes = lobe_probs(m, nv.x, coat);
    let flat_lobes = lobe_probs(m, nv.y, coat);
    receiver_normal = flat_n;
    shading.prev_light_group = shading.light_group;
    // Aim at the reflection, which may cover a small part of a lamp.
    var aim = PanelGlint();
    if (m.spec.x < .5 && lobes.spec > .5) { aim = PanelGlint(flat_n, reflect(-v, flat_n), 2. * nv.y * m.spec.x * m.spec.x); }
    // A large rig shares the points.
    let all_points = max(LAMP_POINTS * 16u / max(P.counts.x, 16u), 1u);
    // And so do the moments of an exposure.
    let most = max(all_points / moments, 1u);
    // Of a rig, a few lamps make nearly all of the light at any one place.
    let bumpy_r = glow_receiver(p, n, v, m);
    let flat_r = glow_receiver(p, flat_n, v, m);
    var whole = 0.;
    for (var i = 0u; i < P.counts.x; i++) { whole += lamp_share(i, bumpy_r, flat_r); }
    for (var i = 0u; i < P.counts.x; i++) {
      let part = lamp_share(i, bumpy_r, flat_r);
      if (part <= FAINT * whole) { continue; }
      let points = select(most, max(most / 4u, 1u), part <= DIM * whole);
      let lamp = light_at(i);
      var hidden = false;
      var reaches = vec3f(1.);
      for (var k = 0u; k < points; k++) {
        let s = sample_light_proposal(lamp, p, fract((f32(k * moments + P.dims.z) + .5) * vec2f(.75487767, .56984029)), aim);
        if (s.pdf <= 0. || dot(ng, s.dir) <= 0.) { continue; }
        if (k % 4u == 0u) {
          hidden = lamp_hidden(p, s);
          // A lamp outside a room does not light the relief of its walls.
          if (!hidden) { reaches = lamp_visibility(lamp, p, s.dir, s.dist); }
        }
        if (hidden || all(reaches <= vec3f(0.))) { continue; }
        let light = s.radiance * reaches / (s.pdf * f32(points));
        if (dot(n, s.dir) > 0.) { gain += light * eval_reflect_pdf(m, lobes, n, v, s.dir).total; }
        if (dot(flat_n, s.dir) > 0.) {
          let e = light * eval_reflect_pdf(m, flat_lobes, flat_n, v, s.dir).total;
          gain -= e;
          even += dot(e, vec3f(.2126, .7152, .0722));
        }
      }
    }
    even = max(even, 1e-9);
  }
  var sum = vec4f(gain, even) * share;
  if (!first) {
    let old = relief[idx].xy;
    let light = unpack2x16float(old.y);
    sum = mix(vec4f(unpack2x16float(old.x), light.x, abs(light.y)), sum, 1. / f32(P.dims.z + 1u));
  }
  if (grooves) { sum.w = -max(sum.w, 1e-7); }
  sum = clamp(sum, vec4f(-60000.), vec4f(60000.));
  relief[idx] = vec4u(pack2x16float(sum.xy), pack2x16float(sum.zw), 0u, 0u);
}
