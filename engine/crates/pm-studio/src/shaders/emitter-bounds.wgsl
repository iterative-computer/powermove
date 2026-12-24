// One block of a mesh placement, with its current object-to-world rows.
struct Block { x: vec4f, y: vec4f, z: vec4f, range: vec4u }
@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read> tris: array<Tri>;
@group(0) @binding(3) var<storage, read> materials: array<MaterialRecord>;
@group(0) @binding(7) var<storage, read_write> marks: array<atomic<u32>>;
@group(0) @binding(10) var<storage, read_write> blocks: array<Block>;
@group(0) @binding(11) var<storage, read> pos: array<vec4f>;

// A long diagonal can fit in a narrow strip even when its bounding box
// covers hundreds of pixels. Rasterize the strip parallel to the longest
// projected axis. The visibility rays decide actual coverage and occlusion.
fn mark_strip(points: array<vec2f, 3>, span: vec2f, start: vec2u, last: vec2u) {
  let flip = span.y > span.x;
  var a = select(points[0], points[0].yx, flip);
  var b = select(points[1], points[1].yx, flip);
  var c = select(points[2], points[2].yx, flip);
  if (a.x > b.x) { let tmp = b; b = a; a = tmp; }
  if (b.x > c.x) { let tmp = b; b = c; c = tmp; }
  if (a.x > b.x) { let tmp = b; b = a; a = tmp; }
  let slope = (c.y - a.y) / (c.x - a.x);
  let offset = (b.y - a.y) - (b.x - a.x) * slope;
  let lo = select(start, start.yx, flip);
  let hi = select(last, last.yx, flip);
  // The middle vertex gives the maximum departure from the line ac.
  // Add a guard for pixel-coordinate rounding and cap the number of
  // atomic stores, including the two partially covered ends of a column.
  let lower = min(0., offset) + min(0., slope) - 0.004;
  let upper = max(0., offset) + max(0., slope) + 0.004;
  let rows = u32(ceil(upper - lower)) + 1u;
  if (abs(offset) > 3. || (hi.x - lo.x + 1u) * rows > 160u) { return; }
  // Prefer the denser survey wherever a long stroke overlaps a small one.
  for (var x = lo.x; x <= hi.x; x++) {
    let y0 = a.y + (f32(x) - a.x) * slope;
    let first = max(lo.y, u32(max(0., y0 + lower)));
    let end = min(min(hi.y, u32(max(0., y0 + upper))), first + rows - 1u);
    for (var y = first; y <= end; y++) {
      let p = select(vec2u(x,y), vec2u(y,x), flip);
      atomicMax(&marks[4u*(p.y*P.dims.x+p.x)], bitcast<u32>(2.));
    }
  }
}

fn mark_bounds(t: u32, block: Block) {
  let m = materials[u32(tris[t].uv2m.z)].base;
  if (m.maps.y >= 0. || all(m.emit.xyz <= vec3f(0.))) { return; }
  let size = vec2f(P.dims.xy);
  var points: array<vec2f, 3>;
  var lo = size;
  var hi = vec2f(0.);
  for (var i = 0u; i < 3u; i++) {
    let v = vec4f(pos[3u*t+i].xyz, 1.);
    let d = vec3f(dot(block.x,v), dot(block.y,v), dot(block.z,v)) - P.cam_pos.xyz;
    let depth = dot(P.cam_fwd.xyz,d);
    if (depth <= 0.) { return; }
    let xy = vec2f(dot(P.cam_right.xyz,d)/P.cam_right.w, -dot(P.cam_up.xyz,d)/P.cam_up.w);
    let pixel = 0.5 * size * (vec2f(1.) + xy/depth);
    points[i] = pixel;
    lo = min(lo, pixel);
    hi = max(hi, pixel);
  }
  // Include thin strokes longer than eight pixels. Keep the work per
  // triangle bounded, even for light panels and near-plane intersections.
  if (any(lo >= size) || any(hi <= vec2f(0.))) { return; }
  let span = hi - lo + vec2f(1.);
  if (max(span.x, span.y) > 81.) { return; }
  let start = vec2u(max(lo, vec2f(0.)));
  let last = min(vec2u(hi), P.dims.xy - vec2u(1u));
  if (span.x * span.y > 81.) {
    mark_strip(points, span, start, last);
    return;
  }
  for (var y = start.y; y <= last.y; y++) {
    for (var x = start.x; x <= last.x; x++) {
      atomicMax(&marks[4u*(y*P.dims.x+x)], bitcast<u32>(1.));
    }
  }
}

@compute @workgroup_size(64)
fn project_emitters(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) lane: u32) {
  let block = blocks[group.x];
  for (var i = lane; i < block.range.y; i += 64u) {
    mark_bounds(block.range.x + i, block);
  }
}
