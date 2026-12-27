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
struct Refine {
  dims: vec4u,      // width, height, regular and fine-detail budgets
  unused: vec4f,
  limits: vec4f,    // doubt times structure: where to start, where to add most
}
@group(0) @binding(0) var<uniform> Q: Refine;
// The filter's output, free until it runs: a row per block, then one per tile.
@group(0) @binding(1) var<storage, read_write> scratch: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> accum: array<vec4f>;
// The light emitted, then a second plane, the film filter's table and the list
// of tiles that second_look() in trace.wgsl reads: their number, then a row each.
@group(0) @binding(3) var<storage, read_write> ebuf: array<vec4f>;
struct Args { count: atomic<u32>, x: u32, y: u32, z: u32 }
@group(0) @binding(4) var<storage, read_write> args: Args;

// The doubt left on fine detail in focus, which shows sooner.
const DETAIL_DOUBT = 0.017;
// About what the first look took of such a pixel (see trace_pixel).
const FIRST_LOOK = 6.;

// Samples to add, in whole sets, until the squared doubt `now` is down to
// `goal` squared: it falls with their number.
fn settle(now: f32, goal: f32, most: f32) -> f32 {
  return clamp(8. * ceil(FIRST_LOOK * (now / (goal * goal) - 1.) / 8.), 0., most);
}

const BLOCK = 4;
// The blocks of a tile and its eight neighbours, with one more all around.
const SPAN = 8;

fn blocks() -> vec2u { return (Q.dims.xy + 3u) / 4u; }
fn tiles() -> vec2u { return (Q.dims.xy + 7u) / 8u; }
fn list() -> u32 { return 2u * Q.dims.x * Q.dims.y + 256u; }

// Each block of pixels: how bright it looks, and its squared doubt.
@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= blocks())) { return; }
  var sum = vec2f(0.);
  var edges = 0.;
  for (var k = 0u; k < 16u; k++) {
    let p = min(g.xy * 4u + vec2u(k % 4u, k / 4u), Q.dims.xy - 1u);
    let i = p.y * Q.dims.x + p.x;
    let l = dot(accum[i].xyz + ebuf[i].xyz, vec3f(.2126, .7152, .0722));
    let d = floor(accum[i].w * .25) / 255.;
    if (fract(accum[i].w * .25) >= .5) { edges += 1.; }
    sum += vec2f(sqrt(l / (1. + l)), d * d);
  }
  scratch[g.y * blocks().x + g.x] = vec4f(sum / 16., edges, 0.);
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
  var block: array<vec2f, 64>;
  for (var b = 0; b < SPAN * SPAN; b++) {
    let p = clamp(vec2i(tile.xy) * 2 - 3 + vec2i(b % SPAN, b / SPAN), vec2i(0), size - 1);
    let sample = scratch[p.y * size.x + p.x];
    block[b] = sample.xy;
    if (b % SPAN >= 2 && b % SPAN <= 5 && b / SPAN >= 2 && b / SPAN <= 5) {
      details += sample.z;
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
  if (details > 0.) { extra = max(extra, settle(worst, DETAIL_DOUBT, f32(Q.dims.w))); }
  let id = tile.y * tiles().x + tile.x;
  scratch[blocks().x * blocks().y + id] = vec4f(extra, 0., 0., 0.);
}

// What choose() gave a tile, or nothing outside the frame.
fn asked(tile: vec2i) -> f32 {
  if (any(tile < vec2i(0)) || any(tile >= vec2i(tiles()))) { return 0.; }
  return scratch[blocks().x * blocks().y + u32(tile.y) * tiles().x + u32(tile.x)].x;
}

// The same with the gaps filled in.
fn chosen(tile: vec2i) -> f32 {
  if (any(tile < vec2i(0)) || any(tile >= vec2i(tiles()))) { return 0.; }
  let row = scratch[blocks().x * blocks().y + u32(tile.y) * tiles().x + u32(tile.x)];
  return max(row.x, row.y);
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
  var most = 0.;
  for (var k = 0; k < 9; k++) { most = max(most, chosen(vec2i(tile.xy) + vec2i(k % 3, k / 3) - 1)); }
  if (most > 0.) {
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
  var sum = 0.;
  for (var y = 0; y < 3; y++) {
    for (var x = 0; x < 3; x++) {
      let extra = chosen(tile + vec2i(x, y) - 1);
      let w = select(select(after.x, here.x, x == 1), before.x, x == 0)
            * select(select(after.y, here.y, y == 1), before.y, y == 0);
      if (extra > 0.) { taken += w; sum += w * extra; }
    }
  }
  // In full on the middle line of a row of single tiles, where its edge is.
  if (taken * 4. / 3. <= dither(vec2f(p))) { return 0.; }
  return 8. * floor(sum / taken / 8. + dither(vec2f(p) + vec2f(47., 17.)));
}

// Leave in accum.w what each pixel is to add, in place of its doubt.
@compute @workgroup_size(8, 8)
fn mark(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  let w = accum[i].w;
  accum[i].w = w - 2. * floor(w * .5) + 4. * share(g.xy);
}
