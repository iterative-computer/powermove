#pragma METAL fp math_mode(safe)
// The six blur passes of the reviewed packed glow at standard quality, zero
// angle and zero dispersion (`GpuProgram::packed_glow_pipeline`). They sample
// the same texels and add them in the same order as the extension's own
// program, whose loops also carry the high quality and dispersion taps. Safe
// math keeps the order of operations written here, which is the one Metal's
// fast math gives that program: every texel has the same bits.
#include <metal_stdlib>

using namespace metal;

/// The program's uniform block (`PACKED_GLOW_LAYOUT` checks the offsets).
struct Uniforms {
    char _pad0[24];
    float2 texel;
    char _pad1[16];
    float radius;
    char _pad2[12];
    float falloff;
    char _pad3[32];
    float aspect;
    char _pad4[24];
    int pass;
    char _pad5[12];
};

struct main_Input {
    float2 v_st [[user(loc1), center_perspective]];
};
struct main_Output {
    metal::float4 member [[color(0)]];
};

/// The target's lower half holds two tiles side by side: the running bloom
/// and the prepared highlights.
constant float2 TILE = float2(0.5);
constant float2 HIGHLIGHTS = float2(0.5, 0.0);

struct Glow {
    constant Uniforms& u;
    texture2d<float> source;
    sampler linear_clamp;
    float2 uv;

    /// The tile at `origin` at `uv`, clear outside the picture.
    float3 tap(float2 uv, float2 origin) const {
        if (any(uv < 0.0) || any(uv > 1.0)) {
            return float3(0.0);
        }
        float2 edge = u.texel * 0.5;
        float2 at = clamp((uv * TILE) + origin, origin + edge, (origin + TILE) - edge);
        return source.sample(linear_clamp, at).xyz;
    }

    float2 aspect() const {
        return float2(min(u.aspect, 1.0), min(fast::divide(1.0, u.aspect), 1.0));
    }
    float fresh_weight() const { return mix(0.7, 0.24, u.falloff); }

    static float3 average(float3 sum, float weights) {
        return sum * (1.0 / max(weights, 0.00001));
    }

    /// 65 taps along one axis; `FRESH` mixes the highlights in again.
    template <bool HORIZONTAL, bool FRESH>
    float3 blur(float scale, float2 origin) const {
        float extent = (max(u.radius, 0.0) * scale) * (HORIZONTAL ? aspect().x : aspect().y);
        float fresh = fresh_weight();
        float3 sum = float3(0.0);
        float weights = 0.0;
        for (int i = -32; i <= 32; i++) {
            float t = float(i) / 32.0;
            float weight = fast::exp((t * t) * -4.5);
            float2 at = uv;
            if (HORIZONTAL) {
                at.x = at.x + (u.texel.x * (extent * t));
            } else {
                at.y = at.y + (u.texel.y * (extent * t));
            }
            float3 value = tap(at, origin);
            if (FRESH) {
                value = mix(value, tap(at, HIGHLIGHTS), float3(fresh));
            }
            sum = sum + (value * weight);
            weights = weights + weight;
        }
        return average(sum, weights);
    }

    /// 7 taps across, `2 * ROWS + 1` down.
    template <int ROWS>
    float3 grid(float2 extent, float2 origin) const {
        const float2 step = 1.0 / float2(3.0, float(ROWS));
        float3 sum = float3(0.0);
        float weights = 0.0;
        for (int y = -ROWS; y <= ROWS; y++) {
            for (int x = -3; x <= 3; x++) {
                float2 t = float2(x, y) * step;
                float weight = fast::exp(-4.5 * ((t.x * t.x) + (t.y * t.y)));
                float2 at = fma((extent * step) * float2(x, y), u.texel, uv);
                sum = sum + (tap(at, origin) * weight);
                weights = weights + weight;
            }
        }
        return average(sum, weights);
    }

    /// The last vertical blur fused with a small one along both axes.
    float3 last() const {
        float2 small = (max(u.radius, 0.0) * 0.025) * aspect();
        float tall = (max(u.radius, 0.0) * 0.088600226) * aspect().y;
        float3 bloom = grid<16>(float2(small.x, tall), float2(0.0));
        float3 fresh = grid<3>(small, HIGHLIGHTS);
        return mix(bloom, fresh, float3(fresh_weight()));
    }

    float3 bloom() const {
        switch (u.pass) {
        case 1: return blur<true, false>(0.65, HIGHLIGHTS);
        case 2: return blur<false, false>(0.65, float2(0.0));
        case 3: return blur<true, true>(0.22, float2(0.0));
        case 4: return blur<false, false>(0.22, float2(0.0));
        case 5: return blur<true, true>(0.085, float2(0.0));
        default: return last();
        }
    }
};

fragment main_Output main_(
  main_Input varyings [[stage_in]]
, constant Uniforms& u [[buffer(0)]]
, texture2d<float> source [[texture(1)]]
, sampler linear_clamp [[sampler(1)]]
) {
    float2 v_st = varyings.v_st;
    float4 o = float4(0.0);
    if (v_st.y < 0.5 && u.radius > 0.0001) {
        if (v_st.x < 0.5) {
            o = float4(Glow { u, source, linear_clamp, v_st / TILE }.bloom(), 1.0);
        } else {
            // The highlights travel with the bloom for the next pass.
            o = source.sample(linear_clamp, v_st);
        }
    }
    return main_Output { o };
}
