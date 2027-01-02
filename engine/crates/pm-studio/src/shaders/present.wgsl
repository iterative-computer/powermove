// Present one layer's pixels from a shared trace: a full-screen triangle that
// reads the composed display buffer and the first-hit object ids (gbuf.z), keeping
// only `object` (0 keeps everything). Output is premultiplied RGBA, upright.
// A smaller trace is enlarged before its layers are told apart. Two halves of a
// pixel drawn over each other would let a quarter of what is behind them through.

// dims: width, height, object id + 1 (0: all), flags (1: flip y, 2: include the void)
// size: the target's width, height
struct Present { dims: vec4u, size: vec4u }

@group(0) @binding(0) var<uniform> Q: Present;
@group(0) @binding(1) var<storage, read> display: array<vec4f>;
@group(0) @binding(2) var<storage, read> gbuf: array<vec4f>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
  let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
  return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) frag: vec4f) -> @location(0) vec4f {
  let size = vec2f(Q.size.xy);
  let to = vec2f(frag.x, select(frag.y, size.y - frag.y, (Q.dims.w & 1u) != 0u));
  // Steps of 1/256, as a sampler takes: a target of the trace's size reads its pixels.
  let at = round((to * vec2f(Q.dims.xy) / size - 0.5) * 256.0) / 256.0;
  let first = floor(at);
  let part = at - first;
  var c = vec4f(0.0);
  var id = 0u;
  var most = 0.0;
  for (var k = 0u; k < 4u; k++) {
    let o = vec2f(f32(k & 1u), f32(k >> 1u));
    let share = mix(1.0 - part, part, o);
    let w = share.x * share.y;
    if (w == 0.0) { continue; }
    let p = vec2u(clamp(first + o, vec2f(0.0), vec2f(Q.dims.xy - 1u)));
    let i = p.y * Q.dims.x + p.x;
    c += display[i] * w;
    // The pixel is the layer's that shows most in it.
    if (w > most && display[i].w > 0.0) { most = w; id = u32(gbuf[i].z + 0.5); }
  }
  if (id == 0u && (Q.dims.w & 2u) == 0u) { return vec4f(0.0); }
  if (Q.dims.z != 0u && id != Q.dims.z) {
    // Another layer's object; the void only for the layer that owns the backdrop.
    if (id != 0u) { return vec4f(0.0); }
  }
  return c;
}
