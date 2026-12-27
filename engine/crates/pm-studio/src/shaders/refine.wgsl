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
  limits: vec4f,    // doubt times structure: where to start, where to add most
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
    fine += differs * differs - 1.25 * d * d;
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
  if (details > 0.) { extra = max(extra, settle(worst, DETAIL_DOUBT, f32(Q.dims.w))); }
  var film = 0.;
  if (Q.detail.w > 0. && fine > 0.) {
    let goal = Q.detail.y * sqrt(1. + Q.detail.z * Q.detail.z / fine);
    film = settle(max(noise, own), goal, MOST);
  }
  let id = tile.y * tiles().x + tile.x;
  scratch[blocks().x * blocks().y + id] = vec4f(extra, film, 0., 0.);
  atomicAdd(&args.asked, u32(film / 8.));
  extra = max(extra, film);
  if (extra > 0.) { ebuf[list() + 1u + atomicAdd(&args.count, 1u)] = vec4f(f32(id), 0., 0., 0.); }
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

// Leave in accum.w what each pixel is to add, in place of its doubt.
@compute @workgroup_size(8, 8)
fn mark(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  let tile = g.xy / 8u;
  let id = tile.y * tiles().x + tile.x;
  let asked = scratch[blocks().x * blocks().y + id];
  var extra = asked.x;
  if (asked.y > 0.) { extra = max(extra, max(8. * round(asked.y * args.share / 8.), 8.)); }
  let w = accum[i].w;
  accum[i].w = w - 2. * floor(w * .5) + 4. * extra;
}
