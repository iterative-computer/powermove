// Source conversion (plan sections 9 and 13): a decoded frame or image,
// with raw progressive YUV or normalized planes, to premultiplied working
// values at the source's size.
//
// - Y′CbCr: siting-aware chroma upsampling, exact at co-sited samples
//   (pm_color::chroma): Catmull-Rom horizontally, linear vertically for
//   4:2:0; then the matrix.
// - Transfer and primaries into the working encoding. In Standard an
//   E-encoded Rec.709 source is the identity: code values pass through.
//   HDR sources (transfer 5 PQ, 6 HLG) are decoded per BT.2100 to linear
//   light with SDR white at 1.0: kept whole in HDR projects (`hdr.w`), tone
//   mapped with the BT.2390 EETF otherwise (pm_color::tonemap's WGSL is
//   prepended too). The primaries columns then convert the source's
//   primaries to Rec.709. Transfer 7 is a pure power with the exponent in
//   `hdr.z` (PNG gAMA). Transfers 10 to 14 are camera log curves
//   (pm_color::camera_log's WGSL is prepended).
// - Alpha by pm_color::alpha's plan.
//
// `PM_COLOR` (pm_color::wgsl::COLOR) is prepended; `OUT_FORMAT` is replaced
// with the working storage format. The plain pass, for an identity reading, is
// this text without what stands between `// COLOR` and `// END COLOR`.

struct Params {
    // kind (0 RGB, 1 normalized Y′CbCr, 2 packed RGB, 3 biplanar, 4 planar),
    // transfer, working (0 Standard, 1 linear), alpha plan.
    a: vec4<u32>,
    // chroma factors x, y; horizontal and vertical filters (0 none, 1 linear, 2 Catmull-Rom, 3 Lanczos-3).
    b: vec4<u32>,
    // chroma plane width, height; flags (1: f16 storage, 2: legacy RGBA8 input); convert primaries.
    c: vec4<u32>,
    // chroma origin on the luma grid (xy).
    origin: vec4<f32>,
    // Y′CbCr → R′G′B′ columns.
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    // Primaries conversion columns (linear light).
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    // Matte color for "premultiplied with color".
    matte: vec4<f32>,
    // HDR: x the content peak in cd/m²; y 1 for BT.2020 constant luminance;
    // z the exponent of the pure power transfer (7); w 1 to keep HDR light.
    hdr: vec4<f32>,
    // An HDR source's tone mapping into an SDR project (pm_color::cst): x
    // the method (1, BT.2390 per channel, the default), y its Highlight
    // Desaturation.
    tone: vec4<f32>,
    codes: vec4<f32>,
    chroma_divisor: vec4<f32>,
};

@group(0) @binding(0) var luma: texture_2d<f32>;
@group(0) @binding(1) var chroma: texture_2d<f32>;
@group(0) @binding(2) var<uniform> P: Params;
@group(0) @binding(3) var out: texture_storage_2d<OUT_FORMAT, write>;

@group(0) @binding(4) var cr_plane: texture_2d<f32>;

fn chroma_at(i: i32, j: i32) -> vec2<f32> {
    let w = i32(P.c.x);
    let h = i32(P.c.y);
    let xy = vec2<i32>(clamp(i, 0, w - 1), clamp(j, 0, h - 1));
    var c = textureLoad(chroma, xy, 0).rg;
    if (P.a.x >= 3u) {
        if (P.a.x == 4u) {
            c.y = textureLoad(cr_plane, xy, 0).r;
        }
        c = (round(c * P.codes.x) - vec2<f32>(P.codes.w)) / P.chroma_divisor.x;
    }
    return c;
}

fn catmull_rom(t: f32) -> vec4<f32> {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4<f32>(
        (-t3 + 2.0 * t2 - t) * 0.5,
        (3.0 * t3 - 5.0 * t2 + 2.0) * 0.5,
        (-3.0 * t3 + 4.0 * t2 + t) * 0.5,
        (t3 - t2) * 0.5,
    );
}

// Separable, normalized Lanczos-3, with edge extension by chroma_at.
fn lanczos3(x: f32) -> f32 {
    if (abs(x) < 0.000001) { return 1.0; }
    if (abs(x) >= 3.0) { return 0.0; }
    let p = 3.141592653589793 * x;
    return sin(p) / p * sin(p / 3.0) / (p / 3.0);
}

// One chroma row j sampled horizontally at luma column x.
fn chroma_row(x: u32, j: i32) -> vec2<f32> {
    let kind = P.b.z;
    if (kind == 0u) {
        return chroma_at(i32(x), j);
    }
    let u = (f32(x) - P.origin.x) / f32(P.b.x);
    let fi = floor(u);
    let t = u - fi;
    let i = i32(fi);
    if (kind == 1u) {
        if (t == 0.0) {
            return chroma_at(i, j);
        }
        return chroma_at(i, j) * (1.0 - t) + chroma_at(i + 1, j) * t;
    }
    if (t == 0.0) {
        return chroma_at(i, j);
    }
    if (kind == 3u) {
        var sum = vec2<f32>(0.0);
        var weight = 0.0;
        for (var offset = -2; offset <= 3; offset++) {
            let w = lanczos3(t - f32(offset));
            sum += chroma_at(i + offset, j) * w;
            weight += w;
        }
        return sum / weight;
    }
    let w = catmull_rom(t);
    return chroma_at(i - 1, j) * w.x + chroma_at(i, j) * w.y + chroma_at(i + 1, j) * w.z
        + chroma_at(i + 2, j) * w.w;
}

fn chroma_sample(x: u32, y: u32) -> vec2<f32> {
    if (P.b.w == 0u) {
        return chroma_row(x, i32(y));
    }
    let v = (f32(y) - P.origin.y) / f32(P.b.y);
    let fj = floor(v);
    let t = v - fj;
    let j = i32(fj);
    if (t == 0.0) {
        return chroma_row(x, j);
    }
    if (P.b.w == 3u) {
        var sum = vec2<f32>(0.0);
        var weight = 0.0;
        for (var offset = -2; offset <= 3; offset++) {
            let w = lanczos3(t - f32(offset));
            sum += chroma_row(x, j + offset) * w;
            weight += w;
        }
        return sum / weight;
    }
    return chroma_row(x, j) * (1.0 - t) + chroma_row(x, j + 1) * t;
}

// COLOR
fn transfer_to_linear(c: vec3<f32>) -> vec3<f32> {
    switch P.a.y {
        case 0u: {
            return pm_e_decode3(c);
        }
        case 1u: {
            // BT.1886, zero black level: gamma 2.4, odd-symmetric.
            return sign(c) * pow(abs(c), vec3<f32>(2.4));
        }
        case 2u: {
            // Inverse BT.709 OETF, odd-symmetric.
            let m = abs(c);
            let lo = m / 4.5;
            let hi = pow((m + 0.099) / 1.099, vec3<f32>(1.0 / 0.45));
            return sign(c) * select(hi, lo, m < vec3<f32>(0.081));
        }
        case 4u: {
            return sign(c) * pow(abs(c), vec3<f32>(2.2));
        }
        case 8u, 9u: {
            let decades = select(2.0, 2.5, P.a.y == 9u);
            let light = pow(vec3<f32>(10.0), decades * (c - vec3<f32>(1.0)));
            return select(light, vec3<f32>(0.0), c <= vec3<f32>(0.0));
        }
        case 7u: {
            // A pure power (PNG gAMA alone), odd-symmetric.
            return sign(c) * pow(abs(c), vec3<f32>(P.hdr.z));
        }
        case 10u, 11u, 12u, 13u, 14u: {
            return pm_camera_log_decode3(c, P.a.y);
        }
        default: {
            return c;
        }
    }
}
// END COLOR

// The input transform: source encoding and primaries to the working encoding.
// SDR transfers are extended and sign-preserving, so superwhites and
// sub-blacks survive linearisation and any primaries conversion for every
// reading; only 8-bit storage or display clips them. PQ and HLG are defined
// on 0..1, so their signal is clipped.
fn to_working(input: vec3<f32>) -> vec3<f32> {
    var c = input;
    if ((P.c.z & 2u) != 0u) {
        c = floor(clamp(c, vec3f(0.0), vec3f(1.0)) * 255.0 + 0.5) / 255.0;
    }
    let identity = P.a.y == 0u && P.a.z == 0u && P.c.w == 0u;
    if (identity) {
        return c;
    }
    // COLOR
    if (P.a.y == 5u || P.a.y == 6u) {
        let signal = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
        let method = u32(P.tone.x + 0.5);
        let to_709 = mat3x3<f32>(P.p0.xyz, P.p1.xyz, P.p2.xyz);
        var l: vec3<f32>;
        if (P.hdr.w == 1.0) {
            // An HDR project keeps the light.
            l = to_709 * pm_hdr_to_working(signal, P.a.y == 6u);
        } else if (method == 8u) {
            // The reference conversion (HDR video's default), from the signal.
            l = pm_reference_sdr(signal, P.a.y == 6u, to_709);
        } else if (method == 6u) {
            // Perceptual (HDR stills' default) maps in Rec.709 from the source's light.
            let peak = select(P.hdr.x, 1000.0, P.a.y == 6u);
            l = pm_perceptual_sdr(to_709 * pm_hdr_to_working(signal, P.a.y == 6u), peak);
        } else if (method == 7u) {
            l = pm_e_decode3(pm_apple_log_sdr(to_709 * pm_hdr_to_working(signal, P.a.y == 6u)));
        } else if (method == 1u) {
            l = to_709 * pm_hdr_to_sdr(signal, P.a.y == 6u, P.hdr.x);
        } else {
            l = to_709 * pm_cst_tone_sdr(pm_hdr_nits(signal, P.a.y == 6u), method, P.hdr.x, P.tone.y);
        }
        if (P.a.z == 0u) {
            return pm_e_encode3(l);
        }
        return l;
    }
    var l = transfer_to_linear(c);
    if (P.c.w == 1u) {
        l = mat3x3<f32>(P.p0.xyz, P.p1.xyz, P.p2.xyz) * l;
    }
    if (P.tone.z == 1.0) {
        // A camera log source in an SDR project: scene light in Rec.709 to
        // Apple's look (Apple Log's default), perceptual (the other logs':
        // the SDR system OOTF to display light, then the shoulder), or
        // another method on that light placed at SDR white; None keeps
        // scene light.
        let method = u32(P.tone.x + 0.5);
        if (method == 7u) {
            l = pm_e_decode3(pm_apple_log_sdr(l));
        } else if (method == 6u || method == 8u) {
            // The reference conversion is defined for PQ and HLG; a log
            // that chose it takes perceptual.
            l = pm_perceptual_scene_sdr(l, P.hdr.x);
        } else if (method != 0u) {
            l = pm_cst_tone_sdr(l * 203.0, method, P.hdr.x, P.tone.y);
        }
    }
    if (P.a.z == 0u) {
        return pm_e_encode3(l);
    }
    return l;
    // END COLOR
}

fn transform_premultiplied(c: vec4<f32>) -> vec4<f32> {
    if (!pm_may_unpremultiply(c.a)) {
        // Below the floor (and additive pixels): kept as they are.
        return c;
    }
    let s = c.rgb / c.a;
    return vec4<f32>(to_working(s) * c.a, c.a);
}

// BT.2020 constant luminance, H.273 matrix 10 (BT.2020-2, table 4).
// Recover G in linear light, then return R'G'B' to the source transfer
// reading. The piecewise chroma scale cannot be expressed by P.m0..m2.
fn bt2020_cl_decode(v: f32) -> f32 {
    let m = abs(v);
    var l: f32;
    if (m < 0.0812428582986315) { l = m / 4.5; }
    else { l = pow((m + 0.09929682680944) / 1.09929682680944, 1.0 / 0.45); }
    return select(l, -l, v < 0.0);
}
fn bt2020_cl_encode(v: f32) -> f32 {
    let m = abs(v);
    var e: f32;
    if (m < 0.018053968510807) { e = 4.5 * m; }
    else { e = 1.09929682680944 * pow(m, 0.45) - 0.09929682680944; }
    return select(e, -e, v < 0.0);
}
fn bt2020_cl_rgb(ycc: vec3<f32>) -> vec3<f32> {
    let b = ycc.x + ycc.y * select(1.5816, 1.9404, ycc.y < 0.0);
    let r = ycc.x + ycc.z * select(0.9936, 1.7184, ycc.z < 0.0);
    let g = (bt2020_cl_decode(ycc.x) - 0.2627 * bt2020_cl_decode(r)
        - 0.0593 * bt2020_cl_decode(b)) / 0.6780;
    return vec3<f32>(r, bt2020_cl_encode(g), b);
}

// One source pixel in the source's own RGB(A) encoding: YCbCr through its
// matrix, normalized integer codes restored.
fn decoded(p: vec2<u32>) -> vec4<f32> {
    var v = textureLoad(luma, vec2<i32>(p), 0);
    if (P.a.x >= 3u) {
        v.r = (round(v.r * P.codes.x) - P.codes.y) / P.codes.z;
    }
    if (P.a.x == 1u || P.a.x >= 3u) {
        let cbcr = chroma_sample(p.x, p.y);
        let ycc = vec3<f32>(v.r, cbcr.x, cbcr.y);
        if (P.hdr.y == 1.0) { return vec4<f32>(bt2020_cl_rgb(ycc), v.a); }
        let m = mat3x3<f32>(P.m0.xyz, P.m1.xyz, P.m2.xyz);
        return vec4<f32>(m * ycc, v.a);
    }
    if (P.a.x == 2u && P.m0.x != 0.0) {
        return vec4<f32>((round(v.rgb * P.m0.x) - vec3<f32>(P.m0.y)) / P.m0.z,
            round(v.a * P.m0.x) / P.m0.w);
    }
    return v;
}

// One source sample as premultiplied working colour (the transfer, primaries,
// alpha and matte interpretation of the reading).
fn working(stored: vec4<f32>) -> vec4<f32> {
    switch P.a.w {
        case 0u: {
            return vec4<f32>(to_working(stored.rgb), 1.0);
        }
        case 1u: {
            return vec4<f32>(to_working(stored.rgb) * stored.a, stored.a);
        }
        case 2u: {
            return stored;
        }
        case 3u: {
            return transform_premultiplied(stored);
        }
        default: {
            let removed = vec4<f32>(stored.rgb - (1.0 - stored.a) * P.matte.rgb, stored.a);
            let identity = P.a.y == 0u && P.a.z == 0u && P.c.w == 0u;
            return select(transform_premultiplied(removed), removed, identity);
        }
    }
}

// The two luma phases of a 4:2:0 pair, averaged on the chroma grid.
fn pair_x(tap: i32) -> f32 {
    let i = u32(tap + 2);
    if (P.b.z == 1u) {
        let cosited = array<f32, 5>(0, 0, 6, 2, 0);
        let centered = array<f32, 5>(0, 1, 6, 1, 0);
        return select(cosited[i], centered[i], P.origin.x != 0.0) * 0.125;
    }
    let cosited = array<f32, 5>(0, -8, 200, 72, -8);
    let centered = array<f32, 5>(-3, 20, 222, 20, -3);
    return select(cosited[i], centered[i], P.origin.x != 0.0) / 256.0;
}

fn pair_y(tap: i32) -> f32 {
    // At the left/top, center, and right/bottom origins respectively,
    // the center tap is always 3/4; only the two outer taps change.
    return vec3<f32>(P.origin.y * 0.25, 0.75, (1.0 - P.origin.y) * 0.25)[u32(tap + 1)];
}

fn average_x(tap: i32, span: u32) -> f32 {
    if (span == 2u) { return pair_x(tap); }
    var w = 0.0;
    if (tap <= 2) { w = pair_x(tap); }
    if (tap >= -1) { w += pair_x(tap - 1); }
    return w * 0.5;
}

fn average_y(tap: i32, span: u32) -> f32 {
    if (span == 2u) { return pair_y(tap); }
    var w = 0.0;
    if (tap <= 1) { w = pair_y(tap); }
    if (tap >= 0) { w += pair_y(tap - 1); }
    return w * 0.5;
}

// With an identity working transform and opaque input, both the code range
// and the YCbCr matrix are linear over a box average. Filter each chroma
// tap once instead of reconstructing chroma and RGB for every luma sample.
fn dyadic_yuv(p: vec2<u32>, span: u32) -> vec4<f32> {
    var y_code = 0.0;
    for (var y = 0u; y < span; y++) {
        for (var x = 0u; x < span; x++) {
            let code = textureLoad(luma, vec2<i32>(p * span + vec2<u32>(x, y)), 0).r;
            y_code += round(code * P.codes.x);
        }
    }
    let base = vec2<i32>(p * (span / 2u));
    var cbcr = vec2<f32>(0.0);
    let extra = i32(span / 2u) - 1;
    for (var y = -1; y <= 1 + extra; y++) {
        let wy = average_y(y, span);
        if (wy != 0.0) {
            var row = vec2<f32>(0.0);
            for (var x = -2; x <= 2 + extra; x++) {
                let wx = average_x(x, span);
                if (wx != 0.0) {
                    row += chroma_at(base.x + x, base.y + y) * wx;
                }
            }
            cbcr += row * wy;
        }
    }
    let y = (y_code / f32(span * span) - P.codes.y) / P.codes.z;
    let m = mat3x3<f32>(P.m0.xyz, P.m1.xyz, P.m2.xyz);
    return vec4<f32>(m * vec3<f32>(y, cbcr), 1.0);
}

fn fast_420() -> bool {
    return OUT_BITS != 32u && P.a.x >= 3u && P.a.y == 0u && P.a.z == 0u && P.a.w == 0u
        && (P.c.z & 2u) == 0u && P.c.w == 0u && P.hdr.y == 0.0
        && P.b.x == 2u && P.b.y == 2u && (P.b.z == 1u || P.b.z == 2u) && P.b.w == 1u;
}

// A read at another size than the source's. One call decodes and converts
// the pixels for both ways: software Vulkan inlines the whole color
// transform per call, and never got through six of them.
fn resized(p: vec2<u32>, input_dims: vec2<u32>, dims: vec2<u32>) -> vec4<f32> {
    // A side larger than the source (preview sizing never upscales):
    // bilinear at the destination's pixel centres.
    let bilinear = !all(input_dims >= dims);
    let source = (vec2<f32>(p) + vec2<f32>(0.5)) * vec2<f32>(input_dims) / vec2<f32>(dims) - vec2<f32>(0.5);
    let end = vec2<i32>(input_dims) - vec2<i32>(1);
    let base = vec2<i32>(floor(source));
    var corners: array<vec4<f32>, 4>;
    // A preview destination smaller than the source: the area average of
    // the source pixels under each destination pixel (partial pixels at
    // the footprint's edges weighted by their overlap), so detail finer
    // than the destination averages out instead of aliasing into moire.
    // Each sample is averaged as premultiplied working colour, as the
    // exact frame's own filtering later averages it.
    let scale = vec2<f32>(input_dims) / vec2<f32>(dims);
    let lo = vec2<f32>(p) * scale;
    let hi = lo + scale;
    let p0 = select(vec2<u32>(floor(lo)), vec2<u32>(0u), bilinear);
    let p1 = select(min(vec2<u32>(ceil(hi)) - vec2<u32>(1u), input_dims - vec2<u32>(1u)), vec2<u32>(1u), bilinear);
    var sum = vec4<f32>(0.0);
    for (var y = p0.y; y <= p1.y; y++) {
        let wy = min(f32(y + 1u), hi.y) - max(f32(y), lo.y);
        for (var x = p0.x; x <= p1.x; x++) {
            var at = vec2<u32>(x, y);
            if (bilinear) { at = vec2<u32>(clamp(base + vec2<i32>(at), vec2<i32>(0), end)); }
            let color = working(decoded(at));
            if (bilinear) {
                corners[y * 2u + x] = color;
            } else {
                let wt = (min(f32(x + 1u), hi.x) - max(f32(x), lo.x)) * wy;
                sum += color * wt;
            }
        }
    }
    if (bilinear) {
        let t = fract(source);
        return mix(mix(corners[0], corners[1], t.x), mix(corners[2], corners[3], t.x), t.y);
    }
    return sum / (scale.x * scale.y);
}

fn half_boundary(v: f32, epsilon: f32) -> bool {
    return quantizeToF16(v - epsilon) != quantizeToF16(v + epsilon);
}

fn storage_boundary(rgb: vec3<f32>) -> bool {
    // The reassociated f32 arithmetic can straddle a storage boundary
    // despite the filters having the same real-valued result. In that
    // narrow interval use the original order of operations.
    let epsilon = 0.000002;
    if (OUT_BITS == 16u) {
        return half_boundary(rgb.r, epsilon) || half_boundary(rgb.g, epsilon) || half_boundary(rgb.b, epsilon);
    }
    let codes = fract(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)) * 255.0);
    return any(abs(codes - vec3<f32>(0.5)) <= vec3<f32>(255.0 * epsilon));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(out);
    if (id.x >= dims.x || id.y >= dims.y) {
        return;
    }
    let xy = vec2<i32>(id.xy);
    let input_dims = textureDimensions(luma);
    var w: vec4<f32>;
    if (all(input_dims == dims)) {
        // The exact path: the source pixel itself.
        w = working(decoded(id.xy));
    } else {
        var done = false;
        if (fast_420() && (all(input_dims == dims * 2u) || all(input_dims == dims * 4u))) {
            w = dyadic_yuv(id.xy, input_dims.x / dims.x);
            done = !storage_boundary(w.rgb);
        }
        if (!done) {
            w = resized(id.xy, input_dims, dims);
        }
    }
    if ((P.c.z & 1u) != 0u) {
        w = vec4<f32>(quantizeToF16(w.r), quantizeToF16(w.g), quantizeToF16(w.b), quantizeToF16(w.a));
    }
    textureStore(out, xy, w);
}
