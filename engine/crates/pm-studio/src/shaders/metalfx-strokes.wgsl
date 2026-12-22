// Emission that bypasses the scaler, read from the guide's mask texture.
// Shared by the packing and stabilising passes (metalfx.rs `Pack`).
struct Pack { mask_offset: vec4f, dims: vec4u, mask: vec4u, backdrop: vec4f }

// Each input pixel holds two half-width cells on either axis. Integrate
// their overlap with the output pixel before tone mapping. Convolve the
// box with a second box small enough to keep the support inside two input
// pixels. The default at 2x is a quadratic B-spline.
fn stroke_weights(f: f32, pitch: f32, softness: f32) -> vec4f {
  let width = clamp(pitch, 0.0001, 1.);
  let blur = min(width, 1. - width) * softness;
  let d = f - vec3f(0., 0.5, 1.);
  let u = max(vec3f(0.), 0.5 * (width + blur) - abs(d));
  let tail = (u - 0.5 * min(u, vec3f(blur))) * min(u / max(blur, 1e-8), vec3f(1.)) / width;
  let cdf = select(1. - tail, tail, d < vec3f(0.));
  return vec4f(1. - cdf.x, cdf.x - cdf.y, cdf.y - cdf.z, cdf.z);
}

fn stroke_tap(m: vec4f, wx: vec2f, wy: vec2f) -> vec3f {
  if (m.y == 0.) { return vec3f(0.); }
  if (m.w < 0.) {
    // Per-channel RGB footprints in the two emission lanes only.
    let packet = bitcast<vec2u>(m.yw) - vec2u(0x00800000u, 0x80800000u);
    let rgb = unpack4x8unorm(packet.x).rgb * exp2(f32(packet.x >> 24u) - 31.);
    let index = (vec3u(packet.y) >> vec3u(0u, 10u, 20u)) & vec3u(1023u);
    let right = vec3f(index & vec3u(31u)) / 28.;
    let lower = vec3f(index >> vec3u(5u)) / 28.;
    let x = wx.x + (wx.y - wx.x) * right;
    let y = wy.x + (wy.y - wy.x) * lower;
    return rgb * (4. * x * y);
  }
  let words = bitcast<vec2u>(m.yw) - 0x01000000u;
  let rgb = vec3f(unpack2x16float(words.x), unpack2x16float(words.y).y);
  let taps = vec4f((vec4u(words.y) >> vec4u(0, 4, 8, 12)) & vec4u(15u)) * 0.25;
  return rgb * dot(taps, wx.xyxy * wy.xxyy);
}

// The four masks around a position `f` of the way from m00 to m11.
fn stroke_emission(m00: vec4f, m10: vec4f, m01: vec4f, m11: vec4f, f: vec2f) -> vec3f {
  if (all(vec4f(m00.y, m01.y, m10.y, m11.y) <= vec4f(0.))) { return vec3f(0.); }
  let pitch = vec2f(Q.dims.zw) / vec2f(Q.dims.xy);
  // Separate horizontal and vertical colour centroids lack diagonal
  // information. Keep the wider filter across those mixed edges.
  let mixed = any(vec4f(m00.w, m01.w, m10.w, m11.w) < vec4f(0.));
  let softness = select(Q.mask_offset.z, 1., mixed);
  let wx = stroke_weights(f.x, pitch.x, softness);
  let wy = stroke_weights(f.y, pitch.y, softness);
  return stroke_tap(m00, wx.xy, wy.xy) + stroke_tap(m10, wx.zw, wy.xy)
       + stroke_tap(m01, wx.xy, wy.zw) + stroke_tap(m11, wx.zw, wy.zw);
}
