// Onboarding's dots. `dot_*`: the sent words break into dots and the dots
// become the editor being built, one layout giving way to the next a panel at
// a time. `ring_*`: the prompt box's arrival, rings running out of it through
// the website's dot matrix over the whole window. Both write premultiplied
// colour over clear.
#include <metal_stdlib>
using namespace metal;

struct Uniforms {
    float2 size;   // points
    float scale;   // pixels per point
    float time;    // seconds since the words were sent
    float4 shot;   // the editor's rectangle, points
    float turn;    // when the words break into dots
    float morph;   // seconds into a change of layout
    float leave;   // seconds into the dots leaving, or below zero
    float fade;
    float4 box;    // the prompt box: centre, half size
    float ring;    // seconds since the box arrived, or below zero
    float motion;  // 0 under Reduce Motion
    float corner;
    float pitch;   // the editor's dots across it
    float4 accent;
};
struct Dot { float2 from; float2 at; float2 seed; };
struct Look { float4 now; float4 next; };
struct DotOut {
    float4 position [[position]];
    float size [[point_size]];
    float4 colour;
};

static float ease(float x) { return x < 0.5 ? 4. * x * x * x : 1. - pow(-2. * x + 2., 3.) / 2.; }

vertex DotOut dot_vertex(uint i [[vertex_id]],
                         const device Dot *dots [[buffer(0)]],
                         const device Look *looks [[buffer(1)]],
                         constant Uniforms &u [[buffer(2)]]) {
    Dot d = dots[i];
    Look look = looks[i];
    float r = d.seed.x, order = look.now.w;
    float away = length((d.at - 0.5) * float2(1.426, 1.));
    float p = clamp((u.time - u.turn - away * 0.4 - r * 0.2) / 0.78, 0., 1.);
    float e = ease(p);
    float2 to = u.shot.xy + d.at * u.shot.zw, way = to - d.from;
    float2 pos = mix(d.from, to, e)
        + float2(-way.y, way.x) * sin(M_PI_F * p) * (fract(r * 7.3) - 0.5) * 0.42;
    float size = mix(1.95, u.shot.z / u.pitch * 0.54, e);
    float3 accent = u.accent.rgb, light = float3(1., 0.80, 0.52);
    float q = clamp((u.morph - look.next.w * 0.95) / 0.34, 0., 1.);
    float bump = sin(M_PI_F * q) * clamp(length(look.now.rgb - look.next.rgb) * 3., 0., 1.);
    float3 cell = mix(mix(look.now.rgb, look.next.rgb, smoothstep(0.35, 0.8, q)),
                      mix(accent, light, 0.45), bump * 0.85);
    size *= 1. + bump * 0.3;
    float3 colour = mix(mix(float3(1.), accent, smoothstep(0., 0.3, p)), cell, smoothstep(0.55, 1., p));
    float a = smoothstep(u.turn - 0.25, u.turn - 0.02, u.time)
        * (1. - smoothstep(0., 0.4, u.leave - order * 0.95));
    DotOut o;
    o.position = float4(pos.x / u.size.x * 2. - 1., 1. - pos.y / u.size.y * 2., 0., 1.);
    o.size = max(1., size * u.scale);
    o.colour = float4(colour, a * u.fade);
    return o;
}
fragment float4 dot_fragment(DotOut in [[stage_in]], float2 at [[point_coord]]) {
    float a = (1. - smoothstep(0.38, 0.5, length(at - 0.5))) * in.colour.a;
    return float4(in.colour.rgb * a, a);
}

struct RingOut { float4 position [[position]]; float2 at; };
vertex RingOut ring_vertex(uint i [[vertex_id]], constant Uniforms &u [[buffer(2)]]) {
    float2 p = float2(i & 1, i >> 1);
    return { float4(p.x * 2. - 1., 1. - p.y * 2., 0., 1.), p * u.size };
}
static float edge(float2 p, float2 half_size, float r) {
    float2 d = abs(p) - half_size + r;
    return length(max(d, 0.)) + min(max(d.x, d.y), 0.) - r;
}
// The rings' light at `p`: colour, and how much of it.
static float4 rings(float2 p, constant Uniforms &u) {
    float t = u.ring, s = edge(p - u.box.xy, u.box.zw, u.corner);
    if (s <= 4.) return 0.;
    float x = clamp(t / 1.5, 0., 1.), reach = mix(-20., 900., x * x * (1.7 - 0.7 * x));
    float open = u.motion > 0.5 ? smoothstep(reach + 30., reach - 30., s) : smoothstep(0., 0.4, t);
    float k = (s - reach + 34.) / mix(16., 46., x), front = exp(-k * k);
    float phase = u.motion > 0.5 ? (s - t * 230.) / 118. : s / 118.;
    float wave = pow(0.5 + 0.5 * cos(phase * 2. * M_PI_F), 3.) * mix(0.78, 0.3, clamp(s / 470., 0., 1.));
    float sw = clamp(max(front * u.motion, wave) + 0.1, 0., 1.);
    float y = clamp((t - 2.1) / 1.1, 0., 1.), close = mix(-90., 760., y * y * (1.6 - 0.6 * y));
    float shut = u.motion > 0.5 ? smoothstep(close - 70., close + 70., s) : 1. - smoothstep(0.9, 1.4, t);
    float a = min(1., 0.06 + 0.4 * sw + 0.56 * pow(sw, 1.65));
    float3 colour = mix(u.accent.rgb, float3(1., 0.745, 0.408), smoothstep(0.45, 1., sw));
    return float4(colour, a * open * shut);
}
fragment float4 ring_fragment(RingOut in [[stage_in]], constant Uniforms &u [[buffer(2)]]) {
    const float pitch = 6.5, radius = 1.65;
    float px = 1. / u.scale, t = u.ring;
    float2 p = (floor(in.at / pitch) + 0.5) * pitch;
    float mask = 1. - smoothstep(radius - px * 0.5, radius + px * 0.5, length(in.at - p));
    float4 lit = rings(p, u);
    float3 o = lit.rgb * lit.a * mask;
    // The dots' own glow, as light between them.
    float4 soft = rings(in.at, u);
    o += soft.rgb * soft.a * soft.a * 0.16 * (1. - mask);
    // The box's outline while the rings leave it.
    float d = abs(edge(in.at - u.box.xy, u.box.zw, u.corner));
    float held = smoothstep(0., 0.18, t) * (1. - smoothstep(1.7, 2.6, t));
    float3 stroke = mix(u.accent.rgb, float3(1., 0.82, 0.48), smoothstep(0., 1., in.at.x / u.size.x));
    o = mix(o, stroke, (1. - smoothstep(0.5, 0.5 + px * 1.5, d)) * held);
    return float4(o, max(o.r, max(o.g, o.b)) * 0.7);
}
