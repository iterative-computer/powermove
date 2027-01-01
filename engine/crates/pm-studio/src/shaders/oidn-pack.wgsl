struct Pack {
  dims: vec4u,
  film_weight: f32,
  texture_only: u32,
  flip_y: u32,
  film_mode: u32,
  // w: 0 for nothing behind the scene, 1 where the film already holds the
  // backdrop, 2 where it is still to be put behind what the scene covers, 3
  // where the film holds it by its plain shade: see finish_floor().
  backdrop: vec4f,
  // Rays through each pixel where light seen directly has been evened out
  // (`steady_glow`), else 0.
  glow_rays: f32,
  // 1 where light wanders inside something: see settled().
  wax: f32,
  // 1 where even haze lies before everything: see stands().
  haze: f32,
}
@group(0) @binding(0) var<uniform> Q: Pack;
@group(0) @binding(1) var<storage, read> denoised: array<vec4f>;
@group(0) @binding(2) var<storage, read> emission_cov: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> packed: array<u32>;
@group(0) @binding(4) var frame_image: texture_storage_2d<rgba8unorm, write>;

// After OIDN has consumed the albedo guide, its plane holds the light seen
// directly beside the first-hit distance.
@group(0) @binding(5) var<storage, read_write> seen: array<vec4f>;

fn neutral(c0: vec3f) -> vec3f {
  var c = c0;
  let x = min(c.x, min(c.y, c.z));
  c -= select(0.04, x - 6.25 * x * x, x < 0.08);
  let peak = max(c.x, max(c.y, c.z));
  if (peak < 0.76) { return c; }
  let np = 1.0 - 0.24 * 0.24 / (peak + 0.24 - 0.76);
  c *= np / peak;
  return mix(c, vec3f(np), 1.0 - 1.0 / (0.15 * (peak - np) + 1.0));
}

fn encode(c: vec3f) -> vec3f {
  return select(1.055 * pow(max(c, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308));
}

// A frame that shows what its rays found: see traced.wgsl.
fn traced() -> bool { return Q.film_mode == 4u; }

// The filter sees nothing past the frame and tints its outermost pixels.
// The light just inside is the better guess there, but where the two are further
// apart than that tint: something else begins there.
fn filtered(xy: vec2i, idx: u32) -> vec3f {
  if (traced()) { return max(denoised[idx].xyz, vec3f(0.)); }
  let inside = min(clamp(xy, vec2i(1), max(vec2i(Q.dims.xy) - 2, vec2i(1))), vec2i(Q.dims.xy) - 1);
  let k = u32(inside.y) * Q.dims.x + u32(inside.x);
  let same = emission_cov[k].w == emission_cov[idx].w;
  let own = max(denoised[idx].xyz, vec3f(0.));
  if (k == idx || !same) { return own; }
  let within = max(denoised[k].xyz, vec3f(0.));
  let apart = abs(own - within) / (max(own, within) + 1e-3);
  return mix(within, own, smoothstep(.06, .15, max(apart.x, max(apart.y, apart.z))));
}

// Only for a floor held by its shade: beside the film its FloorShare and, in the
// second channel where only floor shows, the clean shade.
// Beside the normal: the blur.
@group(0) @binding(6) var<storage, read> film: array<vec4f>;
@group(0) @binding(7) var<storage, read> normals: array<vec4f>;

fn direct(k: u32) -> vec3f {
  if (Q.glow_rays > 0.) { return seen[k].xyz; }
  return emission_cov[k].xyz;
}

// Light seen directly skips the denoiser to stay crisp, so the edge of
// something that glows is as even as the few rays that drew it: a dotted line.
// Average each pixel with those around it whose own surroundings look the
// same but for that noise, which are the ones further along the edge. The
// tracer marks where two surfaces share a pixel: a picture on a lit screen is
// one surface, and all of its detail is meant to be there.
const GLOW_REACH = 3;
const GLOW_SPAN = 2 * GLOW_REACH + 3;
var<private> glow_around: array<f32, 81>;

// The mean and the noise of the 3x3 pixels around one of the window's.
fn glow_noise(at: i32, low: f32, range: f32) -> f32 {
  var sum = 0.;
  for (var j = 0; j < 9; j++) { sum += glow_around[at + (j / 3 - 1) * GLOW_SPAN + j % 3 - 1]; }
  let share = clamp((sum / 9. - low) / range, 0., 1.);
  return share * (1. - share) / Q.glow_rays * range * range;
}

@compute @workgroup_size(8, 8)
fn steady_glow(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let idx = g.y * Q.dims.x + g.x;
  let own = emission_cov[idx].xyz;
  let far = vec2i(Q.dims.xy) - 1;
  var outline = false;
  for (var j = 0; j < 9; j++) {
    let p = clamp(vec2i(g.xy) + vec2i(j % 3, j / 3) - 1, vec2i(0), far);
    outline = outline || (bitcast<u32>(seen[u32(p.y) * Q.dims.x + u32(p.x)].w) & 1u) != 0u;
  }
  if (!outline) {
    seen[idx] = vec4f(own, seen[idx].w);
    return;
  }
  var low = 1e30;
  var high = 0.;
  for (var j = 0; j < 25; j++) {
    let p = clamp(vec2i(g.xy) + vec2i(j % 5, j / 5) - 2, vec2i(0), far);
    let l = dot(emission_cov[u32(p.y) * Q.dims.x + u32(p.x)].xyz, vec3f(.2126, .7152, .0722));
    low = min(low, l);
    high = max(high, l);
  }
  let range = high - low;
  let amount = smoothstep(.02, .1, range / (high + .18));
  if (!(amount > 0.)) {
    seen[idx] = vec4f(own, seen[idx].w);
    return;
  }
  for (var j = 0; j < GLOW_SPAN * GLOW_SPAN; j++) {
    let p = clamp(vec2i(g.xy) + vec2i(j % GLOW_SPAN, j / GLOW_SPAN) - GLOW_REACH - 1, vec2i(0), far);
    glow_around[j] = dot(emission_cov[u32(p.y) * Q.dims.x + u32(p.x)].xyz, vec3f(.2126, .7152, .0722));
  }
  let middle = GLOW_SPAN * GLOW_SPAN / 2;
  let noise = glow_noise(middle, low, range);
  var sum = vec3f(0.);
  var total = 0.;
  for (var y = -GLOW_REACH; y <= GLOW_REACH; y++) {
    for (var x = -GLOW_REACH; x <= GLOW_REACH; x++) {
      let there = middle + y * GLOW_SPAN + x;
      var apart = 0.;
      for (var j = 0; j < 9; j++) {
        let step = (j / 3 - 1) * GLOW_SPAN + j % 3 - 1;
        let d = glow_around[there + step] - glow_around[middle + step];
        apart += d * d / 9.;
      }
      let both = noise + glow_noise(there, low, range);
      let weight = exp(-max(apart - both, 0.) / (.5 * both + 1e-9));
      let p = clamp(vec2i(g.xy) + vec2i(x, y), vec2i(0), far);
      sum += weight * emission_cov[u32(p.y) * Q.dims.x + u32(p.x)].xyz;
      total += weight;
    }
  }
  seen[idx] = vec4f(mix(own, sum / total, amount), seen[idx].w);
}

// What a pixel takes from the neighbour on side i. Both use the brighter
// emitter's outgoing weight, so a transfer conserves linear energy.
fn film_amount(i: u32, idx: u32, k: u32, weight: f32) -> f32 {
  let plane = Q.dims.x * Q.dims.y;
  var amount = weight;
  if (Q.film_mode == 2u) {
    amount = min(weight, 0.075 * emission_cov[plane + k].z);
  } else if (Q.film_mode == 1u) {
    let delta = dot(emission_cov[k].xyz - emission_cov[idx].xyz, vec3f(.2126, .7152, .0722));
    if (abs(delta) > 1e-8) {
      let transfer = emission_cov[plane + select(idx, k, delta > 0.)];
      // Four neighbours at most, leaving a nonnegative centre weight. Opposite
      // directions are paired.
      if (any(transfer > vec4f(0.))) { amount = min(transfer[select(i, i ^ 1u, delta > 0.)], .25); }
    }
  }
  return amount;
}
const FILM_SIDES = array<vec2i, 4>(vec2i(-1,0), vec2i(1,0), vec2i(0,-1), vec2i(0,1));

// Light seen directly that already has the whole footprint.
fn apart(k: u32) -> vec3f { return select(vec3f(0.), direct(k), Q.film_mode == 3u); }

// Complete the film footprint in linear light. The native subpixel rays
// already integrate the centre pixel. Only exchange energy between opaque
// neighbours, keeping coverage and premultiplied silhouettes intact:
// finish_floor() exchanges those together.
fn film_color(xy: vec2i, idx: u32) -> vec3f {
  let center = filtered(xy, idx) + direct(idx);
  // Limit residual lens noise to the out-of-focus part of a surface.
  // A symmetric exchange preserves linear energy and cannot carry light
  // across a focused boundary, even on a tiny printed legend.
  let plane = Q.dims.x * Q.dims.y;
  var weight = Q.film_weight;
  if (Q.film_mode == 2u) { weight = 0.075 * emission_cov[plane + idx].z; }
  if (weight == 0.0 || emission_cov[idx].w < 1.0) { return center; }
  var result = center;
  if (Q.film_mode == 3u) { result -= print_luck(xy, idx); }
  for (var i = 0u; i < 4u; i++) {
    let p = clamp(xy + FILM_SIDES[i], vec2i(0), vec2i(Q.dims.xy) - 1);
    let k = u32(p.y) * Q.dims.x + u32(p.x);
    if (emission_cov[k].w == 1.0) {
      result += film_amount(i, idx, k, weight) * (filtered(p, k) + direct(k) - center - apart(k) + apart(idx));
    }
  }
  return max(result, vec3f(0.));
}

// The colour of the surfaces under the whole footprint: see pack_colour() in
// guides-native.wgsl.
fn surface_colour(k: u32) -> vec3f {
  let v = bitcast<u32>(emission_cov[Q.dims.x * Q.dims.y + k].z);
  let c = vec3f(vec3u(v >> 19u, v >> 9u, v) & vec3u(1023u, 1023u, 511u)) / vec3f(1023., 1023., 511.);
  return c * c;
}

// Print finer than a pixel, or its edge, is as uneven as the few rays that drew
// it. Rays that only look tell its colour much better, and so what luck did to the
// colour the filter had to go by. How much of that it believed shows in the
// pixels around here: what they are beyond what their true colours explain.
const PRINT_REACH = 2;
// What the rays that drew the picture saw, spread as film_color() spreads it,
// beyond what there is.
fn colour_luck(xy: vec2i, idx: u32) -> vec3f {
  let far = vec2i(Q.dims.xy) - 1;
  var drawn = seen[idx].xyz;
  for (var i = 0u; i < 4u; i++) {
    let p = clamp(xy + FILM_SIDES[i], vec2i(0), far);
    drawn += Q.film_weight * (seen[u32(p.y) * Q.dims.x + u32(p.x)].xyz - seen[idx].xyz);
  }
  return drawn - surface_colour(idx);
}
fn print_luck(xy: vec2i, idx: u32) -> vec3f {
  let far = vec2i(Q.dims.xy) - 1;
  for (var i = 0u; i < 4u; i++) {
    let p = clamp(xy + FILM_SIDES[i], vec2i(0), far);
    if (emission_cov[u32(p.y) * Q.dims.x + u32(p.x)].w < 1.) { return vec3f(0.); }
  }
  let luck = colour_luck(xy, idx);
  if (all(abs(luck) < vec3f(.002))) { return vec3f(0.); }
  // The light as a sum of a constant, a share of the colour and one of the luck.
  var sum = 0.;
  var c = vec3f(0.);
  var u = vec3f(0.);
  var l = vec3f(0.);
  var cc = vec3f(0.);
  var uu = vec3f(0.);
  var cu = vec3f(0.);
  var cl = vec3f(0.);
  var ul = vec3f(0.);
  for (var y = -PRINT_REACH; y <= PRINT_REACH; y++) {
    for (var x = -PRINT_REACH; x <= PRINT_REACH; x++) {
      let p = clamp(xy + vec2i(x, y), vec2i(0), far);
      let k = u32(p.y) * Q.dims.x + u32(p.x);
      if (emission_cov[k].w < 1.) { continue; }
      let near = 1. / f32(1 + x * x + y * y);
      let colour = surface_colour(k);
      let off = colour_luck(p, k);
      let light = filtered(p, k);
      sum += near;
      c += near * colour;
      u += near * off;
      l += near * light;
      cc += near * colour * colour;
      uu += near * off * off;
      cu += near * colour * off;
      cl += near * colour * light;
      ul += near * off * light;
    }
  }
  let vc = cc / sum - c * c / (sum * sum) + 1e-4;
  let vu = uu / sum - u * u / (sum * sum) + 1e-5;
  let vcu = cu / sum - c * u / (sum * sum);
  let vcl = cl / sum - c * l / (sum * sum);
  let vul = ul / sum - u * l / (sum * sum);
  let d = max(vc * vu - vcu * vcu, vec3f(1e-12));
  let share = (vul * vc - vcl * vcu) / d;
  // It cannot have believed more than all of it.
  let whole = max(vcl / vc, vec3f(0.));
  return .5 * (whole + clamp(share, vec3f(0.), whole)) * luck;
}

// As stands() in oidn_zero_copy.rs has it.
fn stands(k: u32) -> bool { return emission_cov[k].w > 0. && (Q.haze <= 0. || seen[k].w > 0.); }
fn floor_blur(k: u32) -> f32 { return abs(normals[k].w); }
// What a pixel with so much of it covered holds of the floor's light. Where
// floor_behind() has been, the film notes that of a whole pixel, and says so: all
// of it is open. The blur does not tell, for it is evened out after that.
fn floor_part(floor: FloorShare, cover: f32) -> f32 { return floor.light * select(1., 1. - cover, floor.open >= 1.); }

fn backdrop_light(shade: f32) -> vec3f {
  return inv_neutral(decode_srgb(clamp(Q.backdrop.xyz * clamp(shade, 0., 1.), vec3f(0.), vec3f(1.))));
}

fn display(light: vec3f) -> vec3f { return encode(clamp(neutral(light), vec3f(0.), vec3f(1.))); }

// The backdrop is a finished colour, not a light: mix what stands before it by
// how much of the pixel it covers, as the viewer and compositor do. Mixed as
// light, a pale backdrop's many times stronger one eats into every outline.
// A shadow is a black veil on that backdrop, and part of what stands before it,
// as Cycles' shadow catcher has it: beside something brighter than white it
// drowns in the glare. Darken the backdrop alone, and whatever is bright gets a
// grey rim where it meets a shadow, as wide as the lens blurs it.
fn over_backdrop(light: vec3f, cover: f32, shade: f32) -> vec3f {
  let open = clamp(shade, 0., 1.) * (1. - cover);
  return display(light / max(1. - open, 1e-3)) * (1. - open) + Q.backdrop.xyz * open;
}

// What an outline shows of a surface, without the noise that surface has just
// inside, where the filter has told the two apart. Light that wanders through wax
// or skin leaves so much that each pixel of its outline is a dot of another shade.
// Whatever stands out further than that is the outline's own: a rim, say.
const STANDS_OUT = 2.;
fn beside_floor(p: vec2i) -> bool {
  let far = vec2i(Q.dims.xy) - 1;
  for (var i = 0u; i < 4u; i++) {
    let q = clamp(p + FILM_SIDES[i], vec2i(0), far);
    if (emission_cov[u32(q.y) * Q.dims.x + u32(q.x)].w < 1.) { return true; }
  }
  return false;
}
fn settled(p: vec2i, own: vec3f, cover: f32) -> vec3f {
  let far = vec2i(Q.dims.xy) - 1;
  var inside = vec3f(0.);
  var noise = 0.;
  var sum = 0.;
  for (var y = -2; y <= 2; y++) {
    for (var x = -2; x <= 2; x++) {
      let q = clamp(p + vec2i(x, y), vec2i(0), far);
      let j = u32(q.y) * Q.dims.x + u32(q.x);
      // Nor from where the filter has let the floor in: see finish_floor().
      if (emission_cov[j].w < 1. || (Q.film_mode == 3u && beside_floor(q))) { continue; }
      let near = 1. / f32(1 + x * x + y * y);
      let clean = filtered(q, j);
      let off = film[j].xyz - clean;
      inside += near * clean;
      noise += near * dot(off, off);
      sum += near;
    }
  }
  if (sum <= 0.) { return own; }
  inside /= sum;
  noise /= sum;
  // Most surfaces come out nearly clean, and what differs there is fine detail.
  noise *= smoothstep(.0025, .01, noise / max(dot(inside, inside), 1e-8));
  // Only the rays that met the surface tell of it here.
  noise *= STANDS_OUT * STANDS_OUT / max(cover, .1);
  let off = own - inside;
  return inside + off * max(1. - noise / max(dot(off, off), 1e-12), 0.);
}

// Out of focus the filter carries some of a bright surface past its outline, and
// a trace of that shows in a shadow. How much of each pixel the surface covers is
// known far better: share out by it what the filter left around here.
const COVER_REACH = 2;
// In the shadow at the foot of something the floor is darker than all around, and
// taking away too much of a backdrop with most of it blue leaves a yellow line.
// Of what is further in, that is a small part. Go by the tint there.
const FLOOR_SLIP = .05;
fn tinted(p: vec2i, k: u32, own: vec3f, full: vec3f, cover: f32, shade: f32) -> vec3f {
  let far = vec2i(Q.dims.xy) - 1;
  let step = clamp(i32(round(.6 * floor_blur(k))), 1, 6);
  var tint = vec3f(0.);
  for (var y = -2; y <= 2; y++) {
    for (var x = -2; x <= 2; x++) {
      let q = clamp(p + step * vec2i(x, y), vec2i(0), far);
      let j = u32(q.y) * Q.dims.x + u32(q.x);
      let c = clamp(emission_cov[j].w, 0., 1.);
      if (c <= .5) { continue; }
      let floor = floor_share(film[j].w);
      let light = film[j].xyz + direct(j) - full * (floor.dim * floor_part(floor, c));
      tint += (c - .5) / f32(1 + x * x + y * y) * light;
    }
  }
  tint = max(tint, vec3f(0.));
  let all = dot(tint, vec3f(1.));
  if (all <= 1e-6) { return own; }
  // Where the surface shows most, that part is the smallest.
  let most = tint / max(tint.x, max(tint.y, tint.z));
  let trust = pow(most, vec3f(40.));
  let light = dot(trust, own / max(tint, vec3f(1e-3 * all))) / dot(trust, vec3f(1.));
  // It only mends what taking the floor away got wrong, a share of that floor.
  // Anything more is another surface, of another colour.
  let slip = FLOOR_SLIP * full * (shade * (1. - cover));
  return mix(own, clamp(tint * light, own - slip, own + slip), 1. - smoothstep(.6, .9, cover));
}
fn by_cover(p: vec2i, k: u32, clean: vec3f, full: vec3f, hidden: f32) -> vec3f {
  let far = vec2i(Q.dims.xy) - 1;
  let cover = clamp(emission_cov[k].w, 0., 1.);
  let shade = hidden / max(1. - cover, 1e-3);
  var light = vec3f(0.);
  var sum = 0.;
  for (var y = -COVER_REACH; y <= COVER_REACH; y++) {
    for (var x = -COVER_REACH; x <= COVER_REACH; x++) {
      let q = clamp(p + vec2i(x, y), vec2i(0), far);
      let j = u32(q.y) * Q.dims.x + u32(q.x);
      let kernel = f32((COVER_REACH + 1 - abs(x)) * (COVER_REACH + 1 - abs(y)));
      let c = clamp(emission_cov[j].w, 0., 1.);
      // The shade falls off toward the surface, and outside there is more floor:
      // by the shade here some of that floor would count as surface.
      let floor = floor_share(film[j].w);
      var there = shade;
      if (!stands(j)) { there = film[j].y / max(1. - c, 1e-3); } else if (floor.open >= 1.) { there = floor.light; }
      light += kernel * (filtered(q, j) + direct(j) - full * (floor.dim * there * (1. - c)));
      sum += kernel * c;
    }
  }
  let surface = max(light, vec3f(0.)) / max(sum, 1e-3);
  // The coverage is a count of rays. Against a backdrop much darker than the
  // surface one more or less shows, and what the filter spreads is the lesser evil.
  let behind = dot(full, vec3f(1.)) * shade / max(dot(surface, vec3f(1.)), 1e-6);
  let own = mix(clean, surface * cover, smoothstep(.05, .5, behind) * (1. - smoothstep(.8, 1., cover)));
  return tinted(p, k, own, full, cover, shade);
}

// What a partly covered pixel shows in front of the floor. In focus take what
// was traced: the filter mixes in the far brighter floor, and an outline can be
// much lighter than the surface beside it. Out of focus that is too noisy.
fn front_light(p: vec2i, k: u32, full: vec3f, hidden: f32, soft: f32) -> vec3f {
  let clean = max(filtered(p, k) + direct(k) - full * (floor_share(film[k].w).dim * hidden), vec3f(0.));
  if (soft >= 1.) { return by_cover(p, k, clean, full, hidden); }
  // Few rays land on the sliver a pixel shows. Keep a stray one from standing
  // out from the rest of the outline.
  let far = vec2i(Q.dims.xy) - 1;
  let cover = clamp(emission_cov[k].w, 0., 1.);
  var own = vec3f(0.);
  var least = vec3f(1e9);
  var most = vec3f(0.);
  var beside = 0;
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      let q = clamp(p + vec2i(x, y), vec2i(0), far);
      let j = u32(q.y) * Q.dims.x + u32(q.x);
      let c = clamp(emission_cov[j].w, 0., 1.);
      if ((c <= .05 || (Q.haze > 0. && !stands(j))) && j != k) { continue; }
      let floor = floor_share(film[j].w);
      let light = max(film[j].xyz - full * (floor.dim * floor_part(floor, c)), vec3f(0.)) / max(c, 1e-4);
      if (j == k) { own = light; continue; }
      least = min(least, light);
      most = max(most, light);
      beside++;
    }
  }
  if (beside > 1) { own = clamp(own, least, most); }
  if (Q.wax > 0. || (Q.film_mode == 3u && cover >= 1.)) { own = settled(p, own, cover); }
  return mix(own * cover + direct(k), select(clean, by_cover(p, k, clean, full, hidden), soft > 0.), soft);
}
// The shares a pixel gives the ones on its sides, of its light and of what covers
// it: see pack_shares() in trace.wgsl.
fn shares_in(v: f32) -> vec4f { return max(unpack4x8unorm(bitcast<u32>(v)) - 13. / 255., vec4f(0.)) * 1.25; }
struct Shares { light: vec4f, cover: vec4f }
fn shares(k: u32) -> Shares {
  let v = emission_cov[Q.dims.x * Q.dims.y + k].xy;
  return Shares(shares_in(v.x), shares_in(v.y));
}
// What even haze adds where only the floor lies behind it. The clean shade there
// already has the part that the haze lets through.
fn haze_light(p: vec2i, k: u32, full: vec3f) -> vec3f {
  return max(filtered(p, k) - film[k].y * floor_share(film[k].w).dim * full, vec3f(0.));
}
const FLOOR_REACH = 3;
// The film holds the floor as its shade times a light dimmed to suit the shade
// around it (floor_v() in oidn_zero_copy.rs), which keeps noise from making a
// shadow lighter. Now that it is clean, take it out from behind what covers it
// and show the backdrop under that very shade instead.
fn finish_floor(xy: vec2i, idx: u32, light: vec3f) -> vec3f {
  let far = vec2i(Q.dims.xy) - 1;
  let cover = clamp(emission_cov[idx].w, 0., 1.);
  var beside = array<f32, 4>();
  var least = cover;
  var bare = !stands(idx);
  for (var i = 0u; i < 4u; i++) {
    let p = clamp(xy + FILM_SIDES[i], vec2i(0), far);
    let k = u32(p.y) * Q.dims.x + u32(p.x);
    beside[i] = clamp(emission_cov[k].w, 0., 1.);
    least = min(least, beside[i]);
    bare = bare && !stands(k);
  }
  if (least >= 1.) { return display(light); }
  // Nothing else shows here: take the shade floor_even_v() left.
  if (bare && Q.haze <= 0. && !traced()) { return display(direct(idx) + backdrop_light(film[idx].y)); }

  let full = backdrop_light(1.);
  let floor = floor_share(film[idx].w);
  let dim = floor.dim;
  let own = filtered(xy, idx) + direct(idx);
  // Its rays also tell how much floor it shows, and how bright. That can be more
  // than the backdrop, beside something pale, but does not show as more. Cutting
  // off what each pixel has too much would keep the darker half of its noise:
  // calm() in window.wgsl does so once it is gone. Go by what is around where
  // something else covers a part.
  if (traced() && Q.haze <= 0.) {
    var around = vec2f(0.);
    for (var k = 0; k < 9 && cover > 0.; k++) {
      let p = clamp(xy + vec2i(k % 3, k / 3) - 1, vec2i(0), far);
      let there = floor_share(film[u32(p.y) * Q.dims.x + u32(p.x)].w);
      around += vec2f(there.light, there.open);
    }
    let open = floor.light * min(around.y / max(around.x, 1e-6), 1.);
    if (cover <= 0.) { return Q.backdrop.xyz * floor.light; }
    return over_backdrop(max(own - floor.light * dim * full, vec3f(0.)), 0., open);
  }
  if (bare) { return over_backdrop(haze_light(xy, idx, full) + direct(idx), 0., film[idx].y); }
  let plain = dot(own, vec3f(1.)) / max(dot(full, vec3f(1.)) * dim, 1e-6);
  var sum = vec2f(0.);
  var beneath = vec2f(0.);
  var blur = floor_blur(idx);
  var clear = vec2f(0.);
  for (var y = -FLOOR_REACH; y <= FLOOR_REACH; y++) {
    for (var x = -FLOOR_REACH; x <= FLOOR_REACH; x++) {
      let p = clamp(xy + vec2i(x, y), vec2i(0), far);
      let k = u32(p.y) * Q.dims.x + u32(p.x);
      let kernel = f32((FLOOR_REACH + 1 - abs(x)) * (FLOOR_REACH + 1 - abs(y)));
      let covered = stands(k);
      let there = floor_share(film[k].w);
      if (!covered) { clear += kernel * vec2f(film[k].y, select(1., there.open, Q.haze > 0.)); }
      sum += kernel * vec2f(there.light, there.open);
      if (abs(x) < 2 && abs(y) < 2) { beneath += f32((2 - abs(x)) * (2 - abs(y))) * vec2f(there.light, there.open); }
      blur = max(blur, select(0., floor_blur(k), covered));
    }
  }
  // What else a covered pixel shows hides how much of it is floor. Take that
  // from the rays that met it, here and just around: right where something
  // stands its shadow is the deepest, and as thin as a pixel. Too few of them
  // are not enough to tell.
  var shade = film[idx].y;
  if (cover > 0.) {
    var near = sum.x / max(sum.y, 1e-6);
    if (clear.y > 0.) { near = clear.x / clear.y; }
    // Through haze the few that met it tell too little: keep to the clean shade.
    let few = Q.haze > 0. && clear.y > 0.;
    if (!few) { near = mix(near, beneath.x / max(beneath.y, 1e-6), smoothstep(.02, .15, beneath.y / 16.)); }
    // In focus that edge can be sharper than a pixel, and its own rays know best.
    if (!few) { near = mix(near, floor.light / max(floor.open, 1e-3), smoothstep(.1, .4, floor.open) * (1. - smoothstep(1., 2., floor_blur(idx)))); }
    // floor_behind() has done so where a lens mixes the two.
    // There is no more floor than all the light allows.
    near = mix(near, min(floor.light / max(floor.open, 1e-3), plain / max(1. - cover, 1e-3)), smoothstep(1., 2., floor_blur(idx)));
    // The filter lets the light in front out past its blurred edge.
    shade = mix(plain, near, smoothstep(0., mix(.1, .02, smoothstep(1., 2., floor_blur(idx))), cover));
  }
  let hazy = Q.haze > 0. && !stands(idx);
  if (hazy) { shade = film[idx].y / max(1. - cover, 1e-3); }
  let share = 1. - cover;
  let soft = smoothstep(1., 2., blur);
  // What stands before the floor, by itself, and how much of the pixel it
  // covers. The film's footprint spreads the two alike.
  var front = direct(idx);
  let sharp = Q.film_mode == 3u;
  // So does one it only just fills: the filter spreads the floor that far.
  // removed() in window-guide.wgsl knows of these.
  if (hazy) { front += haze_light(xy, idx, full); } else if (cover >= 1. && !sharp) { front = own; } else if (cover > 0.) { front = front_light(xy, idx, full, shade * share, soft); }
  if (sharp) {
    // Even shares of the neighbours only come near the footprint, and a rim is
    // thinner than a pixel. Go by where in theirs the light was, and by what the
    // guide pass counted under the real one.
    let mine = shares(idx);
    let glow = direct(idx);
    // A few rays tell the shares. The same ones tell those of the coverage, and
    // what they are off by cancels wherever the surface is even. Where a bright rim
    // lies beside something dark, more of the light goes out than of the coverage.
    var lit = vec4f((front - glow) * (1. - dot(mine.light, vec4f(1.))), cover * (1. - dot(mine.cover, vec4f(1.))));
    for (var i = 0u; i < 4u; i++) {
      if (beside[i] <= 0.) { continue; }
      let p = clamp(xy + FILM_SIDES[i], vec2i(0), far);
      let k = u32(p.y) * Q.dims.x + u32(p.x);
      let theirs = shares(k);
      lit += vec4f(theirs.light[i ^ 1u] * (front_light(p, k, full, shade * (1. - beside[i]), soft) - direct(k)), theirs.cover[i ^ 1u] * beside[i]);
    }
    let covered = emission_cov[Q.dims.x * Q.dims.y + idx].w;
    return over_backdrop(lit.xyz * (covered / max(lit.w, 1e-3)) + glow, covered, shade);
  }
  let whole = vec4f(front, 1. - share);
  var spread = whole;
  if (Q.film_weight > 0.) {
    for (var i = 0u; i < 4u; i++) {
      let p = clamp(xy + FILM_SIDES[i], vec2i(0), far);
      let k = u32(p.y) * Q.dims.x + u32(p.x);
      var there = vec4f(direct(k), 0.);
      if (beside[i] > 0.) {
        there = vec4f(filtered(p, k) + direct(k), beside[i]);
        if (Q.haze > 0. && !stands(k)) { there = vec4f(direct(k) + haze_light(p, k, full), beside[i]); }
        else if (beside[i] < 1.) { there = vec4f(front_light(p, k, full, shade * (1. - beside[i]), soft), beside[i]); }
      }
      spread += film_amount(i, idx, k, Q.film_weight) * (there - whole - vec4f(apart(k) - apart(idx), 0.));
    }
  }
  return over_backdrop(spread.xyz, spread.w, shade);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= Q.dims.x || g.y >= Q.dims.y) { return; }
  let idx = g.y * Q.dims.x + g.x;
  let linear = film_color(vec2i(g.xy), idx);
  let cov = clamp(emission_cov[idx].w, 0.0, 1.0);
  var c = vec4f(0.0);
  if (Q.backdrop.w > 2.5) {
    c = vec4f(finish_floor(vec2i(g.xy), idx, linear), 1.);
  } else if (Q.backdrop.w > 1.5) {
    c = vec4f(over_backdrop(linear, cov, 1.), 1.);
  } else if (Q.backdrop.w < 0.5) {
    if (cov > 0.001) {
      let straight = linear / max(cov, 0.001);
      let scene_srgb = encode(clamp(neutral(straight), vec3f(0.0), vec3f(1.0)));
      c = vec4f(scene_srgb * cov, cov);
    }
  } else {
    c = vec4f(encode(clamp(neutral(linear), vec3f(0.0), vec3f(1.0))), 1.0);
  }
  if (Q.texture_only != 0u) {
    let y = select(g.y, Q.dims.y - 1u - g.y, Q.flip_y > 0u);
    let shown = clamp(c, vec4f(0.0), vec4f(1.0)) * 255.;
    textureStore(frame_image, vec2u(g.x, y), floor(shown + .5) / 255.);
    // What the picture has no room for, for the frames it is averaged with.
    if (traced()) { packed[idx] = pack4x8snorm((shown - floor(shown + .5)) * 2.); }
    return;
  }
  let q = vec4u(clamp(c, vec4f(0.0), vec4f(1.0)) * 255.0 + 0.5);
  packed[idx] = q.x | (q.y << 8u) | (q.z << 16u) | (q.w << 24u);
}
