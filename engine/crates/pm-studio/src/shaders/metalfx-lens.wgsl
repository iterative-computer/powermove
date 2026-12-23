// Give the scaler a picture it can read where the lens is out of focus.
//
// A frame has one lens sample a pixel or so, and each may meet a different
// surface: in front of a bright wall, the edge of something blurred is a
// field of black and white dots. The scaler takes such a field for texture.
// But nothing in a blurred surface is finer than its blur. So split the pixels
// by what they met, a blurred surface in front of the focus or anything else,
// average each kind over a part of its own blur, and join them by how many of
// each there are around. What is in focus with nothing blurred before it stays
// as it was traced. The guides belong to the same lens rays (metalfx-guides.wgsl)
// and go the same way.
struct Lens {
  dims: vec4u,     // width, height, 1: no perspective, 1: over other layers
  camera: vec4f,   // blur at infinity in pixels, focus distance, near, far
  exposure: vec4f, // x: exposure
}
@group(0) @binding(0) var color_in: texture_2d<f32>;
@group(0) @binding(1) var depth_in: texture_2d<f32>;
@group(0) @binding(2) var motion_in: texture_2d<f32>;
@group(0) @binding(3) var diffuse_in: texture_2d<f32>;
@group(0) @binding(4) var specular_in: texture_2d<f32>;
@group(0) @binding(5) var normal_in: texture_2d<f32>;
@group(0) @binding(6) var roughness_in: texture_2d<f32>;
@group(0) @binding(7) var mask_in: texture_2d<f32>;
@group(0) @binding(8) var<uniform> L: Lens;
@group(0) @binding(9) var<storage, read> emitted: array<vec4f>;
@group(0) @binding(10) var<storage, read> traced: array<vec4f>;
// Two planes of one entry per 8-pixel tile: the largest blur in front of the
// focus and anywhere, the light in it and its `grain`, then the same including
// the tiles around.
@group(0) @binding(11) var<storage, read_write> tiles: array<vec4f>;
// What a neighbour needs of a pixel: its light and how blurred it is.
@group(0) @binding(12) var<storage, read_write> seen: array<vec2u>;
// The pixels of a 2x2 block, by kind: what a wide average reads. Two for each
// block, in front of the focus and the rest, as means over `count` pixels.
struct Part {
  light: vec2u,    // rgb, count
  diffuse: vec2u,  // rgb, roughness
  specular: vec2u, // rgb, blur
  normal: vec2u,   // xyz, distance to what it reflects
  place: vec4f,    // depth, motion, coverage
}
@group(0) @binding(13) var<storage, read_write> parts: array<Part>;
@group(1) @binding(0) var color_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(1) var depth_out: texture_storage_2d<r32float, write>;
@group(1) @binding(2) var motion_out: texture_storage_2d<rg32float, write>;
@group(1) @binding(3) var diffuse_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(4) var specular_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(5) var normal_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(6) var roughness_out: texture_storage_2d<r32float, write>;
@group(1) @binding(7) var mask_out: texture_storage_2d<rgba32float, write>;

const TILE = 8u;
const NOTHING = 1e4;
fn luma(c: vec3f) -> f32 { return dot(c, vec3f(.2126, .7152, .0722)); }
fn tile_count() -> vec2u { return (L.dims.xy + TILE - 1u) / TILE; }

// How blurred the surface a pixel met is, in pixels: negative in front of the
// focus. A flat backdrop is as blurred as what covers it: NOTHING.
fn blur_at(p: vec2i) -> f32 {
  let d = textureLoad(depth_in, p, 0).x;
  if (d <= 0.) { return NOTHING; }
  let near = L.camera.z;
  let far = L.camera.w;
  if (L.dims.z != 0u) { return L.camera.x * ((far - d * (far - near)) / L.camera.y - 1.); }
  let z = near * far / (d * (far - near) + near);
  return L.camera.x * (1. / L.camera.y - 1. / z) * L.camera.y;
}

@compute @workgroup_size(8, 8)
fn lens_tiles(@builtin(global_invocation_id) g: vec3u) {
  let n = tile_count();
  if (any(g.xy >= n)) { return; }
  var most = vec2f(0.);
  var light = 0.;
  var rays = 0.;
  var count = 0.;
  var sky = false;
  for (var i = 0u; i < TILE * TILE; i++) {
    let p = g.xy * TILE + vec2u(i % TILE, i / TILE);
    if (any(p >= L.dims.xy)) { continue; }
    let b = blur_at(vec2i(p));
    let c = light_at(vec2i(p));
    seen[p.y * L.dims.x + p.x] = vec2u(pack2x16float(c.xy), pack2x16float(vec2f(c.z, b)));
    light += luma(c);
    rays += traced[p.y * L.dims.x + p.x].w;
    count += 1.;
    sky = sky || textureLoad(depth_in, p, 0).x <= 1e-6;
    if (b < NOTHING) { most = max(most, vec2f(-b, abs(b))); }
  }
  tiles[g.y * n.x + g.x] = vec4f(most, light, select(0., pow(max(rays / max(count, 1.), 1.), -.25), sky));
}

@compute @workgroup_size(8, 8)
fn lens_spread(@builtin(global_invocation_id) g: vec3u) {
  let n = tile_count();
  if (any(g.xy >= n)) { return; }
  var most = vec2f(0.);
  var light = 0.;
  grain = 0.;
  for (var i = 0; i < 9; i++) {
    let q = vec2u(clamp(vec2i(g.xy) + vec2i(i % 3 - 1, i / 3 - 1), vec2i(0), vec2i(n) - 1));
    let tile = tiles[q.y * n.x + q.x];
    most = max(most, tile.xy);
    light += tile.z;
    grain = max(grain, tile.w);
  }
  tiles[n.x * n.y + g.y * n.x + g.x] = vec4f(most, light, grain);
}

// The same for a pixel, running smoothly from tile to tile. In z, how close
// something blurred in front is, from 0 to 1. In w, `grain`.
fn blur_around(p: vec2u) -> vec4f {
  let n = tile_count();
  let at = clamp((vec2f(p) + .5) / f32(TILE) - .5, vec2f(0.), vec2f(n - 1u));
  let a = vec2u(at);
  let b = min(a + 1u, n - 1u);
  let f = at - vec2f(a);
  let base = n.x * n.y;
  let c = vec4u(base) + vec4u(a.y, a.y, b.y, b.y) * n.x + vec4u(a.x, b.x, a.x, b.x);
  let w = vec4f((1. - f.x) * (1. - f.y), f.x * (1. - f.y), (1. - f.x) * f.y, f.x * f.y);
  var sum = vec4f(0.);
  for (var i = 0u; i < 4u; i++) {
    let t = tiles[c[i]];
    sum += w[i] * vec4f(t.xy, select(0., 1., t.x >= -FRONT), t.w);
  }
  return sum;
}

// Light seen directly is drawn over the scaler's picture where it is in
// focus (metalfx-strokes.wgsl). Anywhere else it belongs in it.
fn light_aside(p: vec2i, whole: f32) -> vec3f {
  if (whole > .5) { return vec3f(0.); }
  let i = u32(p.y) * L.dims.x + u32(p.x);
  return emitted[i].xyz * (L.exposure.x / max(traced[i].w, 1.));
}
fn light_at(p: vec2i) -> vec3f {
  let c = textureLoad(color_in, p, 0);
  return c.xyz + light_aside(p, c.w);
}

// A packed stroke, dimmed: the reverse of stroke_tap().
fn dim(m: vec2f, by: f32) -> vec2f {
  if (m.x == 0. || by >= 1.) { return m; }
  if (by <= 0.) { return vec2f(0.); }
  if (m.y < 0.) {
    let packet = bitcast<vec2u>(m) - vec2u(0x00800000u, 0x80800000u);
    let color = unpack4x8unorm(packet.x & 0xffffffu) * by;
    return bitcast<vec2f>(vec2u((pack4x8unorm(color) | (packet.x & 0xff000000u)) + 0x00800000u, packet.y + 0x80800000u));
  }
  let words = bitcast<vec2u>(m) - 0x01000000u;
  let rg = unpack2x16float(words.x) * by;
  let blue = pack2x16float(vec2f(0., unpack2x16float(words.y).y * by));
  return bitcast<vec2f>(vec2u(pack2x16float(rg), (blue & 0xffff0000u) | (words.y & 0xffffu)) + 0x01000000u);
}

struct Mix {
  color: vec3f,
  diffuse: vec4f,  // w: roughness
  specular: vec4f, // w: blur
  normal: vec4f,
  place: vec4f,
  weight: f32,
  look: vec2f,     // sum and sum of squares of the surface's colours
}

fn add_light(m: ptr<function, Mix>, light: vec3f, w: f32) {
  (*m).color += w * light;
  (*m).weight += w;
}
fn add_guides(m: ptr<function, Mix>, p: vec2i, blur: f32, w: f32) {
  (*m).diffuse += w * vec4f(textureLoad(diffuse_in, p, 0).xyz, textureLoad(roughness_in, p, 0).x);
  let specular = textureLoad(specular_in, p, 0).xyz;
  (*m).specular += w * vec4f(specular, blur);
  let look = luma(textureLoad(diffuse_in, p, 0).xyz + specular) + 4. * f32(textureLoad(depth_in, p, 0).x <= 0.);
  (*m).look += w * vec2f(look, look * look);
  (*m).normal += w * textureLoad(normal_in, p, 0);
  (*m).place += w * vec4f(textureLoad(depth_in, p, 0).x, textureLoad(motion_in, p, 0).xy, textureLoad(mask_in, p, 0).x);
}

struct Seen { light: vec3f, blur: f32 }
fn seen_at(p: vec2i) -> Seen {
  let s = seen[u32(p.y) * L.dims.x + u32(p.x)];
  let end = unpack2x16float(s.y);
  return Seen(vec3f(unpack2x16float(s.x), end.x), end.y);
}

fn half4(v: vec4f) -> vec2u { return vec2u(pack2x16float(v.xy), pack2x16float(v.zw)); }
fn full4(v: vec2u) -> vec4f { return vec4f(unpack2x16float(v.x), unpack2x16float(v.y)); }

fn part_of(m: Mix) -> Part {
  if (m.weight <= 0.) { return Part(vec2u(0u), vec2u(0u), vec2u(0u), vec2u(0u), vec4f(0.)); }
  let k = 1. / m.weight;
  return Part(half4(vec4f(m.color * k, m.weight)), half4(m.diffuse * k), half4(m.specular * k), half4(m.normal * k), m.place * k);
}

// How far to average a blur of this many pixels. A third of it hardly shows.
// Against the sky, the scaler keeps hardly any history, and a small blur leaves
// too few pixels in that to even out their grain: the fewer rays each has, the
// further.
var<private> grain: f32;    // near the sky, less the more rays a pixel has
fn part_of_blur(blur: f32) -> f32 { return max(.3 * abs(blur), grain * min(.8 * abs(blur), 1.8)); }
// At most this much of the height, which keeps the average short.
fn widest() -> f32 { return max(f32(L.dims.y) / 180., 1.8); }
const WIDE: f32 = 1.5;     // from here on, blocks will do
const FRONT: f32 = -1.;    // a blur that counts as in front of the focus
const REACH: i32 = 4;       // blocks
const EVEN: f32 = .03;     // surfaces that look this much alike are one
const FEW: f32 = 60.;      // pixels of the 24x24 around

fn blocks() -> vec2u { return (L.dims.xy + 1u) / 2u; }

@compute @workgroup_size(8, 8)
fn lens_parts(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= blocks())) { return; }
  let at = 2u * (g.y * blocks().x + g.x);
  let n = tile_count();
  let tile = tiles[n.x * n.y + g.y / (TILE / 2u) * n.x + g.x / (TILE / 2u)];
  if (tile.y <= 0.) {
    // Nothing near is blurred.
    parts[at].light = vec2u(0u);
    parts[at + 1u].light = vec2u(0u);
    return;
  }
  var front: Mix;
  var rest: Mix;
  for (var i = 0u; i < 4u; i++) {
    let q = vec2i(g.xy * 2u + vec2u(i & 1u, i >> 1u));
    if (any(q >= vec2i(L.dims.xy))) { continue; }
    var s = seen_at(q);
    s.blur = min(s.blur, tile.y);
    // Something small, bright and very blurred is met by so few of the rays
    // that each would show as a dot. What spreads this far lights many pixels:
    // let none have more than a few times its share.
    let spread = smoothstep(1., 2., part_of_blur(s.blur) / widest());
    s.light *= min(1., tile.z / max(spread * FEW * luma(s.light), 1e-9));
    if (s.blur <= FRONT) {
      add_light(&front, s.light, 1.);
      add_guides(&front, q, s.blur, 1.);
    } else {
      add_light(&rest, s.light, 1.);
      add_guides(&rest, q, s.blur, 1.);
    }
  }
  parts[at] = part_of(front);
  parts[at + 1u] = part_of(rest);
}

fn add_part(m: ptr<function, Mix>, part: Part, light: vec4f, specular: vec4f, w: f32) {
  add_light(m, light.xyz, w);
  (*m).diffuse += w * full4(part.diffuse);
  (*m).specular += w * specular;
  let look = luma(full4(part.diffuse).xyz + specular.xyz) + 4. * f32(part.place.x <= 0.);
  (*m).look += w * vec2f(look, look * look);
  (*m).normal += w * full4(part.normal);
  (*m).place += w * part.place;
}

fn bell(d2: f32, s: f32) -> f32 { return exp(-d2 / (2. * s * s)) / (s * s); }

// As it was traced, with only a share of the light still to be drawn over it:
// handed over at once, it would show as a line.
fn copy(p: vec2i, over: f32) {
  let c = textureLoad(color_in, p, 0);
  let m = textureLoad(mask_in, p, 0);
  textureStore(color_out, p, vec4f(c.xyz + (1. - over) * light_aside(p, c.w), 1.));
  let stroke = dim(m.yw, over);
  textureStore(mask_out, p, vec4f(m.x, stroke.x, m.z, stroke.y));
  textureStore(depth_out, p, textureLoad(depth_in, p, 0));
  textureStore(motion_out, p, textureLoad(motion_in, p, 0));
  textureStore(diffuse_out, p, textureLoad(diffuse_in, p, 0));
  textureStore(specular_out, p, textureLoad(specular_in, p, 0));
  textureStore(normal_out, p, textureLoad(normal_in, p, 0));
  textureStore(roughness_out, p, textureLoad(roughness_in, p, 0));
}

@compute @workgroup_size(8, 8)
fn lens_gather(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= L.dims.xy)) { return; }
  let p = vec2i(g.xy);
  let around = blur_around(g.xy);
  grain = around.w;
  let own = min(blur_at(p), around.y);
  let over = (1. - around.z) * (1. - smoothstep(.5, 1., abs(own)));
  if (around.z <= 0. && abs(own) < 1.) { copy(p, over); return; }
  let sigma = clamp(part_of_blur(around.y), .5, widest());
  let own_sigma = select(clamp(part_of_blur(own), .4, widest()), widest(), own <= FRONT);
  let wide = sigma > WIDE;
  var front: Mix;
  var rest: Mix;
  var share = vec2f(0.);
  // What spreads over an empty pixel still belongs to an object: the nearest.
  let mask = textureLoad(mask_in, p, 0);
  let lone = L.dims.w != 0u && mask.z < .5;
  var object = mask.z;
  var nearest = 1e9;
  // Pixels close by, which alone can show what is in focus.
  let ring = select(2, 1, wide);
  for (var y = -ring; y <= ring; y++) {
    for (var x = -ring; x <= ring; x++) {
      let q = p + vec2i(x, y);
      if (any(q < vec2i(0)) || any(q >= vec2i(L.dims.xy)) || f32(x * x + y * y) > min(6. * sigma * sigma + .5, 5.5)) { continue; }
      var s = seen_at(q);
      s.blur = min(s.blur, around.y);
      let d2 = f32(x * x + y * y);
      if (lone && d2 < nearest) {
        let owner = textureLoad(mask_in, q, 0).z;
        if (owner > .5) { object = owner; nearest = d2; }
      }
      if (wide) {
        if (s.blur <= FRONT || part_of_blur(s.blur) > WIDE * .5) { continue; }
        let w = bell(d2, clamp(part_of_blur(s.blur), .4, own_sigma));
        add_light(&rest, s.light, w);
        add_guides(&rest, q, s.blur, w);
        continue;
      }
      let near_by = exp(-d2 / (2. * sigma * sigma));
      share.y += near_by;
      if (s.blur <= FRONT) {
        share.x += near_by;
        let w = bell(d2, clamp(part_of_blur(s.blur), .5, widest())) + 1e-4 * near_by;
        add_light(&front, s.light, w);
        add_guides(&front, q, s.blur, w);
      } else {
        // Blur behind the focus ends at the outline of what is in focus.
        let w = bell(d2, min(clamp(part_of_blur(s.blur), .4, widest()), own_sigma)) + 1e-4 * near_by;
        add_light(&rest, s.light, w);
        add_guides(&rest, q, s.blur, w);
      }
    }
  }
  if (wide) {
    let size = vec2i(blocks());
    let home = vec2i(g.xy / 2u);
    let reach = clamp(i32(round(sigma)), 2, REACH);
    let row = 2 * reach + 1;
    for (var i = 0; i < row * row; i++) {
      let q = home + vec2i(i % row, i / row) - reach;
      if (any(q < vec2i(0)) || any(q >= size)) { continue; }
      let to = vec2f(q * 2 - p) + .5;
      let d2 = dot(to, to);
      let near_by = exp(-d2 / (2. * sigma * sigma));
      let at = 2u * u32(q.y * size.x + q.x);
      let a = full4(parts[at].light);
      let b = full4(parts[at + 1u].light);
      share += near_by * vec2f(a.w, a.w + b.w);
      if (lone && d2 < nearest) {
        for (var j = 0u; j < 4u; j++) {
          let owner = textureLoad(mask_in, q * 2 + vec2i(vec2u(j & 1u, j >> 1u)), 0).z;
          if (owner > .5) { object = owner; nearest = d2; break; }
        }
      }
      if (a.w > 0.) {
        let c = full4(parts[at].specular);
        add_part(&front, parts[at], a, c, a.w * (bell(d2, clamp(part_of_blur(c.w), .5, widest())) + 1e-4 * near_by));
      }
      if (b.w > 0.) {
        let c = full4(parts[at + 1u].specular);
        let blur = part_of_blur(c.w);
        var w = 1e-4 * near_by;
        if (blur > WIDE * .5) { w += bell(d2, min(clamp(blur, .4, widest()), own_sigma)); }
        add_part(&rest, parts[at + 1u], b, c, b.w * w);
      }
    }
  }
  let before = share.x / max(share.y, 1e-6);
  if (before <= .002 && abs(own) < 1.) { copy(p, over); return; }
  if (rest.place.x + front.place.x <= 0.) { copy(p, over); return; }
  // Shares of the two sums.
  var k = vec2f(select(0., before, front.weight > 0.), select(0., 1. - before, rest.weight > 0.));
  k /= max(vec2f(front.weight, rest.weight), vec2f(1e-9)) * max(k.x + k.y, 1e-6);
  // A plain matte surface has grain in its light alone, and the scaler clears
  // that best untouched. Averaged first, it would stay as soft blotches.
  let look = k.x * front.look + k.y * rest.look;
  let facing = (k.x * front.normal + k.y * rest.normal).xyz;
  let rough = k.x * front.diffuse.w + k.y * rest.diffuse.w;
  if (rough > .5 && dot(facing, facing) > .995 && look.y - look.x * look.x < pow(EVEN * max(look.x, .02), 2.)) {
    copy(p, over);
    return;
  }
  // Neither depth nor motion has a middle: take those of what shows most.
  var place = rest.place / max(rest.weight, 1e-9);
  if (before > .5 || rest.weight <= 0.) { place = front.place / max(front.weight, 1e-9); }
  let coverage = clamp(k.x * front.place.w + k.y * rest.place.w, 0., 1.);
  let color = k.x * front.color + k.y * rest.color;
  var diffuse = (k.x * front.diffuse + k.y * rest.diffuse).xyz;
  var specular = (k.x * front.specular + k.y * rest.specular).xyz;
  // The scaler divides the light by these colours, smooths it, and multiplies
  // again. Where two surfaces mix, colours mixed the same way would not divide
  // out, and leave a bright line along the outline of the front one.
  if (front.weight > 0. && rest.weight > 0.) {
    let own_light = k.x * front.weight * front.color / max(front.diffuse.xyz + front.specular.xyz, vec3f(.02 * front.weight))
      + k.y * rest.weight * rest.color / max(rest.diffuse.xyz + rest.specular.xyz, vec3f(.02 * rest.weight));
    let fit = clamp(color / max(own_light * (diffuse + specular), vec3f(1e-6)), vec3f(.05), vec3f(4.));
    diffuse *= fit;
    specular *= fit;
  }
  let normal = k.x * front.normal + k.y * rest.normal;
  let length_n = length(normal.xyz);
  textureStore(color_out, p, vec4f(color, 1.));
  // The scaler leaves a pixel without depth alone.
  textureStore(depth_out, p, vec4f(max(place.x, 1e-6)));
  textureStore(motion_out, p, vec4f(place.yz, 0., 0.));
  textureStore(diffuse_out, p, vec4f(diffuse, 0.));
  textureStore(specular_out, p, vec4f(specular, 0.));
  textureStore(normal_out, p, vec4f(select(vec3f(0., 0., 1.), normal.xyz / max(length_n, 1e-6), length_n > 1e-3), normal.w));
  // Low, it keeps the grain of what is left as sharp reflections; high, that of
  // the surface's own colour.
  textureStore(roughness_out, p, vec4f(max(k.x * front.diffuse.w + k.y * rest.diffuse.w, .7)));
  textureStore(mask_out, p, vec4f(select(mask.x, coverage, L.dims.w != 0u), 0., object, 0.));
}
