// GPU per-workgroup HDR FrameLight reduction (MaxCLL peak and linear sum).
// Each thread reduces a 4x4 tile of pixels; the workgroup reduces 16x16 threads
// (64x64 pixels) to a single (peak, sum) pair, which the CPU totals in f64.

struct LightParams {
    width: u32,
    height: u32,
    working: u32,    // 0=Standard, 1=Linear
    alpha_mode: u32, // 0=None, 1=Straight, 2=Premultiplied
    white_nits: f32,
    cap_nits: f32,
    groups_x: u32,
    _pad: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var<uniform> p: LightParams;
@group(0) @binding(2) var<storage, read_write> partials: array<vec2<f32>>;

const ALPHA_GUARD: f32 = 0.000244140625;

var<workgroup> s_peak: array<f32, 256>;
var<workgroup> s_sum: array<f32, 256>;

fn is_nan_f32(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7fffffffu) > 0x7f800000u;
}

fn copy_sign(mag: f32, s: f32) -> f32 {
    return select(-mag, mag, (bitcast<u32>(s) & 0x80000000u) == 0u);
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

fn pixel_light(x: u32, y: u32) -> f32 {
    let w = textureLoad(src_tex, vec2<i32>(i32(x), i32(y)), 0);
    let a = select(clamp(w.a, 0.0, 1.0), 0.0, is_nan_f32(w.a));
    var c = w.rgb;
    if (p.alpha_mode != 0u) {
        c = select(c / a, vec3<f32>(0.0), a < ALPHA_GUARD);
    }
    if (p.working == 0u) {
        c = vec3<f32>(e_decode_scalar(c.x), e_decode_scalar(c.y), e_decode_scalar(c.z));
    }
    let r20 = 0.627403896 * c.x + 0.329283038 * c.y + 0.043313066 * c.z;
    let g20 = 0.069097289 * c.x + 0.919540395 * c.y + 0.011362316 * c.z;
    let b20 = 0.016391439 * c.x + 0.088013308 * c.y + 0.895595253 * c.z;
    let sr = select(r20, 0.0, is_nan_f32(r20));
    let sg = select(g20, 0.0, is_nan_f32(g20));
    let sb = select(b20, 0.0, is_nan_f32(b20));
    let m = max(sr, max(sg, sb)) * p.white_nits;
    if (is_nan_f32(m)) {
        return 0.0;
    }
    return clamp(m, 0.0, p.cap_nits);
}

@compute @workgroup_size(16, 16, 1)
fn cs_light(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) lidx: u32,
) {
    let base_x = (wg.x * 16u + lid.x) * 4u;
    let base_y = (wg.y * 16u + lid.y) * 4u;
    var local_peak: f32 = 0.0;
    var local_sum: f32 = 0.0;
    for (var dy: u32 = 0u; dy < 4u; dy = dy + 1u) {
        let y = base_y + dy;
        if (y >= p.height) {
            break;
        }
        for (var dx: u32 = 0u; dx < 4u; dx = dx + 1u) {
            let x = base_x + dx;
            if (x >= p.width) {
                break;
            }
            let m = pixel_light(x, y);
            local_peak = max(local_peak, m);
            local_sum = local_sum + m;
        }
    }
    s_peak[lidx] = local_peak;
    s_sum[lidx] = local_sum;
    workgroupBarrier();

    var stride: u32 = 128u;
    loop {
        if (stride == 0u) {
            break;
        }
        if (lidx < stride) {
            s_peak[lidx] = max(s_peak[lidx], s_peak[lidx + stride]);
            s_sum[lidx] = s_sum[lidx] + s_sum[lidx + stride];
        }
        workgroupBarrier();
        stride = stride >> 1u;
    }
    if (lidx == 0u) {
        partials[wg.y * p.groups_x + wg.x] = vec2<f32>(s_peak[0], s_sum[0]);
    }
}
