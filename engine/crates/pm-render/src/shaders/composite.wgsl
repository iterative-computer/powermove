// Ordinary 2D textures only need the authored E-to-linear decode. Keeping
// the scene curve out of this entry point avoids compiling it for 2D draws.
fn fs_draw_value(in: VsOut) -> vec4<f32> {
    var c = sample_quad(in);
    if (q.color.z > 0.5) {
        c = pm_premultiplied_e_to_linear(c);
    }
    return c * q.color.x;
}

@fragment
fn fs_draw(in: VsOut) -> @location(0) vec4<f32> {
    return store_color(fs_draw_value(in));
}

// The same quad and blend as fs_draw, with a certified +0 source outside
// the last writer's scissor and the footprint of the level-zero sampler.
fn fs_draw_bounded_value(in: VsOut) -> vec4<f32> {
    var c = vec4<f32>(0.0);
    if (all(in.pos.xy >= q.scene.xy) && all(in.pos.xy < q.scene.zw)) {
        c = sample_quad(in);
    }
    if (q.color.z > 0.5) {
        c = pm_premultiplied_e_to_linear(c);
    }
    return c * q.color.x;
}

@fragment
fn fs_draw_bounded(in: VsOut) -> @location(0) vec4<f32> {
    return store_color(fs_draw_bounded_value(in));
}

// `FRAG_BACKGROUND_FILL` at full-frame coordinates (a region of interest
// samples the gradient where the full frame has it).
struct Fill {
    stops: array<vec4<f32>, 8>,
    // x: count, y: 1 linear / 2 radial, z: angle in degrees, w: region height.
    params: vec4<f32>,
    // Region origin (xy) and full output size (zw) in pixels.
    view: vec4<f32>,
    // x: 1 when the working encoding is linear light (the gradient is
    // interpolated in E, as today, then decoded).
    flags: vec4<f32>,
};

@group(1) @binding(2) var<uniform> fill: Fill;

fn step_amount(e0: f32, e1: f32, x: f32) -> f32 {
    if (e1 <= e0) {
        return select(0.0, 1.0, x >= e0);
    }
    return smoothstep(e0, e1, x);
}

fn fs_background_value(in: VsOut) -> vec4<f32> {
    // GL's v_st: x to the right, y up from the bottom edge. Row 0 of the
    // target is the bottom of the region (GL row order).
    let x = in.pos.x + fill.view.x;
    let y_from_bottom = in.pos.y + (fill.view.w - fill.view.y - fill.params.w);
    let st = vec2<f32>(x / fill.view.z, y_from_bottom / fill.view.w);
    let p = st - vec2<f32>(0.5);
    let a = radians(fill.params.z);
    var t: f32;
    if (fill.params.y > 1.5) {
        t = clamp(length(p) * 1.4142, 0.0, 1.0);
    } else {
        t = clamp(dot(p, vec2<f32>(cos(a), sin(a))) + 0.5, 0.0, 1.0);
    }
    var color = fill.stops[0].rgb;
    let count = i32(fill.params.x);
    for (var i = 0; i < 7; i++) {
        if (i >= count - 1) {
            break;
        }
        let left = fill.stops[i];
        let right = fill.stops[i + 1];
        let amount = step_amount(left.a, right.a, t);
        color = mix(color, right.rgb, amount);
    }
    if (fill.flags.x > 0.5) {
        color = pm_e_decode3(color);
    }
    return vec4<f32>(color, 1.0);
}

@fragment
fn fs_background(in: VsOut) -> @location(0) vec4<f32> {
    return store_color(fs_background_value(in));
}

// The finished frame from GL row order to top-down rows (an exact copy).
@fragment
fn fs_flip(in: VsOut) -> @location(0) vec4<f32> {
    let h = i32(textureDimensions(tex).y);
    let at = vec2<i32>(i32(in.pos.x), h - 1 - i32(in.pos.y));
    return textureLoad(tex, at, 0);
}
