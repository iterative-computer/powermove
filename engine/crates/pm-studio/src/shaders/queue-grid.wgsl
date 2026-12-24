// Both pixel queues run 64 lanes per group. Keep small dispatches one
// dimensional. A full 4K queue has 129600 groups, above the device's
// 65535-per-axis limit. Balance rows so only the final group(s) need padding.
fn queue_grid(count: u32) -> vec2u {
  let groups = (count + 63u) / 64u;
  let rows = max(1u, (groups + 65534u) / 65535u);
  return vec2u((groups + rows - 1u) / rows, rows);
}
