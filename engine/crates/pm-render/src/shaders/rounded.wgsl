// Signed area of the sector of radius `r` between directions `a` and `b`.
fn sector(a: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let c = cross2(a, b);
    let d = dot(a, b);
    if (abs(c) + abs(d) == 0.0) {
        return 0.0;
    }
    return 0.5 * r * r * atan2(c, d);
}

// Signed area of the triangle (center, a, b) inside the circle of radius
// `r` about the center (points relative to it).
fn disk_triangle(a: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let d = b - a;
    let aa = dot(d, d);
    if (aa == 0.0) {
        return 0.0;
    }
    let bb = dot(a, d);
    let disc = bb * bb - aa * (dot(a, a) - r * r);
    var t0 = 0.0;
    var t1 = 0.0;
    if (disc > 0.0) {
        let s = sqrt(disc);
        t0 = clamp((-bb - s) / aa, 0.0, 1.0);
        t1 = clamp((-bb + s) / aa, 0.0, 1.0);
    }
    let p0 = a + d * t0;
    let p1 = a + d * t1;
    return sector(a, p0, r) + 0.5 * cross2(p0, p1) + sector(p1, b, r);
}

// Signed area of `p` inside the circle of radius `r` about `center`. A
// polygon wholly inside or outside the circle takes its area or 0 exactly:
// the fan from a distant center would cancel large terms.
fn disk_area(p: Poly, center: vec2<f32>, r: f32) -> f32 {
    var far = 0.0;
    var near = 1e30;
    var s = 0.0;
    for (var i = 0u; i < p.n; i++) {
        let a = p.v[i] - center;
        let b = p.v[(i + 1u) % p.n] - center;
        far = max(far, length(a));
        let d = b - a;
        let t = clamp(-dot(a, d) / max(dot(d, d), 1e-30), 0.0, 1.0);
        near = min(near, length(a + d * t));
        s += cross2(a, b);
    }
    if (far <= r) {
        return 0.5 * s;
    }
    // The center outside the polygon and every edge beyond the radius.
    if (near >= r && !contains(p, center)) {
        return 0.0;
    }
    var area = 0.0;
    for (var i = 0u; i < p.n; i++) {
        area += disk_triangle(p.v[i] - center, p.v[(i + 1u) % p.n] - center, r);
    }
    return area;
}

// Whether the convex polygon `p` contains `q`.
fn contains(p: Poly, q: vec2<f32>) -> bool {
    var pos = false;
    var neg = false;
    for (var i = 0u; i < p.n; i++) {
        let c = cross2(p.v[(i + 1u) % p.n] - p.v[i], q - p.v[i]);
        pos = pos || c > 0.0;
        neg = neg || c < 0.0;
    }
    return !(pos && neg);
}

// The rounded box's area inside the pixel `pixel` (coordinates relative to
// the fragment), signed like `pixel`: its area in the box, less each
// reached corner square's part outside that corner's circle.
fn rounded_area(pixel: Poly, lo: vec2<f32>, hi: vec2<f32>, r: f32, reach_lo: vec2<f32>, reach_hi: vec2<f32>) -> f32 {
    let inside = clip_box(pixel, lo, hi);
    var area = poly_area(inside);
    if (r <= 0.0) {
        return area;
    }
    for (var k = 0u; k < 4u; k++) {
        let right = (k & 1u) == 1u;
        let bottom = k >= 2u;
        let sq_lo = vec2<f32>(select(lo.x, hi.x - r, right), select(lo.y, hi.y - r, bottom));
        let sq_hi = sq_lo + vec2<f32>(r);
        if (any(reach_hi <= sq_lo) || any(reach_lo >= sq_hi)) {
            continue;
        }
        let corner = clip_box(inside, sq_lo, sq_hi);
        if (corner.n < 3u) {
            continue;
        }
        let center = vec2<f32>(select(sq_hi.x, sq_lo.x, right), select(sq_hi.y, sq_lo.y, bottom));
        area -= poly_area(corner) - disk_area(corner, center, r);
    }
    return area;
}

fn fs_solid_value(in: VsOut) -> vec4<f32> {
    // The pixel center in the matrix's output space (GL rows: y up).
    let at = in.pos.xy + q.res.zw;
    let inv = inverse3(mat3x3<f32>(q.m0.xyz, q.m1.xyz, q.m2.xyz));
    let h = inv * vec3<f32>(at.x, q.res.y - at.y, 1.0);
    if (h.z <= 0.0) {
        return vec4<f32>(0.0);
    }
    let size = q.uv.xy;
    let r = q.uv.z;
    let local = h.xy / h.z * size;
    // Layer units per device pixel along x and y (the sign of y is
    // immaterial: the pixel square is symmetric).
    let jx = (inv[0].xy * h.z - h.xy * inv[0].z) / (h.z * h.z) * size;
    let jy = (inv[1].xy * h.z - h.xy * inv[1].z) / (h.z * h.z) * size;
    let det = abs(cross2(jx, jy));
    // Relative to the pixel, for precision far from the origin.
    let lo = min(vec2<f32>(0.0), size) - local;
    let hi = max(vec2<f32>(0.0), size) - local;
    let ext = 0.5 * (abs(jx) + abs(jy));
    if (det == 0.0 || any(ext <= lo) || any(-ext >= hi)) {
        return vec4<f32>(0.0);
    }
    let inner_lo = lo + vec2<f32>(r);
    let inner_hi = hi - vec2<f32>(r);
    let inside = all(-ext >= lo) && all(ext <= hi);
    let clear_x = -ext.x >= inner_lo.x && ext.x <= inner_hi.x;
    let clear_y = -ext.y >= inner_lo.y && ext.y <= inner_hi.y;
    if (inside && (r <= 0.0 || clear_x || clear_y)) {
        return q.color;
    }
    var pixel: Poly;
    pixel.n = 4u;
    pixel.v[0] = -0.5 * (jx + jy);
    pixel.v[1] = 0.5 * (jx - jy);
    pixel.v[2] = 0.5 * (jx + jy);
    pixel.v[3] = 0.5 * (jy - jx);
    // f32 leaves coverage within ~1e-6 of exact: snap the ends.
    let coverage = clamp(abs(rounded_area(pixel, lo, hi, r, -ext, ext)) / det, 0.0, 1.0);
    if (coverage > 1.0 - 1e-5) {
        return q.color;
    }
    return q.color * select(coverage, 0.0, coverage < 1e-5);
}

@fragment
fn fs_solid(in: VsOut) -> @location(0) vec4<f32> {
    return store_color(fs_solid_value(in));
}
