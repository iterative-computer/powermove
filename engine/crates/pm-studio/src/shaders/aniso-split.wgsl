// Two-pass exact anisotropic dispatch helper appended to trace.wgsl (RT path).
// Pass 1 traces with SPEC_ANISO disabled and defer_aniso=true; any pixel that
// touches an anisotropic surface (primary or any bounce) bails out untouched
// and appends its pixel index here. Pass 2 replays only those pixels with the
// full SPEC_ANISO=1 kernel via dispatch_workgroups_indirect, preserving
// bit-for-bit identical output without imposing anisotropic register pressure
// on isotropic pixels.
struct AnisoQueue {
  count: atomic<u32>,
  pixels: array<u32>,
}
@group(2) @binding(0) var<storage, read_write> aniso_queue: AnisoQueue;

@compute @workgroup_size(8, 8)
fn main_aniso_pass1(@builtin(global_invocation_id) g: vec3u, @builtin(local_invocation_index) lid: u32) {
  load_wg_lights(lid);
  let w = P.dims.x;
  let h = P.dims.y;
  let at = second_look(g.xy + vec2u(0u, P.part.x));
  if (at.x >= w || at.y >= h) { return; }
  trace_pixel(at, false);
  if (defer_aniso && hit_aniso) {
    let slot = atomicAdd(&aniso_queue.count, 1u);
    aniso_queue.pixels[slot] = at.y * w + at.x;
  }
}

@compute @workgroup_size(64)
fn main_aniso_pass2(@builtin(global_invocation_id) g: vec3u, @builtin(num_workgroups) groups: vec3u, @builtin(local_invocation_index) lid: u32) {
  load_wg_lights(lid);
  let count = atomicLoad(&aniso_queue.count);
  let slot = g.x + g.y * groups.x * 64u;
  if (slot >= count) { return; }
  let idx = aniso_queue.pixels[slot];
  let w = P.dims.x;
  trace_pixel(vec2u(idx % w, idx / w), false);
}
