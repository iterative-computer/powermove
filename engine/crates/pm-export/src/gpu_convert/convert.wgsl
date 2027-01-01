// GPU encoder-input conversion pass: working RGBA texture (top-down, premultiplied)
// directly into integer encoder-input planes (`420v`, `x420`, `v0a8`, `v216`, `y416`).
// Matches `pm-export/src/convert.rs` and `pm-export/src/hdr.rs`.

struct Params {
    width: u32,
    height: u32,
    format: u32,        // 0=V420, 1=X420, 2=V0a8, 3=V216, 4=Y416
    working: u32,       // 0=Standard, 1=Linear
    alpha_mode: u32,    // 0=None, 1=Straight, 2=Premultiplied
    color_mode: u32,    // 0=SDR, 1=PQ, 2=HLG
    chroma_mode: u32,   // 0=Filtered+Left, 1=Filtered+TopLeft, 2=Footage
    dither_on: u32,     // 0=Off, 1=On
    ox0: u32,
    oy0: u32,
    ox1: u32,
    oy1: u32,
    ox2: u32,
    oy2: u32,
    white_nits: f32,
    peak_nits: f32,
    hlg_gamma_exp: f32,
    luma_lo: f32,
    luma_hi: f32,
    chroma_lo: f32,
    chroma_hi: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var<uniform> p: Params;
@group(0) @binding(2) var<storage, read> dither_tile: array<f32, 4096>;
// Nonzero when some SDR fit decision lay within f32 error of a codable bound
// (`fits_codable`): the CPU, which decides in f64, converts that frame again.
@group(0) @binding(3) var<storage, read_write> inexact: atomic<u32>;

const ALPHA_GUARD: f32 = 0.000244140625; // 1.0 / 4096.0
const KR709: f32 = 0.2126;
const KG709: f32 = 0.7152;
const KB709: f32 = 0.0722;
const KR2020: f32 = 0.2627;
const KG2020: f32 = 0.6780;
const KB2020: f32 = 0.0593;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = 1.0 - f32(vi & 2u) * 2.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

// Fast-math-safe NaN and finiteness checks (naga -> Metal uses fast-math).
fn is_nan_f32(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7fffffffu) > 0x7f800000u;
}

fn is_finite_f32(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7f800000u) != 0x7f800000u;
}

fn clamp_alpha(a: f32) -> f32 {
    if (is_nan_f32(a)) {
        return 0.0;
    }
    return clamp(a, 0.0, 1.0);
}

fn copy_sign(mag: f32, s: f32) -> f32 {
    return select(-mag, mag, (bitcast<u32>(s) & 0x80000000u) == 0u);
}

fn e_encode_scalar(x: f32) -> f32 {
    let a = abs(x);
    var v: f32;
    if (a <= 0.0031308) {
        v = 12.92 * a;
    } else {
        v = 1.055 * pow(a, 1.0 / 2.4) - 0.055;
    }
    return copy_sign(v, x);
}

fn e_encode(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(e_encode_scalar(c.x), e_encode_scalar(c.y), e_encode_scalar(c.z));
}

fn e_decode_scalar(x: f32) -> f32 {
    let a = abs(x);
    var v: f32;
    if (a <= 0.04045) {
        v = a / 12.92;
    } else {
        v = pow((a + 0.055) / 1.055, 2.4);
    }
    return copy_sign(v, x);
}

fn e_decode(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(e_decode_scalar(c.x), e_decode_scalar(c.y), e_decode_scalar(c.z));
}

fn sdr_deliver_channel(c: f32, hi: f32) -> f32 {
    if (is_nan_f32(c)) {
        return 0.0;
    }
    return clamp(c, 0.0, hi);
}

fn output_rgba_sdr(w: vec4<f32>, deliver: bool) -> vec4<f32> {
    let c = w.rgb;
    let a = clamp_alpha(w.a);
    var rgb: vec3<f32>;
    var out_a: f32;
    if (p.alpha_mode == 0u) {
        rgb = select(e_encode(c), c, p.working == 0u);
        out_a = 1.0;
    } else if (p.alpha_mode == 1u) {
        let s = select(c / a, vec3<f32>(0.0), a < ALPHA_GUARD);
        rgb = select(e_encode(s), s, p.working == 0u);
        out_a = a;
    } else {
        if (p.working == 0u) {
            rgb = c;
        } else {
            let s = select(c / a, vec3<f32>(0.0), a < ALPHA_GUARD);
            rgb = e_encode(s) * a;
        }
        out_a = a;
    }
    if (deliver) {
        if (p.alpha_mode == 2u) {
            let af = select(0.0, clamp(out_a, 0.0, 1.0), is_finite_f32(out_a));
            rgb = vec3<f32>(
                sdr_deliver_channel(rgb.x, af),
                sdr_deliver_channel(rgb.y, af),
                sdr_deliver_channel(rgb.z, af),
            );
        } else {
            rgb = vec3<f32>(
                sdr_deliver_channel(rgb.x, 1.0),
                sdr_deliver_channel(rgb.y, 1.0),
                sdr_deliver_channel(rgb.z, 1.0),
            );
        }
    }
    return vec4<f32>(rgb, out_a);
}

fn rgb_to_ycbcr_709(c: vec3<f32>) -> vec3<f32> {
    let y = KR709 * c.x + KG709 * c.y + KB709 * c.z;
    let cb = (c.z - y) / (2.0 * (1.0 - KB709));
    let cr = (c.x - y) / (2.0 * (1.0 - KR709));
    return vec3<f32>(y, cb, cr);
}

fn pq_scalar(nits_in: f32) -> f32 {
    if (is_nan_f32(nits_in)) {
        return 0.0;
    }
    let nits = clamp(nits_in, 0.0, 10000.0);
    if (nits <= 0.0) {
        return 0.0;
    }
    let pv = pow(nits / 10000.0, 2610.0 / 16384.0);
    // The PQ ratio is nearly one. Rounding it to f32 before raising
    // it to 78.84 magnifies the error at a quantization boundary.
    // log(num/den) = -2 atanh((den-num)/(den+num)). Factor den-num
    // exactly to avoid cancellation. For 0 <= x <= 21/235, the terms
    // after x^7 contribute less than 5e-11 to atanh(x).
    let x = (21.0 * (1.0 - pv)) / (235.0 + 4805.0 * pv);
    let xx = x * x;
    let series = 1.0 + xx * (1.0 / 3.0 + xx * (1.0 / 5.0 + xx / 7.0));
    return exp((-2.0 * 2523.0 / 32.0) * x * series);
}

fn hlg_scalar(scene_in: f32) -> f32 {
    if (is_nan_f32(scene_in)) {
        return 0.0;
    }
    let x = clamp(scene_in, 0.0, 1.0);
    if (x <= (1.0 / 12.0)) {
        return sqrt(3.0 * x);
    }
    return 0.17883277 * log(12.0 * x - 0.28466892) + 0.55991073;
}

fn hdr_ycbcra(w: vec4<f32>) -> vec4<f32> {
    let a = clamp_alpha(w.a);
    var c = w.rgb;
    if (p.alpha_mode != 0u) {
        c = select(c / a, vec3<f32>(0.0), a < ALPHA_GUARD);
    }
    if (p.working == 0u) {
        c = e_decode(c);
    }
    // Linear BT.709 -> BT.2020, D65.
    let r20 = 0.627403896 * c.x + 0.329283038 * c.y + 0.043313066 * c.z;
    let g20 = 0.069097289 * c.x + 0.919540395 * c.y + 0.011362316 * c.z;
    let b20 = 0.016391439 * c.x + 0.088013308 * c.y + 0.895595253 * c.z;
    var enc: vec3<f32>;
    if (p.color_mode == 1u) {
        enc = vec3<f32>(
            pq_scalar(r20 * p.white_nits),
            pq_scalar(g20 * p.white_nits),
            pq_scalar(b20 * p.white_nits),
        );
    } else {
        let scale = p.white_nits / p.peak_nits;
        let dr = max(r20 * scale, 0.0);
        let dg = max(g20 * scale, 0.0);
        let db = max(b20 * scale, 0.0);
        let yd = KR2020 * dr + KG2020 * dg + KB2020 * db;
        let factor = select(0.0, pow(yd, p.hlg_gamma_exp), yd > 0.0);
        enc = vec3<f32>(
            hlg_scalar(dr * factor),
            hlg_scalar(dg * factor),
            hlg_scalar(db * factor),
        );
    }
    if (p.alpha_mode == 2u) {
        enc = enc * a;
    }
    let y = KR2020 * enc.x + KG2020 * enc.y + KB2020 * enc.z;
    let cb = (enc.z - y) / (2.0 * (1.0 - KB2020));
    let cr = (enc.x - y) / (2.0 * (1.0 - KR2020));
    let out_a = select(a, 1.0, p.alpha_mode == 0u);
    return vec4<f32>(y, cb, cr, out_a);
}

fn load_clamped(ix: i32, iy: i32) -> vec4<f32> {
    let cx = clamp(ix, 0, i32(p.width) - 1);
    let cy = clamp(iy, 0, i32(p.height) - 1);
    return textureLoad(src_tex, vec2<i32>(cx, cy), 0);
}

// Whether the stream codes `ycc` (from the extended output `rgb`) as it is.
// The CPU (`convert.rs`) decides in f64; this pass computes in f32 (fast
// math), so a value within the error margin of a bound may decide the other
// way. The decision switches between the extended and the delivered colour
// (up to 15 codes apart in 8 bits), so such a frame is marked `inexact` and
// converted again on the CPU rather than written with a guess.
fn fits_codable(ycc: vec3<f32>, rgb: vec3<f32>) -> bool {
    if (!is_finite_f32(ycc.x) || !is_finite_f32(ycc.y) || !is_finite_f32(ycc.z)) {
        return false;
    }
    let lo = vec3<f32>(p.luma_lo, p.chroma_lo, p.chroma_lo);
    let hi = vec3<f32>(p.luma_hi, p.chroma_hi, p.chroma_hi);
    let margin = 2e-5 * (1.0 + abs(rgb.x) + abs(rgb.y) + abs(rgb.z));
    let near = min(abs(ycc - lo), abs(ycc - hi));
    if (min(near.x, min(near.y, near.z)) <= margin) {
        atomicOr(&inexact, 1u);
    }
    return ycc.x >= p.luma_lo && ycc.x <= p.luma_hi
        && ycc.y >= p.chroma_lo && ycc.y <= p.chroma_hi
        && ycc.z >= p.chroma_lo && ycc.z <= p.chroma_hi;
}

// Evaluates normalized (Y', Cb, Cr, A) for pixel (ix, iy) using the block-sited
// codable-range fit rule from `convert.rs`.
fn eval_pixel(ix: i32, iy: i32, sub_h: bool, sub_v: bool) -> vec4<f32> {
    let w = load_clamped(ix, iy);
    if (p.color_mode != 0u) {
        return hdr_ycbcra(w);
    }
    let cx = clamp(ix, 0, i32(p.width) - 1);
    let cy = clamp(iy, 0, i32(p.height) - 1);
    let sx = select(cx, cx & ~1, sub_h);
    let sy = select(cy, cy & ~1, sub_v);
    var fit: bool;
    var ext_ycc: vec3<f32>;
    var ext_a: f32;
    if (sx == cx && sy == cy) {
        let ext = output_rgba_sdr(w, false);
        ext_ycc = rgb_to_ycbcr_709(ext.rgb);
        ext_a = ext.a;
        fit = fits_codable(ext_ycc, ext.rgb);
        if (fit) {
            return vec4<f32>(ext_ycc, ext_a);
        }
    } else {
        let sited_w = textureLoad(src_tex, vec2<i32>(sx, sy), 0);
        let sited_ext = output_rgba_sdr(sited_w, false);
        fit = fits_codable(rgb_to_ycbcr_709(sited_ext.rgb), sited_ext.rgb);
        if (fit) {
            let ext = output_rgba_sdr(w, false);
            return vec4<f32>(rgb_to_ycbcr_709(ext.rgb), ext.a);
        }
    }
    let del = output_rgba_sdr(w, true);
    return vec4<f32>(rgb_to_ycbcr_709(del.rgb), del.a);
}

fn dither_at(x: u32, y: u32, ch: u32) -> f32 {
    if (p.dither_on == 0u) {
        return 0.0;
    }
    var ox = p.ox0;
    var oy = p.oy0;
    if (ch == 1u) {
        ox = p.ox1;
        oy = p.oy1;
    } else if (ch == 2u) {
        ox = p.ox2;
        oy = p.oy2;
    }
    let qx = (x + ox) & 63u;
    let qy = (y + oy) & 63u;
    return dither_tile[qy * 64u + qx];
}

// Exact integer+fraction split before adding dither so grid values and neutral
// chroma remain exact even in 16-bit formats (y416/v216) where base + dither
// exceeds f32's 24-bit mantissa.
fn quantize_dithered(base: f32, dither_scale: f32, d: f32, lo: u32, hi: u32) -> u32 {
    if (is_nan_f32(base)) {
        return lo;
    }
    let b = clamp(base, f32(lo) - 1024.0, f32(hi) + 1024.0);
    let nearest = round(b);
    var kf: f32;
    var frac: f32;
    if (abs(b - nearest) <= 1e-5) {
        kf = nearest;
        frac = 0.0;
    } else {
        kf = floor(b);
        frac = b - kf;
    }
    let q = kf + round(frac + dither_scale * d);
    return u32(clamp(q, f32(lo), f32(hi)));
}

fn quantize_plain(base: f32, lo: u32, hi: u32) -> u32 {
    if (is_nan_f32(base)) {
        return lo;
    }
    let q = round(clamp(base, f32(lo) - 16.0, f32(hi) + 16.0));
    return u32(clamp(q, f32(lo), f32(hi)));
}

fn decimate_chroma_420(cx: i32, cy: i32) -> vec2<f32> {
    let bx = 2 * cx;
    let by = 2 * cy;
    var acc = vec2<f32>(0.0, 0.0);
    if (p.chroma_mode == 2u) {
        // Chroma::Footage: across = [(0, 1.0)], down = VERTICAL_420 [(-1,-0.25),(0,0.75),(1,0.75),(2,-0.25)]
        acc += -0.25 * eval_pixel(bx, by - 1, true, true).yz;
        acc +=  0.75 * eval_pixel(bx, by,     true, true).yz;
        acc +=  0.75 * eval_pixel(bx, by + 1, true, true).yz;
        acc += -0.25 * eval_pixel(bx, by + 2, true, true).yz;
    } else if (p.chroma_mode == 1u) {
        // Chroma::Filtered + TopLeft: TENT_COSITED across and down [(-1,0.25),(0,0.5),(1,0.25)]
        let wts = array<f32, 3>(0.25, 0.5, 0.25);
        for (var j: i32 = 0; j < 3; j = j + 1) {
            let wy = wts[j];
            let ry = by + (j - 1);
            var row_c = vec2<f32>(0.0, 0.0);
            row_c += 0.25 * eval_pixel(bx - 1, ry, true, true).yz;
            row_c += 0.50 * eval_pixel(bx,     ry, true, true).yz;
            row_c += 0.25 * eval_pixel(bx + 1, ry, true, true).yz;
            acc += wy * row_c;
        }
    } else {
        // Chroma::Filtered + Left: TENT_COSITED across, TENT_CENTERED down [(-1,0.125),(0,0.375),(1,0.375),(2,0.125)]
        let wts = array<f32, 4>(0.125, 0.375, 0.375, 0.125);
        for (var j: i32 = 0; j < 4; j = j + 1) {
            let wy = wts[j];
            let ry = by + (j - 1);
            var row_c = vec2<f32>(0.0, 0.0);
            row_c += 0.25 * eval_pixel(bx - 1, ry, true, true).yz;
            row_c += 0.50 * eval_pixel(bx,     ry, true, true).yz;
            row_c += 0.25 * eval_pixel(bx + 1, ry, true, true).yz;
            acc += wy * row_c;
        }
    }
    return acc;
}

@fragment
fn fs_v420_luma(@builtin(position) pos: vec4<f32>) -> @location(0) u32 {
    let x = u32(pos.x);
    let y = u32(pos.y);
    let v = eval_pixel(i32(x), i32(y), true, true);
    return quantize_dithered(v.x * 219.0 + 16.0, 1.0, dither_at(x, y, 0u), 1u, 254u);
}

@fragment
fn fs_v420_chroma(@builtin(position) pos: vec4<f32>) -> @location(0) vec2<u32> {
    let cx = u32(pos.x);
    let cy = u32(pos.y);
    let c = decimate_chroma_420(i32(cx), i32(cy));
    let cb = quantize_dithered(c.x * 224.0 + 128.0, 1.0, dither_at(cx, cy, 1u), 1u, 254u);
    let cr = quantize_dithered(c.y * 224.0 + 128.0, 1.0, dither_at(cx, cy, 2u), 1u, 254u);
    return vec2<u32>(cb, cr);
}

@fragment
fn fs_x420_luma(@builtin(position) pos: vec4<f32>) -> @location(0) u32 {
    let x = u32(pos.x);
    let y = u32(pos.y);
    let v = eval_pixel(i32(x), i32(y), true, true);
    let q = quantize_dithered(v.x * 876.0 + 64.0, 1.0, dither_at(x, y, 0u), 4u, 1019u);
    return q << 6u;
}

@fragment
fn fs_x420_chroma(@builtin(position) pos: vec4<f32>) -> @location(0) vec2<u32> {
    let cx = u32(pos.x);
    let cy = u32(pos.y);
    let c = decimate_chroma_420(i32(cx), i32(cy));
    let cb = quantize_dithered(c.x * 896.0 + 512.0, 1.0, dither_at(cx, cy, 1u), 4u, 1019u);
    let cr = quantize_dithered(c.y * 896.0 + 512.0, 1.0, dither_at(cx, cy, 2u), 4u, 1019u);
    return vec2<u32>(cb << 6u, cr << 6u);
}

struct V0a8Out {
    @location(0) luma: u32,
    @location(1) alpha: u32,
};

@fragment
fn fs_v0a8_luma_alpha(@builtin(position) pos: vec4<f32>) -> V0a8Out {
    let x = u32(pos.x);
    let y = u32(pos.y);
    let v = eval_pixel(i32(x), i32(y), true, true);
    let luma = quantize_dithered(v.x * 219.0 + 16.0, 1.0, dither_at(x, y, 0u), 1u, 254u);
    let alpha = quantize_plain(v.w * 255.0, 0u, 255u);
    return V0a8Out(luma, alpha);
}

@fragment
fn fs_v216(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<u32> {
    let t = u32(pos.x);
    let y = u32(pos.y);
    let x0 = i32(2u * t);
    let x1 = x0 + 1;
    let iy = i32(y);
    let v0 = eval_pixel(x0, iy, true, false);
    let v1 = eval_pixel(x1, iy, true, false);
    var c: vec2<f32>;
    if (p.chroma_mode == 2u) {
        c = v0.yz;
    } else {
        let vm = eval_pixel(x0 - 1, iy, true, false);
        c = 0.25 * vm.yz + 0.50 * v0.yz + 0.25 * v1.yz;
    }
    let cb = quantize_dithered(c.x * 57344.0 + 32768.0, 64.0, dither_at(t, y, 1u), 256u, 65216u);
    let y0 = quantize_dithered(v0.x * 56064.0 + 4096.0, 64.0, dither_at(2u * t, y, 0u), 256u, 65216u);
    let cr = quantize_dithered(c.y * 57344.0 + 32768.0, 64.0, dither_at(t, y, 2u), 256u, 65216u);
    let y1 = quantize_dithered(v1.x * 56064.0 + 4096.0, 64.0, dither_at(2u * t + 1u, y, 0u), 256u, 65216u);
    return vec4<u32>(cb, y0, cr, y1);
}

@fragment
fn fs_y416(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<u32> {
    let x = u32(pos.x);
    let y = u32(pos.y);
    let v = eval_pixel(i32(x), i32(y), false, false);
    let a = quantize_plain(v.w * 65535.0, 0u, 65535u);
    let luma = quantize_dithered(v.x * 56064.0 + 4096.0, 16.0, dither_at(x, y, 0u), 256u, 65264u);
    let cb = quantize_dithered(v.y * 57344.0 + 32768.0, 16.0, dither_at(x, y, 1u), 256u, 65264u);
    let cr = quantize_dithered(v.z * 57344.0 + 32768.0, 16.0, dither_at(x, y, 2u), 256u, 65264u);
    return vec4<u32>(a, luma, cb, cr);
}
