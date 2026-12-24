// Where the next frame aims at glowing meshes. See glow_aim.rs.
@group(0) @binding(0) var<uniform> Q: vec4u;  // width, height, frame
@group(0) @binding(1) var<storage, read_write> ebuf: array<vec4f>;

const BLOCK: u32 = 16u;
// The noise that aiming must spare, in 1/255ths of the display.
const CALM = 1.;
// Aiming makes a sample cost more than twice as much. Where it would spare less
// than this share of the variance left, more samples without it are cheaper.
const WORTH = 1.2;
// What aiming really spares, for each unit that note_glow_odds() expects.
const SPARED = .5;

fn blocks() -> vec2u { return (Q.xy + BLOCK - 1u) / BLOCK; }
// The same place as in aim_row() of trace.wgsl. x: aiming helps, y: aim,
// z: the share of the variance it last spared here, w: the largest close by.
fn row(b: vec2u) -> u32 {
  let tiles = (Q.xy + 7u) / 8u;
  return 2u * Q.x * Q.y + 257u + tiles.x * tiles.y + b.y * blocks().x + b.x;
}

@compute @workgroup_size(8, 8)
fn measure(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= blocks())) { return; }
  let at = row(g.xy);
  // A block that did not aim measured nothing.
  if (Q.z > 0u && ebuf[at].y < .5) { ebuf[at].x = 0.; return; }
  let first = g.xy * BLOCK;
  let end = min(first + BLOCK, Q.xy);
  var sum = vec4f(0.);
  for (var y = first.y; y < end.y; y++) {
    for (var x = first.x; x < end.x; x++) { sum += ebuf[Q.x * Q.y + y * Q.x + x]; }
  }
  let size = end - first;
  // y is what the camera saw, z the variance that aiming spared each pixel,
  // w the variance left.
  let mean = sum / f32(size.x * size.y);
  // Weighed as trace_pixel() weighs doubt: highlights are not all white.
  let spared = 255. * .45 * sqrt(mean.z) / (pow(mean.y + .02, .55) * (1. + mean.y));
  let share = select(0., min(SPARED * mean.z / max(mean.w, 1e-12), 4.), spared > CALM);
  ebuf[at] = vec4f(select(0., 1., share > WORTH), ebuf[at].y, share, ebuf[at].w);
}

// Things move: aim up to two blocks away too.
@compute @workgroup_size(8, 8)
fn spread(@builtin(global_invocation_id) g: vec3u) {
  if (any(g.xy >= blocks())) { return; }
  let last = vec2i(blocks()) - 1;
  // One block of every four by four in turn, so that one is always close by.
  var aim = (g.x % 4u + 4u * (g.y % 4u)) == (Q.z * 7u) % 16u;
  var share = 0.;
  for (var k = 0; k < 25; k++) {
    let away = vec2i(k % 5, k / 5) - 2;
    let near = ebuf[row(vec2u(clamp(vec2i(g.xy) + away, vec2i(0), last)))];
    aim = aim || near.x > .5;
    if (all(abs(away) <= vec2i(1))) { share = max(share, near.z); }
  }
  let at = row(g.xy);
  ebuf[at] = vec4f(ebuf[at].x, select(0., 1., aim), ebuf[at].z, min(share, WORTH));
}
