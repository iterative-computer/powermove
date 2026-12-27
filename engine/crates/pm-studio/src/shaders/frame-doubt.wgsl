// How much of a video frame its first rays left noisy. See frame_doubt.rs.
// One invocation a block of 16 x 16 pixels, which goes by the squared doubt that
// trace_pixel notes beside the coverage (see refine.wgsl).
// The frame's size, and the squared doubt from which a block is noisy.
@group(0) @binding(0) var<uniform> dims: vec4u;
@group(0) @binding(1) var<storage, read> accum: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> answer: array<atomic<u32>>;

const BLOCK: u32 = 16u;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) block: vec3u) {
  let first = block.xy * BLOCK;
  if (any(first >= dims.xy)) { return; }
  let end = min(first + BLOCK, dims.xy);
  var sum = 0.;
  for (var y = first.y; y < end.y; y++) {
    for (var x = first.x; x < end.x; x++) {
      let d = floor(accum[y * dims.x + x].w * .25) / 1020.;
      sum += d * d;
    }
  }
  let size = end - first;
  if (sum / f32(size.x * size.y) > bitcast<f32>(dims.z)) { atomicAdd(&answer[0], 1u); }
  atomicAdd(&answer[1], 1u);
}
