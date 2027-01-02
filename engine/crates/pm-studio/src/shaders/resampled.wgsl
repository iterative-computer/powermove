// Native spatiotemporal ReSTIR DI (direct light) and ultra-lean ReSTIR GI
// (diffuse indirect-bounce reservoirs with checkerboard temporal amortization
// and multi-sample sub-pixel reuse). Final/Refine (mode() == 0) never compile
// or run this module and retain the exact portable unbiased MIS estimator.
struct Reservoir { key: vec4u, weights: vec4f, surface: vec4f, normal: vec4f }
struct Resampling {
  dims: vec4u,      // x: width, y: height, z: di_history_valid, w: flags
  offsets: vec4u,   // x/y: GI output/input offsets, z: tile refresh phase
  prev_pos: vec4f,
  prev_fwd: vec4f,
  prev_right: vec4f,
  prev_up: vec4f,
}
@group(2) @binding(0) var<uniform> R: Resampling;
@group(2) @binding(1) var<storage, read> reservoirs_in: array<Reservoir>;
@group(2) @binding(2) var<storage, read_write> reservoirs_out: array<Reservoir>;

// ── Ultra-lean per-pixel / per-path private state (96 bytes total) ──────────
// Bit layout of gi_state:
//   bit 0: active candidate trace
//   bit 1: bounce-1 hit recorded
//   bits 2..3: hit_kind (0=direct/mirror, 1=finite diffuse surface, 2=distant analytic sky)
//   bit 4: pixel reservoir written
//   bit 5: pixel cache valid for sub-samples i >= 1
//   bit 6: cached has_sample
//   bit 7: cached is_distant
//   bit 8: primary surface receives shadows
var<private> reservoir_pixel: u32;
var<private> reservoir_used: bool;
var<private> gi_state: u32;
var<private> gi_vis_obj: u32;
var<private> gi_vis_p: vec3f;      // reused as cached primary pos after finalize
var<private> gi_vis_rough: f32;
var<private> gi_vis_n: vec3f;      // reused as cached primary normal after finalize
var<private> gi_w_or_nl: f32;      // init_nl during trace; cached W after finalize
var<private> gi_diff_rho: vec3f;   // primary diffuse coeff = tp * diff_albedo / (w.diff * PI)
var<private> gi_samp_pos: vec3f;   // bounce-1 pos/dir during trace; cached winner pos/dir after
var<private> gi_samp_n: vec3f;     // bounce-1 normal during trace; cached direct_bounce after
var<private> gi_saved_rad: vec3f;  // direct rad during trace; cached (lo * vis) after

fn resamp_ortho_on() -> bool { return (R.dims.w & 1u) != 0u; }
override reservoir_flags: u32;
fn di_enabled() -> bool { return (reservoir_flags & 1u) != 0u; }
fn gi_enabled() -> bool { return (reservoir_flags & 2u) != 0u; }
fn gi_history_valid() -> bool { return (R.dims.w & 8u) != 0u; }

fn gi_luminance(c: vec3f) -> f32 {
  return max(dot(c, vec3f(0.2126, 0.7152, 0.0722)), 0.0);
}

fn gi_oct_decode(e: vec2f) -> vec3f {
  var v = vec3f(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
  if (v.z < 0.0) {
    let s = select(vec2f(-1.0), vec2f(1.0), v.xy >= vec2f(0.0));
    v = vec3f((1.0 - abs(v.yx)) * s, v.z);
  }
  return safe_normalize(v);
}

fn gi_clamp_radiance(c: vec3f) -> vec3f {
  if (any(c != c) || any(abs(c) > vec3f(1e15))) { return vec3f(0.0); }
  let clean = max(c, vec3f(0.0));
  let cap = select(f32(P.counts.w), 64.0, P.counts.w == 0u);
  let lum = gi_luminance(clean);
  if (lum > cap && lum > 1e-6) {
    return clean * (cap / lum);
  }
  return clean;
}

fn gi_reproject_center(p: vec3f) -> vec3i {
  if (abs(R.prev_right.w) <= 1e-6 || abs(R.prev_up.w) <= 1e-6) {
    return vec3i(0, 0, 0);
  }
  let to_p = p - R.prev_pos.xyz;
  let z = dot(to_p, R.prev_fwd.xyz);
  if (z <= 1e-4) { return vec3i(0, 0, 0); }
  let scale = select(z, 1.0, resamp_ortho_on());
  let ndc = vec2f(
    dot(to_p, R.prev_right.xyz) / (scale * R.prev_right.w),
    -dot(to_p, R.prev_up.xyz) / (scale * R.prev_up.w),
  );
  if (any(ndc != ndc)) { return vec3i(0, 0, 0); }
  let dims = vec2f(f32(R.dims.x), f32(R.dims.y));
  let px = vec2i(floor((ndc * 0.5 + 0.5) * dims));
  return vec3i(px.x, px.y, 1);
}

// Five spare bits store a half-stop direct-light guide. It only validates
// diffuse history. The current frame always supplies the actual direct light.
fn gi_light_band(rad: vec3f) -> u32 {
  return u32(clamp(round(2.0 * log2(max(gi_luminance(rad), 1.0 / 1024.0))) + 20.0, 0.0, 31.0));
}

// Parallel faces of the same mesh can pass object, normal and distance
// checks. Reject a separation along the normal larger than one pixel.
fn gi_plane_tolerance(p: vec3f) -> f32 {
  let depth = select(abs(dot(p - P.cam_pos.xyz, P.cam_fwd.xyz)), 1.0, resamp_ortho_on());
  return max(2.0 * abs(P.cam_up.w) * depth / f32(P.dims.y), ray_epsilon() * 8.0);
}

fn gi_pack_reservoir(
  vis_p: vec3f,
  vis_obj: u32,
  vis_n: vec3f,
  rough: f32,
  light_band: u32,
  samp_pos: vec3f,
  samp_n: vec3f,
  lo: vec3f,
  w_val: f32,
  m_count: u32,
  valid: bool,
  has_sample: bool,
  is_distant: bool,
) -> Reservoir {
  let rough_u8 = u32(clamp(round(rough * 255.0), 0.0, 255.0));
  let packed_meta = (m_count & 0xffffu)
    | (select(0u, 1u, valid) << 16u)
    | (rough_u8 << 17u)
    | (select(0u, 1u, has_sample) << 25u)
    | (select(0u, 1u, is_distant) << 26u)
    | (light_band << 27u);
  return Reservoir(
    vec4u(bitcast<u32>(lo.x), bitcast<u32>(lo.y), bitcast<u32>(lo.z), packed_meta),
    vec4f(samp_pos, w_val),
    vec4f(vis_p, bitcast<f32>(vis_obj)),
    vec4f(oct_encode(vis_n), oct_encode(samp_n)),
  );
}

struct GiMerge {
  xs: vec3f,
  ns: vec3f,
  lo: vec3f,
  nl: f32,
  target_p: f32,
  total_w: f32,
  candidates: u32,
  flags: u32, // bit0=has_sample, bit1=is_distant, bit2=from_history
}

fn gi_merge_history(
  vis_p: vec3f,
  vis_n: vec3f,
  vis_obj: u32,
  vis_rough: f32,
  light_band: u32,
  initial: GiMerge,
) -> GiMerge {
  var st = initial;
  if (!gi_history_valid()) { return st; }
  let reproj = gi_reproject_center(vis_p);
  if (reproj.z == 0) { return st; }
  let center = reproj.xy;
  let cam_dist = length(vis_p - P.cam_pos.xyz);
  let plane_tol = gi_plane_tolerance(vis_p);
  let base_angle = rnd() * 2.0 * PI;
  let axis = vec2f(cos(base_angle), sin(base_angle));
  let gi_in_base = R.offsets.y;
  // 1 temporal center + 2 stratified spatial neighbors.
  for (var k = 0u; k < 3u; k++) {
    var offset = vec2i(0, 0);
    if (k > 0u) {
      let radius = mix(3.0, 9.0, rnd());
      offset = vec2i(round(axis * select(-radius, radius, k == 1u)));
    }
    let pixel = center + offset;
    if (any(pixel < vec2i(0)) || any(pixel >= vec2i(R.dims.xy))) { continue; }
    let h = reservoirs_in[gi_in_base + u32(pixel.y) * R.dims.x + u32(pixel.x)];
    let packed_meta = h.key.w;
    let h_valid = ((packed_meta >> 16u) & 1u) != 0u;
    let h_m = packed_meta & 0xffffu;
    if (!h_valid || h_m == 0u) { continue; }
    // One stochastic light sample cannot distinguish a penumbra from a
    // lighting change. Use the brightness guard on native multi-light rigs.
    if (mode() == 3u && P.counts.x >= 4u &&
        abs(i32(packed_meta >> 27u) - i32(light_band)) > 4) { continue; }

    let h_obj = bitcast<u32>(h.surface.w);
    if (h_obj != vis_obj) { continue; }
    let h_vis_n = gi_oct_decode(h.normal.xy);
    if (dot(h_vis_n, vis_n) < 0.92) { continue; }
    let h_rough = f32((packed_meta >> 17u) & 0xffu) * (1.0 / 255.0);
    if (abs(h_rough - vis_rough) > 0.15) { continue; }
    let pos_tol = max(select(0.06, 0.03, k == 0u) * cam_dist, ray_epsilon() * 8.0);
    if (distance(h.surface.xyz, vis_p) > pos_tol) { continue; }
    if (abs(dot(h.surface.xyz - vis_p, vis_n)) > plane_tol) { continue; }

    let count = min(h_m, select(8u, 20u, k == 0u));
    let h_has_sample = ((packed_meta >> 25u) & 1u) != 0u;
    let h_is_distant = ((packed_meta >> 26u) & 1u) != 0u;
    let h_w = h.weights.w;
    if (!h_has_sample || !(h_w > 0.0 && h_w < 1e10)) {
      st.candidates += count;
      continue;
    }

    let h_lo = vec3f(bitcast<f32>(h.key.x), bitcast<f32>(h.key.y), bitcast<f32>(h.key.z));
    if (any(h_lo != h_lo) || any(h_lo < vec3f(0.0))) {
      st.candidates += count;
      continue;
    }

    var dir = vec3f(0.0);
    var h_samp_n = vec3f(0.0, 1.0, 0.0);
    var jacobian = 1.0;
    if (h_is_distant) {
      dir = safe_normalize(h.weights.xyz);
      h_samp_n = -dir;
      if (dot(dir, vis_n) <= 1e-4) {
        st.candidates += count;
        continue;
      }
    } else {
      let to_xs = h.weights.xyz - vis_p;
      let r_v2 = dot(to_xs, to_xs);
      let r_v = sqrt(r_v2);
      if (r_v < max(ray_epsilon() * 4.0, 1e-4)) {
        st.candidates += count;
        continue;
      }
      dir = to_xs / r_v;
      if (dot(dir, vis_n) <= 1e-4) {
        st.candidates += count;
        continue;
      }
      h_samp_n = gi_oct_decode(h.normal.zw);
      let to_q = h.surface.xyz - h.weights.xyz;
      let r_q2 = dot(to_q, to_q);
      let r_q = sqrt(r_q2);
      if (r_q < 1e-4) {
        st.candidates += count;
        continue;
      }
      let cos_q = dot(h_samp_n, to_q / r_q);
      let cos_v = dot(h_samp_n, -dir);
      if (cos_q <= 0.05 || cos_v <= 0.05) {
        st.candidates += count;
        continue;
      }
      let raw_j = (cos_v * r_q2) / max(cos_q * r_v2, 1e-20);
      if (!(raw_j >= 0.1 && raw_j <= 10.0)) {
        st.candidates += count;
        continue;
      }
      jacobian = clamp(raw_j, 0.1, 4.0);
    }

    let nl = max(dot(vis_n, dir), 0.0);
    let p_hat = nl * gi_luminance(h_lo);
    let weight = p_hat * jacobian * h_w * f32(count);
    st.candidates += count;
    if (weight > 0.0 && weight < 1e20) {
      st.total_w += weight;
      if (rnd() * st.total_w < weight) {
        st.xs = h.weights.xyz;
        st.ns = h_samp_n;
        st.lo = h_lo;
        st.nl = nl;
        st.target_p = p_hat;
        st.flags = 1u | select(0u, 2u, h_is_distant) | 4u;
      }
    }
  }
  return st;
}

// ── Hook overrides for trace.wgsl ───────────────────────────────────────────
fn resampling_begin_pixel(idx: u32) {
  reservoir_pixel = idx;
  reservoir_used = false;
  gi_state = 0u;
  if (di_enabled()) {
    reservoirs_out[idx].key.w = 0u;
  }
  if (gi_enabled()) {
    reservoirs_out[R.offsets.x + idx].key.w = 0u;
  }
}

fn gi_active() -> bool {
  return gi_enabled();
}

fn gi_single_indirect_light() -> bool {
  return (gi_state & 1u) != 0u && P.counts.x > 1u && P.counts.x <= 8u;
}

fn gi_fast_rr() -> bool {
  return (gi_state & 1u) != 0u;
}

fn gi_covers_rough(roughness: f32) -> bool {
  return gi_enabled() && gi_history_valid() && roughness >= 0.25;
}

fn gi_try_reuse_diffuse(
  p: vec3f,
  n: vec3f,
  ng: vec3f,
  coeff: vec3f,
  rough: f32,
  obj: u32,
  recv_shadow: bool,
  rad: ptr<function, vec3f>,
) -> bool {
  if (!gi_enabled() || mode() == 0u || P.counts.y == 0u) { return false; }

  // Fast path 1: multi-sample sub-pixel reuse (i >= 1) on the same surface.
  // Reuses already-verified spatiotemporal GI with zero bounce or visibility rays.
  if (cur_sample_idx > 0u && (gi_state & 32u) != 0u) {
    if (obj == gi_vis_obj && dot(n, gi_vis_n) >= 0.92 && abs(rough - gi_vis_rough) <= 0.15) {
      let cam_dist = length(p - P.cam_pos.xyz);
      if (distance(p, gi_vis_p) <= max(0.03 * cam_dist, ray_epsilon() * 8.0)
          && abs(dot(p - gi_vis_p, n)) <= gi_plane_tolerance(p)) {
        if ((gi_state & 64u) != 0u && gi_w_or_nl > 0.0) {
          var dir = vec3f(0.0);
          var dir_ok = false;
          if ((gi_state & 128u) != 0u) {
            dir = safe_normalize(gi_samp_pos);
            dir_ok = dot(dir, ng) > 1e-4 && dot(dir, n) > 1e-4;
          } else {
            let to_xs = gi_samp_pos - p;
            let dist = length(to_xs);
            if (dist > max(ray_epsilon() * 4.0, 1e-4)) {
              dir = to_xs / dist;
              dir_ok = dot(dir, ng) > 1e-4 && dot(dir, n) > 1e-4;
            }
          }
          if (dir_ok) {
            let nl = max(dot(n, dir), 0.0);
            *rad += limit_indirect(coeff * nl * gi_saved_rad * gi_w_or_nl, true);
          }
        }
        if (any(gi_samp_n > vec3f(0.0))) {
          let ratio = clamp(coeff / max(gi_diff_rho, vec3f(1e-4)), vec3f(0.0), vec3f(2.0));
          *rad += gi_samp_n * ratio;
        }
        return true;
      }
    }
    return false;
  }

  // Fast path 2: workgroup-coherent (8x8 tile) temporal GI amortization.
  // Aligning to 8x8 compute workgroups keeps all 32 SIMD lanes coherent so
  // reuse-only workgroups retire immediately without waiting on sibling lanes
  // tracing multi-bounce paths. One in four tiles refreshes fresh every frame
  // once history is converged (candidates >= 8); during early warm-up
  // (candidates 4..7) half refresh; any disocclusion or occlusion traces fresh.
  if (cur_sample_idx == 0u && (gi_state & 16u) == 0u && gi_history_valid()) {
    let tx = (reservoir_pixel % R.dims.x) >> 3u;
    let ty = (reservoir_pixel / R.dims.x) >> 3u;
    let phase = (tx + ty * 2u + R.offsets.z) & 3u;
    if (phase != 0u) {
      let min_cand = select(8u, 4u, phase == 2u);
      let empty = GiMerge(vec3f(0.0), vec3f(0.0, 1.0, 0.0), vec3f(0.0), 0.0, 0.0, 0.0, 0u, 0u);
      let band = gi_light_band(*rad);
      let merged = gi_merge_history(p, n, obj, rough, band, empty);
      let has_sample = (merged.flags & 1u) != 0u;
      let is_distant = (merged.flags & 2u) != 0u;
      if (merged.candidates >= min_cand && has_sample && merged.target_p > 0.0) {
        let W = merged.total_w / max(f32(merged.candidates) * merged.target_p, 1e-20);
        if (W > 0.0 && W < 1e10 && (W == W)) {
          var dir = vec3f(0.0);
          var vis_dist = BIG;
          var dir_ok = false;
          if (is_distant) {
            dir = safe_normalize(merged.xs);
            dir_ok = dot(dir, ng) > 1e-4 && dot(dir, n) > 1e-4;
          } else {
            let to_xs = merged.xs - p;
            let dist = length(to_xs);
            if (dist > max(ray_epsilon() * 4.0, 1e-4)) {
              dir = to_xs / dist;
              vis_dist = max(dist - max(ray_epsilon() * 6.0, dist * 2e-3), 0.0);
              dir_ok = dot(dir, ng) > 1e-4 && dot(dir, n) > 1e-4;
            }
          }
          if (dir_ok) {
            var vis = vec3f(1.0);
            if (shadows_on() && recv_shadow) {
              vis = transmittance(p, dir, vis_dist);
            }
            if (any(vis > vec3f(0.0))) {
              let out_m = clamp(merged.candidates - 1u, 1u, 16u);
              reservoirs_out[R.offsets.x + reservoir_pixel] = gi_pack_reservoir(
                p, obj, n, rough, band, merged.xs, merged.ns, merged.lo, W, out_m,
                true, true, is_distant,
              );
              gi_vis_p = p;
              gi_vis_n = n;
              gi_vis_obj = obj;
              gi_vis_rough = rough;
              gi_diff_rho = coeff;
              gi_samp_pos = merged.xs;
              gi_samp_n = vec3f(0.0);
              gi_saved_rad = merged.lo * vis;
              gi_w_or_nl = W;
              gi_state = 16u | 32u | 64u | select(0u, 128u, is_distant);
              *rad += limit_indirect(coeff * max(dot(n, dir), 0.0) * gi_saved_rad * W, true);
              return true;
            }
          }
        }
      }
    }
  }
  return false;
}

fn gi_begin_candidate(
  p: vec3f,
  n: vec3f,
  coeff: vec3f,
  rough: f32,
  obj: u32,
  recv_shadow: bool,
  init_nl: f32,
  saved_rad: vec3f,
) -> bool {
  if (!gi_enabled() || mode() == 0u || P.counts.y == 0u || (gi_state & 16u) != 0u) {
    return false;
  }
  gi_state = (gi_state & (16u | 32u | 64u | 128u)) | 1u | select(0u, 256u, recv_shadow);
  gi_vis_p = p;
  gi_vis_n = n;
  gi_vis_obj = obj;
  gi_vis_rough = rough;
  gi_diff_rho = coeff;
  gi_w_or_nl = init_nl;
  gi_saved_rad = saved_rad;
  gi_samp_pos = vec3f(0.0);
  gi_samp_n = vec3f(0.0, 1.0, 0.0);
  return true;
}

fn gi_record_direct_hit() {
  if ((gi_state & 3u) == 1u) {
    gi_state = (gi_state & ~12u) | 2u; // hit_recorded=1, hit_kind=0
  }
}

fn gi_record_miss(rd: vec3f, analytic_only: bool) {
  if ((gi_state & 3u) == 1u) {
    if (analytic_only) {
      gi_state = (gi_state & ~12u) | 2u | 8u; // hit_recorded=1, hit_kind=2
      gi_samp_pos = safe_normalize(rd);
      gi_samp_n = -gi_samp_pos;
    } else {
      gi_state = (gi_state & ~12u) | 2u; // hit_recorded=1, hit_kind=0
    }
  }
}

fn gi_record_surface_hit(pos: vec3f, ng: vec3f, diffuse_like: bool) {
  if ((gi_state & 3u) == 1u) {
    if (diffuse_like) {
      gi_state = (gi_state & ~12u) | 2u | 4u; // hit_recorded=1, hit_kind=1
      gi_samp_pos = pos;
      gi_samp_n = safe_normalize(ng);
    } else {
      gi_state = (gi_state & ~12u) | 2u; // hit_recorded=1, hit_kind=0
    }
  }
}

fn gi_finalize(rad: ptr<function, vec3f>) {
  if ((gi_state & 1u) == 0u) { return; }
  let hit_kind = (gi_state >> 2u) & 3u;
  let recv_shadow = (gi_state & 256u) != 0u;
  gi_state = gi_state & ~1u;

  let candidate_lo = *rad;
  var direct_bounce_rad = vec3f(0.0);
  var init_st = GiMerge(vec3f(0.0), vec3f(0.0, 1.0, 0.0), vec3f(0.0), 0.0, 0.0, 0.0, 1u, 0u);

  if (hit_kind == 0u) {
    if (!any(candidate_lo != candidate_lo) && all(abs(candidate_lo) < vec3f(1e15))) {
      direct_bounce_rad = limit_indirect(gi_diff_rho * PI * max(candidate_lo, vec3f(0.0)), true);
    }
  } else {
    let lo = gi_clamp_radiance(candidate_lo);
    let lum = gi_luminance(lo);
    let p_hat = gi_w_or_nl * lum;
    let w_init = PI * lum;
    if (p_hat > 0.0 && w_init > 0.0 && w_init < 1e20) {
      init_st.xs = gi_samp_pos;
      init_st.ns = gi_samp_n;
      init_st.lo = lo;
      init_st.nl = gi_w_or_nl;
      init_st.target_p = p_hat;
      init_st.total_w = w_init;
      init_st.flags = 1u | select(0u, 2u, hit_kind == 2u);
    }
  }

  let band = gi_light_band(gi_saved_rad);
  let merged = gi_merge_history(gi_vis_p, gi_vis_n, gi_vis_obj, gi_vis_rough, band, init_st);
  let has_sample = (merged.flags & 1u) != 0u;
  let is_distant = (merged.flags & 2u) != 0u;
  let from_history = (merged.flags & 4u) != 0u;

  let W = select(
    0.0,
    merged.total_w / max(f32(merged.candidates) * merged.target_p, 1e-20),
    has_sample && merged.target_p > 0.0,
  );
  let ok = has_sample && W > 0.0 && W < 1e10 && (W == W);
  var vis = vec3f(1.0);
  var store_has_sample = ok;
  var store_w = select(0.0, W, ok);

  if (ok && from_history && shadows_on() && recv_shadow) {
    if (is_distant) {
      vis = transmittance(gi_vis_p, safe_normalize(merged.xs), BIG);
    } else {
      let to_xs = merged.xs - gi_vis_p;
      let dist = length(to_xs);
      let dir = to_xs / max(dist, 1e-20);
      let vis_dist = max(dist - max(ray_epsilon() * 6.0, dist * 2e-3), 0.0);
      vis = transmittance(gi_vis_p, dir, vis_dist);
    }
    if (all(vis <= vec3f(0.0))) {
      store_has_sample = false;
      store_w = 0.0;
    }
  }

  let out_m = select(min(merged.candidates, 24u), min(merged.candidates, 4u), ok && !store_has_sample);
  reservoirs_out[R.offsets.x + reservoir_pixel] = gi_pack_reservoir(
    gi_vis_p, gi_vis_obj, gi_vis_n, gi_vis_rough, band,
    merged.xs, merged.ns, merged.lo, store_w, out_m,
    true, store_has_sample, is_distant,
  );

  var gi_contrib = vec3f(0.0);
  if (store_has_sample) {
    gi_contrib = limit_indirect(gi_diff_rho * merged.nl * merged.lo * store_w * vis, true);
  }
  *rad = gi_saved_rad + direct_bounce_rad + gi_contrib;

  // Populate compact per-pixel cache in the same private slots for sub-samples i >= 1.
  gi_state = 16u;
  if (merged.candidates >= 4u) {
    gi_state = 16u | 32u | select(0u, 64u, store_has_sample) | select(0u, 128u, is_distant);
    gi_samp_pos = merged.xs;
    gi_samp_n = direct_bounce_rad;
    gi_saved_rad = merged.lo * vis;
    gi_w_or_nl = store_w;
  }
}

// ── Native Live / many-light direct-light reservoirs (ReSTIR DI) ────────────
struct DirectCandidate { sample: LightSample, f: vec3f, importance: f32 }
fn direct_candidate(li: u32, pmf: f32, sample_seed: u32, p: vec3f, n: vec3f, v: vec3f, m: Material, w: Lobes, floor_hit: bool) -> DirectCandidate {
  let surface_group = select(shading.light_group, 0u, floor_hit);
  if (!light_links_surface(li, surface_group)) {
    return DirectCandidate(LightSample(vec3f(0.0), 0.0, vec3f(0.0), 0.0), vec3f(0.0), 0.0);
  }
  let saved_seed = seed; seed = sample_seed;
  let light = light_at(li);
  let s = sample_light(light, p); seed = saved_seed;
  var f = vec3f(0.0); var pb = 0.0;
  if (s.pdf > 0.0) {
    if (floor_hit) {
      let nl = max(dot(n, s.dir), 0.0);
      f = vec3f(P.env_horizon.w * nl / PI);
      pb = nl / PI;
    } else if (glass_exit_nee && dot(n, s.dir) < 0.0) {
      let tp_tr = eval_transmit_pdf(m, w, n, v, s.dir);
      f = tp_tr.total * photon_owed;
      pb = tp_tr.pdf;
    } else {
      let rp = eval_reflect_pdf(m, w, n, v, s.dir);
      f = beside_photons(rp);
      pb = rp.pdf;
    }
    let pl = s.pdf * pmf;
    let mis = select(1., pl * pl / max(pl * pl + pb * pb, 1e-20), !shadowless(light));
    f *= s.radiance * mis / max(s.pdf, 1e-20);
  }
  let importance = max(dot(f, vec3f(0.2126, 0.7152, 0.0722)), 0.0);
  return DirectCandidate(s, f, importance);
}
fn sample_lights(p: vec3f, n: vec3f, v: vec3f, m: Material, w: Lobes) -> vec3f {
  if (!reuses_lights()) { return sample_lights_uniform(p, n, v, m, w); }
  return reused_lights(p, n, v, m, w, false);
}
fn sample_floor_lights(p: vec3f) -> vec3f {
  if (!reuses_lights()) { return sample_floor_lights_uniform(p); }
  let n = vec3f(0.0, 1.0, 0.0);
  return reused_lights(p, n, n, floor_material(), Lobes(0.0, 0.0, 1.0, 0.0, 0.0), true);
}
fn reuses_lights() -> bool { return di_enabled() && mode() != 0u && P.counts.x != 0u && !reservoir_used; }
fn reused_lights(p: vec3f, n: vec3f, v: vec3f, m: Material, w: Lobes, floor_hit: bool) -> vec3f {
  reservoir_used = true;
  var chosen_light = 0u; var chosen_seed = 1u; var chosen_target = 0.0;
  var total_weight = 0.0; var candidates = 0u;
  let fresh = select(2u, 4u, P.counts.x > 8u);
  for (var j = 0u; j < fresh; j++) {
    // Reuse the probability for both MIS and the fresh reservoir weight.
    // Reprojected samples still need a new density at the current point.
    let pick = pick_light(p, false);
    let li = pick.index;
    let rs = pcg(seed); seed = pcg(rs);
    let c = direct_candidate(li, pick.pmf, rs, p, n, v, m, w, floor_hit);
    let weight = c.importance / max(pick.pmf, 1e-20);
    total_weight += weight; candidates++;
    if (weight > 0.0 && rnd() * total_weight < weight) { chosen_light = li; chosen_seed = rs; chosen_target = c.importance; }
  }
  let recv_sig = bitcast<f32>(
    (select(shading.light_group, 0u, floor_hit) & 0x00ffffffu)
      | select(0u, 0x01000000u, floor_hit)
      | select(0u, 0x02000000u, glass_exit_nee)
  );
  if (R.dims.z != 0u) {
    let reproj = gi_reproject_center(p);
    if (reproj.z != 0) {
      let center = reproj.xy;
      for (var neighbor = 0u; neighbor < 2u; neighbor++) {
        var offset = vec2i(0);
        if (neighbor > 0u) {
          let angle = rnd() * 2.0 * PI;
          offset = vec2i(round(vec2f(cos(angle), sin(angle)) * 2.0));
        }
        let pixel = center + offset;
        if (any(pixel < vec2i(0)) || any(pixel >= vec2i(R.dims.xy))) { continue; }
        let h = reservoirs_in[u32(pixel.y) * R.dims.x + u32(pixel.x)];
        if (h.key.z == 0u || h.normal.w != recv_sig || dot(h.normal.xyz, n) < 0.95 || distance(h.surface.xyz, p) > max(0.02 * length(p - P.cam_pos.xyz), ray_epsilon() * 4.0)) { continue; }
        let count = min(h.key.z, 16u);
        candidates += count;
        if (h.key.w != 0u && h.key.x < P.counts.x) {
          let c = direct_candidate(h.key.x, light_selection_pdf(h.key.x, p), h.key.y, p, n, v, m, w, floor_hit);
          let weight = c.importance * h.weights.x * f32(count);
          total_weight += weight;
          if (weight > 0.0 && rnd() * total_weight < weight) { chosen_light = h.key.x; chosen_seed = h.key.y; chosen_target = c.importance; }
        }
      }
    }
  }
  let normalization = total_weight / max(f32(candidates) * chosen_target, 1e-20);
  let valid = u32(chosen_target > 0.0 && normalization > 0.0 && normalization < 1e15);
  reservoirs_out[reservoir_pixel] = Reservoir(vec4u(chosen_light, chosen_seed, candidates, valid), vec4f(normalization, chosen_target, 0.0, 0.0), vec4f(p, 1.0), vec4f(n, recv_sig));
  if (valid == 0u) { return vec3f(0.0); }
  let c = direct_candidate(chosen_light, light_selection_pdf(chosen_light, p), chosen_seed, p, n, v, m, w, floor_hit);
  var visibility = vec3f(1.0); let light = light_at(chosen_light);
  let shadow_origin = select(p, glass_exit_p, !floor_hit && glass_exit_nee && dot(n, c.sample.dir) < 0.0);
  if (shadowless(light)) {
    visibility = vec3f(medium_transmittance(shadow_origin, c.sample.dir, c.sample.dist));
  } else if ((P.opts.y & 1u) == 0u && (floor_hit || (u32(m.policy.y) & 2u) != 0u)) {
    visibility = transmittance(shadow_origin - select(vec3f(0.0), n * ray_epsilon() * 2.0, (thin_leaf(m) || is_hair(m)) && dot(n, c.sample.dir) < 0.0), c.sample.dir, c.sample.dist);
  }
  return c.f * visibility * normalization;
}
