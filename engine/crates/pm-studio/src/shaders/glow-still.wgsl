// What aiming at glowing meshes spares a High frame, block by block. See
// Renderer::still_aim() in glow_aim.rs.
@group(0) @binding(0) var<uniform> Q: vec4u;  // width, height
@group(0) @binding(1) var<storage, read> notes: array<vec4f>;  // still_note() in glow.wgsl
@group(0) @binding(2) var<storage, read_write> blocks: array<vec4f>;

const BLOCK: u32 = 16u;
// Squared levels of 255: one block full of stray dots does not decide alone.
const MOST = 400.;

@compute @workgroup_size(8, 8)
fn measure(@builtin(global_invocation_id) g: vec3u) {
  let size = (Q.xy + BLOCK - 1u) / BLOCK;
  if (any(g.xy >= size)) { return; }
  let first = g.xy * BLOCK;
  let end = min(first + BLOCK, Q.xy);
  var sum = vec3f(0.);
  for (var y = first.y; y < end.y; y++) {
    for (var x = first.x; x < end.x; x++) { sum += notes[y * Q.x + x].xyz; }
  }
  let count = f32((end.x - first.x) * (end.y - first.y));
  let mean = sum / count;
  // As the eye sees it, like glow-aim.wgsl.
  let level = 255. * .45 / (pow(mean.x + .02, .55) * (1. + mean.x));
  blocks[g.y * size.x + g.x] = vec4f(count * min(mean.yz * level * level, vec2f(MOST)), 0., 0.);
}
