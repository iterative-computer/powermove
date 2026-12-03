// Box-filter preview downsample matching `render.rs::preview_jpeg` on the GPU.
// Writes small premultiplied working RGB averages to Rgba32Float; CPU applies
// `rgba8_pixel` with the export's `WorkingEncoding` and encodes JPEG.

struct PreviewParams {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var<uniform> p: PreviewParams;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = 1.0 - f32(vi & 2u) * 2.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

@fragment
fn fs_preview(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = u32(pos.x);
    let py = u32(pos.y);
    let x0 = px * p.src_w / p.dst_w;
    let x1 = max((px + 1u) * p.src_w / p.dst_w, x0 + 1u);
    let y0 = py * p.src_h / p.dst_h;
    let y1 = max((py + 1u) * p.src_h / p.dst_h, y0 + 1u);
    var sum = vec3<f32>(0.0, 0.0, 0.0);
    for (var y: u32 = y0; y < y1; y = y + 1u) {
        for (var x: u32 = x0; x < x1; x = x + 1u) {
            sum += textureLoad(src_tex, vec2<i32>(i32(x), i32(y)), 0).rgb;
        }
    }
    let n = f32((y1 - y0) * (x1 - x0));
    return vec4<f32>(sum / n, 1.0);
}
