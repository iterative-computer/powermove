// Solid layers: the premultiplied color times the exact area coverage of
// each pixel by the layer's box, `q.uv.xy` layer units with `q.uv.z`
// circular corners (0 for square ones).
//
// The quad grows by 1.5 device pixels on every side (the fringe a pixel can
// partly cover). Each fragment maps its pixel square, from its full-frame
// position, into layer units through the inverse of the draw's matrix (a
// parallelogram: exact for affine placement, first order on a 2.5D plane),
// clips it against the box, and subtracts, at each rounded corner it
// reaches, the part of the corner square outside the circle (polygon ∩
// disk, exact). Pixels well inside or outside take the early answers 1 and
// 0. Only uniforms and the pixel's position enter the arithmetic, so a
// region of interest draws the full frame's values.

@vertex
fn vs_solid(@builtin(vertex_index) i: u32) -> VsOut {
    let a = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    let m = mat3x3<f32>(q.m0.xyz, q.m1.xyz, q.m2.xyz);
    let p = m * vec3<f32>(a, 1.0);
    var e = a;
    if (p.z > 1e-6) {
        // Device pixels per unit of the unit quad along x and y here.
        let dx = (m[0].xy * p.z - p.xy * m[0].z) / (p.z * p.z);
        let dy = (m[1].xy * p.z - p.xy * m[1].z) / (p.z * p.z);
        let grow = min(vec2<f32>(1.5) / max(vec2<f32>(length(dx), length(dy)), vec2<f32>(1e-4)), vec2<f32>(1e4));
        let grown = a + (a * 2.0 - 1.0) * grow;
        if ((m * vec3<f32>(grown, 1.0)).z > 1e-6) {
            e = grown;
        }
    }
    let pe = m * vec3<f32>(e, 1.0);
    var o: VsOut;
    o.pos = vec4<f32>((pe.x / q.res.x) * 2.0 - pe.z, (pe.y / q.res.y) * 2.0 - pe.z, 0.0, pe.z);
    o.uv = e;
    return o;
}
