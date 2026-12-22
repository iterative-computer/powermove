// The 2D compositing passes (plan section 8; legacy `legacy/gl/shaders.ts`).
//
// Prepended with `pm_color::wgsl::COLOR`.
//
// One quad per draw, as today's `PM.VERT`: the unit quad (0,0) (1,0) (0,1)
// (1,1) through a 3×3 matrix to target pixels, projective (w = p.z), with
// the content UV window `uv.xy + a · uv.zw`.
//
// Targets keep GL's row order, as today's framebuffers do (row 0 is the
// bottom of the picture): clip y is negated against `PM.VERT`, so the
// rasterizer sees the same edges in the same orientation as ANGLE's Metal
// back end does, and a pixel center on the shared edge of two quads goes
// to the same quad as today. Sources sampled from targets flip v
// (`u_fromFbo`); images and video frames are stored top row first. The
// renderer flips the finished frame once into a top-down target.
//
// Blending is the fixed-function premultiplied source-over (ONE,
// ONE_MINUS_SRC_ALPHA) set on the pipeline, as today's `blendFunc`.

struct Quad {
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    // xy: the full frame's size; zw: the target's origin in it when it is a
    // region of interest (GL rows), else 0.
    res: vec4<f32>,
    // Content UV window: offset (xy), scale (zw).
    uv: vec4<f32>,
    // Solid: premultiplied color. Texture: x = alpha, y = 1 when the source
    // is in GL row order, z = 1 when it holds premultiplied E values to be
    // read into linear light. A linear 3D source: z = 2 (linear working
    // frame) or 3, w = 1 with a display background, + 2 for luminance-weighted
    // samples.
    color: vec4<f32>,
    // Display background RGB and authored exposure for a linear 3D source.
    scene: vec4<f32>,
};

@group(0) @binding(0) var<uniform> q: Quad;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};
