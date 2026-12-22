@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let a = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    let m = mat3x3<f32>(q.m0.xyz, q.m1.xyz, q.m2.xyz);
    let p = m * vec3<f32>(a, 1.0);
    var o: VsOut;
    o.uv = q.uv.xy + a * q.uv.zw;
    o.pos = vec4<f32>((p.x / q.res.x) * 2.0 - p.z, (p.y / q.res.y) * 2.0 - p.z, 0.0, p.z);
    return o;
}

// `FRAG_DRAW`: no mipmaps, bilinear, hard edges outside the UV window;
// `color.y` = 1 for sources in GL row order (`u_fromFbo`).
fn sample_quad(in: VsOut) -> vec4<f32> {
    var uv = in.uv;
    if (q.color.y > 0.5) {
        uv = vec2<f32>(uv.x, 1.0 - uv.y);
    }
    var c = textureSampleLevel(tex, smp, uv, 0.0);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        c = vec4<f32>(0.0);
    }
    return c;
}
