// How far the photon map moves the displayed picture. Each invocation weighs
// one 16 × 16 block, so grain cannot pass for light and a small bright focus
// still counts. The answer is the largest change in any block, in 1/255ths.
@group(0) @binding(0) var<uniform> dims: vec4u;
@group(0) @binding(1) var<storage, read> ebuf: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> answer: array<atomic<u32>>;

const BLOCK: u32 = 16u;

fn shown(light: f32) -> f32 { return pow(clamp(light, 0., 1.), 1. / 2.2) * 255.; }

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) block: vec3u) {
  let first = block.xy * BLOCK;
  if (any(first >= dims.xy)) { return; }
  let end = min(first + BLOCK, dims.xy);
  var sum = vec2f(0.);
  for (var y = first.y; y < end.y; y++) {
    for (var x = first.x; x < end.x; x++) {
      sum += ebuf[dims.x * dims.y + y * dims.x + x].xy;
    }
  }
  let size = end - first;
  // x is the focused light alone, y everything the camera saw.
  let mean = sum / f32(size.x * size.y);
  let change = shown(mean.y) - shown(max(mean.y - mean.x, 0.));
  atomicMax(&answer[0], u32(clamp(change, 0., 255.) * 256.));
}
