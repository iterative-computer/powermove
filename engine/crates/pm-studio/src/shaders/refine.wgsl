// Where a denoised video frame needs a second look.
//
// The first pass leaves in accum.w, beside the coverage, how uncertain each
// pixel still is on screen (see trace_pixel). The denoiser settles even noise by
// itself. What it cannot tell from detail is noise on something thin or sharp:
// a light strip, its reflection, a highlight seen through glass. Those tiles
// get more samples, and everything else keeps the ones it has.
//
// Whole tiles are chosen, by what surrounds them. Choosing single pixels would
// average away the ones that happened to find a light and leave their dark
// neighbours as they are, which darkens the picture.
//
// Nor can the denoiser keep detail as fine as the noise. A frame that goes on to
// the film window (window.wgsl) gets back what the denoiser took, but for the
// noise in it. So where there is fine detail, take the noise down until it is
// a small part of that: a few tiles get as many samples as a long render.
struct Refine {
  dims: vec4u,      // width, height, regular and fine-detail budgets
  // x: rays of the first look, for each of its usual ones; y: noise to leave
  // on strong detail; z: how strong that is; w: most samples a pixel to add for
  // it, on average over the frame, 0 for none.
  detail: vec4f,
  // xy: doubt times structure: where to start, where to add most; z: times the
  // usual rays that fine detail takes, as nothing of it is averaged later.
  limits: vec4f,
}
@group(0) @binding(0) var<uniform> Q: Refine;
// The filter's output, free until it runs: a row per block, then one per tile.
@group(0) @binding(1) var<storage, read_write> scratch: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> accum: array<vec4f>;
// The light emitted, then a second plane, the film filter's table and the list
// of tiles that second_look() in trace.wgsl reads: their number, then a row each.
@group(0) @binding(3) var<storage, read_write> ebuf: array<vec4f>;
struct Args {
  count: atomic<u32>, x: u32, y: u32, z: u32,
  // Samples asked for, in eights a pixel, over all tiles.
  asked: atomic<u32>,
  share: f32,
  unused: vec2u,
}
@group(0) @binding(4) var<storage, read_write> args: Args;
// w: how far the lens spreads what a pixel shows, in pixels (see trace_pixel).
@group(0) @binding(5) var<storage, read> guide: array<vec4f>;

// The doubt left on fine detail in focus, which shows sooner.
const DETAIL_DOUBT = 0.017;
// About what the first look took of such a pixel (see trace_pixel).
const FIRST_LOOK = 6.;

// Samples to add, in whole sets, until the squared doubt `now` is down to
// `goal` squared: it falls with their number.
fn settle(now: f32, goal: f32, most: f32) -> f32 {
  return clamp(8. * ceil(FIRST_LOOK * max(Q.detail.x, 1.) * (now / (goal * goal) - 1.) / 8.), 0., most);
}

// Samples a pixel in one tile. More take too long for one dispatch.
const MOST = 1008.;
// The blocks of a tile and its eight neighbours, with one more all around.
const SPAN = 8;

fn blocks() -> vec2u { return (Q.dims.xy + 3u) / 4u; }
fn tiles() -> vec2u { return (Q.dims.xy + 7u) / 8u; }
fn list() -> u32 { return 2u * Q.dims.x * Q.dims.y + 256u; }

fn seen(p: vec2u, by: vec2i) -> f32 {
  let q = vec2u(clamp(vec2i(p) + by, vec2i(0), vec2i(Q.dims.xy) - 1));
  return dot(accum[q.y * Q.dims.x + q.x].xyz, vec3f(.2126, .7152, .0722));
}

// How much fine detail can be left in what a lens spreads this far: a glint is
// still a small spot when it is a little out of focus. As in window-guide.wgsl.
fn in_focus(blur: f32) -> f32 { return 1. - smoothstep(6., 14., blur); }

// Each block of pixels: how bright it looks, its squared doubt, how many of its
// pixels lie on the edge of a surface, and how much fine detail it has.
@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= blocks())) { return; }
  var sum = vec2f(0.);
  var edges = 0.;
  var fine = 0.;
  for (var k = 0u; k < 16u; k++) {
    let p = min(g.xy * 4u + vec2u(k % 4u, k / 4u), Q.dims.xy - 1u);
    let i = p.y * Q.dims.x + p.x;
    let l = dot(accum[i].xyz + ebuf[i].xyz, vec3f(.2126, .7152, .0722));
    let d = floor(accum[i].w * .25) / 1020.;
    if (fract(accum[i].w * .25) >= .5) { edges += 1.; }
    sum += vec2f(sqrt(l / (1. + l)), d * d);
    // How much this pixel differs from those beside it, without what noise
    // does to that. See the doubt in trace_pixel for the scale.
    let own = seen(p, vec2i(0));
    let mean = (seen(p, vec2i(1, 0)) + seen(p, vec2i(-1, 0)) + seen(p, vec2i(0, 1)) + seen(p, vec2i(0, -1))) * .25;
    let level = max((own + 4. * mean) * .2, 0.);
    let differs = (own - mean) * .45 / (pow(level + .02, .55) * (1. + level));
    // Out of focus, the sun in something polished makes a large bright disc that
    // few rays find. The denoiser draws a ragged blob from those few.
    let tells = max(in_focus(abs(guide[i].w)), smoothstep(1., 2., l));
    fine += (differs * differs - 1.25 * d * d) * tells;
  }
  scratch[g.y * blocks().x + g.x] = vec4f(sum / 16., edges, fine / 16.);
}

// One invocation per tile.
@compute @workgroup_size(8, 8)
fn choose(@builtin(global_invocation_id) tile: vec3u) {
  if (any(tile.xy >= tiles())) { return; }
  let size = vec2i(blocks());
  // Include four pixels around this tile. Cover both sides of a
  // material boundary and the interior of small curved highlights.
  var details = 0.;
  var worst = 0.;
  var fine = 0.;
  var noise = 0.;
  var own = 0.;
  var block: array<vec2f, 64>;
  for (var b = 0; b < SPAN * SPAN; b++) {
    let p = clamp(vec2i(tile.xy) * 2 - 3 + vec2i(b % SPAN, b / SPAN), vec2i(0), size - 1);
    let sample = scratch[p.y * size.x + p.x];
    block[b] = sample.xy;
    if (b % SPAN >= 2 && b % SPAN <= 5 && b / SPAN >= 2 && b / SPAN <= 5) {
      details += sample.z;
      fine += sample.w / 16.;
      noise += sample.y / 16.;
      if (b % SPAN == 3 || b % SPAN == 4) { if (b / SPAN == 3 || b / SPAN == 4) { own += sample.y / 4.; } }
      worst = max(worst, sample.y);
    }
  }
  var doubt = 0.;
  var structure = 0.;
  for (var y = 1; y < SPAN - 1; y++) {
    for (var x = 1; x < SPAN - 1; x++) {
      var around = 0.;
      for (var j = 0; j < 9; j++) { around += block[(y + j / 3 - 1) * SPAN + x + j % 3 - 1].x; }
      let d = block[y * SPAN + x].x - around / 9.;
      structure += d * d;
      doubt += block[y * SPAN + x].y;
    }
  }
  let need = sqrt(doubt * structure) / 36.;
  // Whole sets of the rays that cover a pixel evenly (PIXEL_GRID), so that
  // edges keep their exact coverage.
  let most = f32(Q.dims.z);
  var extra = 0.;
  if (need > Q.limits.x) { extra = min(8. * ceil(saturate((need - Q.limits.x) / (Q.limits.y - Q.limits.x)) * most / 8. + 1e-3), most); }
  // Isolated detail is hard to denoise, and averaged tile contrast misses
  // it. Much of it is clean already: go by the block in most doubt.
  if (details > 0.) { extra = max(extra, settle(worst * Q.limits.z, DETAIL_DOUBT, 8. * ceil(f32(Q.dims.w) * Q.limits.z / 8.))); }
  var film = 0.;
  if (Q.detail.w > 0. && fine > 0.) {
    let goal = Q.detail.y * sqrt(1. + Q.detail.z * Q.detail.z / fine);
    film = settle(max(noise, own), goal, MOST);
  }
  let id = tile.y * tiles().x + tile.x;
  scratch[blocks().x * blocks().y + id] = vec4f(extra, 0., film, 0.);
  atomicAdd(&args.asked, u32(film / 8.));
}

// What choose() gave a tile, or nothing outside the frame.
fn asked(tile: vec2i) -> f32 {
  if (any(tile < vec2i(0)) || any(tile >= vec2i(tiles()))) { return 0.; }
  return scratch[blocks().x * blocks().y + u32(tile.y) * tiles().x + u32(tile.x)].x;
}

// The same with the gaps filled in, and what fine detail there asks for.
fn chosen(tile: vec2i) -> vec2f {
  if (any(tile < vec2i(0)) || any(tile >= vec2i(tiles()))) { return vec2f(0.); }
  let row = scratch[blocks().x * blocks().y + u32(tile.y) * tiles().x + u32(tile.x)];
  return vec2f(max(row.x, row.y), row.z);
}

// A gap of up to three tiles between chosen ones is filled in: a small face
// between its own edges, too small to fade the samples out and in again on.
@compute @workgroup_size(8, 8)
fn fill(@builtin(global_invocation_id) tile: vec3u) {
  if (any(tile.xy >= tiles())) { return; }
  let id = blocks().x * blocks().y + tile.y * tiles().x + tile.x;
  if (scratch[id].x > 0.) { return; }
  var gap = 0.;
  for (var axis = 0; axis < 2; axis++) {
    let along = vec2i(1 - axis, axis);
    var ends = vec2f(0.);
    var far = vec2i(9);
    for (var k = 3; k > 0; k--) {
      let before = asked(vec2i(tile.xy) - along * k);
      let after = asked(vec2i(tile.xy) + along * k);
      if (before > 0.) { ends.x = before; far.x = k; }
      if (after > 0.) { ends.y = after; far.y = k; }
    }
    if (far.x + far.y <= 4) { gap = max(gap, min(ends.x, ends.y)); }
  }
  scratch[id].y = gap;
}

// List the chosen tiles and the ones around them, which take some of the
// samples too (see mark).
@compute @workgroup_size(8, 8)
fn collect(@builtin(global_invocation_id) tile: vec3u) {
  if (any(tile.xy >= tiles())) { return; }
  var most = vec2f(0.);
  for (var k = 0; k < 9; k++) { most = max(most, chosen(vec2i(tile.xy) + vec2i(k % 3, k / 3) - 1)); }
  if (any(most > vec2f(0.))) {
    ebuf[list() + 1u + atomicAdd(&args.count, 1u)] = vec4f(f32(tile.y * tiles().x + tile.x), 0., 0., 0.);
  }
}

@compute @workgroup_size(1)
fn finish() {
  let count = atomicLoad(&args.count);
  ebuf[list()] = vec4f(f32(count), 0., 0., 0.);
  args.x = min(count, 256u);
  args.y = (count + 255u) / 256u;
  args.z = 1u;
  let asked = f32(atomicLoad(&args.asked)) * 8.;
  args.share = min(1., Q.detail.w * f32(tiles().x * tiles().y) / max(asked, 1.));
}

// Evenly spread thresholds, so that neighbours differ as much as they can.
fn dither(p: vec2f) -> f32 { return fract(52.9829189 * fract(dot(p, vec2f(.06711056, .00583715)))); }

// What a pixel adds. Four to ten times the rays on one side of a line only are
// an edge that the denoiser draws, as a dark dash or an arc on a plain wall. So
// they thin out over a tile and a half: ever fewer pixels add samples, chosen
// by where they are and never by what they found, which keeps the brightness.
fn share(p: vec2u) -> f32 {
  let at = (vec2f(p) + .5) / 8.;
  let tile = vec2i(at);
  let f = at - vec2f(tile) - .5;
  // Quadratic B-spline weights of the tiles before, at and after the pixel.
  let before = .5 * (.5 - f) * (.5 - f);
  let after = .5 * (.5 + f) * (.5 + f);
  let here = 1. - before - after;
  var taken = 0.;
  var sum = vec2f(0.);
  var most = 0.;
  for (var y = 0; y < 3; y++) {
    for (var x = 0; x < 3; x++) {
      let extra = chosen(tile + vec2i(x, y) - 1);
      let w = select(select(after.x, here.x, x == 1), before.x, x == 0)
            * select(select(after.y, here.y, y == 1), before.y, y == 0);
      if (extra.x > 0.) { taken += w; }
      sum += w * extra;
      most = max(most, extra.y);
    }
  }
  let round_up = dither(vec2f(p) + vec2f(47., 17.));
  // Fine detail asks for so many that they have to thin out by number.
  let film = 8. * floor(min(sum.y * 4. / 3., most) * args.share / 8. + round_up);
  // In full on the middle line of a row of single tiles, where its edge is.
  if (taken * 4. / 3. <= dither(vec2f(p))) { return film; }
  return max(film, 8. * floor(sum.x / taken / 8. + round_up));
}

// Leave in accum.w what each pixel is to add, in place of its doubt.
@compute @workgroup_size(8, 8)
fn mark(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  let w = accum[i].w;
  accum[i].w = w - 2. * floor(w * .5) + 4. * share(g.xy);
}

// Or leave nothing, where no second look follows.
@compute @workgroup_size(8, 8)
fn forget(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  accum[i].w -= 2. * floor(accum[i].w * .5);
}
