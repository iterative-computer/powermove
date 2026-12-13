// Native-only inputs to MTLFXTemporalDenoisedScaler. Appended to the common
// tracer so geometry, material maps and first-hit normals use the same code.
// Supports exact per-object + camera motion vectors, specular/refraction guide
// propagation, reactive mask (diffuse.w), and denoise-strength mask (specular.w).
struct FX {
  previous_pos: vec4f,
  previous_fwd: vec4f,
  previous_right: vec4f,
  previous_up: vec4f,
  misc: vec4f, // near, far, jitter_x, jitter_y
  flags: vec4u, // x: prev_worlds_count (>0 enables per-object motion), y: instant_mode
}
@group(2) @binding(0) var fx_color: texture_storage_2d<rgba16float, write>;
@group(2) @binding(1) var fx_depth: texture_storage_2d<r32float, write>;
@group(2) @binding(2) var fx_motion: texture_storage_2d<rg32float, write>;
@group(2) @binding(3) var fx_diffuse: texture_storage_2d<rgba16float, write>;
@group(2) @binding(4) var fx_specular: texture_storage_2d<rgba16float, write>;
@group(2) @binding(5) var fx_normal: texture_storage_2d<rgba16float, write>;
@group(2) @binding(6) var fx_roughness: texture_storage_2d<r32float, write>;
@group(2) @binding(7) var fx_mask: texture_storage_2d<rgba32float, write>;
@group(2) @binding(8) var<uniform> F: FX;
@group(2) @binding(9) var<storage, read> prev_worlds: array<vec4f>;

fn inv_neutral(y0: vec3f) -> vec3f {
  let y = max(y0, vec3f(0.0));
  let np_raw = max(y.x, max(y.y, y.z));
  // Cap the asymptotic 1/(1-np) knee at 0.975 and continue with a gentle linear
  // slope so bright floor caustics stay well-conditioned in MetalFX while
  // studio backdrops (e.g. #F6F5F8 at linear ~0.939) invert to machine precision.
  let np = min(np_raw, 0.975);
  let y_clamped = y * (np / max(np_raw, 1e-6));
  var c1 = y_clamped;
  if (np >= 0.76) {
    let peak = 0.52 + 0.0576 / max(1.0 - np, 1e-4);
    let d = 1.0 - 1.0 / (0.15 * (peak - np) + 1.0);
    c1 = max(vec3f(0.0), (y_clamped - vec3f(np) * d) / max(1.0 - d, 1e-5)) * (peak / np);
  }
  if (np_raw > 0.975) {
    c1 += vec3f((np_raw - 0.975) * 80.0);
  }
  let m1 = min(c1.x, min(c1.y, c1.z));
  let x = select(m1 + 0.04, sqrt(max(m1, 0.0) / 6.25), m1 < 0.04);
  return c1 + vec3f(x - m1);
}

fn prev_world_point(inst: u32, cur_world: vec3f) -> vec3f {
  if (inst >= F.flags.x) { return cur_world; }
  let local_p = to_object(inst, cur_world, 1.0);
  let b = inst * 3u;
  let r0 = prev_worlds[b];
  let r1 = prev_worlds[b + 1u];
  let r2 = prev_worlds[b + 2u];
  return vec3f(
    dot(r0.xyz, local_p) + r0.w,
    dot(r1.xyz, local_p) + r1.w,
    dot(r2.xyz, local_p) + r2.w,
  );
}

@compute @workgroup_size(8, 8)
fn fx_guides(@builtin(global_invocation_id) g: vec3u) {
  if (g.x >= P.dims.x || g.y >= P.dims.y) { return; }
  let i = g.y * P.dims.x + g.x;
  let pixel = vec2i(g.xy);
  let px = vec2f(g.xy) + 0.5 - F.misc.zw;
  // Match the color path's RNG consumption before camera_ray (pinhole guide ray).
  seed = pcg(i ^ pcg(P.dims.z * 9781u + 1u));
  let unused_jitter = rnd2();
  let saved_lens = P.cam_pos.w;
  // Use pinhole primary ray for deterministic sharp guide geometry (depth/motion).
  let dims = vec2f(f32(P.dims.x), f32(P.dims.y));
  let ndc_ray = (px / dims) * 2.0 - 1.0;
  let ortho = (P.opts.w & 1u) != 0u;
  var ray0 = P.cam_pos.xyz;
  var ray1 = safe_normalize(P.cam_fwd.xyz + P.cam_right.xyz * ndc_ray.x * P.cam_right.w - P.cam_up.xyz * ndc_ray.y * P.cam_up.w);
  if (ortho) {
    ray0 += P.cam_right.xyz * ndc_ray.x * P.cam_right.w - P.cam_up.xyz * ndc_ray.y * P.cam_up.w;
    ray1 = P.cam_fwd.xyz;
  }
  if (camera_clip_on()) {
    ray0 += ray1 * max(0.0, camera_near() - dot(ray0 - P.cam_pos.xyz, P.cam_fwd.xyz)) / max(dot(ray1, P.cam_fwd.xyz), 1e-6);
  }
  let tf = floor_t(ray0, ray1);
  let max_dist = min(camera_limit(ray0, ray1), tf);
  var ro_g = ray0;
  var min_g = ray_epsilon();
  var rem_g = max_dist;
  var hit = Hit(BIG, -1, vec2f(0.0), 0u);
  var sf_hit: Surface;
  var found_hit = false;
  for (var step = 0u; step < 16u; step++) {
    let h = primary_intersect_from(ro_g, ray1, min_g, rem_g);
    if (h.tri < 0 || h.t >= rem_g) { break; }
    let sf = surface(ro_g, ray1, h);
    let front = dot(ray1, sf.ng) < 0.0;
    let skip_alpha = spec_on(67108864u) && sf.m.extra.z < 0.5;
    let skip_back = !front && (u32(sf.m.policy.y) & 4u) == 0u;
    if (skip_alpha || skip_back) {
      min_g = coverage_minimum(sf.p, h.t);
      ro_g = sf.p;
      rem_g -= h.t;
      if (rem_g <= min_g) { break; }
      continue;
    }
    hit = h;
    sf_hit = sf;
    found_hit = true;
    break;
  }

  let backdrop_lin = decode_srgb(P.backdrop.xyz);
  let visible_sky = map_count() > 0u && world_row(1u).z > 0.5;
  var normal = vec3f(0.0, 1.0, 0.0);
  var diffuse = select(backdrop_lin, vec3f(0.82), visible_sky);
  var specular = vec3f(0.04);
  var roughness = 0.85;
  var depth = 0.0;
  var specular_distance = 0.0;
  var point = ray0 + ray1 * 1e5;
  var prev_point = point;
  var is_flat_backdrop = false;
  var reactive_kind = 0u; // 0: diffuse, 1: emissive, 2: glass, 3: polished metal, 4: thin-film, 5: floor caustics
  var denoise_ignore = 0.0;

  if (found_hit) {
    let sf = sf_hit;
    point = sf.p;
    prev_point = prev_world_point(hit.inst, sf.p);
    normal = sf.n;
    let m = sf.m;
    let tr = m.spec.w * (1.0 - m.base.w);
    diffuse = m.base.xyz * (1.0 - m.base.w) * (1.0 - tr);
    let emit_lum = dot(m.emit.xyz, vec3f(0.2126, 0.7152, 0.0722));
    if (emit_lum > 0.01) {
      // Carry bounded emissive screen/artwork color in the diffuse guide so
      // MetalFX preserves crisp textured screen detail while still denoising
      // glossy or clearcoated reflections over that surface.
      diffuse = max(diffuse, clamp(m.emit.xyz, vec3f(0.0), vec3f(1.0)));
    }
    // Keep transmissive glass albedo near its optical throughput (m.base.xyz)
    // instead of dielectric F0 (0.04) so MetalFX albedo demodulation does not
    // amplify refracted radiance and noise by 25x.
    specular = max(mix(fresnel_base(m, 1.0), m.base.xyz, tr), vec3f(0.04 * m.spec.y));
    roughness = m.spec.x;
    if (m.spec.y > 0.3 && m.spec.z < roughness) {
      roughness = mix(roughness, m.spec.z, m.spec.y * 0.5);
    }
    // Only exempt purely unlit or matte non-reflective emissives from denoising.
    // Glossy/clearcoated emissive screens (monitors, laptops) carry strong
    // Monte Carlo reflection variance at oblique angles and must stay denoised.
    let unlit = (u32(m.policy.y) & 8u) != 0u;
    let reflective_emissive = !unlit && (m.spec.y > 0.05 || m.base.w > 0.2 || roughness < 0.5);
    if (emit_lum > 0.05 && (unlit || (m.maps.y >= 0.0 && !reflective_emissive))) {
      denoise_ignore = clamp(emit_lum * 2.0, 0.0, 0.90);
      reactive_kind = 1u;
    }
    // Keep smooth primary surface guides on glass so MetalFX's spatial/temporal
    // edge-stopping filter stays continuous across curved lenses, while still
    // tracing the secondary specular/refracted hit distance for parallax.
    let n = select(sf.n, -sf.n, dot(sf.n, ray1) > 0.0);
    var direction = reflect(ray1, n);
    if (tr > 0.5) {
      reactive_kind = 2u;
      // In Instant Neural mode, smooth glass refracts noisy diffuse/glossy
      // surfaces behind the lens; give MetalFX a modest roughness floor so it
      // denoises refracted diffuse shading while preserving crisp edges.
      if (F.flags.y != 0u) { roughness = max(roughness, 0.25); }
      let eta = select(m.extra.x, 1.0 / m.extra.x, dot(sf.ng, ray1) < 0.0);
      let transmitted = refract(ray1, n, eta);
      if (dot(transmitted, transmitted) > 0.5) {
        direction = transmitted;
        if (m.spec.x < 0.075) {
          var ro2 = point + direction * ray_epsilon();
          var rd2 = direction;
          var total_dist = 0.0;
          for (var step = 0u; step < 3u; step++) {
            let h2 = secondary_intersect(ro2, rd2, BIG);
            let tf2 = floor_t(ro2, rd2);
            if (tf2 < h2.t) {
              specular_distance = min(total_dist + tf2, 60000.0);
              break;
            }
            if (h2.tri < 0) { break; }
            total_dist += h2.t;
            let sf2 = surface(ro2, rd2, h2);
            let tr2 = sf2.m.spec.w * (1.0 - sf2.m.base.w);
            if (tr2 > 0.5 && sf2.m.spec.x < 0.075) {
              let f2 = dot(rd2, sf2.ng) < 0.0;
              let n2 = select(-sf2.n, sf2.n, f2);
              let e2 = select(sf2.m.extra.x, 1.0 / sf2.m.extra.x, f2);
              let r2 = refract(rd2, n2, e2);
              if (dot(r2, r2) > 0.5) { rd2 = r2; ro2 = sf2.p + rd2 * ray_epsilon(); continue; }
            }
            specular_distance = min(total_dist, 60000.0);
            break;
          }
        }
      }
    } else if (m.base.w > 0.5 && m.spec.x < 0.15) {
      reactive_kind = 3u;
    }
    if (specular_distance == 0.0 && (roughness < 0.55 || tr > 0.5 || m.spec.y > 0.1)) {
      let ng_front = select(sf.ng, -sf.ng, dot(sf.ng, ray1) > 0.0);
      let origin = point + select(ng_front, direction, tr > 0.5) * ray_epsilon();
      let secondary = secondary_intersect(origin, direction, BIG);
      let secondary_distance = min(secondary.t, floor_t(origin, direction));
      if (secondary_distance < BIG) { specular_distance = min(secondary_distance, 60000.0); }
    }
    if (m.layers.y > 0.0 && reactive_kind == 0u) { reactive_kind = 4u; }
  } else if (tf < BIG) {
    point = ray0 + ray1 * tf;
    prev_point = point;
    diffuse = backdrop_lin;
    reactive_kind = 5u;
  } else if (!visible_sky) {
    is_flat_backdrop = true;
  }
  if (dot(normal, ray1) > 0.0) { normal = -normal; }

  let viewz = dot(point - P.cam_pos.xyz, P.cam_fwd.xyz);
  let near = F.misc.x;
  let far = F.misc.y;
  // Reversed-Z depth (1.0 at near, 0.0 at far) keeps full 23-bit mantissa
  // precision across distant product surfaces so MetalFX never sees depth steps.
  let persp_z = near * (far - max(viewz, near)) / ((far - near) * max(viewz, near));
  let ortho_z = (far - viewz) / (far - near);
  depth = select(clamp(select(persp_z, ortho_z, ortho), 0.0, 1.0), 0.0, is_flat_backdrop);

  var motion = vec2f(0.0);
  if (!is_flat_backdrop) {
    let v = prev_point - F.previous_pos.xyz;
    let z = dot(v, F.previous_fwd.xyz);
    if (z > 1e-4) {
      let scale = select(z, 1.0, ortho);
      let ndc = vec2f(
        dot(v, F.previous_right.xyz) / (scale * F.previous_right.w),
        -dot(v, F.previous_up.xyz) / (scale * F.previous_up.w),
      );
      motion = (ndc * 0.5 + 0.5) * vec2f(P.dims.xy) - px;
    }
  }
  // Keep reactive subtle on surfaces with exact per-object/camera motion vectors
  // so MetalFX accumulates full temporal history instead of passing through raw
  // single-frame noise; reserve stronger reactivity for emissives and caustics.
  // Legacy Live mode (F.flags.y == 0u) keeps neutral zero masks so MetalFX's
  // async pipeline optimization matches waited/queued invariance gates.
  let motion_mag = length(motion);
  var reactive = 0.0;
  if (F.flags.y != 0u) {
    if (reactive_kind == 1u) {
      reactive = clamp(0.12 + motion_mag * 0.04, 0.12, 0.45);
    } else if (reactive_kind == 2u) {
      reactive = clamp(0.02 + motion_mag * 0.01, 0.02, 0.12);
    } else if (reactive_kind == 3u) {
      reactive = clamp(0.01 + motion_mag * 0.01, 0.01, 0.10);
    } else if (reactive_kind == 4u) {
      reactive = clamp(0.02 + motion_mag * 0.01, 0.02, 0.12);
    } else if (reactive_kind == 5u) {
      let base_floor = select(0.02, 0.06, P.caustic.z > 0.5);
      reactive = clamp(base_floor + motion_mag * 0.015, base_floor, 0.18);
    }
  } else {
    denoise_ignore = 0.0;
  }

  let a = accum[i];
  let b = bgsum[i];
  let n_s = max(a.w, 1.0);
  let coverage = max(a.w - b.w, 0.0) / n_s;
  var shade = 1.0;
  if (b.w > 0.0) {
    shade = dot(b.xyz / b.w, vec3f(1.0)) / max(dot(P.backdrop.xyz, vec3f(1.0)), 1e-6);
  }
  // A complete linear image in unified neutral()-preimage HDR space when an
  // opaque studio backdrop is active in Instant Neural mode, so MetalFX
  // upscales silhouettes without any low-resolution coverage seam while
  // preserving the exact display backdrop color.
  let bg_target = decode_srgb(clamp(P.backdrop.xyz * min(shade, 1.), vec3f(0.0), vec3f(1.0)));
  let bg_linear = select(bg_target, inv_neutral(bg_target), P.backdrop.w >= 0.5 && F.flags.y != 0u);
  let color = (a.xyz + ebuf[i].xyz) / n_s * P.env_zenith.w + bg_linear * (1.0 - coverage);
  // Pack reactive into diffuse.w, denoise_ignore into specular.w, specular_distance into normal.w.
  textureStore(fx_color, pixel, vec4f(min(max(color, vec3f(0.0)), vec3f(60000.0)), 1.0));
  textureStore(fx_depth, pixel, vec4f(depth));
  textureStore(fx_motion, pixel, vec4f(motion, 0.0, 0.0));
  textureStore(fx_diffuse, pixel, vec4f(diffuse, reactive));
  textureStore(fx_specular, pixel, vec4f(specular, denoise_ignore));
  textureStore(fx_normal, pixel, vec4f(normal, specular_distance));
  textureStore(fx_roughness, pixel, vec4f(roughness));
  textureStore(fx_mask, pixel, vec4f(coverage, 1.0 - coverage, gbuf[i].z, shade));
}
