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
  limits: vec4f,    // doubt times structure: where to start, where to add
                    // most, then the same two for the samples of fine detail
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
  var surrounding = 0.;
  var block: array<vec2f, 64>;
  for (var b = 0; b < SPAN * SPAN; b++) {
    let p = clamp(vec2i(tile.xy) * 2 - 3 + vec2i(b % SPAN, b / SPAN), vec2i(0), size - 1);
    let sample = scratch[p.y * size.x + p.x];
    block[b] = sample.xy;
    if (b % SPAN >= 2 && b % SPAN <= 5 && b / SPAN >= 2 && b / SPAN <= 5) {
      details += sample.z;
    } else {
      surrounding += sample.z;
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
  // Isolated detail is hard to denoise. Let it approach the sample
  // ceiling even when averaged tile contrast misses it. Estimate density
  // in the surrounding 768 pixels, so a tiny cluster of curved surfaces
  // doesn't get the lower budget intended for large fields of detail.
  // Nor does detail that is hardly in doubt, or hardly shows, like an edge
  // out of focus: more samples there cost time and change nothing.
  if (details > 0. && doubt > 0.) {
    let sets = mix(2., 7., smoothstep(Q.limits.z, Q.limits.w, need) * (1. - smoothstep(96., 192., surrounding)));
    extra = max(extra, min(f32(Q.dims.w), 16. * round(sets)));
  }
  let id = tile.y * tiles().x + tile.x;
  scratch[blocks().x * blocks().y + id] = vec4f(extra, 0., 0., 0.);
  if (extra > 0.) { ebuf[list() + 1u + atomicAdd(&args.count, 1u)] = vec4f(f32(id), 0., 0., 0.); }
}

@compute @workgroup_size(1)
fn finish() {
  let count = atomicLoad(&args.count);
  ebuf[list()] = vec4f(f32(count), 0., 0., 0.);
  args.x = min(count, 256u);
  args.y = (count + 255u) / 256u;
  args.z = 1u;
}

// Leave in accum.w what each pixel is to add, in place of its doubt.
@compute @workgroup_size(8, 8)
fn mark(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  let tile = g.xy / 8u;
  let w = accum[i].w;
  accum[i].w = w - 2. * floor(w * .5) + 4. * scratch[blocks().x * blocks().y + tile.y * tiles().x + tile.x].x;
}
