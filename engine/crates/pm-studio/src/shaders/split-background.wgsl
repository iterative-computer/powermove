// Divide a finished native frame between the layer holding its geometry and the
// one holding its background, so the compositor can place others between them.
// The albedo guide's spare channel is the nearest first-hit distance (trace.wgsl),
// negative where no sample touched a surface.

// width, height, flags (1: the frame is bottom-up, 2: the geometry layer also
// shows the background, 4: the background layer does)
@group(0) @binding(0) var<uniform> dims: vec4u;
@group(0) @binding(1) var frame: texture_2d<f32>;
@group(0) @binding(2) var<storage, read> guide: array<vec4f>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
  let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
  return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

struct Parts {
  @location(0) geometry: vec4f,
  @location(1) background: vec4f,
}

@fragment
fn fs(@builtin(position) frag: vec4f) -> Parts {
  let p = min(vec2u(frag.xy), dims.xy - 1u);
  let row = select(p.y, dims.y - 1u - p.y, (dims.z & 1u) != 0u);
  let color = textureLoad(frame, p, 0);
  let hit = guide[row * dims.x + p.x].w >= 0.0;
  let first = hit || (dims.z & 2u) != 0u;
  let second = !hit && (dims.z & 4u) != 0u;
  return Parts(select(vec4f(0.0), color, first), select(vec4f(0.0), color, second));
}
