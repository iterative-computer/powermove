// The viewer's present pass off the Mac: `viewer.metal` with the same math,
// name by name. Only its end differs. The Mac's layer takes signed linear P3
// and the system maps it to the display; here the picture goes into an SDR
// window as it is, so it ends as display-encoded sRGB, clipped to it.
// SDR_MIN and SDR_MAX come from pm_color::delivery when the shader is made.
struct Line { ends: vec4f, color: vec4f }
struct Params {
    count: u32, reduced: u32, whole: u32, channels: u32,
    output: vec4f, canvas: vec4f, drawable: vec2f, range: vec2f,
    lines: array<Line, 120>,
}
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var<uniform> u: Params;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let q = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(q * 2.0 - 1.0, 0.0, 1.0);
}
fn dec(v: f32) -> f32 {
    let m = abs(v);
    let l = select(pow((m + 0.055) / 1.055, 2.4), m / 12.92, m <= 0.04045);
    return select(l, -l, v < 0.0);
}
fn dec3(v: vec3f) -> vec3f { return vec3f(dec(v.r), dec(v.g), dec(v.b)); }
fn enc(v: f32) -> f32 {
    return select(1.055 * pow(max(v, 0.0031308), 1.0 / 2.4) - 0.055, 12.92 * v, v <= 0.0031308);
}
fn pq(n: f32) -> f32 {
    let y = pow(max(n, 0.0) / 10000.0, 2610.0 / 16384.0);
    return pow((3424.0 / 4096.0 + 2413.0 / 128.0 * y) / (1.0 + 2392.0 / 128.0 * y), 2523.0 / 32.0);
}
fn unpq(e: f32) -> f32 {
    let p = pow(max(e, 0.0), 32.0 / 2523.0);
    return 10000.0 * pow(max(p - 3424.0 / 4096.0, 0.0) / (2413.0 / 128.0 - 2392.0 / 128.0 * p), 16384.0 / 2610.0);
}
// BT.2390 as the engine's output tone (pm_color::tonemap pm_eetf), in nits.
fn eetf(n: f32, source: f32, target_: f32) -> f32 {
    let pw = pq(source);
    let m = pq(target_) / pw;
    let e = clamp(pq(n) / pw, 0.0, 1.0);
    let k = 1.5 * m - 0.5;
    if m >= 1.0 || e < k { return unpq(e * pw); }
    let t = (e - k) / (1.0 - k);
    let t2 = t * t;
    let t3 = t2 * t;
    return unpq(((2.0 * t3 - 3.0 * t2 + 1.0) * k + (t3 - 2.0 * t2 + t) * (1.0 - k) + (-2.0 * t3 + 3.0 * t2) * m) * pw);
}
fn hlg(l: f32) -> f32 {
    if l <= 1.0 / 12.0 { return sqrt(3.0 * max(l, 0.0)); }
    return 0.17883277 * log(12.0 * l - 0.28466892) + 0.55991073;
}
fn mastering(p: vec3f) -> vec3f {
    let m = u.output;
    if m.x == 0.0 || m.x == 3.0 { return p; }
    var c = vec3f(0.753833 * p.r + 0.198597 * p.g + 0.047570 * p.b, 0.045744 * p.r + 0.941777 * p.g + 0.012479 * p.b, -0.001210 * p.r + 0.017602 * p.g + 0.983609 * p.b) * m.w;
    c = vec3f(eetf(c.r, m.y, m.z), eetf(c.g, m.y, m.z), eetf(c.b, m.y, m.z));
    if m.x == 1.0 { return vec3f(pq(c.r), pq(c.g), pq(c.b)); }
    c = max(c / m.z, vec3f(0.0));
    let y = dot(c, vec3f(0.2627, 0.6780, 0.0593));
    let gamma = 1.2 + 0.42 * log(m.z / 1000.0) / log(10.0);
    if y <= 0.0 { return vec3f(0.0); }
    c *= pow(y, 1.0 / gamma - 1.0);
    return vec3f(hlg(c.r), hlg(c.g), hlg(c.b));
}
// An HDR master on an SDR window: its light from 1.0 = SDR white, held to
// what the window shows by the same curve.
fn shown(p: vec3f) -> vec3f {
    if u.output.x == 0.0 || u.output.x == 3.0 { return p; }
    let peak = max(u.output.y, 203.0);
    let n = max(p, vec3f(0.0)) * u.output.w;
    return vec3f(eetf(n.r, peak, 203.0), eetf(n.g, peak, 203.0), eetf(n.b, peak, 203.0)) / 203.0;
}
// The SDR delivery rule on one premultiplied engine sample (mode 3).
fn deliver(c: vec4f, o: vec4f) -> vec4f {
    if o.x != 3.0 || c.a <= 0.0 { return c; }
    return vec4f(clamp(c.rgb / c.a, vec3f(SDR_MIN), vec3f(SDR_MAX)) * c.a, c.a);
}
fn texel(i: vec2i, size: vec2i, o: vec4f) -> vec4f {
    return deliver(textureLoad(src, clamp(i, vec2i(0), size - 1), 0), o);
}
// A bilinear tap at `uv` (clamped to the edge) of delivered texels.
fn tap(uv: vec2f, o: vec4f) -> vec4f {
    let size = vec2i(textureDimensions(src));
    let q = uv * vec2f(size) - 0.5;
    let i = vec2i(floor(q));
    let f = q - floor(q);
    return mix(mix(texel(i, size, o), texel(i + vec2i(1, 0), size, o), f.x),
               mix(texel(i + vec2i(0, 1), size, o), texel(i + vec2i(1, 1), size, o), f.x), f.y);
}
// The source covers `extent` drawable pixels and `p` is the pixel's centre in
// them: averaged over the pixel's footprint when larger, sampled once if not.
fn scaled(p: vec2f, extent: vec2f, o: vec4f) -> vec4f {
    let ratio = vec2f(textureDimensions(src)) / extent;
    let k = vec2i(clamp(ceil(ratio), vec2f(1.0), vec2f(6.0)));
    if k.x == 1 && k.y == 1 { return tap(p / extent, o); }
    let corner = p - 0.5;
    var sum = vec4f(0.0);
    for (var j = 0; j < k.y; j++) {
        for (var i = 0; i < k.x; i++) {
            let q = corner + (vec2f(vec2i(i, j)) + 0.5) / vec2f(k);
            sum += tap(q / extent, o);
        }
    }
    return sum / f32(k.x * k.y);
}
// The picture at `p`, as `viewer.metal` returns it before its mastering:
// linear P3, not premultiplied.
fn picture(p: vec2f) -> vec4f {
    var c: vec4f;
    if u.whole != 0u { c = scaled(u.canvas.xy + p, u.canvas.zw, u.output); }
    else if u.reduced != 0u { c = scaled(p, u.drawable, u.output); }
    else { c = deliver(textureLoad(src, vec2i(p), 0), u.output); }
    var v = vec3f(0.0);
    if c.a > 0.0 { v = c.rgb / c.a; }
    if u.channels >= 1u && u.channels <= 3u { v = vec3f(v[u.channels - 1u]); c.a = 1.0; }
    else if u.channels == 4u { v = vec3f(c.a); c.a = 1.0; }
    else if u.channels == 5u { v = mix(v * c.a, vec3f(1.0, 0.0, 0.0), 0.5 * (1.0 - c.a)); c.a = 1.0; }
    else if u.channels == 6u {
        let size = vec2f(textureDimensions(src));
        var q = p;
        if u.whole != 0u { q = (u.canvas.xy + p) / u.canvas.zw * size; }
        else if u.reduced != 0u { q = p / u.drawable * size; }
        let r = textureLoad(src, vec2i(clamp(q, vec2f(0.0), size - 1.0)), 0);
        var e = vec3f(0.0);
        if r.a > 0.0 { e = r.rgb / r.a; }
        var l = dec3(e);
        if u.range.y > 0.5 {
            l = vec3f(0.6274039 * l.r + 0.3292830 * l.g + 0.0433131 * l.b, 0.0690973 * l.r + 0.9195404 * l.g + 0.0113623 * l.b, 0.0163914 * l.r + 0.0880133 * l.g + 0.8955953 * l.b);
        }
        if max(l.r, max(l.g, l.b)) > u.range.x * 1.0005 { v = mix(v, vec3f(1.0, 0.0, 1.0), 0.6); }
        if min(l.r, min(l.g, l.b)) < -0.0005 { v = mix(v, vec3f(0.0, 1.0, 1.0), 0.6); }
    }
    v = dec3(v);
    v = vec3f(0.8224621 * v.r + 0.1775380 * v.g, 0.0331941 * v.r + 0.9668058 * v.g, 0.0170827 * v.r + 0.0723974 * v.g + 0.9105199 * v.b);
    for (var i = 0u; i < u.count; i++) {
        // Overlays are normalized to the whole canvas, cropped or not.
        let a = u.lines[i].ends.xy * u.canvas.zw - u.canvas.xy;
        let b = u.lines[i].ends.zw * u.canvas.zw - u.canvas.xy;
        let ab = b - a;
        let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 0.0001), 0.0, 1.0);
        if length(p - (a + t * ab)) <= 1.0 {
            let o = u.lines[i].color;
            let over = o.a + c.a * (1.0 - o.a);
            let mixed = o.rgb * o.a + v * c.a * (1.0 - o.a);
            if over > 0.0 { return vec4f(mixed / over, over); }
            return vec4f(0.0);
        }
    }
    return vec4f(v, c.a);
}
// What the Mac's layer holds, and a capture reads: linear P3 or the HDR
// signal, premultiplied.
@fragment fn layer(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let c = picture(at.xy);
    return vec4f(mastering(c.rgb) * c.a, c.a);
}
@fragment fn copy(@builtin(position) at: vec4f) -> @location(0) vec4f {
    return textureLoad(src, vec2i(at.xy), 0);
}
// What the window paints: sRGB, over the black the Mac's opaque layer shows.
@fragment fn window(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let c = picture(at.xy);
    let p = shown(c.rgb) * c.a;
    let l = vec3f(1.2249402 * p.r - 0.2249402 * p.g, -0.0420570 * p.r + 1.0420571 * p.g, -0.0196376 * p.r - 0.0786361 * p.g + 1.0982736 * p.b);
    return vec4f(clamp(vec3f(enc(l.r), enc(l.g), enc(l.b)), vec3f(0.0), vec3f(1.0)), 1.0);
}
