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
  dims: vec4u,      // width, height, most samples to add
  unused: vec4f,
  limits: vec4f,    // doubt times structure: where to start, where to add most
}
@group(0) @binding(0) var<uniform> Q: Refine;
@group(0) @binding(1) var<storage, read_write> target_plane: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> source: array<vec4f>;
@group(0) @binding(4) var<storage, read_write> ebuf: array<vec4f>;

const TILE = 8;
const BLOCK = 4;
// The blocks of a tile and its eight neighbours, with one more all around.
const SPAN = 8;

fn tiles() -> vec2u { return (Q.dims.xy + 7u) / 8u; }

// One invocation per tile.
// target_plane: the filter's output, free until it runs. source: accum.
@compute @workgroup_size(8, 8)
fn measure(@builtin(global_invocation_id) tile: vec3u) {
  if (any(tile.xy >= tiles())) { return; }
  let size = vec2i(Q.dims.xy);
  let corner = vec2i(tile.xy) * TILE - (TILE + BLOCK);
  var block: array<f32, 64>;
  var doubt = 0.;
  for (var b = 0; b < SPAN * SPAN; b++) {
    let at = vec2i(b % SPAN, b / SPAN);
    let inner = all(at > vec2i(0)) && all(at < vec2i(SPAN - 1));
    var sum = 0.;
    for (var k = 0; k < BLOCK * BLOCK; k++) {
      let p = clamp(corner + at * BLOCK + vec2i(k % BLOCK, k / BLOCK), vec2i(0), size - 1);
      let i = u32(p.y * size.x + p.x);
      let l = dot(source[i].xyz + ebuf[i].xyz, vec3f(.2126, .7152, .0722));
      sum += sqrt(l / (1. + l));
      if (inner) {
        let d = floor(source[i].w * .25) / 255.;
        doubt += d * d;
      }
    }
    block[b] = sum / f32(BLOCK * BLOCK);
  }
  doubt = sqrt(doubt / f32((SPAN - 2) * (SPAN - 2) * BLOCK * BLOCK));
  var structure = 0.;
  for (var y = 1; y < SPAN - 1; y++) {
    for (var x = 1; x < SPAN - 1; x++) {
      var around = 0.;
      for (var j = 0; j < 9; j++) { around += block[(y + j / 3 - 1) * SPAN + x + j % 3 - 1]; }
      let d = block[y * SPAN + x] - around / 9.;
      structure += d * d;
    }
  }
  structure = sqrt(structure / f32((SPAN - 2) * (SPAN - 2)));
  let need = sqrt(doubt) * structure;
  // Whole sets of the rays that cover a pixel evenly (PIXEL_GRID), so that
  // edges keep their exact coverage.
  let most = f32(Q.dims.z);
  var extra = 0.;
  if (need > Q.limits.x) { extra = min(8. * ceil(saturate((need - Q.limits.x) / (Q.limits.y - Q.limits.x)) * most / 8. + 1e-3), most); }
  target_plane[tile.y * tiles().x + tile.x] = vec4f(extra, 0., 0., 0.);
}

// target_plane: accum. source: the plane measure() wrote.
@compute @workgroup_size(8, 8)
fn mark(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= Q.dims.xy)) { return; }
  let i = g.y * Q.dims.x + g.x;
  let tile = g.xy / 8u;
  let w = target_plane[i].w;
  target_plane[i].w = w - 4. * floor(w * .25) + 4. * source[tile.y * tiles().x + tile.x].x;
}
