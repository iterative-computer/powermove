struct Poly {
    v: array<vec2<f32>, 12>,
    n: u32,
};

// The part of `p` where `s · (x[axis] − c) ≥ 0`.
fn clip_axis(p: Poly, axis: u32, c: f32, s: f32) -> Poly {
    var o: Poly;
    o.n = 0u;
    for (var i = 0u; i < p.n; i++) {
        let a = p.v[i];
        let b = p.v[(i + 1u) % p.n];
        let da = s * (a[axis] - c);
        let db = s * (b[axis] - c);
        if (da >= 0.0) {
            o.v[o.n] = a;
            o.n++;
        }
        if ((da >= 0.0) != (db >= 0.0)) {
            o.v[o.n] = mix(a, b, da / (da - db));
            o.n++;
        }
    }
    return o;
}

// `p` within the axis-aligned box `lo..hi`.
fn clip_box(p: Poly, lo: vec2<f32>, hi: vec2<f32>) -> Poly {
    return clip_axis(clip_axis(clip_axis(clip_axis(p, 0u, lo.x, 1.0), 0u, hi.x, -1.0), 1u, lo.y, 1.0), 1u, hi.y, -1.0);
}

fn cross2(a: vec2<f32>, b: vec2<f32>) -> f32 {
    return a.x * b.y - a.y * b.x;
}

// Signed area (shoelace).
fn poly_area(p: Poly) -> f32 {
    var s = 0.0;
    for (var i = 0u; i < p.n; i++) {
        s += cross2(p.v[i], p.v[(i + 1u) % p.n]);
    }
    return 0.5 * s;
}

// The inverse of a 3×3 matrix (adjugate over determinant); zero when
// singular.
fn inverse3(m: mat3x3<f32>) -> mat3x3<f32> {
    let r0 = cross(m[1], m[2]);
    let r1 = cross(m[2], m[0]);
    let r2 = cross(m[0], m[1]);
    let det = dot(m[0], r0);
    if (det == 0.0) {
        return mat3x3<f32>(vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0));
    }
    return transpose(mat3x3<f32>(r0, r1, r2)) * (1.0 / det);
}
