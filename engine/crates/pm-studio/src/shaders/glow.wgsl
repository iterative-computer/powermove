// Glowing meshes as lights: headlamps, neon, lit windows. A bounce finds a
// small bright emitter once in hundreds of frames, so a wet road never settles
// on its reflection. glow.rs lists the bright triangles of every mesh in a
// balanced tree, with one more tree over the placed instances. glow_add() draws
// from them for the surface the camera sees and traces one shadow ray. The
// bounce ray still finds every emitter, listed or not. Each weighs its finds by how likely
// the other was to make them, which keeps rare finds from flashing.
// All this is a pass of its own. Inside the path tracer, the same few lookups
// slow down every ray of it and cost several times as much.
@group(1) @binding(1) var<storage, read> glow: array<vec4f>;

// glow[0]: instances, leaves of the top tree, first rows of the triangle table
// and of its pieces.
// Then one row per instance: its tree's first row, leaves, its top leaf (+1).
// The top tree and its instance indices follow, then the triangle table and
// the mesh trees. A tree with N leaves has its root at row 1, the children of
// i at 2i and 2i+1, and N rows of leaves after its 2N nodes.
//
// A leaf is a triangle, or a piece of one: neon tubes and window bands are
// slivers hundreds of times longer than wide, and a glossy road reflects only
// a short part of them. Halving the longest edge again and again cuts them
// into equal, compact pieces. The turns taken number the piece.
// Leaf: triangle, halvings | turns << 8, color as half floats.
// Table: leaf + 1, or halvings << 27 | where the leaves of its pieces start.
var<private> glow_seen: GlowReceiver;

// What one pixel of a High frame saw, its noise, and what aiming spared it.
fn still_note(pixel: u32, note: vec4f) {
  let bits = bitcast<vec4u>(note);
  glow_memory[2u * pixel] = bits.xy;
  glow_memory[2u * pixel + 1u] = bits.zw;
}
fn glow_on() -> bool { return cap_mask != 0xffffffffu && spec_on(0x80000000u); }
fn glow_inline_on() -> bool { return cap_mask2 != 0xffffffffu && spec2_on(16u); }

// The same surface in an instance's own space, where its tree was built.
fn glow_local(r: GlowReceiver, inst: u32) -> GlowReceiver {
  var q = r;
  q.p = to_object(inst, r.p, 1.);
  q.n = safe_normalize(to_object(inst, r.n, 0.));
  q.v = normalize(to_object(inst, r.v, 0.));
  return q;
}

// Power over distance squared, times the most this surface could reflect from
// anywhere in the node's bounding sphere.
fn glow_weight(node: vec4f, r: GlowReceiver) -> f32 {
  let size = unpack2x16float(bitcast<u32>(node.w));
  let radius = size.x;
  let to = node.xyz - r.p;
  let height = dot(r.n, to) + radius;
  if (height <= 0.) { return 0.; }
  let d2 = max(dot(to, to), radius * radius);
  let inv = inverseSqrt(d2);
  return size.y * glow_response(r, to * inv, min(height * inv, 1.), radius * inv) / d2;
}

// A tree cannot tell that a light is hidden, and most lights of a city are.
// Every pixel notes which cluster of triangles its light came from, and
// glow-learn.wgsl sums the notes up per tile. Every pixel draws from its
// tile's list. Some tiles also search the rest of the tree in each frame, for
// what the list is missing. Every light is drawn one way or the other, never
// both, so a wrong list costs noise, not light.
// The notes also tell how much of the light in a tile came from these meshes
// and how much from the lamps, for glow_detail().
// Cluster: instance << 7 | tree node below 128. Tile: (clusters | share of all
// light << 8 | that of lamps << 20, their light), then (cluster, share of it).
// After all tiles come GLOW_NOTES for every pixel, written by the tracer:
//   triangle and instance the camera sees
//   light of the lamps there, exposures to draw for
//   triangle and instance of a listed emitter the bounce found
//   where on it, its light (three half floats), the bounce ray's density
// glow_add() replaces the second with (cluster, light), for glow-learn.wgsl.
@group(1) @binding(2) var<storage, read_write> glow_memory: array<vec2u>;
const GLOW_ROWS: u32 = 24u;
const GLOW_NOTES: u32 = 5u;
const GLOW_SEARCH: f32 = .25;
const GLOW_NONE: u32 = 0xffffffffu;
// Marks on the instance in the first note. The triangle was seen through, or
// past, something partly transparent; and only because the dice said so, where
// the guides, which take whatever is at least half opaque, find another one.
const GLOW_VEILED: u32 = 0x40000000u;
const GLOW_CHANCE: u32 = 0x80000000u;
const GLOW_MARKS: u32 = 0xc0000000u;
fn glow_note_at(i: u32) -> vec2u { return glow_memory[glow_notes(i)]; }
fn glow_seen_at(i: u32) -> vec2u { return glow_memory[glow_notes(i)] & vec2u(GLOW_NONE, ~GLOW_MARKS); }
fn glow_resolved_at(i: u32) -> u32 { return glow_memory[glow_notes(i) + 3u].x; }
fn glow_stroke_at(i: u32) -> vec2u { return glow_memory[glow_notes(i) + 2u]; }
fn glow_write_resolved(i: u32, v: u32) { glow_memory[glow_notes(i) + 3u].x = v; }
fn glow_write_stroke(i: u32, v: vec2u) { glow_memory[glow_notes(i) + 2u] = v; }
fn glow_notes(i: u32) -> u32 {
  let tiles = (P.dims.xy + 7u) / 8u;
  return tiles.x * tiles.y * GLOW_ROWS + i * GLOW_NOTES;
}

// What the tracer notes. The guide pass also uses the visible triangles.
fn glow_notes_on() -> bool { return glow_on() || (cap_mask != 0xffffffffu && spec_on(0x20000000u)); }
var<private> glow_first: vec2u;
var<private> glow_veiled: u32;
var<private> glow_lamps: f32;
var<private> glow_met: f32;
var<private> glow_aside: Hit;
var<private> glow_aside_light: vec3f;
var<private> glow_aside_sum: f32;
fn glow_start() {
  glow_first = vec2u(GLOW_NONE);
  glow_veiled = 0u;
  glow_lamps = 0.;
  glow_met = 0.;
  glow_aside.tri = -1;
  glow_aside_light = vec3f(0.);
  glow_aside_sum = 0.;
}
fn glow_see(h: Hit) {
  if (glow_notes_on() && cur_sample_idx == 0u && glow_first.x == GLOW_NONE) { glow_first = vec2u(u32(h.tri), h.inst); }
}
// Something partly transparent is, or was, in the way.
fn glow_see_through(by_chance: bool) {
  glow_veiled |= select(GLOW_VEILED, GLOW_VEILED | GLOW_CHANCE, by_chance);
}
// Whether glow_add() will draw for this surface. It also samples the lamps of
// a medium rig there.
fn glow_meets(h: Hit) -> bool {
  return glow_on() && all(glow_first == vec2u(u32(h.tri), h.inst));
}
fn glow_meet(lamps: vec3f) {
  glow_lamps += max(dot(lamps, vec3f(.2126, .7152, .0722)), 0.);
  glow_met += 1.;
}
// Leave the light of a listed emitter to glow_add(), one of them per pixel.
fn glow_put_aside(h: Hit, pdf: f32, light: vec3f) -> bool {
  let value = dot(light, vec3f(.2126, .7152, .0722));
  if (pdf <= 0. || !(value > 0.) || value > 1e20) { return false; }
  if (glow_word(bitcast<u32>(glow[0].z), u32(h.tri)) == 0u || bitcast<u32>(glow[1u + h.inst].z) == 0u) { return false; }
  glow_aside_sum += value;
  if (rnd() * glow_aside_sum < value) {
    glow_aside = h;
    glow_aside.t = pdf;
    glow_aside_light = light / value;
  }
  return true;
}
fn glow_finish(i: u32, weight: f32) {
  if (!glow_notes_on()) { return; }
  let at = glow_notes(i);
  glow_memory[at] = vec2u(glow_first.x, (glow_first.y & ~GLOW_MARKS) | glow_veiled);
  if (!glow_on()) { return; }
  glow_memory[at + 1u] = bitcast<vec2u>(vec2f(glow_lamps, glow_met) * weight);
  glow_memory[at + 2u] = vec2u(u32(glow_aside.tri), glow_aside.inst);
  if (glow_aside.tri < 0) { return; }
  let light = min(glow_aside_light * (glow_aside_sum * weight * P.env_zenith.w), vec3f(60000.));
  glow_memory[at + 3u] = vec2u(pack2x16unorm(glow_aside.b), pack2x16float(light.xy));
  glow_memory[at + 4u] = vec2u(pack2x16float(vec2f(light.z, 0.)), bitcast<u32>(glow_aside.t));
}

// The rest belongs to glow_add() and the guides.
var<private> glow_tile: u32;
var<private> glow_listed: u32;
var<private> glow_search: f32;
var<private> glow_note: u32;
var<private> glow_noted: f32;
// Three positive numbers as 9-bit fractions of a shared power of two.
fn glow_pack(v: vec3f) -> u32 {
  let top = max(max(v.x, v.y), v.z);
  if (!(top > 1e-9)) { return 0u; }
  let e = clamp(2. * ceil(.5 * log2(top)), -30., 30.);
  let q = min(vec3u(v * exp2(-e) * 511. + .5), vec3u(511u));
  return q.x | (q.y << 9u) | (q.z << 18u) | (u32(e * .5 + 15.) << 27u);
}
fn glow_remember(cluster: u32, light: f32) {
  if (!(light > 0.) || light > 1e20) { return; }
  glow_noted += light;
  if (rnd() * glow_noted < light) { glow_note = cluster; }
}
fn glow_recall(cluster: u32) -> f32 {
  for (var k = 1u; k <= glow_listed; k++) {
    let e = glow_memory[glow_tile + k];
    if (e.x == cluster) { return bitcast<f32>(e.y); }
  }
  return 0.;
}

struct GlowPick { leaf: u32, cluster: u32, pmf: f32 }
fn glow_descend(base: u32, leaves: u32, start: u32, r: GlowReceiver) -> GlowPick {
  var node = start;
  var pick = GlowPick(0u, start, 1.);
  while (node < leaves) {
    node *= 2u;
    let a = glow_weight(glow[base + node], r);
    let b = glow_weight(glow[base + node + 1u], r);
    let sum = a + b;
    if (!(sum > 0.)) { pick.pmf = 0.; return pick; }
    var share = a / sum;
    if (rnd() >= share) { share = 1. - share; node += 1u; }
    if (node < 128u) { pick.cluster = node; }
    pick.pmf *= share;
  }
  pick.leaf = node - leaves;
  return pick;
}

// How likely glow_descend() is to reach a node from one above it.
fn glow_climb(base: u32, node: u32, start: u32, r: GlowReceiver) -> f32 {
  var pmf = 1.;
  for (var at = node; at > start; at >>= 1u) {
    let mine = glow_weight(glow[base + at], r);
    if (!(mine > 0.)) { return 0.; }
    pmf *= mine / (mine + glow_weight(glow[base + (at ^ 1u)], r));
  }
  return pmf;
}

fn glow_word(row: u32, i: u32) -> u32 { return bitcast<u32>(glow[row + (i >> 2u)][i & 3u]); }

struct GlowPiece { a: vec2f, b: vec2f, c: vec2f, turns: u32 }
// Corners of a piece as barycentric coordinates. With `find`, the piece
// around `at` instead of the numbered one.
fn glow_piece(tri: u32, halvings: u32, turns: u32, find: bool, at: vec2f) -> GlowPiece {
  let origin = pos[3u * tri].xyz;
  let u = pos[3u * tri + 1u].xyz - origin;
  let v = pos[3u * tri + 2u].xyz - origin;
  var a = vec2f(0.);
  var b = vec2f(1., 0.);
  var c = vec2f(0., 1.);
  var path = 0u;
  for (var i = 0u; i < halvings; i++) {
    let ab = b - a; let bc = c - b; let ca = a - c;
    let x = u * ab.x + v * ab.y; let y = u * bc.x + v * bc.y; let z = u * ca.x + v * ca.y;
    let l = vec3f(dot(x, x), dot(y, y), dot(z, z));
    // Turn the triangle so that its longest edge runs from b to c.
    if (l.x >= l.y && l.x >= l.z) { let k = c; c = b; b = a; a = k; }
    else if (l.z > l.y) { let k = b; b = c; c = a; a = k; }
    let m = .5 * (b + c);
    var second = ((turns >> i) & 1u) != 0u;
    if (find) {
      let d = m - a; let e = at - a; let f = c - a;
      second = (d.x * e.y - d.y * e.x) * (d.x * f.y - d.y * f.x) > 0.;
    }
    if (second) { b = a; a = m; path |= 1u << i; } else { c = a; a = m; }
  }
  return GlowPiece(a, b, c, path);
}

struct GlowTriangle { a: vec3f, ab: vec3f, ac: vec3f, area_normal: vec3f }
fn glow_triangle(tri: u32, inst: u32) -> GlowTriangle {
  let o = inst_base(inst);
  let shift = vec3f(sdata[o].w, sdata[o + 1u].w, sdata[o + 2u].w);
  let rows = mat3x3f(sdata[o + 6u].xyz, sdata[o + 7u].xyz, sdata[o + 8u].xyz);
  let p = pos[3u * tri].xyz;
  let ab = (pos[3u * tri + 1u].xyz - p) * rows;
  let ac = (pos[3u * tri + 2u].xyz - p) * rows;
  return GlowTriangle((p - shift) * rows, ab, ac, .5 * cross(ab, ac));
}

// surface().m.emit.xyz without the rest of the material.
fn glow_emission(tri: u32, b: vec2f) -> vec3f {
  let t = tris[tri];
  let mi = u32(t.uv2m.z);
  let w = 1. - b.x - b.y;
  let uv = t.uv01.xy * w + t.uv01.zw * b.x + t.uv2m.xy * b.y;
  let m = materials[mi].base;
  if (cap_on(16u) && materials[mi].imported.physical3.w > .5) {
    let second = t.uv01_secondary.xy * w + t.uv01_secondary.zw * b.x + t.uv2_secondary.xy * b.y;
    if (materials[mi].physical_maps[1].info.x < 0.) { return m.emit.xyz; }
    return m.emit.xyz * decode_srgb(imported_texel(mi, 1u, uv, second).rgb);
  }
  if (m.maps.y < 0.) { return m.emit.xyz; }
  let at = select(uv, vec2f(uv.x, 1. - uv.y), (u32(m.policy.y) & 128u) != 0u);
  return m.emit.xyz * decode_srgb(map_texel(m.maps.y, at).rgb);
}

fn glow_list_scale() -> f32 {
  return bitcast<f32>(glow_memory[glow_tile].y) / (40. * max(P.env_zenith.w, 1e-6));
}
fn glow_list_weight(e: vec2u, scale: f32, instances: u32, r: GlowReceiver) -> f32 {
  let share = bitcast<f32>(e.y);
  if (!(share > 0.)) { return 0.; }
  let inst = e.x >> 7u;
  if (inst >= instances) { return 0.; }
  let link = bitcast<vec4u>(glow[1u + inst]);
  let node = e.x & 127u;
  if (link.z == 0u || node >= 2u * link.y) { return 0.; }
  let w = glow_weight(glow[link.x + node], glow_local(r, inst));
  return select(w, min(w, share * scale), scale > 0.);
}

struct GlowDraw { light: vec3f, weight: f32, toward: vec4f, tri: u32, at: vec2f, cluster: u32 }
fn glow_light(p: vec3f, n: vec3f, v: vec3f, m: Material, w: Lobes) -> GlowDraw {
  let lum = vec3f(.2126, .7152, .0722);
  let r = glow_receiver(p, n, v, m);
  glow_seen = r;
  let instances = bitcast<u32>(glow[0].x);
  let top = bitcast<u32>(glow[0].y);
  if (top == 0u) { return GlowDraw(); }
  let top_row = 1u + instances;
  var total = 0.;
  var best: GlowDraw;
  for (var k = 0u; k < 2u; k++) {
    var known = vec2u(0u);
    var inst = 0u;
    var node = 1u;
    var pmf = 1.;
    if (k == 0u) {
      if (glow_listed == 0u) { continue; }
      let scale = glow_list_scale();
      var w_sum = 0.;
      var picked_w = 0.;
      for (var j = 1u; j <= glow_listed; j++) {
        let e = glow_memory[glow_tile + j];
        let wj = glow_list_weight(e, scale, instances, r);
        if (wj > 0.) {
          w_sum += wj;
          if (rnd() * w_sum < wj) { known = e; picked_w = wj; }
        }
      }
      if (known.x == 0u || !(w_sum > 0.)) { continue; }
      inst = known.x >> 7u;
      node = known.x & 127u;
      pmf = picked_w / w_sum;
    } else {
      if (glow_search == 0.) { break; }
      let part = glow_descend(top_row, top, 1u, r);
      inst = bitcast<u32>(glow[top_row + 2u * top + part.leaf].x);
      pmf = part.pmf * glow_search;
    }
    let link = bitcast<vec4u>(glow[1u + inst]);
    if (link.z == 0u || node >= 2u * link.y || pmf <= 0.) { continue; }
    let local = glow_local(r, inst);
    let leaf = glow_descend(link.x, link.y, node, local);
    pmf *= leaf.pmf;
    if (pmf <= 0.) { continue; }
    let cluster = (inst << 7u) | leaf.cluster;
    // The list has its own draw.
    if (k == 1u && glow_listed != 0u && glow_recall(cluster) > 0.) { continue; }
    let entry = glow[link.x + 2u * link.y + leaf.leaf];
    let id = bitcast<u32>(entry.x);
    let cut = bitcast<u32>(entry.y);
    let color = vec3f(unpack2x16float(bitcast<u32>(entry.z)), unpack2x16float(bitcast<u32>(entry.w)).x);
    let g = glow_triangle(id, inst);
    let u = rnd2();
    let s = sqrt(u.x);
    var b = vec2f(s * (1. - u.y), s * u.y);
    if (cut != 0u) {
      let piece = glow_piece(id, cut & 255u, cut >> 8u, false, b);
      b = piece.a + (piece.b - piece.a) * b.x + (piece.c - piece.a) * b.y;
    }
    let d = g.a + g.ab * b.x + g.ac * b.y - p;
    let d2 = max(dot(d, d), 1e-20);
    let dist = sqrt(d2);
    let dir = d / dist;
    let cast_area = abs(dot(g.area_normal, dir)) * exp2(-f32(cut & 255u));
    if (dot(n, dir) <= 0. || cast_area <= 0.) { continue; }
    let per_angle = d2 / cast_area;
    let rp = eval_reflect_pdf(m, w, n, v, dir);
    let odds = per_angle * pmf;
    let c = rp.total * (odds / (odds * odds + rp.pdf * rp.pdf));
    let weight = dot(c * color, lum);
    if (!(weight > 0.) || weight > 1e20) { continue; }
    total += weight;
    if (rnd() * total < weight) { best = GlowDraw(c, weight, vec4f(dir, dist), id, b, cluster); }
  }
  if (best.weight <= 0.) { return GlowDraw(); }
  best.light *= glow_emission(best.tri, best.at) * (total / best.weight);
  if (cap_on(512u)) {
    let mi = u32(tris[best.tri].uv2m.z);
    best.light *= hit_coverage(Hit(0., i32(best.tri), best.at, 0u), mi, materials[mi].base);
  }
  return best;
}
// Match BSDF ray visibility: an analytical lamp placed in front of an emissive
// mesh stops BSDF rays in `path_core`, so it must also occlude NEE of the mesh
// to keep MIS invariant to sampling density.
fn glow_behind_lamp(p: vec3f, dir: vec3f, dist: f32) -> bool {
  let saved = shading.prev_light_group;
  shading.prev_light_group = shading.light_group;
  let lamps = light_hits(p, dir, dist);
  shading.prev_light_group = saved;
  return min(lamps.panel.t, lamps.bulb.t) < dist;
}
// Light of a lamp or a glowing mesh, whichever promises more, with the
// probability that keeps the sum of both right. One shadow ray serves both.
fn glow_direct(p: vec3f, n: vec3f, v: vec3f, m: Material, w: Lobes) -> vec3f {
  let lum = vec3f(.2126, .7152, .0722);
  let mesh = glow_light(p, n, v, m, w);
  var value = mesh.light;
  var dir = mesh.toward.xyz;
  // Shadow rays stop short by a share of the scene's size, which in a city
  // skips the car around a headlight. Stop just before the lamp instead.
  var end = mesh.toward.w + 2. * ray_epsilon() - 4. * coverage_minimum(p, mesh.toward.w);
  var lamp = false;
  var open = vec3f(0.);
  if (medium_rig()) {
    let rig = draw_rig(p, n, v, m, w);
    if (rig.shadowless) { open = rig.light * medium_transmittance(p, rig.dir, rig.dist); } else {
      let a = dot(rig.light, lum);
      let sum = a + dot(value, lum);
      if (a > 0.) {
        lamp = rnd() * sum < a;
        if (lamp) { value = rig.light * (sum / a); dir = rig.dir; end = rig.dist; } else { value *= sum / (sum - a); }
      }
    }
  }
  // Light far below one display step survives as a few brighter samples.
  let keep = clamp(dot(value, lum) * P.env_zenith.w * 15., .03, 1.);
  if (tile_rnd(71u) >= keep) { value = vec3f(0.); }
  if (!lamp && any(value > vec3f(0.)) && glow_behind_lamp(p, dir, mesh.toward.w)) { value = vec3f(0.); }
  if (any(value > vec3f(0.)) && shadows_on() && (u32(m.policy.y) & 2u) != 0u) {
    value *= transmittance(p, dir, end);
  }
  value /= keep;
  if (lamp) { glow_lamps = dot(value, lum); } else { glow_remember(mesh.cluster, dot(value, lum)); }
  glow_lamps += dot(open, lum);
  return value + open;
}

// The bounce ray's share of a glowing triangle that glow_light could also draw.
fn glow_share(h: Hit, pdf: f32, light: vec3f) -> f32 {
  let tri = u32(h.tri);
  let table = bitcast<u32>(glow[0].z);
  var slot = glow_word(table, tri);
  if (slot == 0u) { return 1.; }
  let halvings = slot >> 27u;
  if (halvings != 0u) {
    let piece = glow_piece(tri, halvings, 0u, true, h.b);
    slot = glow_word(bitcast<u32>(glow[0].w), (slot & 0x7ffffffu) + piece.turns);
  }
  let link = bitcast<vec4u>(glow[1u + h.inst]);
  if (link.z == 0u) { return 1.; }
  let node = link.y + slot - 1u;
  var up = node;
  while (up >= 128u) { up >>= 1u; }
  let cluster = (h.inst << 7u) | up;
  let g = glow_triangle(tri, h.inst);
  let d = g.a + g.ab * h.b.x + g.ac * h.b.y - glow_seen.p;
  let cast_area = abs(dot(g.area_normal, safe_normalize(d))) * exp2(-f32(halvings));
  let local = glow_local(glow_seen, h.inst);
  var pmf = 0.;
  if (glow_recall(cluster) > 0.) {
    let instances = bitcast<u32>(glow[0].x);
    let scale = glow_list_scale();
    var w_sum = 0.;
    var w_mine = 0.;
    for (var j = 1u; j <= glow_listed; j++) {
      let e = glow_memory[glow_tile + j];
      let wj = glow_list_weight(e, scale, instances, glow_seen);
      w_sum += wj;
      if (e.x == cluster) { w_mine = wj; }
    }
    pmf = select(0., w_mine / w_sum, w_sum > 0.) * glow_climb(link.x, node, up, local);
  } else {
    // Only the search could have drawn it.
    let top = bitcast<u32>(glow[0].y);
    pmf = glow_climb(link.x, node, 1u, local) * select(1., GLOW_SEARCH, glow_listed != 0u);
    pmf *= glow_climb(1u + bitcast<u32>(glow[0].x), top + link.z - 1u, 1u, glow_seen);
  }
  let odds = pmf * dot(d, d) / max(cast_area, 1e-20);
  let share = pdf * pdf / (pdf * pdf + odds * odds);
  glow_remember(cluster, share * dot(light, vec3f(.2126, .7152, .0722)));
  return share;
}

// How much more this bump reflects of the light around than its neighbourhood
// does. MetalFX filters light divided by the reflectance guides and multiplies
// them back in, so ripples and grain told here survive while the noise goes.
fn glow_lamp_share_smooth(pixel: vec2u, tiles: vec2u) -> f32 {
  let f = (vec2f(pixel) + .5) / 8. - .5;
  let base = vec2i(floor(f));
  let t = clamp(f - vec2f(base), vec2f(0.), vec2f(1.));
  let x0 = u32(clamp(base.x, 0, i32(tiles.x) - 1));
  let x1 = u32(clamp(base.x + 1, 0, i32(tiles.x) - 1));
  let y0 = u32(clamp(base.y, 0, i32(tiles.y) - 1));
  let y1 = u32(clamp(base.y + 1, 0, i32(tiles.y) - 1));
  let s00 = f32((glow_memory[(y0 * tiles.x + x0) * GLOW_ROWS].x >> 20u) & 4095u);
  let s10 = f32((glow_memory[(y0 * tiles.x + x1) * GLOW_ROWS].x >> 20u) & 4095u);
  let s01 = f32((glow_memory[(y1 * tiles.x + x0) * GLOW_ROWS].x >> 20u) & 4095u);
  let s11 = f32((glow_memory[(y1 * tiles.x + x1) * GLOW_ROWS].x >> 20u) & 4095u);
  return mix(mix(s00, s10, t.x), mix(s01, s11, t.x), t.y) / 4095.;
}
fn glow_detail(p: vec3f, n: vec3f, smooth_n: vec3f, v: vec3f, m: Material, pixel: vec2u, want_lamp_motion: bool) -> vec3f {
  let tiles = (P.dims.xy + 7u) / 8u;
  let tile = (pixel.y / 8u * tiles.x + pixel.x / 8u) * GLOW_ROWS;
  let head = glow_memory[tile].x;
  let shares = vec2f(vec2u(head >> 8u, head >> 20u) & vec2u(4095u)) / 4095.;
  let bump = glow_receiver(p, n, v, m);
  var level = glow_receiver(p, smooth_n, v, m);
  // Reflections of a rough patch spread as far as its bumps tilt them.
  level.a2 = min(level.a2 + .04, 1.);
  var detail = 1.;
  var lamp_dist = 0.;
  var lamp_spec_dom = 0.;
  var mesh_spec_dom = 0.;
  var mesh_dist = 0.;
  if (shares.x > 0.) {
    var sum = 0.;
    var m_spec_sum = 0.;
    var m_dist_num = 0.;
    for (var k = 1u; k <= (head & 255u); k++) {
      let e = glow_memory[tile + k];
      let inst = e.x >> 7u;
      var ratio = 1.;
      if (inst < bitcast<u32>(glow[0].x)) {
        let link = bitcast<vec4u>(glow[1u + inst]);
        let node = glow[link.x + (e.x & 127u)];
        let local_l = glow_local(level, inst);
        let w_l = glow_weight(node, local_l);
        ratio = clamp(glow_weight(node, glow_local(bump, inst)) / max(w_l, 1e-20), .02, 8.);
        if (want_lamp_motion && w_l > 0.) {
          let to_l = node.xyz - local_l.p;
          let size = unpack2x16float(bitcast<u32>(node.w));
          let radius = size.x;
          let d2 = max(dot(to_l, to_l), radius * radius);
          let inv = inverseSqrt(d2);
          let cos_l = clamp((dot(local_l.n, to_l) + radius) * inv, 0., 1.);
          let rl = glow_response(local_l, to_l * inv, cos_l, radius * inv);
          let dl = local_l.diff * cos_l;
          let sl_frac = max(rl - dl, 0.) / max(rl, 1e-12);
          let o = inst_base(inst);
          let rows = mat3x3f(sdata[o + 6u].xyz, sdata[o + 7u].xyz, sdata[o + 8u].xyz);
          let dist_w = min(length(to_l * rows), 60000.);
          let w_share = bitcast<f32>(e.y) * sl_frac;
          m_spec_sum += w_share;
          m_dist_num += w_share * dist_w;
        }
      }
      sum += bitcast<f32>(e.y) * ratio;
    }
    detail += shares.x * (sum - 1.);
    if (want_lamp_motion && m_spec_sum > 1e-6) {
      mesh_dist = min(m_dist_num / m_spec_sum, 60000.);
      mesh_spec_dom = shares.x * clamp(m_spec_sum, 0., 1.);
    }
  }
  let smooth_lamp = select(0., glow_lamp_share_smooth(pixel, tiles), want_lamp_motion);
  if ((shares.y > .02 || smooth_lamp > .02) && P.counts.x <= RIG_LIGHTS) {
    var sum = vec2f(1e-20);
    var spec_sum = 0.;
    var diff_sum = 0.;
    var dist_num = 0.;
    for (var i = 0u; i < P.counts.x; i++) {
      let l = light_at(i);
      let s = sample_light_uv(l, p, vec2f(.5));
      if (s.pdf <= 0.) { continue; }
      let size = min(inverseSqrt(PI * s.pdf), 1.);
      let e = dot(s.radiance, vec3f(.2126, .7152, .0722)) / s.pdf;
      let cos_s = max(dot(smooth_n, s.dir), 0.);
      let rl = glow_response(level, s.dir, cos_s, size);
      sum += e * vec2f(glow_response(bump, s.dir, max(dot(n, s.dir), 0.), size), rl);
      if (want_lamp_motion) {
        let dl = level.diff * cos_s;
        let sl = max(rl - dl, 0.);
        spec_sum += e * sl;
        diff_sum += e * dl;
        dist_num += e * sl * s.dist;
      }
    }
    detail += shares.y * (clamp(sum.x / sum.y, .02, 8.) - 1.);
    if (want_lamp_motion && spec_sum > 1e-12) {
      lamp_dist = min(dist_num / spec_sum, 60000.);
      lamp_spec_dom = smooth_lamp * (spec_sum / max(spec_sum + diff_sum, 1e-12));
    }
  }
  // Keep virtual-reflection motion vectors driven by spatially smoothed static
  // analytic lamps (`lamp_spec_dom`) only. Unsmoothed per-8x8-tile emissive
  // mesh shares (`mesh_spec_dom`) jump across tile seams and assume static
  // emitters, causing blocky shimmering on wet roads and tearing under
  // moving car headlights.
  return vec3f(detail, lamp_dist, lamp_spec_dom);
}

// Draw glowing meshes for the surface each pixel sees. The tracer has just
// noted which triangle that is, so this needs no camera ray.
@compute @workgroup_size(8, 8)
fn glow_add(@builtin(global_invocation_id) gid: vec3u, @builtin(local_invocation_index) lid: u32) {
  load_wg_lights(lid);
  if (any(gid.xy >= P.dims.xy)) { return; }
  let i = gid.y * P.dims.x + gid.x;
  cur_pixel_idx = i;
  path_sample = P.dims.z;
  let at = glow_notes(i);
  let seen = glow_seen_at(i);
  let met = bitcast<vec2f>(glow_memory[at + 1u]);
  glow_note = 0u;
  glow_noted = 0.;
  glow_lamps = 0.;
  if (seen.x != GLOW_NONE && met.y > 0.) {
    seed = pcg(i ^ pcg(P.dims.z * 9781u + 5u));
    tile_seed = tile_block(gid.xy);
    let tiles = (P.dims.xy + 7u) / 8u;
    // Cross tile borders at random, so that they never show.
    let tile = clamp(vec2i(floor((vec2f(gid.xy) + rnd2() * 8. - 3.5) / 8.)), vec2i(0), vec2i(tiles) - 1);
    glow_tile = (u32(tile.y) * tiles.x + u32(tile.x)) * GLOW_ROWS;
    glow_listed = glow_memory[glow_tile].x & 255u;
    // Neighbouring pixels search together, which keeps the GPU busy evenly.
    let turn = f32(pcg(glow_tile ^ pcg(P.dims.z)) >> 8u) / 16777216.;
    glow_search = select(1., select(0., GLOW_SEARCH, turn < GLOW_SEARCH), glow_listed != 0u);
    let added = glow_at(gid.xy, at, seen, met.y);
    if (all(added >= vec3f(0.)) && all(added < vec3f(1e20))) { accum[i] += vec4f(added, 0.); }
  }
  let total = dot(accum[i].xyz, vec3f(.2126, .7152, .0722));
  glow_memory[at + 1u] = vec2u(glow_note, glow_pack(vec3f(glow_noted, met.x + glow_lamps, total) * P.env_zenith.w));
}
// Where a ray meets a triangle it is known to hit.
fn noted_hit(ro: vec3f, rd: vec3f, seen: vec2u) -> Hit {
  let g = glow_triangle(seen.x, seen.y);
  let across = cross(rd, g.ac);
  let det = dot(g.ab, across);
  if (det == 0.) { return Hit(0., i32(seen.x), vec2f(0.), seen.y); }
  let origin = ro - g.a;
  let turn = cross(origin, g.ab);
  return Hit(dot(g.ac, turn) / det, i32(seen.x), vec2f(dot(origin, across), dot(rd, turn)) / det, seen.y);
}
fn glow_at(pixel: vec2u, at: u32, seen: vec2u, exposures: f32) -> vec3f {
  near_epsilon = 1e30;
  let ray = project_camera(vec2f(pixel) + metalfx_jitter(P.dims.z), vec2f(0.), false);
  let rd = ray[1];
  let h = noted_hit(ray[0], rd, seen);
  if (h.t == 0.) { return vec3f(0.); }
  // The same steps as for a visible surface in path_core().
  let sf = surface(ray[0], rd, h);
  var m = sf.m;
  shading.light_group = shading.sampled_light_group;
  shading.level = shading.sampled_level;
  if (cap_on(2048u) || cap_on(64u)) { shading.sheen = shading.sampled_sheen; }
  let front = dot(rd, sf.ng) < 0.;
  let ng = select(-sf.ng, sf.ng, front);
  let v = -rd;
  var n = select(-sf.n, sf.n, front);
  if (dot(n, v) < 0.0 || dot(reflect(-v, n), ng) <= 0.0) {
    n = ensure_valid_reflection(ng, v, n);
  }
  shading.tangent = select(vec3f(0.), shading.sampled_tangent, spec_on(262144u));
  let coat_normal = select(sf.n, shading.sampled_coat_normal, spec_on(134217728u));
  var cn = select(-coat_normal, coat_normal, front);
  if (spec_on(134217728u) && m.spec.y > 0.) { cn = ensure_valid_reflection(ng, v, cn); }
  shading.coat_normal = cn;
  let nv = max(dot(n, v), 1e-4);
  var through = 1.;
  if (spec_on(134217728u) && (P.opts.y & 32768u) == 0u && m.spec.y > 0. && front && m.spec.z < .3) {
    through = 1. - m.spec.y * fresnel_dielectric(max(dot(shading.coat_normal, v), 1e-4), 1.5);
    m.spec.y = 0.;
  }
  let w = lobe_probs(m, nv, select(nv, max(dot(shading.coat_normal, v), 1e-4), spec_on(134217728u)));
  sampling_lobes = vec2f(1.);
  var sum = exposures * through * glow_direct(sf.p + ng * ray_epsilon(), n, v, m, w);
  let other = glow_memory[at + 2u];
  if (other.x != GLOW_NONE) {
    let a = glow_memory[at + 3u];
    let b = glow_memory[at + 4u];
    let light = vec3f(unpack2x16float(a.y), unpack2x16float(b.x).x) / P.env_zenith.w;
    let bounced = Hit(0., i32(other.x), unpack2x16unorm(a.x), other.y);
    sum += light * glow_share(bounced, bitcast<f32>(b.y), light);
  }
  return sum;
}

// One place on a glowing mesh, and a guess of what it would add to the image
// if nothing were in between.
struct GlowPoint { light: vec3f, dir: vec3f, dist: f32, pdf: f32, guess: f32 }
fn glow_point(r: GlowReceiver, u: vec2f) -> GlowPoint {
  var none: GlowPoint;
  let p = r.p;
  let top = bitcast<u32>(glow[0].y);
  let top_row = 1u + bitcast<u32>(glow[0].x);
  let part = glow_descend(top_row, top, 1u, r);
  if (part.pmf <= 0.) { return none; }
  let inst = bitcast<u32>(glow[top_row + 2u * top + part.leaf].x);
  let link = bitcast<vec4u>(glow[1u + inst]);
  if (link.z == 0u) { return none; }
  let leaf = glow_descend(link.x, link.y, 1u, glow_local(r, inst));
  let pmf = part.pmf * leaf.pmf;
  if (pmf <= 0.) { return none; }
  let entry = glow[link.x + 2u * link.y + leaf.leaf];
  let id = bitcast<u32>(entry.x);
  let cut = bitcast<u32>(entry.y);
  let g = glow_triangle(id, inst);
  let s = sqrt(u.x);
  var b = vec2f(s * (1. - u.y), s * u.y);
  if (cut != 0u) {
    let piece = glow_piece(id, cut & 255u, cut >> 8u, false, b);
    b = piece.a + (piece.b - piece.a) * b.x + (piece.c - piece.a) * b.y;
  }
  let d = g.a - p + g.ab * b.x + g.ac * b.y;
  let d2 = max(dot(d, d), 1e-20);
  let dist = sqrt(d2);
  let dir = d / dist;
  let cast_area = abs(dot(g.area_normal, dir)) * exp2(-f32(cut & 255u));
  if (dot(r.n, dir) < 0. || cast_area <= 0.) { return none; }
  let p_glow = pmf * d2 / cast_area;
  // The far side of a closed lamp is hidden by its near side.
  let side = select(1., .05, dot(g.area_normal, dir) > 0.);
  let cosine = dot(r.n, dir);
  var light = glow_emission(id, b);
  if (cap_on(512u)) {
    let mi = u32(tris[id].uv2m.z);
    light *= hit_coverage(Hit(0., i32(id), b, 0u), mi, materials[mi].base);
  }
  let glow = dot(light, vec3f(.2126, .7152, .0722));
  return GlowPoint(light, dir, dist, p_glow, side * glow * glow_response(r, dir, cosine, 0.) / p_glow);
}

// What the surface sends this way, or lets out if it is the far side of
// frosted glass.
fn glow_surface(r: GlowReceiver, m: Material, w: Lobes, dir: vec3f) -> ReflectionPdf {
  if (all(r.n == vec3f(0.))) {
    let phase = phase_hg(-dot(r.v, dir), glow_air_g);
    return ReflectionPdf(vec3f(phase), vec3f(phase), phase, vec3f(0.));
  }
  if (glass_exit_nee) { return eval_transmit_pdf(m, w, -r.n, glass_exit_v, dir); }
  return eval_reflect_pdf(m, w, r.n, r.v, dir);
}

// Compare a few places before spending one shadow ray on the most promising:
// the tree cannot see which way a lamp faces. Worth its cost only with several
// lamps about (see Glow::crowded), where much of what it draws is turned away.
const GLOW_TRIES: u32 = 4u;
struct GlowChoice { light: vec3f, dir: vec3f, dist: f32, odds: f32 }
// What this draw would add to the picture's noise if only a bounce could find
// the light: the second moment of light / bounce pdf. `per` is how much solid
// angle the draw stands for.
fn glow_chance(light: vec3f, bounce: f32, per: f32) -> f32 {
  let l = dot(light, vec3f(.2126, .7152, .0722));
  return l * l * per / max(bounce, 1e-6);
}
fn glow_choose(r: GlowReceiver, m: Material, w: Lobes, u: vec2f) -> GlowChoice {
  var best: GlowPoint;
  var total = 0.;
  for (var k = 0u; k < GLOW_TRIES; k++) {
    let at = glow_point(r, fract(u + f32(k) * vec2f(.7548777, .5698403)));
    if (!(at.guess > 0.)) { continue; }
    total += at.guess;
    if (best.guess == 0. || rnd() * total < at.guess) { best = at; }
  }
  if (!(best.guess > 0.)) { return GlowChoice(); }
  let rp = glow_surface(r, m, w, best.dir);
  // Photons never carry emissive-mesh light, so always use the full BSDF.
  if (all(rp.total <= vec3f(0.))) { return GlowChoice(); }
  var contrib = rp.total * best.light * (best.pdf / (best.pdf * best.pdf + rp.pdf * rp.pdf));
  contrib *= total / (best.guess * f32(GLOW_TRIES));
  if (all(contrib <= vec3f(0.))) { return GlowChoice(); }
  let per = total / (best.guess * f32(GLOW_TRIES) * best.pdf);
  return GlowChoice(contrib, best.dir, best.dist, glow_chance(rp.total * best.light, rp.pdf, per));
}

// One place on one glowing mesh, weighted against the bounce that might find
// it too.
fn glow_single(r: GlowReceiver, m: Material, w: Lobes) -> GlowChoice {
  let top = bitcast<u32>(glow[0].y);
  let top_row = 1u + bitcast<u32>(glow[0].x);
  let part = glow_descend(top_row, top, 1u, r);
  if (part.pmf <= 0.) { return GlowChoice(); }
  let inst = bitcast<u32>(glow[top_row + 2u * top + part.leaf].x);
  let link = bitcast<vec4u>(glow[1u + inst]);
  if (link.z == 0u) { return GlowChoice(); }
  let leaf = glow_descend(link.x, link.y, 1u, glow_local(r, inst));
  let pmf = part.pmf * leaf.pmf;
  if (pmf <= 0.) { return GlowChoice(); }
  let entry = glow[link.x + 2u * link.y + leaf.leaf];
  let id = bitcast<u32>(entry.x);
  let cut = bitcast<u32>(entry.y);
  let g = glow_triangle(id, inst);
  let u = select(rnd2(), qmc_rnd2(0x47109a3bu), primary_lighting);
  let s = sqrt(u.x);
  var b = vec2f(s * (1. - u.y), s * u.y);
  if (cut != 0u) {
    let piece = glow_piece(id, cut & 255u, cut >> 8u, false, b);
    b = piece.a + (piece.b - piece.a) * b.x + (piece.c - piece.a) * b.y;
  }
  let d = g.a + g.ab * b.x + g.ac * b.y - r.p;
  let d2 = max(dot(d, d), 1e-20);
  let dist = sqrt(d2);
  let dir = d / dist;
  let cast_area = abs(dot(g.area_normal, dir)) * exp2(-f32(cut & 255u));
  if (dot(r.n, dir) < 0. || cast_area <= 0.) { return GlowChoice(); }
  let p_glow = pmf * d2 / cast_area;
  let rp = glow_surface(r, m, w, dir);
  // Photons never carry emissive-mesh light, so always use the full BSDF.
  let f = rp.total;
  if (all(f <= vec3f(0.))) { return GlowChoice(); }
  let mis = p_glow * p_glow / (p_glow * p_glow + rp.pdf * rp.pdf);
  var emit = glow_emission(id, b);
  if (cap_on(512u)) {
    let mi = u32(tris[id].uv2m.z);
    emit *= hit_coverage(Hit(0., i32(id), b, 0u), mi, materials[mi].base);
  }
  let contrib = f * emit * (mis / p_glow);
  if (all(contrib <= vec3f(0.))) { return GlowChoice(); }
  return GlowChoice(contrib, dir, dist, glow_chance(f * emit, rp.pdf, 1. / p_glow));
}

// Inline emissive-mesh NEE + exact MIS for Adaptive (mode 0) and Native (mode 3).
// Reuses the 2-level emissive-triangle BVH (`glow` buffer) at every bounce,
// including open-aperture depth of field, with zero tile-memory overhead.
fn glow_inline_from(r: GlowReceiver, m: Material, w: Lobes) -> vec3f {
  glow_odds = 0.;
  if (bitcast<u32>(glow[0].y) == 0u) { return vec3f(0.); }
  let p = r.p;
  var at: GlowChoice;
  if (spec2_on(32u) && (primary_lighting || glass_exit_nee)) { at = glow_choose(r, m, w, qmc_rnd2(0x47109a3bu)); }
  else { at = glow_single(r, m, w); }
  if (all(at.light <= vec3f(0.))) { return vec3f(0.); }
  if (glow_behind_lamp(p, at.dir, at.dist)) { return vec3f(0.); }
  if (shadows_on() && (u32(m.policy.y) & 2u) != 0u) {
    let end = at.dist + 2. * ray_epsilon() - 4. * coverage_minimum(p, at.dist);
    if (end > ray_epsilon()) {
      let through = transmittance(p, at.dir, end);
      let l = dot(through, vec3f(.2126, .7152, .0722));
      glow_odds = at.odds * l * l;
      return at.light * through;
    }
  }
  glow_odds = at.odds;
  return at.light;
}

fn glow_inline_mis(h: Hit, prev_r: GlowReceiver, last_pdf: f32) -> f32 {
  if (!glow_inline_on() || last_pdf <= 0.) { return 1.; }
  let tri = u32(h.tri);
  let table = bitcast<u32>(glow[0].z);
  var slot = glow_word(table, tri);
  if (slot == 0u) { return 1.; }
  let halvings = slot >> 27u;
  if (halvings != 0u) {
    let piece = glow_piece(tri, halvings, 0u, true, h.b);
    slot = glow_word(bitcast<u32>(glow[0].w), (slot & 0x7ffffffu) + piece.turns);
  }
  let link = bitcast<vec4u>(glow[1u + h.inst]);
  if (link.z == 0u) { return 1.; }
  let g = glow_triangle(tri, h.inst);
  let d = g.a + g.ab * h.b.x + g.ac * h.b.y - prev_r.p;
  if (dot(prev_r.n, d) < 0.) { return 1.; }
  let cast_area = abs(dot(g.area_normal, safe_normalize(d))) * exp2(-f32(halvings));
  if (cast_area <= 0.) { return 1.; }
  let top = bitcast<u32>(glow[0].y);
  let node = link.y + slot - 1u;
  var pmf = glow_climb(link.x, node, 1u, glow_local(prev_r, h.inst));
  pmf *= glow_climb(1u + bitcast<u32>(glow[0].x), top + link.z - 1u, 1u, prev_r);
  let p_glow = pmf * dot(d, d) / max(cast_area, 1e-20);
  return last_pdf * last_pdf / (last_pdf * last_pdf + p_glow * p_glow);
}
