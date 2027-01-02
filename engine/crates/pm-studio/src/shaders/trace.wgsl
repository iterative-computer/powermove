// Studio path tracer. Shared by the Rust engine (pm-studio) and the desktop
// app's WebGPU host (apps/desktop/src/renderer/src/core/studio): one program,
// one look, everywhere.
//
// One sample per pixel per iteration of the sample loop. Live runs one frame
// of samples and denoises; Refine and Final keep accumulating.
//
// Units are the scene's own (millimetres in pm-studio's product scenes, scene
// units in the app). With the shadow catcher on, the plane y = 0 shows the
// seamless backdrop darkened only by the shadows and contact occlusion the
// objects cast, so the void keeps its exact display color. With it off,
// pixels that see nothing are transparent (or the backdrop color when its
// alpha is set).

struct Params {
  cam_pos: vec4f,      // w: lens radius
  cam_fwd: vec4f,      // w: focus distance
  cam_right: vec4f,    // w: tan(fov/2) * aspect
  cam_up: vec4f,       // w: tan(fov/2)
  backdrop: vec4f,     // display-referred rgb; w: signed far clip when clipping enabled (+ catcher, - no catcher)
  env_zenith: vec4f,   // w: exposure
  env_horizon: vec4f,  // w: floor albedo for secondary bounces
  dims: vec4u,         // width, height, frame seed, samples this dispatch
  counts: vec4u,       // lights, max bounces, reset (1 = overwrite), indirect clamp (luminance; Live clamps the total)
  opts: vec4u,         // x: Live; y: shadows off (1); z: instance count
  ground: vec4f,       // environment radiance below the horizon; w: floor height
  caustic: vec4f,      // x: grid cell size, y: photons emitted so far, z: caustics on (1), w: photons this pass
  bounds: vec4f,       // scene centre (xyz) and radius, for sun photons
  iris: vec4f,        // blades (0: circle), rotation radians, roundness, aspect
  ambient: vec4f,     // xyz: ambient light, w: offline policy or prior neural jitter weight
  extent: vec4f,      // world half-extents about bounds.xyz, w: valid
  apart: vec4u,       // the layers left out of this picture, see left_out()
  part: vec4u,        // where a pass is drawn in parts: x: its first row, y: its first listed tile
}

// Per-triangle shading data in BVH order (positions live in `pos`).
struct Tri { n0: vec4f, n1: vec4f, n2: vec4f, uv01: vec4f, uv2m: vec4f, tangent: vec4f, uv01_secondary: vec4f, uv2_secondary: vec4f, tangent_secondary: vec4f }
struct Node { lmin: vec3f, left: u32, lmax: vec3f, lcount: u32, rmin: vec3f, right: u32, rmax: vec3f, rcount: u32 }
// base: rgb, metallic · spec: roughness, coat, coat roughness, transmission
// emit: rgb, subsurface radius (0: none) · extra: ior, specular, opacity, anisotropy (-1..1)
// maps: texture-array layers for color, emissive, occlusion-roughness-metal, normal (-1: none)
// layers: sheen, thin-film thickness (nm), dispersion, water droplets
// policy: ambient response, flags (casts=1,receives=2,double-sided=4,unlit=8,vertex-color=16,hidden-secondary=32,legacy-map-v-flip=128), alpha test
// maps2: independent roughness, metalness, AO indices, normal-map scale
// Keep the hot BSDF payload at its original 128 bytes. After sampling, maps
// carry specular color/sheen roughness; policy.z carries film IOR and
// policy.y bits 64 and 256 mark thin transmission and native microfiber.
// policy.w retains procedural IDs. Private sheen.xyz holds either the
// imported tint or the native microfiber transform. w is the film weight.
struct Material { base:vec4f, spec:vec4f, emit:vec4f, extra:vec4f, maps:vec4f, layers:vec4f, policy:vec4f, maps2:vec4f }
struct Imported { specular_color:vec4f, sheen_color:vec4f, volume:vec4f, physical:vec4f, physical2:vec4f, physical3:vec4f }
struct TextureMap { info:vec4f, u:vec4f, v:vec4f }
struct MaterialRecord { base:Material, imported:Imported, physical_maps:array<TextureMap,18> }
fn imported_defaults(input:Imported,m:Material)->Imported {
  var p=input;
  if(p.physical3.w<0.5){
    p.specular_color=vec4f(1.,1.,1.,m.spec.x);p.sheen_color=vec4f(1.);
    p.volume=vec4f(1.,1.,1.,0.);p.physical=vec4f(0.,0.,1.38,100.);
    p.physical2=vec4f(400.,1.,1.,1.);p.physical3=vec4f(1.,0.,0.,0.);
  }
  return p;
}
fn floor_material()->Material {
  var m:Material;m.base=vec4f(0.);m.spec=vec4f(1.,0.,1.,0.);m.extra=vec4f(1.5,1.,1.,0.);
  m.maps=vec4f(1.);m.policy=vec4f(1.,7.,1.38,0.);m.maps2=vec4f(1.);
  return m;
}
// pos.w: kind (0 softbox, 1 sphere, 2 spot, 3 sun).
// softbox: pos = centre, u/v = half extents (u.w: area); emits along u × v.
// sphere/spot: pos = centre, u.x = radius; spot: v.xyz = axis, v.w = cos outer, radiance.w = cos inner.
// sun: pos = direction toward the sun, u.x = cos angular radius.
struct Light { pos: vec4f, u: vec4f, v: vec4f, radiance: vec4f }

@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read> tris: array<Tri>;
@group(0) @binding(2) var<storage, read> nodes: array<Node>;
@group(0) @binding(3) var<storage, read> materials: array<MaterialRecord>;
// Scene data: the lights (4 vec4 each), then the instances (9 vec4 each, in
// top-level BVH order): rows of world→object (xyz linear, w translation),
// rows of the normal matrix (n0.w: the instance's BVH root node), rows of the
// object→world linear part (for tangents).
@group(0) @binding(4) var<storage, read> sdata: array<vec4f>;
// In panel-only pipelines the light kind is always zero. Reuse
// pos.w for the distance floor and extra.w for luminance times area. The
// other pipelines keep the original light kind and unscaled luminance.
struct CachedLight {
  pos: vec4f,
  u: vec4f,
  v: vec4f,
  radiance: vec4f,
  extra: vec4f,
}
const CACHED_LIGHTS: u32 = 32u;
var<workgroup> wg_lights: array<CachedLight, CACHED_LIGHTS>;
var<private> wg_lights_ready: bool = false;

fn load_wg_lights(local_idx: u32) {
  let n = P.counts.x;
  if (n > 0u && n <= CACHED_LIGHTS) {
    if (local_idx < n) {
      let o = 4u * local_idx;
      let lp = sdata[o];
      let lu = sdata[o + 1u];
      let lv = sdata[o + 2u];
      let lr = sdata[o + 3u];
      let lum = dot(lr.xyz, vec3f(0.2126, 0.7152, 0.0722));
      let area = abs(lu.w);
      let power = select(max(0., lum) * area, lum, has_non_panel_light());
      let pos = select(vec4f(lp.xyz, area * 0.25 + 1.), lp, has_non_panel_light());
      wg_lights[local_idx] = CachedLight(pos, lu, lv, lr, vec4f(cross(lu.xyz, lv.xyz), power));
    }
    workgroupBarrier();
    wg_lights_ready = true;
  }
}

fn unpack_light(c: CachedLight) -> Light {
  let pos = select(vec4f(c.pos.xyz, 0.), c.pos, has_non_panel_light());
  return Light(pos, c.u, c.v, c.radiance);
}

fn light_at(i: u32) -> Light {
  if (wg_lights_ready) {
    return unpack_light(wg_lights[i]);
  }
  let o = 4u * i;
  return Light(sdata[o], sdata[o + 1u], sdata[o + 2u], sdata[o + 3u]);
}
fn inst_base(i: u32) -> u32 { return 4u * P.counts.x + 9u * i; }
fn to_object(i: u32, p: vec3f, w: f32) -> vec3f {
  let o = inst_base(i);
  return vec3f(dot(sdata[o].xyz, p), dot(sdata[o + 1u].xyz, p), dot(sdata[o + 2u].xyz, p)) + w * vec3f(sdata[o].w, sdata[o + 1u].w, sdata[o + 2u].w);
}
fn normal_to_world(i: u32, n: vec3f) -> vec3f {
  if (!spec2_on(1024u)) { return safe_normalize(n); }
  let o = inst_base(i) + 3u;
  return safe_normalize(vec3f(dot(sdata[o].xyz, n), dot(sdata[o + 1u].xyz, n), dot(sdata[o + 2u].xyz, n)));
}
// Reflecting the instance reverses the tangent frame independently of
// mirrored UVs. Preserve both signs when reconstructing the bitangent.
fn world_tangent(i: u32, local: vec4f) -> vec4f {
  let o = inst_base(i) + 6u;
  let x = sdata[o].xyz;
  let y = sdata[o + 1u].xyz;
  let z = sdata[o + 2u].xyz;
  let handed = select(local.w, -local.w, dot(x, cross(y, z)) < 0.);
  return vec4f(dot(x, local.xyz), dot(y, local.xyz), dot(z, local.xyz), handed);
}
@group(0) @binding(5) var maps: texture_2d_array<f32>;
@group(0) @binding(6) var map_samp: sampler;
// rgb: sum of scene radiance (linear, without directly seen emission); w: samples taken
@group(0) @binding(7) var<storage, read_write> accum: array<vec4f>;
// rgb: sum of backdrop display color for samples that saw the void/floor; w: how many
@group(0) @binding(8) var<storage, read_write> bgsum: array<vec4f>;
// xy: first-hit normal (octahedral), z: first-hit object + 1 (0: the void),
// w: first-hit distance (-1 for the void)
@group(0) @binding(9) var<storage, read_write> gbuf: array<vec4f>;
// rgb: sum of emission seen directly by the camera (a product's screen):
// exact per pixel, so Live denoises only what is noisy. a: Σ luminance² of
// each sample's radiance + emission (their noise, for Final's denoiser).
@group(0) @binding(10) var<storage, read_write> ebuf: array<vec4f>;
// Corner positions, 3 per triangle in BVH order (intersection reads only these).
@group(0) @binding(11) var<storage, read> pos: array<vec4f>;
// Caustics: a hashed photon grid at two cell sizes, 8 words per slot: flux
// (rgb, f32 bits), cell key, photon count, local position sums (xyz).
// When path guiding is active without caustics, the first 1 MB stores a
// 16384-cell 4x4 equal-area directional radiance cache.
@group(0) @binding(12) var<storage, read_write> grid: array<atomic<u32>>;
struct PhotonCell { power_key: vec4u, count_moment: vec4u }
fn load_photon_cell(slot: u32) -> PhotonCell {
  let i = slot * 8u;
  return PhotonCell(
    vec4u(atomicLoad(&grid[i]), atomicLoad(&grid[i + 1u]), atomicLoad(&grid[i + 2u]), atomicLoad(&grid[i + 3u])),
    vec4u(atomicLoad(&grid[i + 4u]), atomicLoad(&grid[i + 5u]), atomicLoad(&grid[i + 6u]), atomicLoad(&grid[i + 7u])),
  );
}
@group(0) @binding(13) var env_tex: texture_2d<f32>;
@group(0) @binding(14) var env_samp: sampler;
const GRID_CELLS: u32 = 524288u;

// Only the native RT pipeline with opaque casters and no environment map
// sets this override. All other pipelines retain the full material path.
override opaque_native: bool = false;
override cap_mask: u32 = 0xffffffffu;
override cap_mask2: u32 = 0xffffffffu;
override trace_mode: u32 = 255u;
override defer_aniso: bool = false;
// Fills the maps of the floor's light instead of drawing. See solve_floor().
override floor_solve: bool = false;
fn mode() -> u32 { return select(trace_mode, P.opts.x, trace_mode == 255u); }
fn spec_on(bit: u32) -> bool { return (cap_mask & bit) != 0u; }
fn spec2_on(bit: u32) -> bool { return (cap_mask2 & bit) != 0u; }
const PI: f32 = 3.14159265;
const LEGACY_EPS: f32 = 0.004;
const BIG: f32 = 1e30;

// Zero/imported/cancelling normals and half-vectors have no direction. Scale
// first so large or tiny finite inputs cannot overflow the length calculation.
fn safe_normalize(v: vec3f) -> vec3f {
  let scale=max(max(abs(v.x),abs(v.y)),abs(v.z));
  if (any(v != v) || scale == 0.0 || scale > BIG) { return vec3f(0.0); }
  return normalize(v / scale);
}


var<private> seed: u32;
// Surviving BSDF families after the explicit per-kind offline limits.
var<private> sampling_lobes:vec2f=vec2f(1.);
var<private> specular_observation:f32=0.;
var<private> hard_pixel_spp:u32=1u;
var<private> cur_pixel_idx:u32=0u;
var<private> primary_lighting: bool = false;
// Keep the light proposal's receiver until the complementary BSDF ray
// has evaluated the same selection probability at the next light hit.
var<private> receiver_normal: vec3f;
var<private> indirect_light_sampling: bool = false;
// The last vertex weighed every lamp in a medium rig. See sample_rig().
var<private> rig_lighting: bool = false;
// What the photon map added to this path, for caustic-watch.wgsl.
var<private> caustic_light: vec3f = vec3f(0.);
// The noise this path would gain if nothing aimed at glowing meshes, as a
// second moment: of its last draw, and of all its draws. See glow_aim.rs.
var<private> glow_odds: f32 = 0.;
var<private> glow_luck: f32 = 0.;
fn note_glow_odds(tp: vec3f) {
  let reach = dot(tp, vec3f(0.2126, 0.7152, 0.0722));
  glow_luck += glow_odds * reach * reach;
}
// The paths whose photon map may be left out while it shows nothing. See
// caustic_watch.rs.
fn watches_caustics() -> bool { return mode() == 2u || mode() == 3u; }
// Nothing but glass and mirrors lies between this vertex and the camera.
var<private> plain_sight: bool = true;
// Glass was met with nothing but mirrors before it.
var<private> sees_glass: bool = false;
// How blurred the view already is when a path arrives, as a roughness.
var<private> view_blur: f32 = 0.;
// The rough reflection before the path's first flat mirror, kept for
// mirrored_lamps().
struct Gloss { p: vec3f, a: f32, n: vec3f, spec: f32, v: vec3f, diff: f32, f0: vec3f, pdf: f32, tp: vec3f, sharp: bool }
var<private> gloss: Gloss;
// The flat mirrors met one after another since then, each with the tint of
// all so far and the lamps that may light it.
const MIRROR_CHAIN: u32 = 3u;
struct Mirror { p: vec3f, lamps: u32, n: vec3f, tint: vec3f }
var<private> mirrors: array<Mirror, MIRROR_CHAIN>;
var<private> mirrors_met: u32 = 0u;
// Whether the path still runs from mirror to mirror, and how far it went.
var<private> mirror_open: bool = false;
var<private> mirror_length: f32;
// Set while a path leaves a flat mirror whose lamps were aimed at: how far
// the mirror was, and how likely that direction was where the path began.
var<private> mirror_back: f32 = 0.;
var<private> mirror_pdf: f32 = 0.;
// How much of this vertex's light still reaches the camera, for roulette.
var<private> path_share: f32 = 1.;
var<private> path_depth: u32;
var<private> hit_aniso: bool = false;
var<private> sample_mip_lod: f32 = 0.0;
var<private> cur_sample_idx:u32=0u;
// Count actual observations, including a previous short dispatch.
var<private> path_sample: u32;
// Where this path stands in the pixel's sequence of points. The moments of an
// exposure are frames of their own to P.dims.z, and share one sequence.
var<private> exposure_moment: u32 = 0u;
var<private> exposure_moments: u32 = 1u;
fn sequence_index() -> u32 { return cur_sample_idx * exposure_moments + exposure_moment; }
// A native frame has points of its own: stepping the same ones on from frame to
// frame would leave much the same noise in each, and the frames beside this one
// could neither average it out nor tell it from detail (window.wgsl). Which
// frame, never 0, and how many steps of it came before.
var<private> frame_turn: u32 = 0u;
var<private> frame_steps: u32 = 0u;
fn qmc_pixel() -> u32 { return cur_pixel_idx ^ frame_turn; }
var<private> sample_material: u32;
// The instance and material this path sees directly, plus one; 0: nothing.
var<private> seen_surface: vec2u;
var<private> sample_albedo:vec3f=vec3f(0.);
var<private> sample_normal:vec3f=vec3f(0.);
// The colour of the haze before what the camera sees, and how much it covers.
// Without it in the guides, cleaning spreads thin smoke over what is behind.
var<private> sample_haze: vec4f;
var<private> glass_guide_pending:bool=false;
var<private> primary_unshadowed:f32=0.;
var<private> primary_shadowed:f32=0.;
// Exiting rough glass NEE state (active only at the exit interface of a rough dielectric).
var<private> glass_exit_nee: bool = false;
var<private> glass_exit_v: vec3f;
var<private> glass_exit_p: vec3f = vec3f(0.);
// Active shading position for spatial equal-area path guiding PDFs.
var<private> guide_pos: vec3f = vec3f(0.);
var<private> guide_read_active: bool = false;
// The shading tangent of the surface being lit (anisotropic highlights follow it).
struct ShadingState { tangent:vec3f, coat_normal:vec3f, sampled_tangent:vec3f, sampled_coat_normal:vec3f, volume:vec4f, sampled_sheen:vec4f, sheen:vec4f, sampled_level:u32, level:u32, sampled_light_group:u32, light_group:u32, prev_light_group:u32 }
var<private> shading:ShadingState;
// Randomly rotated three-sample wavelength strata, set by the camera kernel.
var<private> spectral_band: i32;
var<private> spectral_seed: u32;
fn pcg(v: u32) -> u32 {
  let s = v * 747796405u + 2891336453u;
  let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
  return (w >> 22u) ^ w;
}
fn rnd() -> f32 { seed = pcg(seed); return f32(seed >> 8u) * (1.0 / 16777216.0); }
fn rnd2() -> vec2f { return vec2f(rnd(), rnd()); }
// The GPU runs 32 neighbouring pixels in step, and one that goes on keeps the
// others waiting. Let them decide together whether to stop. The number each
// block draws steps evenly from frame to frame, so a rare ray comes back on a
// regular beat, which history averages well.
var<private> tile_seed: u32;
fn tile_block(pixel: vec2u) -> u32 { return pcg(pixel.x | (pixel.y << 16u)); }
fn tile_rnd(salt: u32) -> f32 {
  return fract(f32(pcg(tile_seed ^ pcg(salt)) >> 8u) / 16777216. + f32(P.dims.z & 1023u) * .61803399);
}
// A video frame's rays decide together too: a block follows its paths to the
// same depth, so none of them waits for another. One number for a ray says how
// deep it goes, and the rays of a pixel spread those evenly.
const GO_ON = .7;
fn block_luck() -> f32 {
  let block = vec2u(cur_pixel_idx % P.dims.x, cur_pixel_idx / P.dims.x) / 8u;
  // The root of 3: the lobes and the veils step by other roots.
  let step = pcg(tile_block(block) ^ frame_turn ^ 0x2545f491u) + qmc_index() * 0xbb67ae85u;
  return f32(step >> 8u) * (1. / 16777216.);
}
fn halton_seq(index_in: u32, base: u32) -> f32 {
  var index = index_in;
  var f = 1.0;
  var r = 0.0;
  while (index > 0u) {
    f /= f32(base);
    r += f * f32(index % base);
    index /= base;
  }
  return r;
}
fn metalfx_jitter(frame: u32) -> vec2f {
  let k = (frame % 16u) + 1u;
  // Keep the same primary sequence for tracing with or without MetalFX.
  // The host sends 0.5 - halton to the guide pass and the scaler.
  return vec2f(halton_seq(k, 2u), halton_seq(k, 3u));
}
// Reserve a fixed block per frame. An adaptive change in the number
// of rays must not move all later samples when a bevel enters a pixel.
// Native camera and guide passes share up to 128 rays. MetalFX reserves
// the same six paths as the spectral sampler, even on flat surfaces.
// Integer wrap retains the low bits on long sequences.
fn qmc_index() -> u32 {
  let stride = select(max(6u, P.dims.w), 128u, mode() == 3u);
  if (frame_turn != 0u) { return frame_steps * stride + sequence_index(); }
  return (P.dims.z - exposure_moment - 1u) * stride + sequence_index();
}
fn qmc_point(pixel: u32, stream: u32, k: u32) -> vec2f {
  let shift = vec2u(
    pcg(pixel ^ (stream * 0x9e3779b9u + 0x517cc1b7u)),
    pcg(pixel ^ (stream * 0x85ebca6bu + 0x243f6a88u)),
  );
  // R2 lattice increments in 32-bit fixed point.
  let point = shift + k * vec2u(0xc13fa9a9u, 0x91e10da6u);
  return vec2f(point >> vec2u(8u)) * (1. / 16777216.);
}
fn qmc_rnd2(stream: u32) -> vec2f {
  return qmc_point(qmc_pixel(), stream, qmc_index());
}
fn qmc_rnd1(stream: u32) -> f32 {
  let shift = pcg(qmc_pixel() ^ (stream * 0x9e3779b9u + 0x6c62272eu));
  return f32((shift + qmc_index() * 0x9e3779b9u) >> 8u) * (1. / 16777216.);
}
// In a progressive render path_sample is the per-pixel sample count.
// A dispatch-based stride would leave gaps when a frame is split into
// short batches. The 1D lobe decision and 2D direction use distinct steps.
fn camera_lobe() -> f32 {
  if (mode() != 0u) { return qmc_rnd1(4u); }
  let shift = pcg(cur_pixel_idx ^ pcg(P.dims.z / 4099u + 0x74bbe8edu));
  return f32((shift + path_sample * 0x9e3779b9u) >> 8u) * (1. / 16777216.);
}
fn camera_direction(stream: u32) -> vec2f {
  if (mode() != 0u) { return qmc_rnd2(stream); }
  return qmc_point(cur_pixel_idx ^ pcg(P.dims.z / 4099u + 0x4199d5e3u), stream, path_sample);
}

fn inv_neutral_trace(y0: vec3f) -> vec3f {
  let y = max(y0, vec3f(0.0));
  let np_raw = max(y.x, max(y.y, y.z));
  let np = min(np_raw, 0.975);
  let y_clamped = y * (np / max(np_raw, 1e-6));
  var c1 = y_clamped;
  if (np >= 0.76) {
    let peak = 0.52 + 0.0576 / max(1.0 - np, 1e-4);
    let d = 1.0 - 1.0 / (0.15 * (peak - np) + 1.0);
    c1 = max(vec3f(0.0), (y_clamped - vec3f(np) * d) / max(1.0 - d, 1e-5)) * (peak / np);
  }
  if (np_raw > 0.975) {
    c1 += vec3f((np_raw - 0.975) * 80.0);
  }
  let m1 = min(c1.x, min(c1.y, c1.z));
  let x = select(m1 + 0.04, sqrt(max(m1, 0.0) / 6.25), m1 < 0.04);
  return c1 + vec3f(x - m1);
}

// The floor's shade is a share of a finished colour, and the film holds light.
// The curve between them bends upward, so noise in one pixel's shade would come
// out as a lighter shadow. Keep the shade as plain light, up to FLOOR_MOST times
// the backdrop, and let finish_floor() in oidn-pack.wgsl bend the clean result.
// The other films have rays enough.
const FLOOR_MOST = 4.;
fn floor_apart() -> bool { return mode() == 3u && P.backdrop.w >= 0.5; }
// As draws_light_apart() in gpu.rs has it.
fn glow_drawn_apart() -> bool {
  return floor_apart() && opaque_native && !native_guides() && P.cam_pos.w <= 0. && exposure_moments == 1u;
}

// Older WebGPU hosts keep the original 16-byte emission allocation. Rust
// additionally keeps RGB second moments/edge flags and a 1024-entry film CDF.
fn film_data() -> bool { return arrayLength(&ebuf) >= 2u*P.dims.x*P.dims.y+256u; }
// The host owns eligibility. A software trace must never leave its
// emission or coverage for a hardware pass that will not run.
fn native_guides() -> bool {
  return (P.opts.y & 8192u) != 0u;
}
fn film_jitter(u:vec2f)->vec2f {
  if((mode()!=0u && (mode()!=3u || (opaque_native && !native_guides()))) || !film_data()){return u;}
  return vec2f(0.5)+vec2f(film_offset(u.x),film_offset(u.y));
}
struct Hit { t: f32, tri: i32, b: vec2f, inst: u32 }

fn hit_tri(ro: vec3f, rd: vec3f, i: u32, minimum: f32, best: f32) -> vec3f {
  let p0 = pos[3u * i].xyz;
  let e1 = pos[3u * i + 1u].xyz - p0;
  let e2 = pos[3u * i + 2u].xyz - p0;
  let pv = cross(rd, e2);
  let det = dot(e1, pv);
  if (abs(det) < 1e-12) { return vec3f(BIG, 0.0, 0.0); }
  let inv = 1.0 / det;
  let tv = ro - p0;
  let u = dot(tv, pv) * inv;
  if (u < 0.0 || u > 1.0) { return vec3f(BIG, 0.0, 0.0); }
  let qv = cross(tv, e1);
  let v = dot(rd, qv) * inv;
  if (v < 0.0 || u + v > 1.0) { return vec3f(BIG, 0.0, 0.0); }
  let d = dot(e2, qv) * inv;
  if (d <= minimum || d >= best) { return vec3f(BIG, 0.0, 0.0); }
  return vec3f(d, u, v);
}

fn box_t(ro: vec3f, inv: vec3f, mn: vec3f, mx: vec3f, best: f32) -> f32 {
  let a = (mn - ro) * inv;
  let b = (mx - ro) * inv;
  let lo = max(max(min(a.x, b.x), min(a.y, b.y)), min(a.z, b.z));
  let hi = min(min(max(a.x, b.x), max(a.y, b.y)), max(a.z, b.z));
  if (hi >= max(lo, 0.0) && lo < best) { return max(lo, 0.0); }
  return BIG;
}

fn leaf(ro: vec3f, rd: vec3f, first: u32, count: u32, minimum: f32, h: ptr<function, Hit>, any: bool) -> bool {
  for (var k = 0u; k < count; k++) {
    let r = hit_tri(ro, rd, first + k, minimum, (*h).t);
    if (r.x < (*h).t) {
      *h = Hit(r.x, i32(first + k), r.yz, (*h).inst);
      if (any) { return true; }
    }
  }
  return false;
}

// One model's BVH (its own space), from `root`.
fn intersect_blas(ro: vec3f, rd: vec3f, root: u32, minimum: f32, h: ptr<function, Hit>, any: bool) -> bool {
  let inv = 1.0 / rd;
  var stack: array<u32, 40>;
  var sp = 1;
  stack[0] = root;
  while (sp > 0) {
    sp -= 1;
    let n = nodes[stack[sp]];
    var tl = BIG;
    var tr = BIG;
    if (n.lcount != 0xffffffffu) { tl = box_t(ro, inv, n.lmin, n.lmax, (*h).t); }
    if (n.rcount != 0xffffffffu) { tr = box_t(ro, inv, n.rmin, n.rmax, (*h).t); }
    // Leaves are intersected at once; interior children are pushed far-first.
    if (tl < BIG && n.lcount > 0u) {
      if (leaf(ro, rd, n.left, n.lcount, minimum, h, any)) { return true; }
      tl = BIG;
    }
    if (tr < BIG && n.rcount > 0u) {
      if (leaf(ro, rd, n.right, n.rcount, minimum, h, any)) { return true; }
      tr = BIG;
    }
    if (tl < BIG && tr < BIG) {
      if (tl < tr) { stack[sp] = n.right; stack[sp + 1] = n.left; } else { stack[sp] = n.left; stack[sp + 1] = n.right; }
      sp += 2;
    } else if (tl < BIG) { stack[sp] = n.left; sp += 1; } else if (tr < BIG) { stack[sp] = n.right; sp += 1; }
  }
  return false;
}

// Two levels: the top-level BVH (node 0) over the instances' world bounds;
// each instance's ray is moved into its model's space (t is unchanged
// because the direction is not renormalised) and walks that model's BVH.
fn intersect_from(ro: vec3f, rd: vec3f, minimum: f32, tmax: f32, any: bool) -> Hit {
  var h = Hit(tmax, -1, vec2f(0.0), 0u);
  if (arrayLength(&pos) < 3u || P.opts.z == 0u) { return h; }
  let inv = 1.0 / rd;
  var stack: array<u32, 24>;
  var sp = 1;
  stack[0] = 0u;
  while (sp > 0) {
    sp -= 1;
    let n = nodes[stack[sp]];
    for (var side = 0u; side < 2u; side++) {
      let mn = select(n.rmin, n.lmin, side == 0u);
      let mx = select(n.rmax, n.lmax, side == 0u);
      let count = select(n.rcount, n.lcount, side == 0u);
      let index = select(n.right, n.left, side == 0u);
      if (count == 0xffffffffu || box_t(ro, inv, mn, mx, h.t) >= BIG) { continue; }
      if (count == 0u) { stack[sp] = index; sp += 1; continue; }
      for (var k = 0u; k < count; k++) {
        let i = index + k;
        let oro = to_object(i, ro, 1.0);
        let ord = to_object(i, rd, 0.0);
        var hi = Hit(h.t, -1, vec2f(0.0), i);
        let done = intersect_blas(oro, ord, u32(sdata[inst_base(i) + 3u].w), minimum, &hi, any);
        if (hi.tri >= 0) { h = hi; }
        if (done) { return h; }
      }
    }
  }
  return h;
}

fn intersect(ro: vec3f, rd: vec3f, tmax: f32, any: bool) -> Hit {
  return intersect_from(ro, rd, ray_epsilon(), tmax, any);
}

// A coverage rejection keeps the ray's direction. Use a floating-point
// tolerance at that surface so a thin gap can contain the next visible hit.
fn coverage_minimum(point: vec3f, distance: f32) -> f32 {
  let coordinate = max(abs(point.x), max(abs(point.y), abs(point.z)));
  let tolerance = max(coordinate, distance) * 4.7683716e-7;
  return clamp(tolerance, 1e-6, ray_epsilon());
}

fn tri_material(tri: i32) -> Material { return materials[u32(tris[u32(tri)].uv2m.z)].base; }

fn shadowless(l: Light) -> bool { return spec_on(1073741824u) && l.u.w < 0.; }
fn path_guiding_on() -> bool {
  return spec2_on(256u) && mode() == 0u && !opaque_native && (P.opts.y & 65536u) != 0u;
}
const GUIDE_CELLS: u32 = 16384u;
const GUIDE_TRAIN_SPP: u32 = 16u;

// Clarberg / PBRT v4 equal-area octahedral square <-> sphere mapping (exact Jacobian 4*PI).
fn equal_area_square_to_sphere(p_in: vec2f) -> vec3f {
  let u = 2.0 * p_in.x - 1.0;
  let v = 2.0 * p_in.y - 1.0;
  let up = abs(u);
  let vp = abs(v);
  let sd = 1.0 - (up + vp);
  let d = abs(sd);
  let r = 1.0 - d;
  let angle = select(1.0, (vp - up) / max(r, 1e-8) + 1.0, r > 1e-8) * (PI * 0.25);
  let z = select(-1.0, 1.0, sd >= 0.0) * (1.0 - r * r);
  let sin_t = r * sqrt(max(2.0 - r * r, 0.0));
  let cos_p = select(-1.0, 1.0, u >= 0.0) * cos(angle);
  let sin_p = select(-1.0, 1.0, v >= 0.0) * sin(angle);
  return safe_normalize(vec3f(sin_t * cos_p, z, sin_t * sin_p));
}

fn equal_area_sphere_to_square(d: vec3f) -> vec2f {
  let x = abs(d.x);
  let y = abs(d.y);
  let z = abs(d.z);
  let r = sqrt(max(1.0 - y, 0.0));
  let a = max(x, z);
  let b = min(x, z);
  let b_over_a = select(0.0, b / max(a, 1e-8), a > 1e-8);
  var phi = atan(b_over_a) * (2.0 / PI);
  if (x < z) { phi = 1.0 - phi; }
  var v = phi * r;
  var u = r - v;
  if (d.y < 0.0) {
    let tmp = u;
    u = 1.0 - v;
    v = 1.0 - tmp;
  }
  u = select(-u, u, d.x >= 0.0);
  v = select(-v, v, d.z >= 0.0);
  return clamp(vec2f(0.5 * (u + 1.0), 0.5 * (v + 1.0)), vec2f(0.0), vec2f(0.999999));
}

fn guide_cell_base(p: vec3f) -> u32 {
  let cell_sz = max(P.bounds.w * 0.08, 1e-3);
  let c = bitcast<vec3u>(vec3i(floor((p - P.bounds.xyz) / cell_sz)));
  let h = pcg((c.x * 73856093u) ^ pcg((c.y * 19349663u) ^ pcg(c.z * 83492791u + 0x9e3779b9u)));
  return (h & (GUIDE_CELLS - 1u)) * 16u;
}

fn guide_bin_dir(bin: u32) -> vec3f {
  let uv = (vec2f(f32(bin & 3u), f32(bin >> 2u)) + vec2f(0.5)) * 0.25;
  return equal_area_square_to_sphere(uv);
}

// A trained cell is read many times at one hit (direct lighting, MIS,
// and continuation). Reuse its normalization only for the same cell and
// shading normal. Training and sampling are separate passes.
struct GuideDistribution {
  base: u32,
  normal: vec3f,
  total: f32,
  alpha: f32,
}
var<private> guide_dist: GuideDistribution;

fn guide_weight(base: u32, n: vec3f, k: u32) -> f32 {
  if (dot(guide_bin_dir(k), n) <= 0.15) { return 0.; }
  return f32(atomicLoad(&grid[base + k]));
}

fn guide_distribution(p: vec3f, n: vec3f) -> GuideDistribution {
  let base = guide_cell_base(p);
  if (guide_dist.base == base && all(guide_dist.normal == n)) { return guide_dist; }
  var total = 0.;
  var peak = 0.;
  var valid_count = 0.;
  for (var k = 0u; k < 16u; k++) {
    if (dot(guide_bin_dir(k), n) > 0.15) {
      let wk = f32(atomicLoad(&grid[base + k]));
      total += wk;
      peak = max(peak, wk);
      valid_count += 1.;
    }
  }
  var alpha = 0.;
  if (total >= 64. && valid_count >= 2.) {
    alpha = clamp((peak * valid_count / total - 2.) * 0.2, 0., 0.5);
  }
  guide_dist = GuideDistribution(base, n, total, alpha);
  return guide_dist;
}

fn guide_diffuse_pdf(p: vec3f, n: vec3f, l: vec3f, nl: f32) -> f32 {
  let cos_pdf = nl / PI;
  if (!spec2_on(256u) || !guide_read_active) { return cos_pdf; }
  let d = guide_distribution(p, n);
  if (d.alpha <= 0.) { return cos_pdf; }
  let uv = equal_area_sphere_to_square(l);
  let bx = min(u32(uv.x * 4.0), 3u);
  let by = min(u32(uv.y * 4.0), 3u);
  let bin = (by << 2u) | bx;
  let g_pdf = (guide_weight(d.base, n, bin) / d.total) * (4.0 / PI);
  return (1.0 - d.alpha) * cos_pdf + d.alpha * g_pdf;
}

fn sample_guided_diffuse(p: vec3f, n: vec3f, u_in: vec2f) -> vec3f {
  if (!spec2_on(256u) || !guide_read_active) { return cosine_dir(n, u_in); }
  let d = guide_distribution(p, n);
  let alpha = d.alpha;
  if (alpha <= 0.0) { return cosine_dir(n, u_in); }
  let total = d.total;
  let cos_p = 1.0 - alpha;
  if (u_in.x < cos_p) {
    return cosine_dir(n, vec2f(u_in.x / cos_p, u_in.y));
  }
  let pick_w = ((u_in.x - cos_p) / alpha) * total;
  var acc = 0.0;
  var chosen = 15u;
  for (var k = 0u; k < 16u; k++) {
    let weight = guide_weight(d.base, n, k);
    acc += weight;
    if (acc >= pick_w && weight > 0.0) {
      chosen = k;
      break;
    }
  }
  let u_sub = rnd2();
  let uv = (vec2f(f32(chosen & 3u), f32(chosen >> 2u)) + u_sub) * 0.25;
  return equal_area_square_to_sphere(uv);
}

fn exiting_rough_glass(m: Material, front: bool) -> bool {
  return spec_on(131072u) && !opaque_native && !front && !thin_glass(m)
      && m.spec.w * (1.0 - m.base.w) > 0.0 && m.spec.x >= 0.075
      && m.layers.z == 0.0 && m.extra.w == 0.0;
}

fn eval_transmit_pdf(m: Material, w: Lobes, n: vec3f, v: vec3f, l: vec3f) -> ReflectionPdf {
  let nv = dot(n, v);
  let nl = dot(n, l);
  if (nv <= 1e-4 || nl >= -1e-4 || w.trans <= 1e-6) {
    return ReflectionPdf(vec3f(0.0), vec3f(0.0), 0.0, vec3f(0.0));
  }
  let ior = max(m.extra.x, 1.001);
  let ht = ior * v + l;
  let ht_len = length(ht);
  if (ht_len <= 1e-6) { return ReflectionPdf(vec3f(0.0), vec3f(0.0), 0.0, vec3f(0.0)); }
  let h = ht / ht_len;
  let nh = dot(n, h);
  let vh = dot(v, h);
  let lh = dot(l, h);
  if (nh <= 1e-5 || vh <= 1e-5 || lh >= -1e-5) {
    return ReflectionPdf(vec3f(0.0), vec3f(0.0), 0.0, vec3f(0.0));
  }
  let a = max(m.spec.x * m.spec.x, 0.0005);
  let F = fresnel_dielectric(vh, 1.0 / ior);
  let p_hm = smith_g1(nv, a) * ggx_d(nh, a) * vh / nv;
  let denom = ior * vh + lh;
  let jac = abs(lh) / max(denom * denom, 1e-8);
  let p_trans = w.trans * (1.0 - F) * p_hm * jac;
  let glass_w = (1.0 - m.spec.y * fresnel_dielectric(nv, 1.5)) * m.spec.w * (1.0 - m.base.w);
  let f_trans = glass_w * m.base.xyz * (1.0 - F) * p_hm * jac;
  return ReflectionPdf(f_trans, f_trans, p_trans, vec3f(0.0));
}

fn shadows_on() -> bool { return (P.opts.y & 1u) == 0u; }
fn cap_on(bit: u32) -> bool {
  if ((cap_mask & bit) == 0u) { return false; }
  return !opaque_native && ((P.opts.y & 0x80000000u) == 0u || (P.opts.y & bit) != 0u);
}

// How much light gets from `ro` to a point `dist` along `rd`: opaque surfaces
// block it; glass and partly transparent surfaces tint and dim it.
// Separate layer effects/opacity/masks are composited by the host. Other
// such layers remain visible to shadow and reflection rays, while a layer's
// own primary image includes the geometry that will show behind those masks.
// A picture of some layers alone (Apart in gpu.rs) leaves out what is drawn over
// it (1), and ends where something drawn under it stands in front (2).
fn left_out(h:Hit) -> u32 {
  if(sdata[inst_base(h.inst)+5u].w>=0.5){return 1u;}
  if(all(P.apart==vec4u(0u))){return 0u;}
  let layer=hit_object(h);
  let word=(layer>>5u)&1u;let bit=1u<<(layer&31u);
  if((P.apart[word]&bit)!=0u){return 1u;}
  return select(0u,2u,(P.apart[2u+word]&bit&select(0xffffffffu,0x7fffffffu,word==1u))!=0u);
}
// Whether it covers what is behind it here, as often as it is opaque.
fn cuts_off(h:Hit,rd:vec3f) -> bool {
  let mi=u32(tris[u32(h.tri)].uv2m.z);let m=materials[mi].base;
  if((u32(m.policy.y)&4u)==0u && dot(flat_normal(h),rd)>0.){return false;}
  let alpha=hit_coverage(h,mi,m);
  return alpha>=.999 || (alpha>.001 && rnd()<alpha);
}
fn sky_on_film() -> bool {
  return map_count()>0u && world_row(1u).z>0.5 && (P.apart.w>>31u)==0u;
}
fn primary_intersect_from(ro:vec3f,rd:vec3f,tmin:f32,tmax:f32) -> Hit {
  if (!cap_on(2u)) { return intersect_from(ro, rd, tmin, tmax, false); }
  var origin=ro;var offset=0.0;var left=tmax;
  var minimum = tmin;
  for(var i=0;i<1024;i++){
    var hit=intersect_from(origin,rd,minimum,left,false);
    minimum = ray_epsilon();
    if(hit.tri<0){return Hit(tmax,-1,vec2f(0.0),0u);}
    let out=left_out(hit);
    if(out==0u){hit.t+=offset;return hit;}
    if(out==2u && cuts_off(hit,rd)){return Hit(tmax,-1,vec2f(0.0),0u);}
    let step=hit.t+ray_epsilon();origin+=rd*step;offset+=step;left-=step;
    if(left<=0.0){return Hit(tmax,-1,vec2f(0.0),0u);}
  }
  return Hit(tmax,-1,vec2f(0.0),0u);
}

fn primary_intersect(ro:vec3f,rd:vec3f,tmax:f32) -> Hit {
  return primary_intersect_from(ro,rd,ray_epsilon(),tmax);
}

// Material Options visibility applies to secondary camera paths only. Shadow
// rays keep their independent casts-shadows policy.
fn secondary_intersect_from(ro:vec3f,rd:vec3f,tmin:f32,tmax:f32) -> Hit {
  if (!cap_on(4u)) { return intersect_from(ro, rd, tmin, tmax, false); }
  var origin=ro;var offset=0.0;var left=tmax;
  var minimum = tmin;
  for(var i=0;i<1024;i++){
    var hit=intersect_from(origin,rd,minimum,left,false);
    minimum = ray_epsilon();
    if(hit.tri<0){return Hit(tmax,-1,vec2f(0.0),0u);}
    if((u32(tri_material(hit.tri).policy.y)&32u)==0u){hit.t+=offset;return hit;}
    let step=hit.t+ray_epsilon();origin+=rd*step;offset+=step;left-=step;
    if(left<=0.0){break;}
  }
  return Hit(tmax,-1,vec2f(0.0),0u);
}

fn secondary_intersect(ro:vec3f,rd:vec3f,tmax:f32) -> Hit {
  return secondary_intersect_from(ro,rd,ray_epsilon(),tmax);
}

// Coverage is known without a shading frame only for unmapped, fully opaque
// casters. Texture/vertex alpha, transmission and all other cases retain the
// complete surface evaluation. This avoids its normal/coat/procedural work on
// the common blocking shadow hit without changing visibility or random draws.
fn opaque_coverage(h:Hit)->bool {
  let mi=u32(tris[u32(h.tri)].uv2m.z);let m=materials[mi].base;
  if((u32(m.policy.y)&1u)==0u || m.extra.z<1. || (u32(m.policy.y)&16u)!=0u){return false;}
  if(materials[mi].imported.physical3.w>0.5){return materials[mi].physical_maps[0u].info.x<0.;}
  return m.maps.x<0. || !cap_on(512u);
}

// Match surface().m.extra.z for shadows and emission without loading
// vertex positions, normals, tangents, emissive/ORM/normal maps or running
// sRGB decodes or procedural shading.
fn hit_coverage(h: Hit, mi: u32, m: Material) -> f32 {
  var alpha = m.extra.z;
  if (alpha <= 0.0) { return 0.0; }
  let i = u32(h.tri);
  let w = 1.0 - h.b.x - h.b.y;
  var is_imported = false;
  if (cap_on(16u)) {
    let p3 = materials[mi].imported.physical3;
    if (p3.w > 0.5) {
      is_imported = true;
      let map_mask = u32(p3.z);
      if (cap_on(512u) && (map_mask & 1u) != 0u) {
        let uv01 = tris[i].uv01;
        let uv2m = tris[i].uv2m;
        let uv = uv01.xy * w + uv01.zw * h.b.x + uv2m.xy * h.b.y;
        var uv_secondary = uv;
        if (spec_on(2097152u) && (map_mask & 1048576u) != 0u && materials[mi].physical_maps[0u].info.y > 0.5) {
          let uv01_s = tris[i].uv01_secondary;
          let uv2_s = tris[i].uv2_secondary;
          uv_secondary = uv01_s.xy * w + uv01_s.zw * h.b.x + uv2_s.xy * h.b.y;
        }
        alpha *= imported_texel(mi, 0u, uv, uv_secondary).a;
      }
    }
  }
  if (!is_imported && spec_on(524288u) && cap_on(512u) && m.maps.x >= 0.0) {
    let uv01 = tris[i].uv01;
    let uv2m = tris[i].uv2m;
    let uv = uv01.xy * w + uv01.zw * h.b.x + uv2m.xy * h.b.y;
    let map_uv = select(uv, vec2f(uv.x, 1. - uv.y), (u32(m.policy.y) & 128u) != 0u);
    alpha *= map_texel(m.maps.x, map_uv).a;
  }
  if (spec_on(16777216u) && (u32(m.policy.y) & 16u) != 0u) {
    let a = unpack4x8unorm(bitcast<u32>(tris[i].n0.w)).a * w
          + unpack4x8unorm(bitcast<u32>(tris[i].n1.w)).a * h.b.x
          + unpack4x8unorm(bitcast<u32>(tris[i].n2.w)).a * h.b.y;
    alpha *= a;
  }
  if (spec_on(67108864u) && alpha < m.policy.z) { alpha = 0.0; }
  return alpha;
}

// A double-sided thin sheet has no interior. Both sides face the
// incident medium, even when the geometric winding is reversed.
fn thin_glass(m: Material) -> bool { return (u32(m.policy.y) & 64u) != 0u; }

// Only glass paths actually traced, by the photon pass (caustic.z of 1 or 2) or
// with all others (less), replace direct
// transmission. A weaker filter still passes light beside a glass object.
fn shadow_transmission(m: Material) -> f32 {
  let tr = m.spec.w * (1. - m.base.w);
  return select(tr, 0., tr > 0.5 && P.caustic.z > 0. && mode() != 1u);
}
fn opaque_shadow(h:Hit)->bool {
  if(!opaque_coverage(h)){return false;}
  let m=tri_material(h.tri);
  if(cap_on(32u) && m.policy.w>0. && m.policy.w!=8.){return false;}
  // A transmission texture can reduce an otherwise clear interface
  // below the threshold used by photon transport.
  if (cap_on(16u) && m.spec.w > 0.) { return false; }
  return shadow_transmission(m) <= 0.;
}
// What a shadow ray needs to know about the surface it crosses. surface()
// loads every map and layer, and inlining all of that into each shadow test
// slows the whole kernel down even for rays that never meet a clear object.
// Bumps only move the Fresnel loss a little, so smooth normals are enough.
struct Filter {
  casts: bool,
  coverage: f32,
  // Light carried through the covered part, and the absorption behind it.
  through: vec3f,
  enters: bool,
  sigma: vec3f,
}
fn shadow_filter(ro: vec3f, rd: vec3f, h: Hit) -> Filter {
  let i = u32(h.tri);
  let w = 1. - h.b.x - h.b.y;
  let mi = u32(tris[i].uv2m.z);
  let m = materials[mi].base;
  var f = Filter((u32(m.policy.y) & 1u) != 0u, 0., vec3f(0.), false, vec3f(0.));
  if (!f.casts) { return f; }
  let p0 = pos[3u * i].xyz;
  let e1 = pos[3u * i + 1u].xyz - p0;
  let e2 = pos[3u * i + 2u].xyz - p0;
  let ng = normal_to_world(h.inst, cross(e1, e2));
  let front = dot(rd, ng) < 0.;
  if (is_hair(m) && !front) { f.casts = false; return f; }
  f.coverage = clamp(hit_coverage(h, mi, m), 0., 1.);
  if (!spec_on(131072u) || m.spec.w <= 0. || f.coverage <= 0.) { return f; }

  var tint = m.base.xyz;
  var trans = m.spec.w;
  var metal = m.base.w;
  var thin = thin_glass(m);
  let uv01 = tris[i].uv01;
  let uv = uv01.xy * w + uv01.zw * h.b.x + tris[i].uv2m.xy * h.b.y;
  let rec = materials[mi].imported.physical3;
  if (cap_on(16u) && rec.w > 0.5) {
    let mask = u32(rec.z);
    let maps = cap_on(512u);
    let s0 = tris[i].uv01_secondary;
    let uv_b = select(uv, s0.xy * w + s0.zw * h.b.x + tris[i].uv2_secondary.xy * h.b.y, (mask & 1048576u) != 0u);
    if (maps && (mask & 1u) != 0u) { tint *= decode_srgb(imported_texel(mi, 0u, uv, uv_b).rgb); }
    if (maps && spec_on(2097152u)) {
      if ((mask & 8u) != 0u) { metal *= imported_texel(mi, select(3u, 2u, (mask & 262144u) != 0u), uv, uv_b).b; }
      if ((mask & 512u) != 0u) { trans *= imported_texel(mi, 9u, uv, uv_b).r; }
    }
    if (materials[mi].imported.physical.x > 0.) {
      let volume = materials[mi].imported.volume;
      if (volume.w > 0.) { f.enters = front; f.sigma = glass_absorption(volume); }
    } else {
      thin = true;
    }
  } else if (spec_on(524288u)) {
    let map_uv = select(uv, vec2f(uv.x, 1. - uv.y), (u32(m.policy.y) & 128u) != 0u);
    if (m.maps.x >= 0.) { tint *= decode_srgb(map_texel(m.maps.x, map_uv).rgb); }
    let metalness = select(select(-1., m.maps.z, m.maps2.x < 0.), m.maps2.y, m.maps2.y >= 0.);
    if (metalness >= 0.) { metal *= map_texel(metalness, map_uv).b; }
  }
  if (spec_on(16777216u) && (u32(m.policy.y) & 16u) != 0u) {
    tint *= unpack4x8unorm(bitcast<u32>(tris[i].n0.w)).rgb * w
          + unpack4x8unorm(bitcast<u32>(tris[i].n1.w)).rgb * h.b.x
          + unpack4x8unorm(bitcast<u32>(tris[i].n2.w)).rgb * h.b.y;
  }
  if (spec_on(33554432u)) {
    let o = inst_base(h.inst);
    if ((u32(max(sdata[o + 4u].w, 0.)) & 1u) != 0u) {
      tint *= vec3f(sdata[o + 6u].w, sdata[o + 7u].w, sdata[o + 8u].w);
    }
  }
  var glass = m;
  glass.spec.w = trans;
  glass.base.w = metal;
  let tr = shadow_transmission(glass);
  if (tr <= 0.) { f.enters = false; return f; }
  var n = smooth_normal(h);
  if (dot(n, n) < 0.5 || dot(n, rd) * dot(ng, rd) <= 0.) { n = safe_normalize(ng); }
  let eta = select(1. / m.extra.x, m.extra.x, front || thin);
  f.through = tint * (tr * (1. - fresnel_dielectric(abs(dot(rd, n)), eta)));
  return f;
}

// What between() found in the way of a shadow ray.
const NOTHING = 0u;
const ONLY_CLEAR = 1u;
const SOMETHING_SOLID = 2u;
// With hardware queries, shadow rays have marked instances of their own (RT_WGSL
// in gpu.rs). The portable tree has none and walks everything.
// BEGIN SHADOW HOOKS
fn between(ro: vec3f, rd: vec3f, tmax: f32) -> u32 {
  let h = intersect(ro, rd, tmax, true);
  if (h.tri < 0) { return NOTHING; }
  return select(ONLY_CLEAR, SOMETHING_SOLID, opaque_shadow(h));
}
fn intersect_clear(ro: vec3f, rd: vec3f, tmax: f32) -> Hit { return intersect(ro, rd, tmax, false); }
// END SHADOW HOOKS
// Only hard coverage can use a single binary visibility ray. Strong
// glass occludes the dome and, while photons supply its transmitted light,
// also the direct shadow. A muted map must fall back to tinted shadows.
fn solid_coverage() -> bool {
  return opaque_native || (!cap_on(512u) && !spec2_on(1u) &&
         (!cap_on(128u) || !spec2_on(512u)));
}
fn surface_transmittance(ro: vec3f, rd: vec3f, dist: f32) -> vec3f {
  if (solid_coverage() && (!cap_on(128u) || (mode() != 1u && P.caustic.z > 0.))) {
    let h = intersect(ro, rd, dist - 2.0 * ray_epsilon(), true);
    return vec3f(select(0.0, 1.0, h.tri < 0));
  }
  var o = ro;
  var left = dist - 2.0 * ray_epsilon();
  // Most rays meet nothing, or something solid. Rule those out before walking.
  let found = between(ro, rd, left);
  if (found != ONLY_CLEAR) { return vec3f(select(0., 1., found == NOTHING)); }
  var t = vec3f(1.0);
  // Straight shadow rays visit the same absorbing glass as camera rays.
  // Keep light that entered through a coverage hole outside the medium.
  let volumes = cap_on(16u) && spec_on(131072u);
  var inside = vec3f(0.);
  var sigma = vec3f(0.);
  for (var k = 0; k < 6; k++) {
    let h = intersect_clear(o, rd, left);
    if (volumes && any(inside > vec3f(0.))) {
      inside *= exp(-sigma * clamp(min(h.t, left) + ray_epsilon(), 0., 1e6));
    }
    if (h.tri < 0) { return t + inside; }
    if (opaque_shadow(h)) { return vec3f(0.); }
    let f = shadow_filter(o, rd, h);
    if (f.casts) {
      // The uncovered area passes white light, independently of the
      // covered area's tint, Fresnel loss and transmission weight.
      let through = mix(vec3f(1.), f.through, f.coverage);
      if (volumes && any(f.sigma > vec3f(0.))) {
        let incident = t + inside;
        if (f.enters) {
          sigma = f.sigma;
          inside = incident * f.through * f.coverage;
          t = incident * (1. - f.coverage);
        } else {
          inside = vec3f(0.);
          t = incident * through;
        }
      } else {
        t *= through;
        if (volumes) { inside *= through; }
      }
      if (all(t + inside <= vec3f(0.))) { return vec3f(0.); }
    }
    o += rd * (h.t + ray_epsilon());
    left -= h.t + ray_epsilon();
    if (left <= 0.0) { return t + inside; }
  }
  return t + inside;
}

struct Medium { sigma:f32, albedo:vec3f, g:f32, emission:vec3f }
// The global atmosphere is one finite volume, shared by every camera,
// continuation and shadow segment. Restarting a distance budget at each bounce
// changes the light's optical depth and makes overlapping paths disagree.
fn global_fog_density(p:vec3f)->f32 {
  let h=world_row(3u);let q=p-P.cam_pos.xyz;
  if(dot(q,q)>h.w*h.w){return 0.;}
  return world_row(2u).w*exp(-max(p.y-h.y,0.)*h.z);
}
fn fog_interval(ro:vec3f,rd:vec3f,end:f32)->vec2f {
  let radius=world_row(3u).w;
  return volume_interval(vec4f(P.cam_pos.xyz,1.),vec4f(vec3f(radius),0.),ro,rd,end);
}
fn volume_fbm(p: vec3f) -> f32 {
  return nature_noise(p) * 0.5714 + nature_noise(p * 2.03 + vec3f(17.1, 31.7, 11.3)) * 0.2857
       + nature_noise(p * 4.07 + vec3f(53.3, 19.9, 41.2)) * 0.1429;
}
// A measured volume: cells of tint and density behind the volume's own rows.
// Taking one cell of the eight around a point, by its share, gives the blend
// of them on average and needs one read.
const GRID_BLOCKS: u32 = 12u;
fn grid_cell(at: u32, p: vec3f) -> vec4f {
  let center = world_row(at);
  let size = world_row(at + 1u);
  let grid = world_row(at + 3u);
  let u = (p - center.xyz) / size.xyz * .5 + .5;
  if (any(u < vec3f(0.)) || any(u > vec3f(1.))) { return vec4f(0.); }
  let nxy = u32(grid.y);
  let dims = vec3u(nxy & 1023u, nxy >> 10u, u32(abs(grid.z)));
  let jitter = vec3f(rnd2(), rnd()) - .5;
  let c = vec3u(clamp(u * vec3f(dims) + jitter, vec3f(0.), vec3f(dims) - 1.));
  let k = c.x + dims.x * (c.y + dims.y * c.z);
  let first = u32(world_row(4u).x) + u32(grid.x) + GRID_BLOCKS * GRID_BLOCKS * GRID_BLOCKS / 4u;
  if (grid.z < 0.) { return world_row(first + k); }
  return vec4f(world_row(at + 2u).xyz, world_row(first + (k >> 2u))[k & 3u]);
}
fn volume_is_grid(at: u32) -> bool { return spec2_on(4u) && world_row(at).w == 2.; }
// Tint in xyz, extinction in w.
fn volume_cell(at: u32, p: vec3f) -> vec4f {
  if (volume_is_grid(at)) {
    let cell = grid_cell(at, p);
    return vec4f(cell.xyz, cell.w * world_row(at + 1u).w);
  }
  return vec4f(world_row(at + 2u).xyz, volume_density_at(at, p));
}
fn volume_density_at(at: u32, p: vec3f) -> f32 {
  let center = world_row(at);
  let size = world_row(at + 1u);
  let q = p - center.xyz;
  var dist_norm: f32;
  if (center.w > 0.5) {
    let r2 = dot(q, q);
    let max_r2 = size.x * size.x;
    if (r2 > max_r2) { return 0.; }
    dist_norm = sqrt(r2) / max(size.x, 1e-6);
  } else {
    let rel = abs(q) / max(size.xyz, vec3f(1e-6));
    dist_norm = max(rel.x, max(rel.y, rel.z));
    if (dist_norm > 1.) { return 0.; }
  }
  var factor = 1.;
  if (spec2_on(4u)) {
    let noise = world_row(at + 3u);
    if (noise.z > 0.) {
      factor *= 1. - smoothstep(max(1. - noise.z, 0.), 1., dist_norm);
    }
    if (noise.x > 0. && noise.y > 0.) {
      let f = volume_fbm(p * noise.x);
      factor *= mix(1., smoothstep(0.18, 0.85, f), noise.y);
    }
  }
  return size.w * factor;
}
fn has_heterogeneous_volumes() -> bool {
  if (!spec2_on(4u) || !cap_on(8u) || !world_on()) { return false; }
  let config = world_row(4u);
  for (var i = 0u; i < u32(config.y); i++) {
    let noise = world_row(u32(config.x) + 4u * i + 3u);
    if ((noise.x > 0. && noise.y > 0.) || noise.z > 0. || noise.w > 0.) { return true; }
  }
  return false;
}
fn medium_at(p:vec3f)->Medium {
  var sigma=0.;var albedo=vec3f(0.);var g=0.;var emission=vec3f(0.);
  if(!world_on()){return Medium(0.,vec3f(0.),0.,vec3f(0.));}
  let fog=world_row(2u);let h=world_row(3u);
  let global=global_fog_density(p);
  sigma=global;albedo=fog.xyz*global;g=h.x*global;
  let config=world_row(4u);
  for(var i=0u;i<u32(config.y);i++){
    let at=u32(config.x)+4u*i;
    let cell=volume_cell(at,p);let d=cell.w;
    if(d>0.){
      let color=vec4f(cell.xyz,world_row(at+2u).w);
      let noise=world_row(at+3u);
      sigma+=d;albedo+=color.xyz*d;g+=color.w*d;
      emission+=color.xyz*(noise.w*d);
    }
  }
  if(sigma<=0.){return Medium(0.,vec3f(0.),0.,vec3f(0.));}
  return Medium(sigma,albedo/sigma,g/sigma,emission/sigma);
}
// At a real collision, select one overlapping medium by extinction. Carrying
// its albedo and phase yields the exact sum of colored HG scattering kernels;
// averaging HG anisotropy would change the shape of that mixture.
fn sample_medium(p:vec3f)->Medium {
  let combined=medium_at(p);if(combined.sigma<=0.){return combined;}
  var choice=rnd()*combined.sigma;let fog=world_row(2u);let h=world_row(3u);
  let global=global_fog_density(p);
  if(choice<global){return Medium(combined.sigma,fog.xyz,h.x,vec3f(0.));}choice-=global;
  let config=world_row(4u);
  for(var i=0u;i<u32(config.y);i++){
    let at=u32(config.x)+4u*i;
    let cell=volume_cell(at,p);let d=cell.w;
    if(d>0.){
      if(choice<d){
        let color=vec4f(cell.xyz,world_row(at+2u).w);
        let noise=world_row(at+3u);
        return Medium(combined.sigma,color.xyz,color.w,color.xyz*noise.w);
      }
      choice-=d;
    }
  }
  return combined;
}
fn medium_majorant()->f32 {
  if(!cap_on(8u) || !world_on()){return 0.;}
  var m=world_row(2u).w;let c=world_row(4u);
  for(var i=0u;i<u32(c.y);i++){m+=world_row(u32(c.x)+4u*i+1u).w;}
  return m;
}
fn volume_interval(center:vec4f,size:vec4f,ro:vec3f,rd:vec3f,end:f32)->vec2f {
  let q=ro-center.xyz;var near=0.;var far=0.;
  if (center.w == 1.) {
    // As for sphere lights, subtract the squared perpendicular offset.
    // The difference of two squared ray distances loses small smoke plumes.
    let offset = cross(q, rd);
    let disc = size.x * size.x - dot(offset, offset);
    if (disc <= 0.) { return vec2f(0.); }
    let closest = -dot(q, rd);
    let half_chord = sqrt(disc);
    near = closest - half_chord;
    far = closest + half_chord;
  } else {
    let inv = select(1. / rd, vec3f(1e30), abs(rd) < vec3f(1e-30));
    let a = (-size.xyz - q) * inv;
    let b = (size.xyz - q) * inv;
    near = max(max(min(a.x,b.x),min(a.y,b.y)),min(a.z,b.z));
    far = min(min(max(a.x,b.x),max(a.y,b.y)),max(a.z,b.z));
  }
  return vec2f(max(0.,near),min(end,far));
}
// Clip null-collision tracking to potentially occupied space and use a
// height-aware majorant. A small dense steam volume must not make a kilometre
// of empty ray march at the steam density.
fn tracking_segment(ro:vec3f,rd:vec3f,dist:f32)->vec3f {
  let end=dist;let fog=world_row(2u);let h=world_row(3u);
  var near=end;var far=0.;var majorant=0.;
  let global=fog_interval(ro,rd,end);
  if(fog.w>0. && global.y>global.x){
    near=global.x;far=global.y;
    majorant=fog.w*exp(-max(min(ro.y+rd.y*near,ro.y+rd.y*far)-h.y,0.)*h.z);
  }
  let config=world_row(4u);
  for(var i=0u;i<u32(config.y);i++){
    let at=u32(config.x)+4u*i;let interval=volume_interval(world_row(at),world_row(at+1u),ro,rd,end);
    if(interval.y>interval.x){near=min(near,interval.x);far=max(far,interval.y);majorant+=world_row(at+1u).w;}
  }
  return vec3f(near,far,majorant);
}
// Measured volumes are mostly empty or far thinner than their thickest cell.
// The most extinction from a distance on, and how far that holds.
fn has_grids() -> bool {
  if (!spec2_on(4u)) { return false; }
  let config = world_row(4u);
  for (var i = 0u; i < u32(config.y); i++) { if (world_row(u32(config.x) + 4u * i).w == 2.) { return true; } }
  return false;
}
fn block_majorant(ro: vec3f, rd: vec3f, t: f32, end: f32) -> vec2f {
  // The haze thins with height, and never exceeds this.
  var sigma = 0.;
  if (world_row(2u).w > 0.) {
    let fog = fog_interval(ro, rd, end);
    if (t < fog.x) { return vec2f(0., min(end, fog.x)); }
    if (t < fog.y) { sigma = world_row(2u).w; }
  }
  var until = end;
  let config = world_row(4u);
  for (var i = 0u; i < u32(config.y); i++) {
    let at = u32(config.x) + 4u * i;
    let center = world_row(at);
    let size = world_row(at + 1u);
    let span = volume_interval(center, size, ro, rd, end);
    if (span.y <= span.x || t >= span.y) { continue; }
    if (t < span.x) { until = min(until, span.x); continue; }
    until = min(until, span.y);
    let block = 2. * size.xyz / f32(GRID_BLOCKS);
    // In thin haze a ray meets less than there are walls to stop at.
    if (center.w != 2. || size.w * max(block.x, max(block.y, block.z)) < .5) { sigma += size.w; continue; }
    let low = center.xyz - size.xyz;
    let b = clamp(floor((ro + rd * t - low) / block), vec3f(0.), vec3f(f32(GRID_BLOCKS) - 1.));
    let wall = low + (b + step(vec3f(0.), rd)) * block;
    let out = select((wall - ro) / rd, vec3f(BIG), abs(rd) < vec3f(1e-20));
    until = min(until, min(out.x, min(out.y, out.z)));
    let c = vec3u(b);
    let k = c.x + GRID_BLOCKS * (c.y + GRID_BLOCKS * c.z);
    sigma += size.w * world_row(u32(config.x) + u32(world_row(at + 3u).x) + (k >> 2u))[k & 3u];
  }
  // Always past the wall it stands at.
  return vec2f(sigma, max(until, t) * (1. + 2e-6) + 1e-6 * length(ro) + 1e-7);
}
// Exact optical depth for exponential height fog plus homogeneous local shapes.
// Homogeneous volumes use analytic integrals to avoid unnecessary Bernoulli noise.
// Heterogeneous 3D noise volumes use unbiased ratio tracking (Novak et al. 2014).
fn live_optical_depth(ro:vec3f,rd:vec3f,end:f32)->f32 {
  let fog=world_row(2u);let h=world_row(3u);var optical=0.;
  let global=fog_interval(ro,rd,end);let length=max(0.,global.y-global.x);
  let y0=ro.y+rd.y*global.x-h.y;let y1=y0+rd.y*length;let k=h.z;
  if(k==0.){optical=fog.w*length;}
  else if(abs(k*rd.y)*length<1e-4){optical=fog.w*exp(-k*max((y0+y1)*0.5,0.))*length;}
  else {
    var below=0.;
    if(rd.y>0.){below=clamp(-y0/rd.y,0.,length);}else{below=length-clamp(y0/(-rd.y),0.,length);}
    let upper=max(y0,y1);let lower=max(min(y0,y1),0.);
    optical=fog.w*(below+(exp(-k*lower)-exp(-k*max(upper,0.)))/(k*abs(rd.y)));
  }
  let config=world_row(4u);
  for(var i=0u;i<u32(config.y);i++){
    let at=u32(config.x)+4u*i;let size=world_row(at+1u);let interval=volume_interval(world_row(at),size,ro,rd,end);
    let span=max(0.,interval.y-interval.x);
    if(span>0. && volume_is_grid(at)){
      let steps=clamp(u32(size.w*span)+6u,6u,24u);var total=0.;let jitter=rnd();
      for(var k=0u;k<steps;k++){total+=grid_cell(at,ro+rd*(interval.x+span*(f32(k)+jitter)/f32(steps))).w;}
      optical+=size.w*span*total/f32(steps);
    }else{optical+=size.w*span;}
  }
  return optical;
}
fn ratio_transmittance(ro: vec3f, rd: vec3f, dist: f32) -> f32 {
  let seg = tracking_segment(ro, rd, dist);
  let majorant = seg.z;
  if (majorant <= 0. || seg.y <= seg.x) { return 1.; }
  var tr = 1.;
  var t = seg.x;
  if (has_grids()) {
    var here = vec2f(0., t);
    for (var step = 0u; step < 1024u; step++) {
      if (t >= here.y || step == 0u) {
        here = block_majorant(ro, rd, t, seg.y);
      }
      let next = select(BIG, t - log(max(1. - rnd(), 1e-7)) / here.x, here.x > 0.);
      if (next >= here.y) {
        t = here.y;
        if (t >= seg.y) { break; }
        continue;
      }
      t = next;
      tr *= max(0., 1. - medium_at(ro + rd * t).sigma / here.x);
      if (tr < 1e-4) { return 0.; }
    }
    return tr;
  }
  for (var step = 0u; step < 512u; step++) {
    t += -log(max(1. - rnd(), 1e-7)) / majorant;
    if (t >= seg.y) { break; }
    let sigma = medium_at(ro + rd * t).sigma;
    tr *= max(0., 1. - sigma / majorant);
    if (tr < 1e-4) { return 0.; }
  }
  if (t < seg.y) {
    tr *= exp(-medium_at(ro + rd * (0.5 * (t + seg.y))).sigma * (seg.y - t));
  }
  return tr;
}
fn medium_transmittance(ro:vec3f,rd:vec3f,dist:f32)->f32 {
  if(!cap_on(8u) || !world_on()){return 1.;}
  if (mode() != 1u && has_heterogeneous_volumes()) {
    return ratio_transmittance(ro, rd, dist);
  }
  return exp(-live_optical_depth(ro,rd,dist));
}
fn transmittance(ro:vec3f,rd:vec3f,dist:f32)->vec3f {
  return surface_transmittance(ro,rd,dist)*medium_transmittance(ro,rd,dist);
}
fn lamp_visibility(light: Light, p: vec3f, dir: vec3f, dist: f32) -> vec3f {
  // Disabling a light's shadows removes blockers, but not fog.
  if (shadowless(light)) { return vec3f(medium_transmittance(p, dir, dist)); }
  return transmittance(p, dir, dist);
}
fn phase_hg(mu:f32,g:f32)->f32 {let q=max(1.+g*g-2.*g*mu,1e-8);return (1.-g*g)/(4.*PI*q*sqrt(q));}
fn sample_hg(axis:vec3f,g:f32)->vec3f { return sample_hg_at(axis,g,rnd2()); }
fn sample_hg_at(axis:vec3f,g:f32,u:vec2f)->vec3f {
  var mu=1.-2.*u.x;
  if(abs(g)>0.001){let q=(1.-g*g)/(1.-g+2.*g*u.x);mu=clamp((1.+g*g-q*q)/(2.*g),-1.,1.);}
  let phi=2.*PI*u.y;let st=sqrt(max(0.,1.-mu*mu));return basis(axis)*vec3f(st*cos(phi),st*sin(phi),mu);
}
fn medium_direct(p:vec3f,rd:vec3f,g:f32,first:bool)->vec3f {
  var e=vec3f(0.);
  let has_env = map_count() > 0u;
  let samples=light_sample_count();
  for(var i=0u;i<samples;i++){
    var pick = LightPick(i, 1.);
    if (samples == 1u) { pick = pick_light(p, first); }
    let lamp=light_at(pick.index);
    let l=sample_light(lamp,p);
    if(l.pdf>0.){
      let pp=phase_hg(dot(rd,l.dir),g);
      let pl=l.pdf*pick.pmf;
      let mis=select(1.,pl*pl/max(pl*pl+pp*pp,1e-20),has_env && !shadowless(lamp));
      e+=l.radiance*lamp_visibility(lamp,p,l.dir,l.dist)*pp*mis/pl;
    }
  }
  if(has_env){let d=sample_environment_direction(first);let pdf=environment_pdf(d);
    if(pdf>0.){
      let pp=phase_hg(dot(rd,d),g);
      let mis=pdf*pdf/max(pdf*pdf+pp*pp,1e-20);
      e+=environment(d)*transmittance(p,d,BIG)*pp*mis/pdf;
    }}
  else {
    // The native studio also lights scenes with its legacy hemisphere. Volume
    // paths suppress the phase-sampled escape term after NEE, so omitting this
    // branch made every scattered ambient-only path black in Refine/Final.
    // Sample the phase itself: its PDF cancels the phase factor exactly.
    let d=sample_hg(rd,g);e+=environment(d)*transmittance(p,d,BIG);
  }
  return e;
}
fn medium_direct_live(p:vec3f,rd:vec3f,g:f32,albedo:vec3f)->vec3f {
  // Similarity-scaled absorption: a conservative white scatterer (albedo=1)
  // preserves multiple-scattered light, while absorbing fog (albedo<1) blocks
  // distant external illumination proportionally to optical absorption depth.
  let up=vec3f(0.,1.,0.);
  let absorb=select(1.-max(albedo.x,max(albedo.y,albedo.z)),1.,map_count()>0u);
  let tr_rd=exp(-live_optical_depth(p,rd,BIG)*absorb);
  let tr_up=exp(-live_optical_depth(p,up,BIG)*absorb);
  var e=(environment(rd)*tr_rd+environment(up)*tr_up)*0.5;
  if(P.counts.x>0u){let pick=pick_light(p,false);let lamp=light_at(pick.index);let l=sample_light(lamp,p);
    if(l.pdf>0.){e+=l.radiance*lamp_visibility(lamp,p,l.dir,l.dist)*phase_hg(dot(rd,l.dir),g)/(l.pdf*pick.pmf);}}
  return e;
}

// Invert the integrated height density along the ray. 'flight' is the
// sampled distance in fog at full density. Below the base the density
// stays constant. Above it the density changes linearly in optical depth.
fn height_flight(height: f32, dy: f32, falloff: f32, flight: f32) -> f32 {
  if (falloff == 0. || (height <= 0. && dy <= 0.)) { return flight; }
  var start = 0.;
  if (height < 0.) {
    start = -height / dy;
    if (flight <= start) { return flight; }
  }
  let remaining = flight - start;
  let slope = falloff * dy;
  let y = falloff * max(height, 0.);
  let density = exp(-y);
  let delta = slope * remaining;
  let event_density = density - delta;
  if (event_density <= 0.) { return BIG; }
  if (slope < 0.) {
    // A descending ray may re-enter constant fog before the event.
    // Integrate to the base, using a series when the start is close.
    let base = height / -dy;
    var to_base = (1. - density) / -slope;
    if (y < 0.01) { to_base = base * (1. - y * (0.5 - y / 6.)); }
    if (flight >= to_base) { return base + (flight - to_base); }
  }
  // Avoid subtracting nearly equal logarithms for horizontal rays.
  if (abs(delta) <= 0.001 * density) {
    let x = delta / density;
    return start + (remaining / density) * (1. + x * (0.5 + x / 3.));
  }
  return start + (-log(event_density) - y) / slope;
}

// The film already takes both coordinates of the first Sobol pair.
// Sample the first occupied local interval on the third dimension
// (x² + x + 1, initial numerators 1 and 3) so plume edges do not
// couple camera position to the probability of a collision.
fn local_flight_sample(index: u32) -> f32 {
  var value = pcg(cur_pixel_idx ^ pcg(P.dims.z / 4099u + 0x527ae1c5u + index));
  var a = 0x80000000u;
  var b = 0xc0000000u;
  for (var bits = path_sample; bits != 0u; bits >>= 1u) {
    if ((bits & 1u) != 0u) { value ^= a; }
    let next = a ^ (a >> 2u) ^ b;
    a = b;
    b = next;
  }
  return f32(value >> 8u) * (1. / 16777216.);
}

// Sample independent free flights inside the actual volume intervals.
// Their minimum has survival exp(-sum(optical_depth)). No null trials
// in empty space between disjoint volumes, even with dense local fog.
fn camera_event(ro:vec3f, rd:vec3f, dist:f32) -> f32 {
  var end = dist;
  let fog = world_row(2u);
  let h = world_row(3u);
  let interval = fog_interval(ro,rd,end);
  if (fog.w > 0. && interval.y > interval.x) {
    // The golden-ratio stride is already used for surface and Fresnel
    // decisions. A different shift alone would lock them to fog survival.
    // Use a separate rotation, fract(sqrt(12280)) in 32-bit fixed point,
    // with low joint discrepancy against the lens and both glass branches.
    let shift = pcg(cur_pixel_idx ^ pcg(P.dims.z / 4099u + 0x781c39e5u));
    let u = f32((path_sample * 0xd0ae6b2du + shift) >> 8u) * (1. / 16777216.);
    let flight = -log(1. - u) / fog.w;
    let height = ro.y + rd.y * interval.x - h.y;
    let t = interval.x + height_flight(height, rd.y, h.z, flight);
    if (t < interval.y) { end = t; }
  }
  var first_local = true;
  let config = world_row(4u);
  for (var i = 0u; i < u32(config.y); i++) {
    let at = u32(config.x) + 4u*i;
    let size = world_row(at+1u);
    let span = volume_interval(world_row(at), size, ro, rd, end);
    if (size.w <= 0. || span.y <= span.x) { continue; }
    // Only use the third Sobol dimension once per ray. Keep the other
    // volumes independently scrambled even when the intervals overlap.
    var u: f32;
    if (first_local) {
      u = local_flight_sample(i);
      first_local = false;
    } else {
      u = light_uv_stratum(0x527ae1c5u + i).x;
    }
    let t = span.x - log(max(1. - u, 1e-7)) / size.w;
    if (t < span.y) { end = t; }
  }
  return select(-1., end, end < dist);
}

// The distance at which a ray has crossed 'depth' of optical depth through
// homogeneous media. The depth only ever grows along the ray, so halving the
// occupied interval always closes in on it.
fn fog_event(ro: vec3f, rd: vec3f, dist: f32, depth: f32) -> f32 {
  let span = tracking_segment(ro, rd, dist);
  var near = span.x;
  var far = span.y;
  for (var i = 0; i < 18; i++) {
    let middle = 0.5 * (near + far);
    if (live_optical_depth(ro, rd, middle) < depth) { near = middle; } else { far = middle; }
  }
  return 0.5 * (near + far);
}

// The lamp whose glow in the haze matters most along a ray, seen from where it
// comes closest: distance along the ray, distance from it, and the angles at
// which the ray enters and leaves the haze.
struct Halo { middle: f32, reach: f32, start: f32, angle: f32 }
fn fog_halo(ro: vec3f, rd: vec3f, dist: f32) -> Halo {
  var none: Halo;
  if (P.counts.x == 0u || P.counts.x > EXPORT_RIG_LIGHTS) { return none; }
  let span = tracking_segment(ro, rd, dist);
  if (!(span.y > span.x)) { return none; }
  var total = 0.;
  var pick = rnd();
  var best = vec2f(0.);
  for (var i = 0u; i < P.counts.x; i++) {
    let lamp = light_at(i);
    if (light_kind(lamp) == 3u) { continue; }
    let middle = dot(lamp.pos.xyz - ro, rd);
    let near = ro + rd * clamp(middle, span.x, span.y);
    let s = sample_light_uv(lamp, near, vec2f(.5));
    if (!(s.pdf > 0.)) { continue; }
    let reach = max(distance(lamp.pos.xyz, ro + rd * middle), 10. * ray_epsilon());
    let weight = dot(s.radiance, vec3f(.2126, .7152, .0722)) / s.pdf * reach;
    if (!(weight > 0.) || weight > 1e20) { continue; }
    total += weight;
    let chance = weight / total;
    if (pick < chance) { pick /= chance; best = vec2f(middle, reach); }
    else { pick = (pick - chance) / (1. - chance); }
  }
  if (best.y <= 0.) { return none; }
  let start = atan((span.x - best.x) / best.y);
  let angle = atan((span.y - best.x) / best.y) - start;
  if (!(angle > 1e-5)) { return none; }
  return Halo(best.x, best.y, start, angle);
}
fn halo_distance(h: Halo, u: f32) -> f32 { return h.middle + h.reach * tan(h.start + u * h.angle); }
fn halo_pdf(h: Halo, t: f32) -> f32 {
  let x = t - h.middle;
  return h.reach / (h.angle * (h.reach * h.reach + x * x));
}

// Uneven haze between the camera and a surface: how much light gets through,
// and one place in the haze, picked by its share of what does not.
struct Haze { clear: f32, distance: f32 }
fn haze_march(ro: vec3f, rd: vec3f, dist: f32) -> Haze {
  let span = tracking_segment(ro, rd, dist);
  let length = span.y - span.x;
  if (span.z <= 0. || length <= 0.) { return Haze(1., 0.); }
  let steps = clamp(u32(2. * span.z * length) + 8u, 8u, 32u);
  let dt = length / f32(steps);
  let u = camera_direction(0x1b56c4e9u);
  let jitter = u.y;
  var pick = u.x;
  var haze = Haze(1., 0.);
  var cell = vec2f(0.);
  var total = 0.;
  for (var i = 0u; i < steps && haze.clear > 1e-4; i++) {
    let start = span.x + f32(i) * dt;
    let sigma = medium_at(ro + rd * (start + jitter * dt)).sigma;
    if (sigma <= 0.) { continue; }
    let through = exp(-sigma * dt);
    let lost = haze.clear * (1. - through);
    haze.clear *= through;
    total += lost;
    let chance = lost / max(total, 1e-20);
    if (pick < chance) { pick /= chance; cell = vec2f(start, sigma); }
    else { pick = (pick - chance) / (1. - chance); }
  }
  if (cell.y > 0.) {
    haze.distance = cell.x - log(1. - rnd() * (1. - exp(-cell.y * dt))) / cell.y;
    // A gap in the smoke, beside the spot that was measured.
    if (medium_at(ro + rd * haze.distance).sigma <= 0.) { haze.distance = cell.x + jitter * dt; }
  }
  return haze;
}

// Delta-tracked real event. Negative means no event before the surface.
fn medium_event(ro:vec3f,rd:vec3f,dist:f32,first:bool)->f32 {
  if (first && stratify_camera() && !has_heterogeneous_volumes()) { return camera_event(ro,rd,dist); }
  let segment=tracking_segment(ro,rd,dist);let majorant=segment.z;if(majorant<=0.){return -1.;}
  let end=segment.y;var t=segment.x;
  if (has_grids()) {
    var here = vec2f(0., t);
    for (var step = 0u; step < 1024u; step++) {
      if (t >= here.y || step == 0u) { here = block_majorant(ro, rd, t, end); }
      let next = select(BIG, t - log(max(1. - rnd(), 1e-7)) / here.x, here.x > 0.);
      if (next >= here.y) {
        t = here.y;
        if (t >= end) { return -1.; }
        continue;
      }
      t = next;
      if (rnd() * here.x < medium_at(ro + rd * t).sigma) { return t; }
    }
    return -1.;
  }
  for (var step = 0u; step < 1024u; step++) {
    t+=-log(max(1.-rnd(),1e-7))/majorant;
    if(t>=end){return -1.;}
    if(rnd()*majorant<medium_at(ro+rd*t).sigma){return t;}
  }
  return -1.;
}

// Fire and glowing smoke light a scene like any lamp. Bounces alone find a
// small flame once in hundreds of tries, so aim at glowing volumes too and
// share the result with the bounces that reach them anyway.
fn fire_on() -> bool {
  if (mode() == 1u || !spec2_on(4u) || !cap_on(8u) || !world_on()) { return false; }
  let config = world_row(4u);
  for (var i = 0u; i < u32(config.y); i++) {
    if (world_row(u32(config.x) + 4u * i + 3u).w > 0.) { return true; }
  }
  return false;
}
// A flame's bounding sphere as seen from a point.
struct FireCone { axis: vec3f, omc: f32, weight: f32 }
fn fire_cone(at: u32, p: vec3f) -> FireCone {
  let noise = world_row(at + 3u);
  if (noise.w <= 0.) { return FireCone(vec3f(0., 1., 0.), 2., 0.); }
  let center = world_row(at);
  let size = world_row(at + 1u);
  let radius = select(length(size.xyz), size.x, center.w == 1.);
  let to = center.xyz - p;
  let d2 = dot(to, to);
  var omc = 2.;
  var axis = vec3f(0., 1., 0.);
  if (d2 > radius * radius) {
    let s2 = radius * radius / d2;
    omc = s2 / (1. + sqrt(1. - s2));
    axis = to * inverseSqrt(d2);
  }
  let glow = dot(world_row(at + 2u).xyz, vec3f(.2126, .7152, .0722)) * noise.w;
  return FireCone(axis, omc, glow * (1. - exp(-size.w * radius)) * omc);
}
fn fire_pdf(p: vec3f, d: vec3f) -> f32 {
  let config = world_row(4u);
  var total = 0.;
  var pdf = 0.;
  for (var i = 0u; i < u32(config.y); i++) {
    let c = fire_cone(u32(config.x) + 4u * i, p);
    total += c.weight;
    if (c.weight > 0. && 1. - dot(d, c.axis) <= c.omc) { pdf += c.weight / (2. * PI * c.omc); }
  }
  return select(0., pdf / total, total > 0.);
}
fn fire_direction(p: vec3f) -> vec3f {
  let config = world_row(4u);
  var total = 0.;
  var pick = rnd();
  var chosen = FireCone();
  for (var i = 0u; i < u32(config.y); i++) {
    let c = fire_cone(u32(config.x) + 4u * i, p);
    if (c.weight <= 0.) { continue; }
    total += c.weight;
    let chance = c.weight / total;
    if (pick < chance) { pick /= chance; chosen = c; } else { pick = (pick - chance) / (1. - chance); }
  }
  if (total <= 0.) { return vec3f(0.); }
  return cone_dir(chosen.axis, chosen.omc, rnd2());
}
// Light a ray gathers from flames before it meets anything else.
fn fire_radiance(ro: vec3f, rd: vec3f, dist: f32, steps: u32) -> vec3f {
  let config = world_row(4u);
  var near = dist;
  var far = 0.;
  for (var i = 0u; i < u32(config.y); i++) {
    let at = u32(config.x) + 4u * i;
    if (world_row(at + 3u).w <= 0.) { continue; }
    let span = volume_interval(world_row(at), world_row(at + 1u), ro, rd, dist);
    if (span.y > span.x) { near = min(near, span.x); far = max(far, span.y); }
  }
  if (far <= near) { return vec3f(0.); }
  let dt = (far - near) / f32(steps);
  var clear = ratio_transmittance(ro, rd, near);
  var light = vec3f(0.);
  let jitter = rnd();
  for (var i = 0u; i < steps && clear > 1e-3; i++) {
    let med = medium_at(ro + rd * (near + (f32(i) + jitter) * dt));
    let through = exp(-med.sigma * dt);
    light += clear * (1. - through) * med.emission;
    clear *= through;
  }
  return light;
}
// One flame sample at a surface. `f` follows by the caller's material.
struct FireSample { d: vec3f, light: vec3f, pdf: f32 }
fn fire_sample(p: vec3f) -> FireSample {
  let d = fire_direction(p);
  if (dot(d, d) < 0.5) { return FireSample(d, vec3f(0.), 0.); }
  return FireSample(d, vec3f(1.), fire_pdf(p, d));
}
fn fire_arriving(p: vec3f, d: vec3f) -> vec3f {
  var end = min(floor_t(p, d), 1e6);
  if (shadows_on()) { end = min(end, intersect(p, d, end, false).t); }
  return fire_radiance(p, d, end, 4u);
}

// Contact occlusion measures coverage, while the direct-light estimate above
// follows transmission. Glass still occludes the dome: focused transmitted
// light is supplied by photons, rather than an unbent ambient shortcut.
fn ambient_visibility(ro:vec3f,rd:vec3f,dist:f32) -> f32 {
  if (solid_coverage()) {
    return select(0.0, 1.0, intersect(ro, rd, dist, true).tri < 0);
  }
  let found = between(ro, rd, dist);
  if (found != ONLY_CLEAR) { return select(0., 1., found == NOTHING); }
  var origin = ro;
  var left = dist;
  var visible = 1.;
  for (var k = 0; k < 8; k++) {
    let hit = intersect_clear(origin, rd, left);
    if (hit.tri < 0) { return visible; }
    if (opaque_coverage(hit)) { return 0.; }
    let mi = u32(tris[u32(hit.tri)].uv2m.z);
    let m = materials[mi].base;
    if ((u32(m.policy.y) & 1u) != 0u) {
      visible *= 1. - clamp(hit_coverage(hit, mi, m), 0., 1.);
      if (visible < 0.001) { return 0.; }
    }
    origin += rd * (hit.t + ray_epsilon());
    left -= hit.t + ray_epsilon();
    if (left <= 0.) { return visible; }
  }
  return visible;
}

fn floor_t(ro: vec3f, rd: vec3f) -> f32 {
  if (!spec_on(16384u)) { return BIG; }
  let y = ro.y - P.ground.w;
  if (P.backdrop.w <= 0.0 || rd.y >= -1e-6 || y <= 0.0) { return BIG; }
  return -y / rd.y;
}

// Optional environment trailer. Legacy app uploads end before this header.
fn world_base() -> u32 { return 4u*P.counts.x+9u*P.opts.z; }
fn world_on() -> bool {
  let o=world_base();
  if(arrayLength(&sdata)<o+6u){return false;}
  return sdata[o].x==735031. && sdata[o].y>=1.;
}
fn world_row(i:u32)->vec4f {return sdata[world_base()+i];}
fn light_link_offset() -> u32 {
  if (!spec2_on(8u) || !world_on()) { return 0u; }
  let v = u32(world_row(0u).y);
  return select(0u, v - 1u, v > 1u);
}
fn material_light_group(mi: u32) -> u32 {
  let off = light_link_offset();
  if (off == 0u) { return 0u; }
  let ctrl = world_row(off);
  let n_mats = u32(ctrl.y);
  if (mi >= n_mats) { return 0u; }
  let mat_off = off + 1u + ((u32(ctrl.x) + 3u) >> 2u);
  let row = world_row(mat_off + (mi >> 2u));
  return u32(row[mi & 3u]);
}
fn light_links_surface(li: u32, surface_group: u32) -> bool {
  if (surface_group == 0xffffffffu) { return true; }
  let off = light_link_offset();
  if (off == 0u) { return true; }
  let ctrl = world_row(off);
  if (li >= u32(ctrl.x)) { return true; }
  let row = world_row(off + 1u + (li >> 2u));
  let mask = u32(row[li & 3u]);
  if (mask == 0u) { return true; }
  return (mask & surface_group) != 0u;
}
fn map_count()->u32 {if(opaque_native || !cap_on(256u) || !world_on()){return 0u;}return u32(world_row(0u).z)*u32(world_row(0u).w);}
fn environment_uv(d:vec3f)->vec2f {
  let rotation=world_row(1u).x;
  var longitude=0.;if(abs(d.x)+abs(d.z)>1e-8){longitude=atan2(d.x,d.z);}
  return vec2f(fract((longitude-rotation)/(2.*PI)+1.),acos(clamp(d.y,-1.,1.))/PI);
}
fn environment_index(d:vec3f)->u32 {
  let wh=vec2u(world_row(0u).zw);let xy=min(vec2u(environment_uv(d)*vec2f(wh)),wh-1u);
  return xy.y*wh.x+xy.x;
}
fn environment_pdf(d:vec3f)->f32 {
  let count=map_count();if(count==0u){return 0.;}
  return world_row(u32(world_row(1u).w)+count+environment_index(d)).y;
}
fn environment(d: vec3f) -> vec3f {
  if(map_count()>0u){
    // Only a specialized pipeline knows that the HDR image fits the texture.
    // Portable and reference rays always use the original full-precision map.
    if (cap_mask != 0xffffffffu && mode() != 0u && spec_on(1048576u)) {
      return textureSampleLevel(env_tex, env_samp, environment_uv(d), 0.0).xyz * world_row(1u).y;
    }
    let wh=vec2i(world_row(0u).zw);let q=environment_uv(d)*vec2f(wh)-0.5;let xy=vec2i(floor(q));let f=fract(q);
    let x0=u32((xy.x%wh.x+wh.x)%wh.x);let x1=(x0+1u)%u32(wh.x);let y0=u32(clamp(xy.y,0,wh.y-1));let y1=u32(clamp(xy.y+1,0,wh.y-1));let base=u32(world_row(1u).w);
    let a=mix(world_row(base+y0*u32(wh.x)+x0).xyz,world_row(base+y0*u32(wh.x)+x1).xyz,f.x);
    let b=mix(world_row(base+y1*u32(wh.x)+x0).xyz,world_row(base+y1*u32(wh.x)+x1).xyz,f.x);
    return mix(a,b,f.y)*world_row(1u).y;
  }
  if (d.y < 0.0) { return mix(P.env_horizon.xyz, P.ground.xyz, clamp(-d.y * 4.0, 0.0, 1.0)); }
  return mix(P.env_horizon.xyz, P.env_zenith.xyz, clamp(d.y,0.,1.));
}
fn cdf_search(base:u32,count:u32,u:f32)->u32 {
  var lo=0u;var hi=count-1u;
  while(lo<hi){let mid=(lo+hi)/2u;if(world_row(base+mid).x<u){lo=mid+1u;}else{hi=mid;}}
  return lo;
}
fn light_tree_importance(index:u32,p:vec3f)->f32 {
  let base=u32(world_row(4u).w)+3u*index;let a=world_row(base);let b=world_row(base+1u);let power=world_row(base+2u);
  // At a leaf the panel plane determines sidedness for its entire
  // rectangle. Retain the probability floor at each fork for grazing hits.
  // The leaf holds the panel's direction itself: see facing() in environment.rs.
  if (b.w < -1.) {
    let packed = u32(-1. - b.w);
    let q = (vec2f(vec2u(packed & 4095u, packed >> 12u)) - 2048.) / 2047.;
    var facing = vec3f(q, 1. - abs(q.x) - abs(q.y));
    let fold = max(-facing.z, 0.);
    facing -= vec3f(select(vec2f(-fold), vec2f(fold), q >= vec2f(0.)), 0.);
    if (dot(p - 0.5 * (a.xyz + b.xyz), facing) <= 0.) { return 1e-20; }
  }
  let d=max(max(a.xyz-p,p-b.xyz),vec3f(0.));let extent=b.xyz-a.xyz;
  return max(1e-20,power.x/max(dot(d,d)+0.25*dot(extent,extent),1e-6)+power.y);
}
fn light_tree_left_probability(index:u32,p:vec3f)->f32 {
  let base=u32(world_row(4u).w)+3u*index;let left=u32(world_row(base).w);let right=u32(world_row(base+1u).w);
  let a=light_tree_importance(left,p);let b=light_tree_importance(right,p);
  // Uniform mixture avoids starvation due to a loose bound or rounding.
  return clamp(a/(a+b),0.001,0.999);
}
// Small Final and Instant Neural rigs stratify over emitters rather than randomly choosing one.
// Every emitter gets one NEE sample, so its MIS density has no selection PMF.
// Live and large light hierarchies retain the single-light estimator.
fn indirect_single_light() -> bool {
  return ((mode() == 2u || mode() == 3u || (mode() == 0u && (P.opts.y & 131072u) != 0u)) && P.counts.x > 1u && P.counts.x <= 8u) || gi_single_indirect_light();
}
// Approximate panel irradiance for both selection and the matching hit
// density. Keep wide lights whose centres fall below the receiver horizon.
fn panel_weight(d: vec3f, normal: vec3f, power: f32, min_d2: f32) -> f32 {
  let d2 = max(dot(d, d), 1e-12);
  let inv_d = inverseSqrt(d2);
  let emit_cos = dot(d, normal) * inv_d * inverseSqrt(max(dot(normal, normal), 1e-12));
  let incidence = dot(-d, receiver_normal) * inv_d;
  let factor = select(1., max(incidence, 0.1), mode() == 2u) * max(emit_cos, 0.05);
  return select(0., power * factor / max(d2, min_d2), dot(d, normal) > 0.);
}
fn indirect_light_weight(i: u32, p: vec3f) -> f32 {
  var pos: vec4f;
  var lu: vec4f;
  var lv: vec4f;
  var n_cross: vec3f;
  var lum: f32;
  if (wg_lights_ready) {
    let c = wg_lights[i];
    if (!has_non_panel_light()) {
      return panel_weight(p - c.pos.xyz, c.extra.xyz, c.extra.w, c.pos.w);
    }
    lum = c.extra.w;
    if (lum <= 0.0) { return 0.0; }
    pos = c.pos;
    lu = c.u;
    lv = c.v;
    n_cross = c.extra.xyz;
  } else {
    let l = light_at(i);
    lum = dot(l.radiance.xyz, vec3f(0.2126, 0.7152, 0.0722));
    if (lum <= 0.0) { return 0.0; }
    pos = l.pos;
    lu = l.u;
    lv = l.v;
    n_cross = cross(lu.xyz, lv.xyz);
  }
  let kind = select(0u, u32(pos.w), has_non_panel_light());
  if (kind == 0u) {
    let area = abs(lu.w);
    return panel_weight(p - pos.xyz, n_cross, lum * area, area * 0.25 + 1.);
  }
  if (kind == 3u) {
    let incidence = select(1., max(dot(pos.xyz, receiver_normal), 0.1), mode() == 2u);
    return lum * 2.0 * PI * one_minus_cos(1.0 - lu.x * lu.x) * incidence;
  }
  let d = p - pos.xyz;
  let r = max(lu.x, 1e-3);
  let d2 = max(dot(d, d), 1e-12);
  let incidence = select(1., max(dot(-d, receiver_normal) * inverseSqrt(d2), 0.1), mode() == 2u);
  return lum * 4.0 * PI * r * r * incidence / max(d2, r * r);
}
fn indirect_light_pmf(i: u32, p: vec3f) -> f32 {
  var sum = 0.0;
  var wi = 0.0;
  for (var k = 0u; k < P.counts.x; k++) {
    let w = indirect_light_weight(k, p);
    sum += w;
    if (k == i) { wi = w; }
  }
  if (sum <= 0.0) { return 0.0; }
  return wi / sum;
}
fn choose_indirect_light(p: vec3f) -> vec2f {
  var sum = 0.0;
  var picked = -1.0;
  var picked_w = 0.0;
  for (var k = 0u; k < P.counts.x; k++) {
    let w = indirect_light_weight(k, p);
    if (w > 0.0) {
      sum += w;
      if (picked < 0.0 || rnd() * sum < w) {
        picked = f32(k);
        picked_w = w;
      }
    }
  }
  if (sum <= 0.0) { return vec2f(-1.0, 0.0); }
  return vec2f(picked, picked_w / sum);
}
fn light_sample_count()->u32 {
  if((mode()==0u || mode()==2u || mode()==3u) && P.counts.x<=8u){return P.counts.x;}
  return min(P.counts.x,1u);
}
// Exports ask for lamps by tables made ahead for blocks of space: see
// light_table.rs. They follow the tree.
const LAMP_TABLE_MOST: u32 = 2427u;
fn lamp_table_on() -> bool {
  return mode() == 3u && spec_on(65536u) && P.counts.x > 8u && P.counts.x <= LAMP_TABLE_MOST;
}
// The first entry of the block around a point.
fn lamp_table(tree: f32, p: vec3f) -> u32 {
  let at = u32(tree) + 3u * (2u * P.counts.x - 1u);
  let corner = world_row(at);
  let k = u32(corner.w);
  let block = vec3u(clamp((p - corner.xyz) * world_row(at + 1u).xyz, vec3f(0.), vec3f(corner.w - 1.)));
  return at + 2u + (block.x + k * (block.y + k * block.z)) * P.counts.x;
}
fn light_selection_pdf(i:u32,p:vec3f)->f32 {
  if(rig_lighting && P.counts.x<=8u){return 1.;}
  if(indirect_light_sampling){return indirect_light_pmf(i,p);}
  if(light_sample_count()>1u){return 1.;}
  if(!world_on()){return 1./max(f32(P.counts.x),1.);}
  let c=world_row(4u);let leaf=world_row(u32(c.z)+i);
  if(!spec_on(65536u) || c.w<=0.){return leaf.y;}
  if(lamp_table_on()){return world_row(lamp_table(c.w,p)+i).z;}
  var node=u32(leaf.z);var pdf=1.;
  while(node!=0u){let parent=u32(world_row(u32(c.w)+3u*node+2u).z);let probability=light_tree_left_probability(parent,p);
    let left=u32(world_row(u32(c.w)+3u*parent).w);pdf*=select(1.-probability,probability,node==left);node=parent;}
  return pdf;
}
fn stratify_camera() -> bool {
  return mode() == 0u && world_on() && world_row(5u).x > 1.5;
}
struct LightPick { index: u32, pmf: f32 }

// Accumulate the selection probability on the way down. Only reverse MIS
// (e.g. a BSDF ray hitting a lamp) needs to climb from a leaf to the root.
fn pick_light(p: vec3f, camera: bool) -> LightPick {
  if (!world_on()) {
    let i = min(u32(rnd() * f32(P.counts.x)), P.counts.x - 1u);
    return LightPick(i, 1. / f32(P.counts.x));
  }
  let c = world_row(4u);
  let stratified = camera && P.counts.x > 8u && mode() != 1u;
  var u = 0.;
  if (stratified) {
    if (mode() == 2u) {
      // The motion path counter restarts each frame. Advance the
      // light coordinate with the same frame stride as the emitter UVs.
      u = qmc_rnd1(0xf2a573cdu);
    } else {
      u = light_uv_stratum(0xf2a573cdu).x;
    }
  }
  if (!spec_on(65536u) || c.w <= 0.) {
    if (!stratified) { u = rnd(); }
    let i = cdf_search(u32(c.z), P.counts.x, u);
    return LightPick(i, world_row(u32(c.z) + i).y);
  }
  if (lamp_table_on()) {
    if (!stratified) { u = rnd(); }
    let place = u * f32(P.counts.x);
    let i = min(u32(place), P.counts.x - 1u);
    let row = world_row(lamp_table(c.w, p) + i);
    if (place - f32(i) < row.x) { return LightPick(i, row.z); }
    return LightPick(u32(row.y), row.w);
  }

  var node = 0u;
  var pmf = 1.;
  for (var step = 0u; step < 64u; step++) {
    let base = u32(c.w) + 3u * node;
    let a = world_row(base);
    let b = world_row(base + 1u);
    if (b.w < 0.) { return LightPick(u32(a.w), pmf); }
    let left = light_tree_left_probability(node, p);
    if (!stratified) { u = rnd(); }
    let take_left = u < left;
    let prob = select(1. - left, left, take_left);
    // One stratified coordinate selects the whole path by remapping
    // into each chosen interval. Unstratified draws keep one RNG call per fork.
    if (stratified) { u = select(u - left, u, take_left) / prob; }
    pmf *= prob;
    node = select(u32(b.w), u32(a.w), take_left);
  }
  return LightPick(0u, 0.);
}
fn choose_light(p: vec3f) -> u32 { return pick_light(p, false).index; }
struct EnvSample { d: vec3f, pdf: f32 }
fn sample_environment_with_pdf()->EnvSample {
  let wh=vec2u(world_row(0u).zw);let count=wh.x*wh.y;
  let base=u32(world_row(1u).w)+count;
  let k=min(u32(rnd()*f32(count)),count-1u);
  let row=world_row(base+k);
  var i=k;
  var pdf=row.y;
  if(row.w>0.){
    if(rnd()>=row.z){
      i=u32(row.w-1.);
      pdf=world_row(base+i).y;
    }
  } else {
    i=cdf_search(base,count,rnd());
    pdf=world_row(base+i).y;
  }
  let y=i/wh.x;let x=i%wh.x;
  let mu=mix(cos(PI*f32(y)/f32(wh.y)),cos(PI*f32(y+1u)/f32(wh.y)),rnd());
  let phi=2.*PI*(f32(x)+rnd())/f32(wh.x)+world_row(1u).x;
  let st=sqrt(max(0.,1.-mu*mu));
  return EnvSample(vec3f(st*sin(phi),mu,st*cos(phi)), pdf);
}
// The same choice from a given point, which keeps neighbouring points in
// neighbouring directions. The camera's own paths spread theirs evenly, so a
// few samples already hold the right share of sun and sky.
fn sample_environment_at(u: vec2f) -> EnvSample {
  let wh = vec2u(world_row(0u).zw);
  let base = u32(world_row(1u).w) + wh.x * wh.y;
  var low = 0u;
  var high = wh.y - 1u;
  while (low < high) {
    let middle = (low + high) / 2u;
    if (world_row(base + (middle + 1u) * wh.x - 1u).x < u.y) { low = middle + 1u; } else { high = middle; }
  }
  let y = low;
  let row = base + y * wh.x;
  var before = 0.;
  if (y > 0u) { before = world_row(row - 1u).x; }
  let x = cdf_search(row, wh.x, mix(before, world_row(row + wh.x - 1u).x, u.x));
  let mu = mix(cos(PI * f32(y) / f32(wh.y)), cos(PI * f32(y + 1u) / f32(wh.y)), rnd());
  let phi = 2. * PI * (f32(x) + rnd()) / f32(wh.x) + world_row(1u).x;
  let st = sqrt(max(0., 1. - mu * mu));
  return EnvSample(vec3f(st * sin(phi), mu, st * cos(phi)), world_row(row + x).y);
}
fn sample_environment_direction(first: bool) -> vec3f {
  if (first && mode() != 1u) { return sample_environment_at(camera_direction(0x5b1d3c27u)).d; }
  return sample_environment_with_pdf().d;
}

// ── Lights ──────────────────────────────────────────────
// Only omit non-panel lights when the uploaded light rows prove every
// light is a panel. Dynamic pipelines keep the full mask, including suns.
fn has_non_panel_light() -> bool { return spec_on(268435456u); }
fn light_kind(l: Light) -> u32 { return select(0u, u32(l.pos.w), has_non_panel_light()); }
// u.w stores the signed area of the complete panel, four times the
// parallelogram spanned by its half-extent vectors.
fn rect_normal(l: Light) -> vec3f { return cross(l.u.xyz, l.v.xyz) * (4. / abs(l.u.w)); }

// 1 − cos θ of a cone whose half-angle has sin² = s2, accurate when tiny.
fn one_minus_cos(s2: f32) -> f32 {
  if (s2 < 1e-3) { return 0.5 * s2 + 0.125 * s2 * s2; }
  return 1.0 - sqrt(max(0.0, 1.0 - s2));
}

// A glowing ball shines outwards. Something inside it, such as the cord a bulb
// hangs from, sees the ball shrink away towards its centre as it goes deeper:
// from half of all directions at the surface, as from outside, down to none.
// sphere_cone() is the same rule for the lit directions.
fn sphere_t(ro: vec3f, rd: vec3f, c: vec3f, radius: f32) -> f32 {
  let oc = ro - c;
  let r = min(radius, dot(oc, oc) / max(radius, 1e-20));
  let b = dot(oc, rd);
  // Closest approach avoids subtracting two squared scene distances
  // when a small, distant lamp occupies a fraction of a pixel.
  let offset = cross(oc, rd);
  let disc = r * r - dot(offset, offset);
  if (disc < 0.0) { return BIG; }
  let s = sqrt(disc);
  var t = -b - s;
  if (t <= ray_epsilon()) { t = -b + s; }
  if (t <= ray_epsilon()) { return BIG; }
  return t;
}

// Distance to a light along the ray (softboxes, spheres and spots), or BIG.
fn hit_light(ro: vec3f, rd: vec3f, l: Light) -> f32 {
  let kind = light_kind(l);
  if (kind == 0u) {
    // Intersect in the panel's own basis. Comparing the numerators
    // before division rejects misses cheaply and handles sheared panels.
    let d = ro - l.pos.xyz;
    let p = cross(rd, l.v.xyz);
    let det = dot(l.u.xyz, p);
    if (abs(det) <= abs(l.u.w) * 2.5e-9) { return BIG; }
    if (abs(dot(d, p)) > abs(det)) { return BIG; }
    let q = cross(d, l.u.xyz);
    if (abs(dot(rd, q)) > abs(det)) { return BIG; }
    let t = dot(q, l.v.xyz) / det;
    return select(BIG, t, t > ray_epsilon());
  }
  if (kind == 1u || kind == 2u) { return sphere_t(ro, rd, l.pos.xyz, l.u.x); }
  return BIG;
}

// Panels terminate a reflection, including on their dark backs. Bulbs
// and spots do not shadow each other. Track the nearest of each so a
// bulb never shortens the search for another light or the panel behind it.
struct EmittingHit { t: f32, light: u32 }
struct LightHits {
  panel: EmittingHit, // Defaults to the surface or floor distance.
  bulb: EmittingHit,
  overlap: bool,      // More than one bulb along this direction.
  sun: bool,          // The rig contains a solar disc.
}
fn hit_light_cached(ro: vec3f, rd: vec3f, l: Light, n_cross: vec3f, limit: f32) -> f32 {
  let kind = light_kind(l);
  if (kind == 0u) {
    // Scalar triple product: dot(u, cross(rd, v)) = -dot(rd, cross(u, v)),
    // dot(cross(d, u), v) = dot(d, cross(u, v)). Reject before computing
    // the two in-plane cross products when the plane hit is outside (eps, limit).
    let det = -dot(rd, n_cross);
    if (abs(det) <= abs(l.u.w) * 2.5e-9) { return BIG; }
    let d = ro - l.pos.xyz;
    let t = dot(d, n_cross) / det;
    if (t <= ray_epsilon() || t >= limit) { return BIG; }
    let p = cross(rd, l.v.xyz);
    if (abs(dot(d, p)) > abs(det)) { return BIG; }
    let q = cross(d, l.u.xyz);
    if (abs(dot(rd, q)) > abs(det)) { return BIG; }
    return t;
  }
  if (kind == 1u || kind == 2u) { return sphere_t(ro, rd, l.pos.xyz, l.u.x); }
  return BIG;
}

fn record_light(h: LightHits, ro: vec3f, rd: vec3f, i: u32) -> LightHits {
  if (!light_links_surface(i, shading.prev_light_group)) { return h; }
  var l: Light;
  var t: f32;
  if (wg_lights_ready) {
    let c = wg_lights[i];
    l = unpack_light(c);
    if (light_kind(l) == 3u) { return LightHits(h.panel, h.bulb, h.overlap, true); }
    t = hit_light_cached(ro, rd, l, c.extra.xyz, h.panel.t);
  } else {
    l = light_at(i);
    if (light_kind(l) == 3u) { return LightHits(h.panel, h.bulb, h.overlap, true); }
    t = hit_light(ro, rd, l);
  }
  if (t >= h.panel.t) { return h; }
  if (light_kind(l) == 0u) { return LightHits(EmittingHit(t, i), h.bulb, h.overlap, h.sun); }
  var bulb = h.bulb;
  if (t < bulb.t) { bulb = EmittingHit(t, i); }
  return LightHits(h.panel, bulb, h.bulb.t < BIG, h.sun);
}
fn light_hits(ro: vec3f, rd: vec3f, limit: f32) -> LightHits {
  var hits = LightHits(EmittingHit(limit, 0u), EmittingHit(BIG, 0u), false, false);
  // A tree does not pay for the few lamps that are at hand.
  if (wg_lights_ready || !spec_on(65536u) || !world_on() || world_row(4u).w <= 0.) {
    for (var i = 0u; i < P.counts.x; i++) {
      hits = record_light(hits, ro, rd, i);
    }
    return hits;
  }
  let base = u32(world_row(4u).w);
  let inv = 1. / rd;
  let nodes = 2u * P.counts.x - 1u;
  // Each branch is stored in one piece, left child first.
  for (var node = 0u; node < nodes;) {
    let at = base + 3u * node;
    let a = world_row(at);
    let b = world_row(at + 1u);
    let c = world_row(at + 2u);
    if (c.x <= 0. || box_t(ro, inv, a.xyz, b.xyz, hits.panel.t) >= BIG) {
      node = u32(c.w);
      continue;
    }
    if (b.w < 0.) { hits = record_light(hits, ro, rd, u32(a.w)); }
    node++;
  }
  hits.sun = world_row(base + 2u).y > 0.;
  return hits;
}

// Under uniform square sampling t = max(|u|, |v|)^2 is uniform.
// Approximate the diffuser with a flat centre and a linear tail in t.
// This has a closed-form inverse CDF and requires no rejection or extra
// samples. Light evaluation still uses the exact smoothstep profile.
const BOX_INNER = 0.82;
const BOX_CORE = BOX_INNER * BOX_INNER;
const BOX_MASS = 0.5 * (1. + BOX_CORE);
fn box_density(t: f32) -> f32 {
  return clamp((1. - t) / (1. - BOX_CORE), 1e-6, 1.) / BOX_MASS;
}
fn box_falloff(r: f32) -> f32 {
  return smoothstep(0., 1. - BOX_INNER, 1. - r);
}
// Return local coordinates, relative area density and diffuser power.
// Direct and photon samples already know the radius, with no reprojection.
fn box_sample(u: vec2f) -> vec4f {
  let q = 2. * u - 1.;
  let r = max(abs(q.x), abs(q.y));
  if (mode() == 1u || mode() == 2u) { return vec4f(q, 1., box_falloff(r)); }
  let a = r * r;
  if (a * BOX_MASS <= BOX_CORE) {
    return vec4f(q * sqrt(BOX_MASS), 1. / BOX_MASS, 1.);
  }
  let t = 1. - sqrt(2. * (1. - BOX_CORE) * BOX_MASS * (1. - a));
  let radius = sqrt(t);
  return vec4f(q * (radius / r), box_density(t), box_falloff(radius));
}
// Guide a softbox sample toward a narrow reflection. The persistent glint
// belongs to a pair of MIS estimates. Direct-only lights use a local one.
struct PanelGlint { n: vec3f, axis: vec3f, width: f32 }
var<private> glint: PanelGlint;

// The marginal of an isotropic GGX slope has CDF (1 + x/sqrt(1+x²))/2.
// Restrict it to [-1, 1] on the light. Return position and density relative
// to uniform. Widen the proposal outside the panel to retain tail coverage.
// For distant or very broad lobes use uniform sampling to avoid cancellation.
fn glint_interval(center: f32, scale: f32, value: f32, draw: bool) -> vec2f {
  let w = max(scale, max(0.0005, abs(center) - 1.));
  if (abs(center) > 4. || w > 4.) {
    return vec2f(select(value, 2. * value - 1., draw), 1.);
  }
  let d = vec2f(-1., 1.) - center;
  let bounds = d * inverseSqrt(w * w + d * d);
  var x = value;
  if (draw) {
    let y = mix(bounds.x, bounds.y, value);
    x = clamp(center + w * y * inverseSqrt(max(1. - y * y, 1e-8)), -1., 1.);
  }
  let dx = x - center;
  let r = inverseSqrt(w * w + dx * dx);
  return vec2f(x, 2. * w * w * r * r * r / (bounds.y - bounds.x));
}

// Linearize the half-vector around the perfect reflection. Project a
// displacement perpendicular to the ray, then onto the metal tangent plane.
fn glint_project(proposal: PanelGlint, d: vec3f) -> vec3f {
  return cross(proposal.n, d - proposal.axis * dot(proposal.axis, d));
}

// Same transform and density for a direct sample (random variates) and a
// reflected hit (panel coordinates). The actual BSDF and diffuser stay exact.
fn glint_panel(proposal: PanelGlint, l: Light, p: vec3f, value: vec2f, draw: bool) -> vec4f {
  let normal = rect_normal(l);
  let cosine = -dot(proposal.axis, normal);
  let height = dot(normal, p - l.pos.xyz);
  if (cosine < 0.1 || height <= 0.) {
    if (draw) { return box_sample(value); }
    let r = max(abs(value.x), abs(value.y));
    return vec4f(value, select(box_density(r * r), 1., mode() == 2u), box_falloff(r));
  }
  let width = proposal.width * height / cosine;
  let offset = glint_project(proposal, l.pos.xyz - p);
  let du = glint_project(proposal, l.u.xyz);
  let dv = glint_project(proposal, l.v.xyz);
  // Sample across the shorter projected axis, then along the resulting
  // line. Orthogonalize in slope space so skewed panels work too.
  let swap = dot(du, du) > dot(dv, dv);
  let u = select(du, dv, swap);
  let v = select(dv, du, swap);
  let q = select(value, value.yx, swap);
  let vv = max(dot(v, v), 1e-20);
  let across = u - v * (dot(u, v) / vv);
  let uu = max(dot(across, across), 1e-20);
  let first = glint_interval(-dot(offset, across) / uu, width * inverseSqrt(uu), q.x, draw);
  let line = offset + u * first.x;
  let center = -dot(line, v) / vv;
  let residual = line + v * center;
  // The conditional GGX profile falls as (1+x²)^-2. Match its central
  // density with the same invertible marginal (scale pi/4).
  let scale = (PI / 4.) * sqrt((width * width + dot(residual, residual)) / vv);
  let second = glint_interval(center, scale, q.y, draw);
  let xy = select(vec2f(first.x, second.x), vec2f(second.x, first.x), swap);
  return vec4f(xy, first.y * second.y, box_falloff(max(abs(xy.x), abs(xy.y))));
}

fn box_radius(l: Light, q: vec3f) -> f32 {
  let d = q - l.pos.xyz;
  let u = cross(d, l.v.xyz);
  let v = cross(l.u.xyz, d);
  return sqrt(max(dot(u, u), dot(v, v))) * (4. / abs(l.u.w));
}

// Radiance leaving a light toward `-rd` at point q.
fn light_emit(l: Light, q: vec3f, rd: vec3f) -> vec3f {
  let kind = light_kind(l);
  if (kind == 0u) {
    // A panel has a dark backing. It terminates a reflected or bounced
    // ray even on its unlit side, without casting direct-light shadows.
    if (dot(rd, rect_normal(l)) >= 0.) { return vec3f(0.); }
    // Soft edges: falloff toward the softbox rim, like a diffusion panel.
    return l.radiance.xyz * box_falloff(box_radius(l, q));
  }
  if (kind == 2u) {
    return l.radiance.xyz * smoothstep(l.v.w, l.radiance.w, dot(rd, l.v.xyz));
  }
  return l.radiance.xyz;
}

// A bulb already produces inverse-square irradiance. Its editable radial
// mask must weight all estimators at the receiver, including BSDF hits
// and photons. Physical lights (inverse square, unlimited) need no math.
fn bulb_falloff(l: Light, p: vec3f) -> f32 {
  let kind = light_kind(l);
  if ((kind != 1u && kind != 2u) || (l.u.y <= 0. && l.u.z == 2.)) { return 1.; }
  let d = distance(l.pos.xyz, p);
  var attenuation = pow(max(d, 0.01), 2. - l.u.z);
  if (l.u.y > 0.) {
    let x = min(d / l.u.y, 1.);
    let mask = 1. - x * x * x * x;
    attenuation *= mask * mask;
  }
  return attenuation;
}

fn incident_light(l: Light, p: vec3f, rd: vec3f, t: f32) -> vec3f {
  return light_emit(l, p + rd * t, rd) * bulb_falloff(l, p);
}

// Solid-angle pdf of sampling the direction `rd` (which reaches the light
// at distance t) with light sampling, before dividing by the light count.
// Use the same solid angle for explicit samples and BSDF-hit MIS weights,
// also for a shading point inside the ball (see sphere_t).
fn sphere_cone(radius: f32, distance_squared: f32) -> f32 {
  let r2 = radius * radius;
  // At the very centre a sliver is left, so that no density is infinite.
  let near = max(distance_squared, r2 * 1e-6);
  return one_minus_cos(min(r2, near) / max(max(r2, near), 1e-20));
}

// As in Cycles' spherical spotlight sampler, the lit directions lie in
// both the apparent disk and the beam. Sample the narrower of the two.
// Use the same solid angle for a BSDF hit. The spot axis points towards
// the source and light_emit tests its original (possibly non-unit) length.
fn bulb_cone(l: Light, disk: f32) -> f32 {
  if (light_kind(l) != 2u || l.v.w <= 0.) { return disk; }
  let edge = l.v.w * inverseSqrt(max(dot(l.v.xyz, l.v.xyz), 1e-20));
  // Include the rim even when a dot product rounds up by a few ulps.
  return min(disk, max(0., 1. - edge) + 1e-6);
}

fn light_pdf(l: Light, ro: vec3f, rd: vec3f, t: f32) -> f32 {
  let kind = light_kind(l);
  if (kind == 0u) {
    let cl = max(dot(-rd, rect_normal(l)), 1e-4);
    var density = 1.;
    if (mode() != 0u && glint.width > 0.) {
      // Invert the panel basis, including shear, at the actual ray hit.
      let d = (ro - l.pos.xyz) + rd * t;
      let normal = rect_normal(l);
      let xy = vec2f(dot(d, cross(l.v.xyz, normal)), dot(d, cross(normal, l.u.xyz)))
             * (4. / abs(l.u.w));
      density = glint_panel(glint, l, ro, xy, false).z;
    } else if (mode() != 1u && mode() != 2u) {
      let r = box_radius(l, ro + rd * t);
      density = box_density(r * r);
    }
    return density * t * t / (cl * abs(l.u.w));
  }
  if (kind == 3u) { return 1.0 / (2.0 * PI * one_minus_cos(1.0 - l.u.x * l.u.x)); }
  let d = l.pos.xyz - ro;
  return 1.0 / (2.0 * PI * bulb_cone(l, sphere_cone(l.u.x, dot(d, d))));
}

struct LightSample { dir: vec3f, dist: f32, radiance: vec3f, pdf: f32 }

fn cone_dir(axis: vec3f, omc: f32, u: vec2f) -> vec3f {
  let delta = u.x * omc;
  let c = 1.0 - delta;
  let s = sqrt(max(0.0, delta * (2.0 - delta)));
  let phi = 2.0 * PI * u.y;
  return basis(axis) * vec3f(s * cos(phi), s * sin(phi), c);
}

fn sample_light(l: Light, p: vec3f) -> LightSample {
  return sample_light_uv(l, p, rnd2());
}

fn sample_light_uv(l: Light, p: vec3f, u: vec2f) -> LightSample {
  var proposal = PanelGlint();
  if (primary_lighting) { proposal = glint; }
  return sample_light_proposal(l, p, u, proposal);
}

// A shadowless panel is sampled only from the light, even when the glossy
// reflection covers a tiny part of it. A uniform draw can miss that part
// for an entire frame. Use the projected GGX lobe to choose the point,
// retaining the full BSDF and the actual sampling density. Keep the broad
// proposal on diffuse surfaces, including textured displays.
fn panel_highlight(m: Material, w: Lobes) -> bool {
  return spec_on(1073741824u) && (mode() == 3u || mode() == 0u) &&
      w.spec > .70 && m.spec.x >= .025 && m.spec.x < .48 && m.extra.w == 0. &&
      !is_hair(m) && m.spec.y <= 0. && m.spec.w <= 0.;
}

fn surface_light(l: Light, p: vec3f, u: vec2f, n: vec3f, v: vec3f, m: Material, w: Lobes) -> LightSample {
  // The glossy surface may be behind glass. A shadowless panel has no
  // competing BSDF-hit estimate, so its local proposal is valid at any
  // bounce without changing the MIS state of the enclosing path.
  if (shadowless(l) && panel_highlight(m, w)) {
    let proposal = PanelGlint(n, reflect(-v, n), 2. * max(dot(n, v), .05) * m.spec.x * m.spec.x);
    return sample_light_proposal(l, p, u, proposal);
  }
  return sample_light_uv(l, p, u);
}

fn sample_light_proposal(l: Light, p: vec3f, u: vec2f, proposal: PanelGlint) -> LightSample {
  let kind = light_kind(l);
  if (kind == 0u) {
    var uv: vec4f;
    if (proposal.width > 0.) {
      uv = glint_panel(proposal, l, p, u, true);
    } else {
      uv = box_sample(u);
    }
    let q = l.pos.xyz + l.u.xyz * uv.x + l.v.xyz * uv.y;
    let d = q - p;
    let dist2 = dot(d, d);
    let dist = sqrt(dist2);
    let dir = d / dist;
    let cl = dot(-dir, rect_normal(l));
    if (cl <= 0.0) { return LightSample(dir, dist, vec3f(0.0), 0.0); }
    return LightSample(dir, dist, l.radiance.xyz * uv.w, uv.z * dist2 / (cl * abs(l.u.w)));
  }
  if (kind == 3u) {
    let omc = one_minus_cos(1.0 - l.u.x * l.u.x);
    let dir = cone_dir(safe_normalize(l.pos.xyz), omc, u);
    return LightSample(dir, BIG, l.radiance.xyz, 1.0 / (2.0 * PI * omc));
  }
  let d = l.pos.xyz - p;
  let dist2 = dot(d, d);
  let disk = sphere_cone(l.u.x, dist2);
  let omc = bulb_cone(l, disk);
  var axis = vec3f(0., 1., 0.);
  if (omc < disk) { axis = normalize(l.v.xyz); }
  else { axis = d * inverseSqrt(max(dist2, 1e-20)); }
  let dir = cone_dir(axis, omc, u);
  let t = sphere_t(p, dir, l.pos.xyz, l.u.x);
  // A beam sample can miss the actual bulb. Such a direction carries no
  // energy, even if it lies completely inside the spotlight's spread.
  if (omc < disk && t >= BIG) { return LightSample(dir, BIG, vec3f(0.), 0.); }
  let dist = select(sqrt(dist2), t, t < BIG);
  return LightSample(dir, dist, incident_light(l, p, dir, dist), 1.0 / (2.0 * PI * omc));
}

// ── Microfacet BSDF ─────────────────────────────────────
// Written as cos²·α² + sin² so a near-mirror never rounds the denominator to 0.
fn ggx_d(nh: f32, a: f32) -> f32 {
  let a2 = max(a * a, 1e-8);
  let c2 = nh * nh;
  let d = c2 * a2 + max(1.0 - c2, 0.0);
  return a2 / (PI * d * d);
}
fn smith_g1(nx: f32, a: f32) -> f32 {
  let a2 = a * a;
  return 2.0 * nx / (nx + sqrt(a2 + (1.0 - a2) * nx * nx));
}
fn smith_g2(nv: f32, nl: f32, a: f32) -> f32 {
  let a2 = a * a;
  let gv = nl * sqrt(nv * nv * (1.0 - a2) + a2);
  let gl = nv * sqrt(nl * nl * (1.0 - a2) + a2);
  return 2.0 * nv * nl / (gv + gl);
}
fn schlick(f0: vec3f, c: f32) -> vec3f { return f0 + (1.0 - f0) * pow(1.0 - clamp(c, 0.0, 1.0), 5.0); }
fn schlick1(f0: f32, c: f32) -> f32 { return f0 + (1.0 - f0) * pow(1.0 - clamp(c, 0.0, 1.0), 5.0); }

fn fresnel_dielectric(cosi: f32, eta: f32) -> f32 {
  if (abs(eta - 1.0) < 1e-6) { return 0.0; }
  let s2 = (1.0 - cosi * cosi) / (eta * eta);
  if (s2 >= 1.0) { return 1.0; }
  let ct = sqrt(1.0 - s2);
  let rs = (cosi - eta * ct) / (cosi + eta * ct);
  let rp = (eta * cosi - ct) / (eta * cosi + ct);
  return 0.5 * (rs * rs + rp * rp);
}


// Reflection has a common direction for all three wavelengths. Sampling
// with the mean Fresnel probability allows one ray to carry the whole
// reflected spectrum. Only transmission needs a wavelength-specific ray.
fn glass_spectrum(ior: f32, dispersion: f32, cos_h: f32, front: bool) -> vec3f {
  let indices = ior + vec3f(-1., 0., 1.) * (dispersion * 0.04);
  let ratios = select(1. / indices, indices, front);
  return vec3f(fresnel_dielectric(cos_h, ratios.x),
               fresnel_dielectric(cos_h, ratios.y),
               fresnel_dielectric(cos_h, ratios.z));
}

fn transmitted_band(reflectance: vec3f, probability: f32, band: i32) -> vec3f {
  var weight = vec3f(0.);
  weight[band] = 3. * (1. - reflectance[band]) / (1. - probability);
  return weight;
}

// Visible-normal sampling (spherical caps), local frame z = normal.
fn sample_vndf(v: vec3f, a: f32, u: vec2f) -> vec3f {
  let vs = safe_normalize(vec3f(v.x * a, v.y * a, v.z));
  let phi = 2.0 * PI * u.x;
  let z = (1.0 - u.y) * (1.0 + vs.z) - vs.z;
  let st = sqrt(clamp(1.0 - z * z, 0.0, 1.0));
  let h = vec3f(st * cos(phi), st * sin(phi), z) + vs;
  return safe_normalize(vec3f(h.x * a, h.y * a, max(h.z, 1e-6)));
}

fn spec_pdf(nv: f32, nh: f32, a: f32) -> f32 { return smith_g1(nv, a) * ggx_d(nh, a) / (4.0 * nv); }

// Transmission replaces dielectric material only. Normalize the metal
// share within the remaining reflective lobe before multiplying by its
// area. Multiplying the original blend by that area dims the metal twice.
fn opaque_metallic(m: Material) -> f32 {
  if (opaque_native || !spec_on(131072u)) { return m.base.w; }
  let area = 1. - m.spec.w * (1. - m.base.w);
  return m.base.w / max(area, 1e-8);
}
// Cycles Principled BSDF adjusts the dielectric IOR from Specular IOR Level
// (m.extra.y = 2 * level), preserving full grazing Fresnel (F90 = 1) for any
// positive specular weight while keeping specular = 0 strictly reflection-free.
fn dielectric_spec_eta(m: Material) -> f32 {
  let ior = max(m.extra.x, 1e-4);
  if (m.extra.y == 1.0) { return ior; }
  if (m.extra.y <= 0.0) { return 1.0; }
  let r = (1.0 - ior) / (1.0 + ior);
  let f0 = min(m.extra.y * r * r, 0.9999);
  let s = sqrt(f0);
  let eta = (1.0 + s) / max(1.0 - s, 1e-4);
  return select(eta, 1.0 / eta, ior < 1.0);
}
// Base-layer Fresnel: metal tints it (Schlick from the base color); a
// dielectric's specular weight adjusts its effective IOR (Cycles Principled).
fn fresnel_base(m: Material, c: f32) -> vec3f {
  let metal = opaque_metallic(m);
  if (metal == 1.) { return schlick(m.base.xyz, c); }
  let dielectric = min(m.maps.xyz * fresnel_dielectric(c, dielectric_spec_eta(m)), vec3f(1.));
  if (metal == 0.) { return dielectric; }
  return mix(dielectric, schlick(m.base.xyz, c), metal);
}
fn fresnel_dielectric_base(m: Material, c: f32) -> f32 { return min(1., max(m.maps.x, max(m.maps.y, m.maps.z)) * fresnel_dielectric(c, dielectric_spec_eta(m))); }

// Shader-local flag, set only after texture sampling. Avoid carrying
// another vector through the portable traversal and secondary queries.
const NATIVE_FIBER = 256u;

// Inverse transform (scale, shear), weighted reflectance, surface share.
fn fabric_fit(m:Material) -> vec4f {
  if (!cap_on(2048u) || (u32(m.policy.y) & NATIVE_FIBER) == 0u) { return vec4f(0.); }
  return vec4f(shading.sheen.xyz, (1. - m.base.w) * (1. - m.spec.w));
}
// The visible strand: its smooth normal, its flat side, and how far the round
// surface stands above that side. Packed, since every path carries it.
var<private> strand: vec3u;
// In place of that height: no strand, but a smooth surface settled in the same way.
const TURNED_AWAY = 1u;
fn on_strand(m:Material) -> bool {
  return cap_on(2048u) && path_depth == 0u && (u32(m.policy.y) & NATIVE_FIBER) != 0u;
}
// Cloth keeps its smooth normal for the sheen and the matte layer, as Cycles
// does. Only the mirror layer needs the one settled by strand_normal().
fn cloth_normal(m:Material, n:vec3f) -> vec3f {
  if (!on_strand(m) && (path_depth != 0u || strand.z != TURNED_AWAY)) { return n; }
  return oct_decode(unpack2x16snorm(strand.x));
}
// A strand has few sides, and light from behind it would stop at the flat side
// it just left. Near the limb start from the round surface the sides stand for,
// as Cycles does (shadow_ray_smooth_surface_offset).
// So does any smooth surface where every ray counts: a rounded rim would miss
// the thin bright line that a lamp behind it draws.
var<private> found_rise: mat3x3f;
var<private> rise: mat3x3f;
fn cloth_rise(m:Material, l:vec3f) -> vec3f {
  if (!on_strand(m)) {
    if (trace_mode != 0u || rise[2].x <= 0.) { return vec3f(0.); }
    let nl = abs(dot(rise[0], l));
    let face = dot(rise[1], l);
    return rise[0] * (rise[2].x * saturate(select(1. - face / .1, 2. - (face + nl) / .1, nl < .1)));
  }
  let n = oct_decode(unpack2x16snorm(strand.x));
  let nl = abs(dot(n, l));
  let face = dot(oct_decode(unpack2x16snorm(strand.y)), l);
  let near = select(1. - face / .1, 2. - (face + nl) / .1, nl < .1);
  return n * (bitcast<f32>(strand.z) * saturate(near));
}
// How far the round surface stands above this point of a flat triangle.
fn round_height(e1:vec3f, e2:vec3f, n0:vec3f, n1:vec3f, n2:vec3f, b:vec2f) -> f32 {
  let u = 1. - b.x - b.y;
  let q = e1 * b.x + e2 * b.y;
  let c0 = dot(n2 - n0, -e2);
  let c1 = dot(n2 - n1, e1 - e2);
  let c2 = dot(n1 - n0, e1);
  let h = c0*u*(u - 1.) + (c0 + c1 + c2)*u*b.x + c1*b.x*(b.x - 1.);
  let h0 = max(dot(-q, n0) + max(max(dot(e1, n0), dot(e2, n0)), 0.), 0.);
  let h1 = max(dot(e1 - q, n1) + max(max(dot(-e1, n1), dot(e2 - e1, n1)), 0.), 0.);
  let h2 = max(dot(e2 - q, n2) + max(max(dot(-e2, n2), dot(e1 - e2, n2)), 0.), 0.);
  return max(min(min(h0, h1), h2), .5*h);
}
fn fabric_tint(m:Material) -> vec3f {
  return select(shading.sheen.xyz,vec3f(1.), (u32(m.policy.y) & NATIVE_FIBER) != 0u);
}

struct Lobes { coat: f32, spec: f32, diff: f32, trans: f32, fiber: f32 }

fn thin_leaf(m:Material)->bool {return spec_on(8388608u) && (m.policy.w==4. || m.policy.w==5.);}
fn is_hair(m:Material)->bool {return cap_on(32u) && spec2_on(1u) && m.policy.w==7.;}
fn hair_tangent(n: vec3f) -> vec3f {
  var t = shading.tangent;
  t = t - n * dot(n, t);
  if (dot(t, t) > 1e-8) { return normalize(t); }
  let up = select(vec3f(0., 1., 0.), vec3f(1., 0., 0.), abs(n.y) > 0.9);
  return normalize(cross(n, up));
}
// Scaled modified Bessel function I0(x) * exp(-x), overflow-free for all x >= 0.
fn hair_i0_scaled(x: f32) -> f32 {
  let ax = abs(x);
  if (ax < 3.75) {
    let t = (ax / 3.75) * (ax / 3.75);
    let i0 = 1.0 + t * (3.5156229 + t * (3.0899424 + t * (1.2067492
           + t * (0.2659732 + t * (0.0360768 + t * 0.0045813)))));
    return i0 * exp(-ax);
  }
  let inv = 3.75 / ax;
  let poly = 0.39894228 + inv * (0.01328592 + inv * (0.00225319
           + inv * (-0.00157565 + inv * (0.00916281 + inv * (-0.02057706
           + inv * (0.02635537 + inv * (-0.01647633 + inv * 0.00392377)))))));
  return poly * inverseSqrt(ax);
}
fn hair_mp(sin_ti: f32, cos_ti: f32, sin_to: f32, cos_to: f32, v: f32) -> f32 {
  let a = cos_ti * cos_to / v;
  let expo = (cos_ti * cos_to - sin_ti * sin_to - 1.0) / v;
  let denom = v * max(1.0 - exp(-2.0 / v), 1e-6);
  return hair_i0_scaled(a) * exp(min(expo, 0.0)) / denom;
}
fn hair_logistic_cdf(x: f32, s: f32) -> f32 {
  return 1.0 / (1.0 + exp(-clamp(x / s, -30.0, 30.0)));
}
fn hair_wrap_pi(phi_in: f32) -> f32 {
  var p = phi_in;
  p = p - (2.0 * PI) * floor((p + PI) / (2.0 * PI));
  return p;
}
fn hair_np(dphi: f32, s: f32) -> f32 {
  let x = abs(hair_wrap_pi(dphi)) / s;
  let e = exp(-min(x, 30.0));
  let pdf = e / (s * (1.0 + e) * (1.0 + e));
  let norm = max(hair_logistic_cdf(PI, s) - hair_logistic_cdf(-PI, s), 1e-6);
  return pdf / norm;
}
fn hair_sigma_a(base_color: vec3f, beta_n: f32) -> vec3f {
  let b = beta_n;
  let denom = 5.969 - 0.215 * b + 2.532 * b * b - 10.73 * b * b * b
            + 5.574 * b * b * b * b + 0.245 * b * b * b * b * b;
  let ln_c = log(clamp(base_color, vec3f(1e-4), vec3f(0.9999))) / denom;
  return ln_c * ln_c;
}
fn hair_tilt_sin_cos(sin_t: f32, cos_t: f32, alpha: f32) -> vec2f {
  let sa = sin(alpha);
  let ca = cos(alpha);
  let s_out = clamp(sin_t * ca + cos_t * sa, -0.9999, 0.9999);
  return vec2f(s_out, sqrt(max(1.0 - s_out * s_out, 1e-6)));
}
// Chiang et al. 2016 Principled Hair BSDF (R, TT, TRT, TRRT+) matching
// Cycles' bsdf_principled_hair_chiang.h with exact MIS reciprocity.
fn eval_hair_pdf(m: Material, n: vec3f, v: vec3f, l: vec3f) -> ReflectionPdf {
  let u_dir = hair_tangent(n);
  let b_dir = cross(n, u_dir);
  let sin_to = clamp(dot(v, u_dir), -0.9999, 0.9999);
  let cos_to = sqrt(max(1.0 - sin_to * sin_to, 1e-6));
  let sin_ti = clamp(dot(l, u_dir), -0.9999, 0.9999);
  let cos_ti = sqrt(max(1.0 - sin_ti * sin_ti, 1e-6));
  let vo_p = vec2f(dot(v, n), dot(v, b_dir));
  let li_p = vec2f(dot(l, n), dot(l, b_dir));
  let phi_o = select(0.0, atan2(vo_p.y, vo_p.x), dot(vo_p, vo_p) > 1e-10);
  let phi_i = select(0.0, atan2(li_p.y, li_p.x), dot(li_p, li_p) > 1e-10);
  let phi = hair_wrap_pi(phi_i - phi_o);
  let beta_m = clamp(m.spec.x, 0.05, 1.0);
  let beta_n = clamp(select(m.spec.x, m.spec.z, m.spec.y > 0.0), 0.05, 1.0);
  let ior = max(m.extra.x, 1.1);
  let sigma_a = hair_sigma_a(m.base.xyz, beta_n);
  let bm2 = beta_m * beta_m;
  let bm4 = bm2 * bm2;
  let bm20 = bm4 * bm4 * bm4 * bm4 * bm4;
  let vr_sqrt = 0.726 * beta_m + 0.812 * bm2 + 3.7 * bm20;
  let v0 = max(vr_sqrt * vr_sqrt, 0.002);
  let v1 = max(0.25 * v0, 0.002);
  let v2 = max(4.0 * v0, 0.004);
  let bn2 = beta_n * beta_n;
  let bn4 = bn2 * bn2;
  let bn22 = bn4 * bn4 * bn4 * bn4 * bn4 * bn2;
  let s = max(sqrt(PI / 8.0) * (0.265 * beta_n + 1.194 * bn2 + 5.372 * bn22), 0.015);
  let alpha = 2.0 * PI / 180.0;
  let t0 = hair_tilt_sin_cos(sin_to, cos_to, 2.0 * alpha);
  let t1 = hair_tilt_sin_cos(sin_to, cos_to, -alpha);
  let t2 = hair_tilt_sin_cos(sin_to, cos_to, -4.0 * alpha);
  let m0 = hair_mp(sin_ti, cos_ti, t0.x, t0.y, v0);
  let m1 = hair_mp(sin_ti, cos_ti, t1.x, t1.y, v1);
  let m2 = hair_mp(sin_ti, cos_ti, t2.x, t2.y, v2);
  let m3 = hair_mp(sin_ti, cos_ti, sin_to, cos_to, v2);
  let sin_tt = sin_to / ior;
  let cos_tt = sqrt(max(1.0 - sin_tt * sin_tt, 1e-4));
  let eta_p = sqrt(max(ior * ior - sin_to * sin_to, 1e-4)) / max(cos_to, 1e-4);
  // Match Cycles Principled Hair on mesh geometry: compute fibre offset h
  // directly from the local surface normal/tangent/view frame (sin(gamma_o)).
  let h = clamp(select(0.0, vo_p.y / sqrt(max(dot(vo_p, vo_p), 1e-10)), dot(vo_p, vo_p) > 1e-10), -0.999, 0.999);
  let gamma_o = asin(h);
  let gamma_t = asin(clamp(h / eta_p, -0.999, 0.999));
  let fr = fresnel_dielectric(cos_to * cos(gamma_o), ior);
  let tr = exp(-sigma_a * (2.0 * cos(gamma_t) / cos_tt));
  let a0 = vec3f(fr);
  let a1 = (1.0 - fr) * (1.0 - fr) * tr;
  let a2 = a1 * fr * tr;
  let a3 = a2 * fr * tr / max(vec3f(1.0) - fr * tr, vec3f(1e-4));
  let n0 = hair_np(phi - (-2.0 * gamma_o), s);
  let n1 = hair_np(phi - (2.0 * gamma_t - 2.0 * gamma_o + PI), s);
  let n2 = hair_np(phi - (4.0 * gamma_t - 2.0 * gamma_o + 2.0 * PI), s);
  let n3 = 1.0 / (2.0 * PI);
  let total = a0 * (m0 * n0) + a1 * (m1 * n1) + a2 * (m2 * n2) + a3 * (m3 * n3);
  let l0 = dot(a0, vec3f(0.2126, 0.7152, 0.0722));
  let l1 = dot(a1, vec3f(0.2126, 0.7152, 0.0722));
  let l2 = dot(a2, vec3f(0.2126, 0.7152, 0.0722));
  let l3 = dot(a3, vec3f(0.2126, 0.7152, 0.0722));
  let lsum = max(l0 + l1 + l2 + l3, 1e-6);
  let pdf_acc = (l0 * m0 * n0 + l1 * m1 * n1 + l2 * m2 * n2 + l3 * m3 * n3) / lsum;
  return ReflectionPdf(total, total, pdf_acc, total);
}
fn sample_hair_dir(m: Material, n: vec3f, v: vec3f, u1: vec2f, u2: vec2f) -> vec3f {
  let u_dir = hair_tangent(n);
  let b_dir = cross(n, u_dir);
  let sin_to = clamp(dot(v, u_dir), -0.9999, 0.9999);
  let cos_to = sqrt(max(1.0 - sin_to * sin_to, 1e-6));
  let vo_p = vec2f(dot(v, n), dot(v, b_dir));
  let phi_o = select(0.0, atan2(vo_p.y, vo_p.x), dot(vo_p, vo_p) > 1e-10);
  let beta_m = clamp(m.spec.x, 0.05, 1.0);
  let beta_n = clamp(select(m.spec.x, m.spec.z, m.spec.y > 0.0), 0.05, 1.0);
  let ior = max(m.extra.x, 1.1);
  let sigma_a = hair_sigma_a(m.base.xyz, beta_n);
  let bm2 = beta_m * beta_m;
  let bm4 = bm2 * bm2;
  let bm20 = bm4 * bm4 * bm4 * bm4 * bm4;
  let vr_sqrt = 0.726 * beta_m + 0.812 * bm2 + 3.7 * bm20;
  let v0 = max(vr_sqrt * vr_sqrt, 0.002);
  let v1 = max(0.25 * v0, 0.002);
  let v2 = max(4.0 * v0, 0.004);
  let bn2 = beta_n * beta_n;
  let bn4 = bn2 * bn2;
  let bn22 = bn4 * bn4 * bn4 * bn4 * bn4 * bn2;
  let s = max(sqrt(PI / 8.0) * (0.265 * beta_n + 1.194 * bn2 + 5.372 * bn22), 0.015);
  let alpha = 2.0 * PI / 180.0;
  let h = clamp(select(0.0, vo_p.y / sqrt(max(dot(vo_p, vo_p), 1e-10)), dot(vo_p, vo_p) > 1e-10), -0.999, 0.999);
  let gamma_o = asin(h);
  let sin_tt = sin_to / ior;
  let cos_tt = sqrt(max(1.0 - sin_tt * sin_tt, 1e-4));
  let eta_p = sqrt(max(ior * ior - sin_to * sin_to, 1e-4)) / max(cos_to, 1e-4);
  let gamma_t = asin(clamp(h / eta_p, -0.999, 0.999));
  let fr = fresnel_dielectric(cos_to * cos(gamma_o), ior);
  let tr = exp(-sigma_a * (2.0 * cos(gamma_t) / cos_tt));
  let l0 = fr;
  let a1 = (1.0 - fr) * (1.0 - fr) * tr;
  let a2 = a1 * fr * tr;
  let a3 = a2 * fr * tr / max(vec3f(1.0) - fr * tr, vec3f(1e-4));
  let l1 = dot(a1, vec3f(0.2126, 0.7152, 0.0722));
  let l2 = dot(a2, vec3f(0.2126, 0.7152, 0.0722));
  let l3 = dot(a3, vec3f(0.2126, 0.7152, 0.0722));
  let lsum = max(l0 + l1 + l2 + l3, 1e-6);
  let pick = rnd() * lsum;
  var vl = v0;
  var st = hair_tilt_sin_cos(sin_to, cos_to, 2.0 * alpha);
  var phi_center = -2.0 * gamma_o;
  var uniform_phi = false;
  if (pick < l0) {
    vl = v0;
  } else if (pick < l0 + l1) {
    vl = v1;
    st = hair_tilt_sin_cos(sin_to, cos_to, -alpha);
    phi_center = 2.0 * gamma_t - 2.0 * gamma_o + PI;
  } else if (pick < l0 + l1 + l2) {
    vl = v2;
    st = hair_tilt_sin_cos(sin_to, cos_to, -4.0 * alpha);
    phi_center = 4.0 * gamma_t - 2.0 * gamma_o + 2.0 * PI;
  } else {
    vl = v2;
    st = vec2f(sin_to, cos_to);
    uniform_phi = true;
  }
  let u_lon = max(u1.x, 1e-6);
  let cos_th = 1.0 + vl * log(u_lon + (1.0 - u_lon) * exp(-2.0 / vl));
  let sin_th = sqrt(max(1.0 - cos_th * cos_th, 0.0));
  let sin_ti = clamp(-cos_th * st.x + sin_th * cos(2.0 * PI * u1.y) * st.y, -0.9999, 0.9999);
  let cos_ti = sqrt(max(1.0 - sin_ti * sin_ti, 1e-6));
  var phi_i: f32;
  if (uniform_phi) {
    phi_i = phi_o + (2.0 * u2.y - 1.0) * PI;
  } else {
    let cdf_min = hair_logistic_cdf(-PI, s);
    let cdf_max = hair_logistic_cdf(PI, s);
    let ut = mix(cdf_min, cdf_max, clamp(u2.y, 1e-5, 1.0 - 1e-5));
    let dphi = -s * log(max(1.0 / ut - 1.0, 1e-7));
    phi_i = phi_o + phi_center + dphi;
  }
  return normalize(u_dir * sin_ti + (n * cos(phi_i) + b_dir * sin(phi_i)) * cos_ti);
}
fn lobe_probs(m: Material, nv: f32, coat_nv:f32) -> Lobes {
  if(thin_leaf(m)){return Lobes(0.,0.,0.65,0.35,0.);}
  if(is_hair(m)){return Lobes(0.,1.,0.,0.,0.);}
  let metallic = m.base.w;
  let tr = m.spec.w * (1.0 - metallic);
  let fc = select(0.0, m.spec.y * fresnel_dielectric(coat_nv, 1.5), spec_on(134217728u));
  let fs = fresnel_base(m, nv);
  let under = 1.0 - fc;
  // A narrow coat above a rough base sees a much spikier incident signal.
  // Give it more continuation samples; evaluation and the full mixture PDF
  // retain the actual Fresnel weights, so this changes variance, not energy.
  let sharp_coat=smoothstep(0.05,0.3,m.spec.x-m.spec.z);
  let coat_sample=mix(fc,sqrt(max(fc,0.)),sharp_coat);
  // A matte base has no glossy continuation. Giving it the usual
  // minimum sampling probability mislabels diffuse paths as specular,
  // allowing them to collect caustics already supplied by the photon map.
  let has_spec = metallic > 0. || m.extra.y > 0. || m.layers.y > 0.;
  let spec = select(0., max(dot(fs, vec3f(0.333)), 0.04), has_spec);
  var w = Lobes(coat_sample, under * (1.0 - tr) * spec,
                under * (1.0 - metallic) * (1.0 - m.spec.w) * dot(m.base.xyz, vec3f(0.333)) * (1.0 - fs.x),
                under * tr, 0.);
  // A rough dielectric lobe is almost as wide as the hemisphere, yet many of
  // its visible-normal samples reflect into the surface and return black.
  // Cosine samples cover the same light without that loss. Both evaluation
  // and the mixture PDF stay exact. Keep the glossy samples near grazing,
  // where the lobe narrows, and wherever the diffuse branch does not
  // evaluate the whole surface.
  if (m.spec.x > 0.4 && m.spec.w <= 0. && m.emit.w <= 0. && m.extra.w == 0. &&
      sampling_lobes.x > 0. && !gi_active()) {
    let moved = w.spec * smoothstep(0.4, 0.7, m.spec.x) * smoothstep(0.1, 0.35, nv) *
                saturate(1. - 4. * metallic);
    w.spec -= moved;
    w.diff += moved;
  }
  // With a path or two a pixel, one in a hundred spent on an almost black base
  // is a pixel in a hundred without its reflection.
  if (mode() == 2u && w.diff < 0.03 * w.spec) { w.diff = 0.; }
  let fit = fabric_fit(m);
  // Sample even on a black base, where the diffuse probability is zero.
  if (fit.z > 0.) {
    w.fiber = under * fit.z;
    w.spec *= 1. - fit.z;
    w.diff *= 1. - fit.z;
  }
  let s = w.coat + w.spec + w.diff + w.trans + w.fiber;
  if (s <= 0.0) { return Lobes(0.0, 1.0, 0.0, 0.0, 0.0); }
  return Lobes(w.coat / s, w.spec / s, w.diff / s, w.trans / s, w.fiber / s);
}

// BEGIN GGX ENERGY LUT (generate_energy_lut.py, 16x16, 65536 samples/cell)
const GGX_ENERGY = array<f32,256>(
  1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000, 1.0000000,
  0.9995149, 0.9975306, 0.9994009, 0.9997385, 0.9998432, 0.9998991, 0.9999433, 0.9999668, 0.9999723, 0.9999759, 0.9999785, 0.9999805, 0.9999819, 0.9999831, 0.9999839, 0.9999847,
  0.9998668, 0.9602765, 0.9891992, 0.9953025, 0.9973423, 0.9982762, 0.9987854, 0.9990823, 0.9992651, 0.9993704, 0.9994726, 0.9995192, 0.9995876, 0.9996322, 0.9996607, 0.9996846,
  0.9999307, 0.9009376, 0.9511613, 0.9751463, 0.9854942, 0.9905095, 0.9932714, 0.9949052, 0.9959142, 0.9966162, 0.9971459, 0.9975276, 0.9978160, 0.9979972, 0.9981541, 0.9983052,
  0.9999513, 0.8887611, 0.9046925, 0.9353447, 0.9565657, 0.9696044, 0.9776516, 0.9828146, 0.9862361, 0.9886365, 0.9903357, 0.9916038, 0.9925431, 0.9933056, 0.9938858, 0.9943482,
  0.9999605, 0.9002687, 0.8809377, 0.8955202, 0.9162890, 0.9342815, 0.9480350, 0.9581357, 0.9655465, 0.9710064, 0.9751239, 0.9782422, 0.9806721, 0.9825794, 0.9841018, 0.9853382,
  0.9999657, 0.9117047, 0.8751582, 0.8698036, 0.8791993, 0.8934711, 0.9079385, 0.9207911, 0.9315839, 0.9404143, 0.9475749, 0.9533744, 0.9580838, 0.9619243, 0.9650813, 0.9677061,
  0.9999659, 0.9170885, 0.8737513, 0.8545163, 0.8507792, 0.8558218, 0.8651345, 0.8759994, 0.8869069, 0.8971015, 0.9062713, 0.9143502, 0.9213727, 0.9274357, 0.9326716, 0.9371737,
  0.9999630, 0.9163482, 0.8693440, 0.8415781, 0.8273902, 0.8225856, 0.8239331, 0.8290640, 0.8363204, 0.8445880, 0.8531400, 0.8615352, 0.8695126, 0.8769363, 0.8837555, 0.8899574,
  0.9999577, 0.9105324, 0.8595980, 0.8257710, 0.8038134, 0.7906102, 0.7838689, 0.7818285, 0.7831229, 0.7867149, 0.7918238, 0.7978647, 0.8044184, 0.8111799, 0.8179316, 0.8245343,
  0.9999506, 0.9006769, 0.8444079, 0.8050377, 0.7767564, 0.7566075, 0.7426788, 0.7335784, 0.7282349, 0.7258066, 0.7256197, 0.7271434, 0.7299465, 0.7336889, 0.7381008, 0.7429697,
  0.9999418, 0.8876192, 0.8244663, 0.7791896, 0.7450528, 0.7188441, 0.6986497, 0.6831833, 0.6715074, 0.6629068, 0.6568176, 0.6527865, 0.6504459, 0.6494893, 0.6496649, 0.6507633,
  0.9999316, 0.8720363, 0.8006711, 0.7489093, 0.7089376, 0.6771177, 0.6513547, 0.6302958, 0.6130032, 0.5987861, 0.5871230, 0.5776020, 0.5698929, 0.5637273, 0.5588843, 0.5551757,
  0.9999200, 0.8544762, 0.7739133, 0.7152010, 0.6693497, 0.6322149, 0.6014422, 0.5755360, 0.5534786, 0.5345401, 0.5181758, 0.5039692, 0.4915937, 0.4807881, 0.4713397, 0.4630724,
  0.9999073, 0.8353927, 0.7450075, 0.6791234, 0.6274775, 0.5853720, 0.5501559, 0.5201568, 0.4942426, 0.4716084, 0.4516599, 0.4339467, 0.4181179, 0.4038962, 0.3910585, 0.3794223,
  0.9998933, 0.8151684, 0.7146655, 0.6416557, 0.5845024, 0.5379095, 0.4989024, 0.4656126, 0.4367795, 0.4115101, 0.3891471, 0.3691934, 0.3512635, 0.3350532, 0.3203184, 0.3068604,
);
const GGX_ENERGY_AVG = array<f32,32>(1.000000, 0.999993, 0.999899, 0.999545, 0.998729, 0.997199, 0.994703, 0.990986, 0.985805, 0.978930, 0.970160, 0.959321, 0.946278, 0.930936, 0.913247, 0.893209, 0.870874, 0.846345, 0.819774, 0.791361, 0.761345, 0.730002, 0.697632, 0.664548, 0.631070, 0.597511, 0.564168, 0.531314, 0.499194, 0.468017, 0.437954, 0.409142);
const GGX_FRESNEL_B = array<f32,256>(
  1.0000000, 0.7082456, 0.4889455, 0.3276800, 0.2120836, 0.1316872, 0.0777600, 0.0431513, 0.0221327, 0.0102400, 0.0041152, 0.0013485, 0.0003200, 0.0000421, 0.0000013, 0.0000000,
  0.9105206, 0.7027009, 0.4873964, 0.3271246, 0.2118959, 0.1316543, 0.0777897, 0.0431957, 0.0221705, 0.0102664, 0.0041308, 0.0013561, 0.0003229, 0.0000429, 0.0000014, 0.0000000,
  0.7622395, 0.6408029, 0.4695333, 0.3205270, 0.2094958, 0.1310201, 0.0778671, 0.0435003, 0.0224861, 0.0105065, 0.0042846, 0.0014365, 0.0003576, 0.0000539, 0.0000036, 0.0000003,
  0.6117905, 0.5153683, 0.4131461, 0.2969507, 0.1999563, 0.1277173, 0.0772915, 0.0439672, 0.0231967, 0.0111252, 0.0047067, 0.0016741, 0.0004654, 0.0000907, 0.0000121, 0.0000013,
  0.4791196, 0.4009488, 0.3306023, 0.2520753, 0.1783985, 0.1185729, 0.0742778, 0.0437013, 0.0239175, 0.0119941, 0.0053818, 0.0020895, 0.0006692, 0.0001677, 0.0000322, 0.0000037,
  0.3701949, 0.3086247, 0.2532639, 0.1989162, 0.1472440, 0.1025750, 0.0672830, 0.0414565, 0.0238433, 0.0126570, 0.0060974, 0.0026013, 0.0009509, 0.0002854, 0.0000661, 0.0000082,
  0.2846041, 0.2352011, 0.1913172, 0.1513156, 0.1148771, 0.0830584, 0.0569274, 0.0368262, 0.0223508, 0.0126123, 0.0065299, 0.0030433, 0.0012419, 0.0004251, 0.0001117, 0.0000147,
  0.2192356, 0.1786037, 0.1439017, 0.1135760, 0.0870861, 0.0643722, 0.0455707, 0.0307091, 0.0195657, 0.0116841, 0.0064631, 0.0032559, 0.0014555, 0.0005523, 0.0001609, 0.0000230,
  0.1702178, 0.1360627, 0.1083894, 0.0850407, 0.0653045, 0.0487822, 0.0352275, 0.0244359, 0.0161662, 0.0101125, 0.0059132, 0.0031802, 0.0015338, 0.0006340, 0.0002023, 0.0000317,
  0.1338598, 0.1045334, 0.0821429, 0.0638938, 0.0489068, 0.0366484, 0.0267401, 0.0188865, 0.0128248, 0.0083028, 0.0050686, 0.0028721, 0.0014737, 0.0006547, 0.0002268, 0.0000396,
  0.1070342, 0.0812862, 0.0628516, 0.0483515, 0.0367707, 0.0275083, 0.0201473, 0.0143701, 0.0099192, 0.0065747, 0.0041410, 0.0024415, 0.0013156, 0.0006202, 0.0002312, 0.0000451,
  0.0872610, 0.0641189, 0.0486614, 0.0369399, 0.0278370, 0.0207200, 0.0151635, 0.0108579, 0.0075638, 0.0050890, 0.0032748, 0.0019872, 0.0011116, 0.0005498, 0.0002184, 0.0000475,
  0.0726525, 0.0513653, 0.0381644, 0.0285269, 0.0212544, 0.0156987, 0.0114422, 0.0081912, 0.0057286, 0.0038876, 0.0025369, 0.0015709, 0.0009034, 0.0004640, 0.0001944, 0.0000468,
  0.0618082, 0.0418000, 0.0303271, 0.0222762, 0.0163787, 0.0119797, 0.0086745, 0.0061897, 0.0043297, 0.0029504, 0.0019417, 0.0012189, 0.0007153, 0.0003782, 0.0001656, 0.0000437,
  0.0537057, 0.0345385, 0.0244087, 0.0175861, 0.0127391, 0.0092116, 0.0066146, 0.0046944, 0.0032761, 0.0022344, 0.0014772, 0.0009356, 0.0005570, 0.0003011, 0.0001366, 0.0000390,
  0.0476048, 0.0289511, 0.0198819, 0.0140276, 0.0099975, 0.0071379, 0.0050760, 0.0035776, 0.0024863, 0.0016935, 0.0011217, 0.0007144, 0.0004297, 0.0002362, 0.0001102, 0.0000336,
);
const GGX_FRESNEL_B_AVG = array<f32,16>(0.0476190, 0.0467935, 0.0457278, 0.0426717, 0.0378951, 0.0321600, 0.0263033, 0.0209327, 0.0163528, 0.0126337, 0.0097099, 0.0074579, 0.0057439, 0.0044465, 0.0034654, 0.0027218);
// END GGX ENERGY LUT
// What a gloss takes from the light under it, beyond f0 * GGX_ENERGY, over
// dielectric_layer_slope(): as Cycles has it, measured on its Principled surface
// (index of refraction 1.5) under even light. Rows and columns as above.
const GLOSS_LAYER = array<f32,256>(
  0.7913, 0.6134, 0.4168, 0.2842, 0.1938, 0.1316, 0.0887, 0.0590, 0.0383, 0.0244, 0.0151, 0.0089, 0.0049, 0.0027, 0.0016, 0.0022,
  0.7545, 0.6095, 0.4160, 0.2840, 0.1938, 0.1317, 0.0887, 0.0587, 0.0386, 0.0246, 0.0151, 0.0089, 0.0049, 0.0027, 0.0016, 0.0013,
  0.6129, 0.5524, 0.4001, 0.2780, 0.1912, 0.1308, 0.0883, 0.0587, 0.0387, 0.0247, 0.0149, 0.0088, 0.0050, 0.0027, 0.0016, 0.0013,
  0.4928, 0.4476, 0.3546, 0.2590, 0.1829, 0.1272, 0.0870, 0.0583, 0.0382, 0.0249, 0.0151, 0.0090, 0.0051, 0.0029, 0.0017, 0.0013,
  0.3941, 0.3579, 0.2905, 0.2249, 0.1661, 0.1191, 0.0833, 0.0569, 0.0379, 0.0251, 0.0155, 0.0093, 0.0054, 0.0031, 0.0019, 0.0015,
  0.3103, 0.2846, 0.2321, 0.1844, 0.1422, 0.1062, 0.0767, 0.0538, 0.0368, 0.0249, 0.0157, 0.0102, 0.0062, 0.0036, 0.0023, 0.0016,
  0.2421, 0.2234, 0.1842, 0.1483, 0.1166, 0.0895, 0.0677, 0.0499, 0.0353, 0.0234, 0.0157, 0.0105, 0.0066, 0.0040, 0.0025, 0.0019,
  0.1892, 0.1745, 0.1452, 0.1178, 0.0941, 0.0735, 0.0572, 0.0437, 0.0318, 0.0219, 0.0152, 0.0105, 0.0069, 0.0046, 0.0029, 0.0023,
  0.1489, 0.1366, 0.1142, 0.0933, 0.0754, 0.0593, 0.0470, 0.0370, 0.0276, 0.0196, 0.0140, 0.0100, 0.0073, 0.0051, 0.0034, 0.0025,
  0.1188, 0.1078, 0.0900, 0.0738, 0.0599, 0.0474, 0.0380, 0.0306, 0.0231, 0.0168, 0.0125, 0.0098, 0.0074, 0.0053, 0.0037, 0.0026,
  0.0959, 0.0861, 0.0713, 0.0583, 0.0476, 0.0376, 0.0307, 0.0250, 0.0187, 0.0143, 0.0114, 0.0091, 0.0069, 0.0051, 0.0036, 0.0026,
  0.0786, 0.0696, 0.0570, 0.0462, 0.0373, 0.0302, 0.0248, 0.0193, 0.0155, 0.0123, 0.0098, 0.0079, 0.0061, 0.0047, 0.0035, 0.0030,
  0.0660, 0.0574, 0.0457, 0.0373, 0.0298, 0.0239, 0.0190, 0.0157, 0.0128, 0.0100, 0.0080, 0.0062, 0.0052, 0.0041, 0.0037, 0.0034,
  0.0558, 0.0480, 0.0377, 0.0299, 0.0237, 0.0190, 0.0154, 0.0123, 0.0101, 0.0078, 0.0064, 0.0052, 0.0047, 0.0039, 0.0038, 0.0035,
  0.0481, 0.0406, 0.0309, 0.0243, 0.0188, 0.0153, 0.0122, 0.0094, 0.0079, 0.0063, 0.0054, 0.0045, 0.0042, 0.0037, 0.0037, 0.0034,
  0.0420, 0.0348, 0.0258, 0.0197, 0.0154, 0.0123, 0.0093, 0.0074, 0.0063, 0.0052, 0.0046, 0.0039, 0.0037, 0.0032, 0.0032, 0.0027,
);

// Isotropic single-scatter directional albedo for correlated Smith GGX, by cosine
// (across) and roughness (down), two at a time. It bends sharply where the eye
// meets the surface at a low angle, so in as many steps as Cycles looks it up.
const GGX_SINGLE = array<u32,512>(
  0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu,
  0xffdbfafbu, 0xfffbfff7u, 0xfffefffdu, 0xfffefffeu, 0xfffefffeu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu,
  0xfd75feb5u, 0xffbdff67u, 0xffe7ffdau, 0xfff3ffefu, 0xfff8fff6u, 0xfffafff9u, 0xfffbfffbu, 0xfffcfffcu, 0xfffcfffcu, 0xfffdfffdu, 0xfffefffeu, 0xfffefffeu, 0xfffefffeu, 0xfffefffeu, 0xfffefffeu, 0xfffefffeu,
  0xf467ff6cu, 0xfe98fcc1u, 0xff82ff39u, 0xffc0ffa9u, 0xffd8ffceu, 0xffe4ffdfu, 0xffebffe8u, 0xffefffedu, 0xfff2fff1u, 0xfff4fff3u, 0xfff5fff5u, 0xfff7fff6u, 0xfff7fff7u, 0xfff8fff7u, 0xfff9fff8u, 0xfff9fff9u,
  0xe944ffacu, 0xfb68f65eu, 0xfe5dfd6bu, 0xff2cfedfu, 0xff7eff5du, 0xffa7ff96u, 0xffbeffb4u, 0xffcdffc6u, 0xffd6ffd1u, 0xffdcffd9u, 0xffe1ffdfu, 0xffe5ffe3u, 0xffe7ffe6u, 0xffe9ffe8u, 0xffebffeau, 0xffecffecu,
  0xe444ffc9u, 0xf59eedddu, 0xfbe3f9b5u, 0xfde3fd21u, 0xfeb7fe61u, 0xff20fef4u, 0xff5bff41u, 0xff80ff6fu, 0xff97ff8du, 0xffa8ffa1u, 0xffb4ffafu, 0xffbdffb9u, 0xffc4ffc1u, 0xffc9ffc7u, 0xffcdffcbu, 0xffd1ffcfu,
  0xe4d5ffd9u, 0xee87e723u, 0xf7bef422u, 0xfb88fa0au, 0xfd3dfc8au, 0xfe1dfdbeu, 0xfe9dfe66u, 0xfeedfecau, 0xff21ff09u, 0xff45ff34u, 0xff5fff53u, 0xff73ff6au, 0xff81ff7bu, 0xff8dff88u, 0xff96ff92u, 0xff9eff9au,
  0xe7aeffe2u, 0xe85fe3e8u, 0xf24cedd7u, 0xf7e9f592u, 0xfad1f998u, 0xfc69fbb9u, 0xfd59fcf0u, 0xfdf1fdadu, 0xfe55fe28u, 0xfe9bfe7bu, 0xfecefeb6u, 0xfef3fee2u, 0xff10ff02u, 0xff26ff1cu, 0xff38ff30u, 0xff46ff40u,
  0xeadbffe7u, 0xe46be380u, 0xec8ae84bu, 0xf338f03du, 0xf758f58bu, 0xf9d5f8bdu, 0xfb61fab1u, 0xfc62fbefu, 0xfd11fcc2u, 0xfd8cfd54u, 0xfde5fdbcu, 0xfe28fe09u, 0xfe5bfe43u, 0xfe83fe70u, 0xfea2fe93u, 0xfebcfeb0u,
  0xed9fffebu, 0xe29fe4a2u, 0xe776e451u, 0xee00eaddu, 0xf2f5f0b4u, 0xf653f4cfu, 0xf894f790u, 0xfa1df96bu, 0xfb30fab3u, 0xfbf5fb9bu, 0xfc87fc43u, 0xfcf4fcc1u, 0xfd49fd21u, 0xfd8bfd6cu, 0xfdc0fda7u, 0xfdebfdd7u,
  0xefceffedu, 0xe251e653u, 0xe397e1f3u, 0xe8e6e61fu, 0xee04eb95u, 0xf201f028u, 0xf4ecf394u, 0xf709f610u, 0xf893f7ddu, 0xf9b7f930u, 0xfa92fa2cu, 0xfb3afaecu, 0xfbbdfb80u, 0xfc25fbf4u, 0xfc78fc51u, 0xfcbcfc9cu,
  0xf16effeeu, 0xe2cee802u, 0xe0f2e0cfu, 0xe461e257u, 0xe8f4e6a9u, 0xed20eb21u, 0xf082eeebu, 0xf323f1e8u, 0xf528f437u, 0xf6b5f5fbu, 0xf7e9f759u, 0xf8daf869u, 0xf999f93fu, 0xfa32f9e9u, 0xfaaefa73u, 0xfb14fae3u,
  0xf293ffeeu, 0xe390e96bu, 0xdf41e066u, 0xe09edf7fu, 0xe420e23fu, 0xe800e614u, 0xeb88e9d4u, 0xee81ed17u, 0xf0efefc9u, 0xf2e3f1f6u, 0xf474f3b6u, 0xf5b7f51eu, 0xf6bcf640u, 0xf792f72cu, 0xf841f7eeu, 0xf8d3f88du,
  0xf350ffeeu, 0xe443ea74u, 0xde2ae050u, 0xdd93dd61u, 0xdfb8de6fu, 0xe2e6e140u, 0xe639e493u, 0xe94ce7ceu, 0xebfaeab0u, 0xee40ed2au, 0xf027ef3fu, 0xf1bdf0fbu, 0xf30ef26du, 0xf427f3a1u, 0xf513f4a2u, 0xf5d9f57au,
  0xf3b8ffedu, 0xe4bbeb18u, 0xdd5ae041u, 0xdb11dbb7u, 0xdbc6db27u, 0xddfcdcc2u, 0xe0cbdf5bu, 0xe3b0e240u, 0xe66ae515u, 0xe8dee7aeu, 0xeb05e9fbu, 0xece2ebfcu, 0xee7bedb6u, 0xefd9ef30u, 0xf104f074u, 0xf205f18au,
  0xf3d8ffecu, 0xe4e0eb59u, 0xdc92e009u, 0xd8e0da41u, 0xd833d83fu, 0xd951d898u, 0xdb61da45u, 0xddd8dc95u, 0xe064df1fu, 0xe2d8e1a3u, 0xe51ce400u, 0xe728e629u, 0xe8fae818u, 0xea95e9ceu, 0xebfeeb50u, 0xed3beca2u,
  0xf3bcffebu, 0xe4abeb41u, 0xdba6df8cu, 0xd6cdd8cau, 0xd4dfd58au, 0xd4ddd4aeu, 0xd60ad557u, 0xd7e1d6e7u, 0xda0ad8f0u, 0xdc4cdb2au, 0xde83dd6au, 0xe09ddf94u, 0xe28fe19bu, 0xe456e378u, 0xe5f1e529u, 0xe763e6afu,
  0xf36cffeau, 0xe41cead8u, 0xda7cdebdu, 0xd4aed72eu, 0xd1a3d2deu, 0xd08cd0e4u, 0xd0c7d087u, 0xd1ddd13du, 0xd377d29eu, 0xd558d462u, 0xd757d656u, 0xd957d858u, 0xdb49da52u, 0xdd21dc38u, 0xdedade01u, 0xe072dfaau,
  0xf2f0ffe8u, 0xe337ea27u, 0xd905dd97u, 0xd264d554u, 0xce5fd01au, 0xcc44cd1du, 0xcb8dcbc3u, 0xcbd0cb95u, 0xccbccc35u, 0xce17cd5fu, 0xcfb3cedfu, 0xd172d090u, 0xd33dd257u, 0xd505d423u, 0xd6c0d5e5u, 0xd868d797u,
  0xf24cffe6u, 0xe201e935u, 0xd73bdc1cu, 0xcfdcd330u, 0xcaf7cd26u, 0xc7efc93fu, 0xc64dc6f7u, 0xc5b6c5e5u, 0xc5e3c5b8u, 0xc69bc630u, 0xc7b3c71du, 0xc90cc859u, 0xca8bc9c8u, 0xcc1fcb53u, 0xcdbaccecu, 0xcf53ce87u,
  0xf187ffe4u, 0xe082e808u, 0xd51dda4fu, 0xcd0bd0bcu, 0xc75ac9f1u, 0xc377c536u, 0xc0f6c210u, 0xbf88c021u, 0xbeedbf24u, 0xbef1bedeu, 0xbf6dbf22u, 0xc040bfcdu, 0xc152c0c3u, 0xc28fc1ecu, 0xc3e7c338u, 0xc550c49au,
  0xf0a4ffe1u, 0xdec1e6a9u, 0xd2aed835u, 0xc9eccdf6u, 0xc37dc675u, 0xbecec0f4u, 0xbb7dbcffu, 0xb93fba40u, 0xb7dbb875u, 0xb723b76cu, 0xb6f2b6fcu, 0xb72ab703u, 0xb7b4b766u, 0xb87bb811u, 0xb970b8f1u, 0xba87b9f8u,
  0xefa5ffdfu, 0xdcc3e51bu, 0xcff3d5d6u, 0xc67fcae3u, 0xbf5ac2aeu, 0xb9edbc73u, 0xb5d8b7bdu, 0xb2d5b438u, 0xb0adb1a8u, 0xaf38afdeu, 0xae53aeb5u, 0xade3ae0eu, 0xadd2add0u, 0xae0cade6u, 0xae83ae41u, 0xaf2aaed2u,
  0xee8effdcu, 0xda90e364u, 0xccf3d337u, 0xc2c9c786u, 0xbaf2be9fu, 0xb4d1b7b2u, 0xb004b245u, 0xac45ae06u, 0xa963aabbu, 0xa735a838u, 0xa59da658u, 0xa480a500u, 0xa3caa419u, 0xa369a390u, 0xa350a355u, 0xa371a35au,
  0xed61ffdau, 0xd82ce189u, 0xc9b4d060u, 0xbed0c3e8u, 0xb649ba4du, 0xaf7bb2b2u, 0xaa00ac98u, 0xa593a7abu, 0xa201a3b1u, 0x9f23a07du, 0x9cdd9defu, 0x9b169bebu, 0x99ba9a5cu, 0x98b9992fu, 0x98059856u, 0x979397c5u,
  0xec20ffd7u, 0xd59edf8du, 0xc63fcd57u, 0xba9ac00fu, 0xb164b5beu, 0xa9f0ad7au, 0xa3d1a6bbu, 0x9ec0a12bu, 0x9a8b9c8du, 0x970a98b6u, 0x94219584u, 0x91b792ddu, 0x8fbb90acu, 0x8e1c8ee1u, 0x8cce8d6cu, 0x8bc68c42u,
  0xeaceffd4u, 0xd2ebdd74u, 0xc29aca23u, 0xb630bc04u, 0xac4db0fcu, 0xa438a811u, 0x9d7ea0b5u, 0x97d69a8bu, 0x930a9557u, 0x8ef390eau, 0x8b748d22u, 0x887689e6u, 0x85e58721u, 0x83b384c1u, 0x81d282b9u, 0x803a80feu,
  0xe96bffd0u, 0xd018db41u, 0xbeccc6c9u, 0xb19bb7ceu, 0xa70dac0eu, 0x9e5ba281u, 0x97109a8fu, 0x90dc93d7u, 0x8b878e18u, 0x86ea8924u, 0x82e584d6u, 0x7f618114u, 0x7c4c7dcau, 0x79957ae6u, 0x7732785au, 0x7516761bu,
  0xe7fbffcdu, 0xcd28d8f8u, 0xbadcc350u, 0xace3b375u, 0xa1aca6ffu, 0x98659cd3u, 0x90919453u, 0x89dd8d17u, 0x840d86dbu, 0x7ef9816eu, 0x7a807cabu, 0x76897875u, 0x730274b9u, 0x6fda7163u, 0x6d066e66u, 0x6a7a6bb7u,
  0xe67dffcau, 0xca21d69cu, 0xb6d0bfbdu, 0xa80faeffu, 0x9c34a1d5u, 0x925f9712u, 0x8a0d8e0cu, 0x82e48657u, 0x7ca87facu, 0x772d79d5u, 0x725174adu, 0x6dfa7016u, 0x6a156bfbu, 0x66916848u, 0x636264f0u, 0x607c61e6u,
  0xe4f4ffc6u, 0xc706d42eu, 0xb2aebc13u, 0xa328aa75u, 0x96ae9c9bu, 0x8c539147u, 0x838d87c4u, 0x7bfc7fa2u, 0x75637894u, 0x6f917263u, 0x6a636ce7u, 0x65c06802u, 0x6192639bu, 0x5dc75fa1u, 0x5a535c03u, 0x572b58b6u,
  0xe360ffc3u, 0xc3dad1b2u, 0xae7db859u, 0x9e35a5dcu, 0x91229758u, 0x864b8b7au, 0x7d1b8185u, 0x75317902u, 0x6e47719fu, 0x682e6b23u, 0x62c16564u, 0x5de46042u, 0x59805ba4u, 0x55845776u, 0x51e253a9u, 0x4e8e502fu,
);
fn ggx_single(at:vec2u)->f32 {
  let i = at.y*32u + at.x;
  let two = unpack2x16unorm(GGX_SINGLE[i >> 1u]);
  return select(two.x, two.y, (i & 1u) == 1u);
}
fn ggx_energy(roughness:f32, cosine:f32)->f32 {
  let q = clamp(vec2f(cosine,roughness), vec2f(0.), vec2f(1.))*31.;
  let p = min(vec2u(q), vec2u(30u));
  let f = q - vec2f(p);
  return mix(mix(ggx_single(p), ggx_single(p + vec2u(1u,0u)), f.x),
             mix(ggx_single(p + vec2u(0u,1u)), ggx_single(p + vec2u(1u,1u)), f.x), f.y);
}
// Split-sum Schlick integral estimates the directional energy of the base
// specular layer. The evaluated specular BSDF itself uses exact dielectric
// Fresnel. This removes smooth-surface Fresnel attenuation from rough diffuse
// layers, where it incorrectly absorbs energy at every wall bounce.
fn fresnel_dielectric_normal(eta: f32) -> f32 {
  let r = (1.0 - eta) / (1.0 + eta);
  return r * r;
}
fn fresnel_dielectric_f0(m: Material) -> f32 {
  return min(1., max(m.maps.x, max(m.maps.y, m.maps.z)) * m.extra.y * fresnel_dielectric_normal(max(m.extra.x, 1e-4)));
}
fn dielectric_layer_albedo_slope(roughness: f32, f0: f32, slope: f32, cosine: f32) -> f32 {
  let q = clamp(vec2f(cosine, roughness), vec2f(0.), vec2f(1.)) * 15.;
  let p = vec2u(floor(q));
  let hi = min(p + vec2u(1u), vec2u(15u));
  let f = fract(q);
  let r0 = p.y * 16u;
  let r1 = hi.y * 16u;
  let i00 = r0 + p.x;
  let i10 = r0 + hi.x;
  let i01 = r1 + p.x;
  let i11 = r1 + hi.x;
  let e = mix(mix(GGX_ENERGY[i00], GGX_ENERGY[i10], f.x), mix(GGX_ENERGY[i01], GGX_ENERGY[i11], f.x), f.y);
  let b = mix(mix(GLOSS_LAYER[i00], GLOSS_LAYER[i10], f.x), mix(GLOSS_LAYER[i01], GLOSS_LAYER[i11], f.x), f.y);
  return clamp(f0 * e + slope * b, 0., 0.999);
}
// What reflects more than once between the facets of a rough gloss, in shares of
// what leaves at once. See recovered(). A gloss reflects little, so the average
// of its Fresnel over all angles (Kulla and Conty's fit) is enough.
fn gloss_recovered(m: Material, nv: f32) -> f32 {
  let eta = max(m.extra.x, 1.);
  let average = m.extra.y * (eta - 1.) / (4.08567 + 1.00071 * eta);
  return average * (1. / max(ggx_energy(m.spec.x, nv), .05) - 1.);
}
fn dielectric_layer_slope(m: Material, f0: f32) -> f32 {
  if (m.extra.y <= 0.) { return 0.; }
  return max((fresnel_dielectric_base(m, 1. / 3.) - f0) * 7.59375, 0.);
}
fn dielectric_layer_albedo(m:Material,cosine:f32)->f32 {
  let f0 = fresnel_dielectric_f0(m);
  return dielectric_layer_albedo_slope(m.spec.x, f0, dielectric_layer_slope(m, f0), cosine);
}
fn coat_layer_albedo(roughness: f32, cosine: f32) -> f32 {
  let f0 = 0.04;
  let slope = (fresnel_dielectric(1. / 3., 1.5) - f0) * 7.59375;
  return dielectric_layer_albedo_slope(roughness, f0, slope, cosine);
}
fn under_coat_weight(m: Material, cosine: f32) -> f32 {
  if (m.spec.y == 0.) { return 1.; }
  return 1. - m.spec.y * coat_layer_albedo(m.spec.z, cosine);
}
// The share of light arriving from everywhere that gets under a surface's gloss.
fn matte_weight(m: Material, n: vec3f, v: vec3f) -> f32 {
  let nv = max(dot(n, v), 1e-4);
  return isotropic_diffuse_weight(m, nv, .65) * sheen_layer_weight(m, nv, .65)
      * under_coat_weight(m, max(dot(shading.coat_normal, v), 1e-4));
}
fn isotropic_diffuse_weight(m:Material,nv:f32,nl:f32)->f32 {
  let f0=fresnel_dielectric_f0(m);
  let slope=dielectric_layer_slope(m,f0);
  if(m.layers.y>0.){
    // Match Cycles Principled BSDF view-side layering weight for thin-film dielectric.
    let tf = thin_film(m, nv);
    let film_albedo = clamp(dot(tf, vec3f(1. / 3.)) * ggx_energy(m.spec.x, nv), 0., 0.999);
    return 1. - film_albedo;
  }
  // Match Cycles Principled BSDF (svm/closure.h:470 / closure_layering_weight):
  // attenuate the diffuse substrate by the view-side specular directional albedo only.
  return 1. - dielectric_layer_albedo_slope(m.spec.x, f0, slope, nv);
}

// BEGIN ANISO LOSS (generate_aniso_energy.py, 65536 samples/direction)
const ANISO_LOSS = array<mat4x4f,66>(
  mat4x4f(0.00001294, 0.00641020, 0.09223993, 0.23410882, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 3.76414923, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00001294, 0.00641020, 0.09223993, 0.23410882, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 3.76414923, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00001294, 0.00641020, 0.09223993, 0.23410882, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 3.76414923, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00001294, 0.00641020, 0.09223993, 0.23410882, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 3.76414923, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00001294, 0.00641020, 0.09223993, 0.23410882, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 3.76414923, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00001294, 0.00641020, 0.09223993, 0.23410882, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 3.76414923, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00001286, 0.00642476, 0.09227745, 0.23403383, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00010703, 2.52483823, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00001299, 0.00642340, 0.09234043, 0.23394929, -0.00000002, -0.00000234, -0.00010125, 0.00005033, -0.00000158, 0.00005499, 0.00012264, 2.49499596, 1.00047524, -0.00155508, -0.00000225, 0.00000000),
  mat4x4f(0.00001292, 0.00643544, 0.09232492, 0.23407249, -0.00000001, -0.00000695, -0.00014076, 0.00002827, -0.00000109, 0.00004351, 0.00012255, 2.41933427, 1.00094800, -0.00336497, -0.00003077, -0.00000014),
  mat4x4f(0.00001292, 0.00644390, 0.09234871, 0.23411750, 0.00000004, -0.00001435, -0.00014628, -0.00004863, -0.00000050, 0.00002861, 0.00014188, 2.32229691, 1.00080404, -0.00302254, -0.00008000, -0.00000103),
  mat4x4f(0.00001299, 0.00644881, 0.09240650, 0.23408004, 0.00000010, -0.00002393, -0.00013498, -0.00015937, -0.00000008, 0.00001796, 0.00018373, 2.22582468, 1.00029734, -0.00114490, -0.00006196, -0.00000165),
  mat4x4f(0.00001266, 0.00647878, 0.09230865, 0.23438589, 0.00000028, -0.00004031, -0.00006548, -0.00038227, -0.00000014, 0.00002110, 0.00018466, 2.14555965, 1.00038648, -0.00146680, -0.00012625, -0.00000544),
  mat4x4f(0.00001148, 0.00670793, 0.09252456, 0.23407307, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00170256, 1.47923075, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00001165, 0.00677120, 0.09300738, 0.23425331, -0.00000024, -0.00010586, -0.00069762, -0.00077107, 0.00000022, 0.00003921, 0.00179957, 1.45016429, 1.01063538, -0.03498267, -0.00142436, -0.00003056),
  mat4x4f(0.00001152, 0.00688615, 0.09344835, 0.23461706, -0.00000023, -0.00020503, -0.00130576, -0.00161710, -0.00000079, 0.00009548, 0.00201747, 1.37652087, 1.01910241, -0.05905659, -0.01649289, -0.00261777),
  mat4x4f(0.00001179, 0.00700155, 0.09409302, 0.23467344, -0.00000036, -0.00027745, -0.00190454, -0.00243406, -0.00000221, 0.00013642, 0.00240933, 1.28283290, 1.01362755, -0.03504227, -0.02095480, -0.02408074),
  mat4x4f(0.00001206, 0.00713598, 0.09477137, 0.23462561, -0.00000055, -0.00034737, -0.00242599, -0.00320874, -0.00000212, 0.00012270, 0.00293740, 1.19134335, 1.00478493, -0.02434684, 0.03784600, -0.06055796),
  mat4x4f(0.00001181, 0.00731599, 0.09529238, 0.23485444, -0.00000045, -0.00044303, -0.00286318, -0.00413950, -0.00000296, 0.00015135, 0.00359067, 1.11331278, 1.00094770, -0.01441994, 0.03415921, -0.02938410),
  mat4x4f(0.00000984, 0.00770833, 0.09492948, 0.23010576, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00933447, 0.90615773, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00001086, 0.00803888, 0.09693664, 0.23138418, -0.00000070, -0.00055035, -0.00290279, -0.00428099, -0.00000315, 0.00021202, 0.00983436, 0.87853817, 1.01060536, -0.03612323, -0.00182672, -0.00004510),
  mat4x4f(0.00001297, 0.00845991, 0.09972303, 0.23126250, -0.00000118, -0.00104527, -0.00549414, -0.00857991, -0.00001002, 0.00060233, 0.01128820, 0.80806360, 1.01949034, -0.05898710, -0.02128552, -0.00451359),
  mat4x4f(0.00001614, 0.00891931, 0.10320647, 0.22946146, -0.00000079, -0.00149471, -0.00754848, -0.01313907, -0.00001631, 0.00087804, 0.01375979, 0.71887430, 1.01395701, -0.03646690, -0.01003811, -0.04923313),
  mat4x4f(0.00001931, 0.00944947, 0.10686953, 0.22702251, -0.00000046, -0.00189855, -0.00941393, -0.01766740, -0.00002172, 0.00105468, 0.01706067, 0.63347556, 1.00713442, -0.07190486, 0.16047106, -0.16575675),
  mat4x4f(0.00002300, 0.01001788, 0.11068573, 0.22359331, -0.00000031, -0.00233387, -0.01110358, -0.02210155, -0.00002591, 0.00126512, 0.02126132, 0.56162957, 1.00213675, -0.04042001, 0.09434372, -0.06954483),
  mat4x4f(0.00002060, 0.00942348, 0.10595937, 0.20605097, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.03230156, 0.53216127, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00002372, 0.01041877, 0.11128635, 0.20954824, 0.00000023, -0.00178866, -0.00681351, -0.01446481, -0.00001424, 0.00079695, 0.03415176, 0.50557384, 1.00679758, -0.02435395, -0.00092557, -0.00001081),
  mat4x4f(0.00003247, 0.01151260, 0.11968544, 0.20592331, 0.00000079, -0.00336312, -0.01277092, -0.02839615, -0.00004344, 0.00236331, 0.03957150, 0.43824171, 1.01394783, -0.04479548, -0.01363072, -0.00200941),
  mat4x4f(0.00004523, 0.01267385, 0.13004631, 0.19652611, 0.00000160, -0.00468360, -0.01757689, -0.04147223, -0.00007193, 0.00367949, 0.04824951, 0.35587725, 1.01089296, -0.02791115, -0.01487171, -0.02822197),
  mat4x4f(0.00006009, 0.01391351, 0.14141471, 0.18272864, 0.00000341, -0.00590355, -0.02141725, -0.05371580, -0.00010106, 0.00481392, 0.05985841, 0.27880511, 1.00538697, -0.04789204, 0.10306448, -0.11339261),
  mat4x4f(0.00007647, 0.01522592, 0.15316581, 0.16560213, 0.00000375, -0.00708041, -0.02521149, -0.06426414, -0.00013483, 0.00620854, 0.07409485, 0.21689218, 1.00063603, -0.01204091, 0.02809834, -0.02069427),
  mat4x4f(0.00006520, 0.01148752, 0.13526557, 0.13488652, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.08418757, 0.26659224, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00007107, 0.01382613, 0.14533223, 0.14236481, 0.00000299, -0.00419634, -0.01218919, -0.03243753, -0.00004434, 0.00232476, 0.08871668, 0.24314433, 1.00363520, -0.01371523, -0.00021609, 0.00001119),
  mat4x4f(0.00009137, 0.01630047, 0.16221559, 0.13193668, 0.00000272, -0.00762408, -0.02389122, -0.05975916, -0.00014183, 0.00715081, 0.10173609, 0.18551609, 1.00887485, -0.03058182, -0.00676839, -0.00024536),
  mat4x4f(0.00012194, 0.01886625, 0.18329894, 0.10767876, -0.00000178, -0.01010806, -0.03462244, -0.07974892, -0.00024438, 0.01166804, 0.12181283, 0.11920031, 1.00786836, -0.02019560, -0.01560404, -0.01140172),
  mat4x4f(0.00015664, 0.02166228, 0.20582814, 0.07510090, -0.00000975, -0.01199413, -0.04470294, -0.09212946, -0.00034469, 0.01570386, 0.14729333, 0.06281182, 1.00376322, -0.02693718, 0.05314496, -0.06618640),
  mat4x4f(0.00019287, 0.02472923, 0.22838912, 0.03758380, -0.00002241, -0.01360808, -0.05505117, -0.09663140, -0.00045086, 0.02015180, 0.17691023, 0.02309583, 1.00023126, -0.00437893, 0.01021831, -0.00752483),
  mat4x4f(0.00015157, 0.01465571, 0.18637974, 0.00599900, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.17547330, 0.08418786, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00016459, 0.01906452, 0.20321920, 0.01677580, -0.00000746, -0.00717365, -0.02366334, -0.04338789, -0.00010696, 0.00542581, 0.18289603, 0.06861318, 1.00128239, -0.00516002, 0.00023650, 0.00002116),
  mat4x4f(0.00019934, 0.02419227, 0.22941373, 0.00136179, -0.00002463, -0.01256092, -0.04736984, -0.07209777, -0.00034305, 0.01684338, 0.20387092, 0.03208170, 1.00463967, -0.01758350, -0.00151208, 0.00074064),
  mat4x4f(0.00025115, 0.02968462, 0.26182386, -0.03536454, -0.00005154, -0.01584550, -0.06910391, -0.08174871, -0.00058054, 0.02747285, 0.23519713, -0.00592449, 1.00510400, -0.01358239, -0.01290844, -0.00007015),
  mat4x4f(0.00031174, 0.03563260, 0.29633249, -0.08420470, -0.00008291, -0.01799303, -0.08665384, -0.07632616, -0.00077888, 0.03603805, 0.27331289, -0.03326580, 1.00236152, -0.01078928, 0.01521150, -0.02820563),
  mat4x4f(0.00037492, 0.04213928, 0.33025286, -0.13820644, -0.00011471, -0.01999053, -0.09915817, -0.06079870, -0.00094110, 0.04385560, 0.31549916, -0.04751338, 1.00009368, -0.00177386, 0.00413977, -0.00304956),
  mat4x4f(0.00026070, 0.02184409, 0.25346675, -0.15045208, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.30224964, -0.01948943, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00029613, 0.02862656, 0.28140892, -0.14640880, -0.00005068, -0.00969271, -0.04482267, -0.02275009, -0.00018605, 0.00986603, 0.31054148, -0.02500866, 0.99970129, 0.00096485, 0.00046550, 0.00002399),
  mat4x4f(0.00035407, 0.03771411, 0.31766348, -0.16468600, -0.00010048, -0.01713256, -0.08101389, -0.03240575, -0.00058216, 0.03024324, 0.33406102, -0.03729939, 1.00132405, -0.00650226, 0.00195335, 0.00117744),
  mat4x4f(0.00043456, 0.04789527, 0.35997103, -0.20598619, -0.00014458, -0.02201971, -0.10133921, -0.02810700, -0.00093454, 0.04776854, 0.36921487, -0.04813830, 1.00263740, -0.00766639, -0.00850754, 0.00662718),
  mat4x4f(0.00053070, 0.05879103, 0.40422448, -0.26218330, -0.00017785, -0.02583859, -0.10264669, -0.01854103, -0.00114584, 0.05910984, 0.41158253, -0.05296152, 1.00117583, 0.00068992, -0.01076678, 0.00006292),
  mat4x4f(0.00063415, 0.07039878, 0.44663385, -0.32414368, -0.00020012, -0.03000303, -0.08597262, -0.01206075, -0.00122369, 0.06650967, 0.45762269, -0.05187030, 1.00003912, -0.00074082, 0.00172935, -0.00127496),
  mat4x4f(0.00038678, 0.03572273, 0.33956543, -0.29725814, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.44483191, -0.05971138, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00045938, 0.04521178, 0.37709811, -0.31316474, -0.00010394, -0.01298352, -0.05512581, 0.01959279, -0.00021478, 0.01377597, 0.45126266, -0.05809456, 0.99873328, 0.00488974, 0.00055680, 0.00002438),
  mat4x4f(0.00055937, 0.05905719, 0.42163910, -0.33871986, -0.00017529, -0.02402882, -0.08087623, 0.02365371, -0.00065658, 0.04146719, 0.47019267, -0.05420464, 0.99887335, 0.00230161, 0.00392960, 0.00132971),
  mat4x4f(0.00068541, 0.07517798, 0.46848710, -0.37916733, -0.00021125, -0.03231023, -0.06706688, 0.00814772, -0.00098931, 0.06288089, 0.50014991, -0.04919497, 1.00053844, -0.00230584, -0.00412792, 0.01017445),
  mat4x4f(0.00083510, 0.09227246, 0.51482285, -0.43364455, -0.00023212, -0.03852598, -0.02201199, -0.02250590, -0.00107473, 0.07276034, 0.53808890, -0.04347567, 1.00021622, 0.00825677, -0.02671657, 0.01933851),
  mat4x4f(0.00100035, 0.10995753, 0.55695316, -0.49418210, -0.00025784, -0.04379253, 0.04160509, -0.06381338, -0.00093893, 0.07512363, 0.58057279, -0.03738184, 1.00001595, -0.00030213, 0.00070569, -0.00052103),
  mat4x4f(0.00056648, 0.05641126, 0.46583034, -0.44126131, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.58003483, -0.06277560, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00067024, 0.06999598, 0.49212106, -0.46918875, -0.00012299, -0.01949123, -0.01717861, 0.02864918, -0.00012872, 0.01492183, 0.58330545, -0.05843641, 0.99820481, 0.00709624, 0.00058307, 0.00002425),
  mat4x4f(0.00082940, 0.08919326, 0.53170614, -0.50226751, -0.00020804, -0.03527849, 0.00151682, 0.01320203, -0.00039662, 0.04436076, 0.59394968, -0.04844933, 0.99721639, 0.00859203, 0.00488618, 0.00136744),
  mat4x4f(0.00102575, 0.11163361, 0.57124119, -0.53721697, -0.00026460, -0.04511825, 0.06131474, -0.04928565, -0.00055786, 0.06507909, 0.61356978, -0.03793737, 0.99890550, 0.00222533, -0.00078882, 0.01187605),
  mat4x4f(0.00125652, 0.13512317, 0.60755591, -0.58052068, -0.00033517, -0.04923109, 0.14071570, -0.12965784, -0.00046296, 0.07070712, 0.64224353, -0.02952886, 0.99948656, 0.01297556, -0.03563078, 0.03146112),
  mat4x4f(0.00151522, 0.15866378, 0.63838614, -0.63009639, -0.00044858, -0.04929860, 0.21862243, -0.20483575, -0.00012880, 0.06675430, 0.67767474, -0.02337464, 1.00000583, -0.00011086, 0.00025927, -0.00019199),
  mat4x4f(0.00082850, 0.08391615, 0.64150259, -0.61408077, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.00000000, 0.69314718, -0.05115191, 1.00000000, 0.00000000, 0.00000000, 0.00000000),
  mat4x4f(0.00095521, 0.10284664, 0.62415132, -0.62034648, -0.00013306, -0.02740387, 0.07342927, -0.03018211, 0.00006755, 0.01271924, 0.69364343, -0.04685110, 0.99797576, 0.00807024, 0.00058285, 0.00002390),
  mat4x4f(0.00118606, 0.12771367, 0.63391082, -0.64440759, -0.00027497, -0.04543085, 0.14945397, -0.08984634, 0.00017042, 0.03764227, 0.69649016, -0.03683563, 0.99622710, 0.01249621, 0.00527252, 0.00136381),
  mat4x4f(0.00148505, 0.15571502, 0.65118350, -0.66666974, -0.00043624, -0.05071775, 0.22610706, -0.18014029, 0.00026331, 0.05413001, 0.70529904, -0.02637635, 0.99773153, 0.00573163, 0.00142165, 0.01260352),
  mat4x4f(0.00183433, 0.18442611, 0.66712106, -0.69108928, -0.00063908, -0.04575518, 0.29076495, -0.26884372, 0.00048147, 0.05556422, 0.72358850, -0.01863027, 0.99894190, 0.01588836, -0.04029639, 0.03879945),
  mat4x4f(0.00222563, 0.21228719, 0.67980532, -0.72309462, -0.00089344, -0.03485302, 0.33168927, -0.32845119, 0.00089318, 0.04715092, 0.75125679, -0.01381791, 1.00000119, -0.00002315, 0.00005453, -0.00004093),
);
// END ANISO LOSS

// Rows in roughness, columns in |anisotropy|. Interpolate one column at a time
// to avoid materializing 3x mat4x4f (48 registers) in Apple GPU register files.
fn aniso_loss_col(i: u32, f: vec2f, col: u32) -> vec4f {
  let lo = mix(ANISO_LOSS[i][col], ANISO_LOSS[i + 1u][col], f.y);
  let hi = mix(ANISO_LOSS[i + 6u][col], ANISO_LOSS[i + 7u][col], f.y);
  return mix(lo, hi, f.x);
}

// c = cos(theta), u = cos²(phi) measured after the VNDF stretch.
// The azimuth term vanishes at the pole, where all tangents agree.
fn aniso_loss_at(i: u32, f: vec2f, slopes: vec2f, lambda: f32, swap_axes: bool) -> f32 {
  let c = 1. / (1. + 2. * lambda);
  let wide = select(slopes.x, slopes.y, swap_axes);
  let u = wide * wide / max(dot(slopes, slopes), 1e-20);
  let c0 = aniso_loss_col(i, f, 0u);
  let c1 = aniso_loss_col(i, f, 1u);
  let c2 = aniso_loss_col(i, f, 2u);
  let poly = dot(vec4f(1., c, c*c, c*c*c), c0 + u * c1);
  let bend = u * (1. - u) * (c2.x + c * c2.y);
  let den = (c + .005) * (c + .06) * (c + .35) * (1.15 - c);
  return saturate(c * c2.z + c * (1. - c) * (poly + bend) / den);
}

// Fade between the two approximations as the axes become indistinguishable.
// An animated brush can pass through zero without switching layer models
// in a single frame. Interference still uses the thin-film fallback.
fn brushed_base_blend(m:Material) -> f32 {
  if (!spec_on(262144u) || m.layers.y > 0. || m.extra.y <= 0.) { return 0.; }
  return smoothstep(0., .1, abs(m.extra.w));
}

// Approximate the Fresnel average over the escaping GGX reflections by one
// effective incidence angle, then apply the same Smith escape fraction
// used for conductors. The fit minimizes directional albedo error
// over 7,500 GGX VNDF integrals (IOR 1.5, 4096 samples per direction).
// w and h are the projected slope widths along and across
// the ray. Their covariance matters off-axis on a highly brushed surface.
// As both widths vanish the incidence cosine reduces to the smooth one.
fn brushed_albedo(m:Material, ax:vec2f, dir:vec3f, escape:f32) -> f32 {
  let along = ax * dir.xy;
  let across = ax * vec2f(dir.y, -dir.x);
  let w = length(along);
  let h2 = dot(across, across);
  let shear = dot(along, across) / max(w, 1e-8);
  let mu = saturate(dir.z);
  let t = w / max(w + mu, 1e-8);
  let root = sqrt(w);
  let den = .15 + .72 * root + .23 * w + .22 * sqrt(h2)
          + shear * shear * (.071 / (root + .02) + .42 * (1. - t));
  let cosine = mu * (1. - .06 * h2 / (.01 + h2)) + w * t * (1. - .306 * t - .386 * mu) / den;
  return escape * fresnel_dielectric_base(m, saturate(cosine));
}

// BEGIN SHEEN ENERGY LUT (generate_sheen_lut.py, 128x128 Gauss-Legendre)
const SHEEN_ENERGY = array<f32,256>(
  1.58544378, 1.44953501, 1.27984080, 1.09674696, 0.91376993, 0.73948240, 0.57963187, 0.43805803, 0.31710102, 0.21779212, 0.13996593, 0.08236696, 0.04279038, 0.01827632, 0.00536232, 0.00038697,
  1.46440291, 1.34692923, 1.19944611, 1.03928077, 0.87786201, 0.72241938, 0.57784373, 0.44751029, 0.33365354, 0.23753914, 0.15954807, 0.09923263, 0.05537811, 0.02608924, 0.00891156, 0.00099069,
  1.35475396, 1.25295782, 1.12456402, 0.98434877, 0.84199377, 0.70358548, 0.57325082, 0.45389577, 0.34755167, 0.25553803, 0.17853745, 0.11663213, 0.06932892, 0.03558949, 0.01387520, 0.00221255,
  1.25560060, 1.16712362, 1.05510586, 0.93219858, 0.80662659, 0.68351226, 0.56631556, 0.45749634, 0.35883423, 0.27158509, 0.19655529, 0.13413453, 0.08430948, 0.04667108, 0.02042359, 0.00440084,
  1.16612025, 1.08894734, 0.99095224, 0.88301800, 0.77215844, 0.66268911, 0.55749779, 0.45863788, 0.36762266, 0.28557531, 0.21330463, 0.15134074, 0.09994932, 0.05913461, 0.02863739, 0.00793209,
  1.08555580, 1.01796688, 0.93195739, 0.83694038, 0.73892571, 0.64155838, 0.54724251, 0.45767288, 0.37410418, 0.29749341, 0.22857597, 0.16790539, 0.11587214, 0.07271020, 0.03849632, 0.01314458,
  1.01320776, 0.95373609, 0.87795267, 0.79404929, 0.70720540, 0.62051202, 0.53596967, 0.45496469, 0.37851462, 0.30740146, 0.24224626, 0.18355124, 0.13172307, 0.08708464, 0.04987963, 0.02027200,
  0.94842683, 0.89582303, 0.82874905, 0.75438255, 0.67721743, 0.59988940, 0.52406587, 0.45087364, 0.38112164, 0.31542425, 0.25427241, 0.19807601, 0.14718960, 0.10192815, 0.06257667, 0.02939592,
  0.89060701, 0.84380808, 0.78413909, 0.71793587, 0.64912715, 0.57997609, 0.51187793, 0.44574504, 0.38220898, 0.32173346, 0.26468073, 0.21135225, 0.16201472, 0.11691751, 0.07630527, 0.04042797,
  0.83917946, 0.79728209, 0.74389857, 0.68466611, 0.62304801, 0.56100375, 0.49970806, 0.43989918, 0.38206210, 0.32653165, 0.27355338, 0.22332130, 0.17600247, 0.13175397, 0.09073591, 0.05312272,
  0.79360736, 0.75584482, 0.70778813, 0.65449462, 0.59904466, 0.54315091, 0.48781089, 0.43362350, 0.38095585, 0.33003700, 0.28101336, 0.23398287, 0.18901697, 0.14617565, 0.10551858, 0.06711455,
  0.75338177, 0.71910414, 0.67555514, 0.62731082, 0.57713658, 0.52654498, 0.47639211, 0.42716703, 0.37914429, 0.33246946, 0.28720930, 0.24338215, 0.20097697, 0.15996534, 0.12030941, 0.08196718,
  0.71801886, 0.68667590, 0.64693619, 0.60297625, 0.55730245, 0.51126545, 0.46560912, 0.42073713, 0.37685317, 0.33403932, 0.29230153, 0.25159653, 0.21184774, 0.17295405, 0.13479385, 0.09722496,
  0.68705835, 0.65818480, 0.62166017, 0.58132922, 0.53948528, 0.49734817, 0.45557326, 0.41449867, 0.37427518, 0.33493845, 0.29645043, 0.25872325, 0.22163215, 0.18502138, 0.14870410, 0.11245692,
  0.66006312, 0.63326604, 0.59945195, 0.56218997, 0.52359821, 0.48479085, 0.44635374, 0.40857536, 0.37156798, 0.33533477, 0.29980778, 0.26486920, 0.23036198, 0.19609296, 0.16182946, 0.12728879,
  0.63661977, 0.61156768, 0.58003647, 0.54536624, 0.50953086, 0.47355923, 0.43798283, 0.40305297, 0.36885470, 0.33536962, 0.30251107, 0.27014326, 0.23809000, 0.20613583, 0.17401986, 0.14142138,
);
const SHEEN_ENERGY_AVG = array<f32,16>(0.10021142, 0.10885677, 0.11799402, 0.12757820, 0.13754726, 0.14782051, 0.15829836, 0.16886423, 0.17938916, 0.18973857, 0.19978051, 0.20939385, 0.21847540, 0.22694497, 0.23474784, 0.24185481);
const SHEEN_NORMALIZATION = array<f32,16>(1.58544378, 1.46440291, 1.35475396, 1.25560060, 1.16612025, 1.08555580, 1.01320776, 1.00000000, 1.00000000, 1.00000000, 1.00000000, 1.00000000, 1.00000000, 1.00000000, 1.00000000, 1.00000000);
// END SHEEN ENERGY LUT
// Match the geometric roughness grid and lifted square-root cosine grid
// in generate_sheen_lut.py. The Charlie closure clamps roughness to .07.
fn sheen_row(r:f32)->f32 {
  return clamp(15. - log2(max(r,.07)) * (15. / log2(.07)), 0., 15.);
}
fn sheen_normalization(roughness:f32)->f32 {
  let q=sheen_row(roughness);let lo=u32(floor(q));let hi=min(lo+1u,15u);
  return mix(SHEEN_NORMALIZATION[lo],SHEEN_NORMALIZATION[hi],fract(q));
}
fn sheen_energy(roughness:f32,cosine:f32)->f32 {
  let col = (sqrt(saturate(cosine) + .001) - sqrt(.001)) * (15. / (sqrt(1.001) - sqrt(.001)));
  let q = vec2f(clamp(col, 0., 15.), sheen_row(roughness));
  let p=vec2u(floor(q));let hi=min(p+vec2u(1u),vec2u(15u));let f=fract(q);
  return mix(mix(SHEEN_ENERGY[p.y*16u+p.x],SHEEN_ENERGY[p.y*16u+hi.x],f.x),
             mix(SHEEN_ENERGY[hi.y*16u+p.x],SHEEN_ENERGY[hi.y*16u+hi.x],f.x),f.y);
}
// Native dielectric fabric uses Zeltner, Burley & Chiang (2022),
// Practical Multiple-Scattering Sheen Using Linearly Transformed Cosines.
// The fitted transform by cosine (across) and roughness (down) that Cycles
// looks up (sheen_ltc in scene/shader.tables, Apache-2.0). First the scale and
// the shear of each entry, then the reflected shares two at a time.
// Curves through it are up to a tenth off where a fold faces the eye.
const FIBER_SHAPE = array<u32,1024>(
  1311184u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
  0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
  4289987196u, 4282516026u, 4278453735u, 4279110981u, 4242475006u, 4289797792u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
  0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
  4264362615u, 4290314861u, 4290773976u, 4286711042u, 4280616530u, 4271179445u, 4278978484u, 4260825176u, 4272360080u, 4262861568u, 4262137949u, 4264302684u, 4267578246u, 4250473786u, 0u, 0u,
  0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
  4189520883u, 4279698641u, 4289922319u, 4290643261u, 4288546221u, 4283237995u, 4277077793u, 4270917620u, 4267182214u, 4258662941u, 4259777773u, 4257680849u, 4251323804u, 4253159464u, 4244443605u, 4232450983u,
  4239922334u, 4232647338u, 4229112755u, 4229635317u, 4208138299u, 4225702369u, 4221052606u, 4230033696u, 4217451000u, 4251532102u, 4239341867u, 0u, 0u, 0u, 0u, 0u,
  4065854789u, 4235462296u, 4279568212u, 4285925249u, 4287432606u, 4286384095u, 4283762753u, 4280420599u, 4276357619u, 4271377164u, 4266396755u, 4260826511u, 4257942968u, 4251127712u, 4246933803u, 4241232266u,
  4237759379u, 4234810203u, 4226487960u, 4227406080u, 4223146666u, 4220328267u, 4220591866u, 4227869243u, 4224067455u, 4230361774u, 4226298133u, 4240914023u, 4226364732u, 4259133034u, 4231016190u, 4286528389u,
  3951232643u, 4175759437u, 4267641306u, 4274981547u, 4282452756u, 4284091253u, 4283567067u, 4281732206u, 4277931250u, 4274589176u, 4269936340u, 4264431591u, 4259844255u, 4255060305u, 4246934335u, 4242346857u,
  4236710988u, 4227405139u, 4223670043u, 4224194321u, 4220000631u, 4222688000u, 4214823932u, 4210564747u, 4211679358u, 4218102544u, 4207158415u, 4217578835u, 4212008321u, 4218235603u, 4238683837u, 2699672u,
  3905554368u, 4104456670u, 4234873919u, 4263710201u, 4272361247u, 4275572726u, 4276424854u, 4275704105u, 4273082794u, 4271116886u, 4265874162u, 4260303785u, 4253684841u, 4249556316u, 4244248183u, 4239005436u,
  4232976228u, 4224784562u, 4220000692u, 4217510565u, 4215217081u, 4212792645u, 4212661915u, 4210827177u, 4207550979u, 4200866388u, 4212073682u, 4215744296u, 4208404472u, 4227607854u, 4244188551u, 4288950133u,
  3907520782u, 4062907261u, 4188475001u, 4243067123u, 4259910354u, 4266333229u, 4269086012u, 4269676055u, 4269217474u, 4267382615u, 4264761327u, 4261222515u, 4256438569u, 4251130319u, 4247001737u, 4240972562u,
  4234353604u, 4226948312u, 4216987069u, 4212530780u, 4208533273u, 4195229746u, 4199752073u, 4195230321u, 4201128932u, 4187432197u, 4191692538u, 4193658984u, 4205259421u, 4219022568u, 4238421926u, 4206741u,
  3918531206u, 4012903758u, 4121170095u, 4207678377u, 4242740754u, 4254930901u, 4260174126u, 4262795840u, 4263648034u, 4263058383u, 4261682297u, 4259192079u, 4256308649u, 4252376620u, 4248051373u, 4242939702u,
  4238352343u, 4233306291u, 4227670359u, 4220789346u, 4215415571u, 4210566132u, 4197328162u, 4191954437u, 4187825949u, 4189661272u, 4190972386u, 4198443852u, 4202442071u, 4210700081u, 4236783966u, 2241235u,
  3921415241u, 3972796243u, 4071756528u, 4160165429u, 4215544047u, 4237695758u, 4248050850u, 4252835293u, 4255129308u, 4256112570u, 4255719541u, 4254540063u, 4252246448u, 4249821784u, 4246807283u, 4242875289u,
  4238877722u, 4234683591u, 4229571945u, 4226033162u, 4221707962u, 4216268671u, 4211615875u, 4205848965u, 4202113692u, 4200999817u, 4196412649u, 4196413028u, 4204736501u, 4212142567u, 4229575604u, 537958u,
  3915189837u, 3946451335u, 4035777920u, 4106492103u, 4171570076u, 4211613180u, 4229636063u, 4238745931u, 4243202665u, 4245824362u, 4246742082u, 4247004423u, 4245956016u, 4244514384u, 4242482939u, 4239992731u,
  4236453947u, 4233570504u, 4229572960u, 4226296342u, 4221577946u, 4217252772u, 4213976172u, 4210830652u, 4207554094u, 4206112559u, 4207685636u, 4206375274u, 4210897587u, 4214174870u, 4231476786u, 473156u,
  3909488761u, 3931575305u, 4002224160u, 4061862755u, 4119666239u, 4173340885u, 4203553513u, 4219348112u, 4227868121u, 4232783597u, 4235732956u, 4237240500u, 4238027136u, 4237634090u, 4236716762u, 4235209583u,
  4233178134u, 4230818985u, 4227607892u, 4224921067u, 4221316778u, 4218367828u, 4214632508u, 4213518584u, 4210045432u, 4209062627u, 4208800703u, 4211487929u, 4214699504u, 4222301986u, 4234623273u, 277221u,
  3909423822u, 3923580626u, 3976338142u, 4027457049u, 4077527305u, 4125041574u, 4168623579u, 4193724333u, 4208208159u, 4216859214u, 4221971285u, 4225313849u, 4227018002u, 4228132309u, 4228329102u, 4227673915u,
  4226822116u, 4225708165u, 4224004383u, 4221841862u, 4219482723u, 4217778979u, 4214895586u, 4212864166u, 4211029387u, 4209915521u, 4210177908u, 4211751021u, 4216666487u, 4224465578u, 4237900872u, 4294917600u,
  3912701298u, 3919190471u, 3957661103u, 4002488576u, 4045874169u, 4085327503u, 4124780748u, 4160498361u, 4181666905u, 4195823013u, 4204408516u, 4210110394u, 4213977237u, 4216271203u, 4218171938u, 4218499804u,
  4219155340u, 4219024437u, 4218172640u, 4217517444u, 4216469036u, 4214961888u, 4213585824u, 4212734038u, 4212275489u, 4211292675u, 4211555065u, 4214176748u, 4218174734u, 4226301486u, 4237442982u, 4294918398u,
  3917682803u, 3916373187u, 3946389687u, 3984466959u, 4021430024u, 4055312807u, 4087360499u, 4119145954u, 4148506510u, 4168560891u, 4182454830u, 4192023351u, 4198380578u, 4202640633u, 4205852097u, 4208408190u,
  4209653558u, 4210243559u, 4210309270u, 4210899264u, 4211489260u, 4211489435u, 4211030863u, 4211162121u, 4210769105u, 4210900389u, 4212801152u, 4215488363u, 4220600431u, 4228006275u, 4241638080u, 4294525960u,
  3923188648u, 3917029346u, 3940361197u, 3972409171u, 4003867208u, 4033817836u, 4061409076u, 4087427385u, 4113445603u, 4135793759u, 4156175782u, 4169414341u, 4179638208u, 4186650788u, 4191435124u, 4196481594u,
  4199693044u, 4200217506u, 4202576981u, 4204477700u, 4205657524u, 4205985375u, 4207820562u, 4208410568u, 4209655942u, 4211097928u, 4213391899u, 4216865528u, 4221191136u, 4229907677u, 4241442279u, 83735u,
  3928825581u, 3920503588u, 3938985819u, 3965201091u, 3991940529u, 4018679898u, 4042994347u, 4065211569u, 4086052467u, 4105648116u, 4124391746u, 4141693547u, 4157750133u, 4168236134u, 4174134588u, 4181736971u,
  4187307723u, 4191698821u, 4193992755u, 4195827932u, 4198973834u, 4200481331u, 4202971875u, 4206052249u, 4207297603u, 4210771210u, 4212278725u, 4216669834u, 4222764899u, 4231088187u, 4246489400u, 281153u,
  3935773255u, 3927123618u, 3940756208u, 3962580577u, 3985977685u, 4009112563u, 4030543427u, 4050270283u, 4068293133u, 4085595045u, 4101848320u, 4116659766u, 4130488135u, 4144382013u, 4156768546u, 4164436466u,
  4171514548u, 4177085296u, 4182524963u, 4187243728u, 4192683394u, 4195436069u, 4199368403u, 4202383228u, 4205070368u, 4207823047u, 4212803969u, 4216801840u, 4224273147u, 4234038216u, 4248128663u, 347533u,
  3944818131u, 3935578696u, 3945606828u, 3963433504u, 3983815956u, 4003608487u, 4022745587u, 4041030658u, 4057087435u, 4072357735u, 4086513872u, 4099817999u, 4112335661u, 4124918828u, 4136256792u, 4145038829u,
  4153624244u, 4163782514u, 4168632352u, 4175579340u, 4182985082u, 4188162587u, 4193209022u, 4197796704u, 4201335801u, 4206447776u, 4211887428u, 4217130469u, 4224863892u, 4233711417u, 4248915950u, 282825u,
  3955698071u, 3946262051u, 3953144463u, 3967956488u, 3985258743u, 4003150729u, 4020059589u, 4036050884u, 4050862479u, 4064887600u, 4077667485u, 4089660900u, 4100802313u, 4111288337u, 4121643267u, 4130884064u,
  4139403948u, 4148644715u, 4155264028u, 4162800839u, 4172107123u, 4179185171u, 4186066607u, 4192685901u, 4198125538u, 4203892851u, 4208021749u, 4216934809u, 4225913399u, 4234891956u, 4250227535u, 4294923272u,
  3968150930u, 3958714911u, 3963958946u, 3976870441u, 3991420176u, 4006559629u, 4021830080u, 4035855276u, 4049814891u, 4062332663u, 4073867359u, 4084353440u, 4094708424u, 4104211411u, 4113255623u, 4122168742u,
  4130754168u, 4138684215u, 4146417643u, 4153692308u, 4161098041u, 4168896989u, 4176237173u, 4183708428u, 4191441823u, 4197798947u, 4205663403u, 4214510905u, 4224800191u, 4235089455u, 4250490527u, 87879u,
  3982569922u, 3974182488u, 3978115813u, 3988799082u, 4001382730u, 4014818242u, 4028384742u, 4040640446u, 4052699490u, 4063644375u, 4074589225u, 4083895637u, 4093398639u, 4102246257u, 4110438496u, 4118827326u,
  4126364172u, 4134490827u, 4141765503u, 4149236776u, 4156249291u, 4163261801u, 4170274300u, 4177417859u, 4185347863u, 4192688015u, 4201207828u, 4210055308u, 4221720851u, 4234566028u, 4251671031u, 154197u,
  3999413792u, 3992402622u, 3995549515u, 4004528839u, 4015474083u, 4027009034u, 4038412825u, 4049619940u, 4059843954u, 4070133460u, 4079636494u, 4088025382u, 4096807464u, 4104278805u, 4112077804u, 4119811255u,
  4126496120u, 4133836332u, 4140914390u, 4148254583u, 4154939411u, 4161755303u, 4168767798u, 4175714755u, 4183185990u, 4191378110u, 4199897916u, 4209335217u, 4219952167u, 4232731794u, 4250361093u, 89438u,
  4019337911u, 4013702982u, 4016260038u, 4024059701u, 4033563134u, 4043459668u, 4052897359u, 4062466053u, 4071510398u, 4080358091u, 4088353778u, 4096480501u, 4103427559u, 4110833341u, 4117714819u, 4124465210u,
  4131346658u, 4137638280u, 4144257569u, 4150942385u, 4157365055u, 4164443065u, 4170996798u, 4177812668u, 4185087285u, 4193279394u, 4201537044u, 4210646662u, 4221263596u, 4233912149u, 4251541430u, 155682u,
  4042604397u, 4038214623u, 4040640585u, 4047063965u, 4054863436u, 4063318153u, 4071445101u, 4079309836u, 4086781299u, 4094449319u, 4101461945u, 4108146862u, 4114635142u, 4120664655u, 4127021825u, 4132723629u,
  4139015235u, 4145241300u, 4151336279u, 4157169119u, 4163329626u, 4169293519u, 4176043835u, 4182663083u, 4189937679u, 4197081218u, 4205469920u, 4214776126u, 4225065369u, 4237844983u, 4254949960u, 156340u,
  4069671984u, 4066461813u, 4068756661u, 4073869286u, 4080095864u, 4086977687u, 4093597282u, 4100020205u, 4106180927u, 4111948385u, 4118240091u, 4123810871u, 4129447167u, 4134755766u, 4139998815u, 4145176309u,
  4150484859u, 4155596798u, 4161233006u, 4166607080u, 4172177755u, 4177682883u, 4183777823u, 4189938304u, 4196819674u, 4203701047u, 4211041170u, 4219626468u, 4229719091u, 4242236528u, 4257703117u, 156956u,
  4100081887u, 4098116846u, 4099821819u, 4103951368u, 4108932724u, 4114176115u, 4119484962u, 4124334997u, 4129447118u, 4134100443u, 4138688199u, 4143079317u, 4147535947u, 4152058094u, 4156449163u, 4160774673u,
  4165165707u, 4169687804u, 4174472036u, 4179256257u, 4184237084u, 4189348984u, 4194919622u, 4200293655u, 4206257518u, 4212614594u, 4219823621u, 4227360337u, 4236535436u, 4247152349u, 4261635859u, 223065u,
  4134358366u, 4133048625u, 4134425864u, 4137506788u, 4141111855u, 4144978966u, 4148780454u, 4152516345u, 4156186652u, 4159660315u, 4163133941u, 4166673070u, 4170081109u, 4173554662u, 4176897134u, 4180370667u,
  4184040790u, 4187645378u, 4191577624u, 4195378802u, 4199507647u, 4203702033u, 4208158557u, 4213139358u, 4218316760u, 4224018433u, 4229916746u, 4236798088u, 4244531401u, 4253509899u, 4265634105u, 92525u,
  4171452836u, 4170798392u, 4171782349u, 4173814658u, 4176240044u, 4178796401u, 4181418218u, 4183974439u, 4186465075u, 4188955669u, 4191380701u, 4193740175u, 4196099622u, 4198786722u, 4201277212u, 4203833229u,
  4206323701u, 4209141836u, 4211828897u, 4214974696u, 4218120496u, 4221331827u, 4224805305u, 4228671988u, 4232735263u, 4237257295u, 4242107001u, 4247612070u, 4253641443u, 4261178122u, 4270746436u, 27503u,
  4211168667u, 4210907379u, 4211432530u, 4212612821u, 4214055133u, 4215497349u, 4217005024u, 4218578176u, 4220085759u, 4221527765u, 4222969743u, 4224477224u, 4226050230u, 4227557678u, 4229130660u, 4230769167u,
  4232407640u, 4234242725u, 4236077812u, 4238109489u, 4240141190u, 4242566043u, 4244925397u, 4247546888u, 4250430505u, 4253314142u, 4256722051u, 4260588717u, 4265176268u, 4270419172u, 4277562649u, 93500u,
  4252653892u, 4252458083u, 4252721030u, 4253180387u, 4253836224u, 4254426455u, 4255082142u, 4255606702u, 4256327835u, 4257048914u, 4257704437u, 4258228879u, 4258884362u, 4259670911u, 4260391905u, 4261112891u,
  4261964935u, 4262816976u, 4263734546u, 4264783178u, 4265897340u, 4267011494u, 4268125670u, 4269436423u, 4270943776u, 4272647732u, 4274548307u, 4276579951u, 4278873759u, 4281822901u, 4285689554u, 93937u,
  23711u, 4294926210u, 25200u, 4294927521u, 4294927967u, 26577u, 26889u, 4294928908u, 4294929122u, 4294929303u, 4294863919u, 4294929590u, 27942u, 28050u, 28139u, 28222u,
  4294864508u, 4294930110u, 4294930154u, 4294930217u, 28506u, 94093u, 94138u, 94159u, 94196u, 94223u, 159784u, 94265u, 159813u, 159861u, 225427u, 94357u,
);
const FIBER_SHARE = array<u32,512>(
  1u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
  3084019u, 65541u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
  419521386u, 6423231u, 524314u, 131076u, 65537u, 65537u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
  1281068464u, 157949464u, 12386948u, 1966146u, 589839u, 262151u, 131075u, 65537u, 65537u, 65537u, 1u, 0u, 0u, 0u, 0u, 0u,
  1846780410u, 560086995u, 104402721u, 18612867u, 4522115u, 1703977u, 786448u, 393225u, 262149u, 196611u, 65538u, 65537u, 65537u, 65537u, 65537u, 65537u,
  2181737362u, 956258369u, 316744204u, 86182374u, 24511140u, 8454356u, 3407952u, 1703975u, 917524u, 589836u, 393224u, 327685u, 196612u, 131075u, 65538u, 65537u,
  2378870793u, 1271884049u, 578237550u, 220534166u, 79955934u, 30343910u, 13041962u, 6226059u, 3342403u, 1966119u, 1310744u, 851984u, 589835u, 458760u, 327685u, 262148u,
  2502406620u, 1516926198u, 830751779u, 403317490u, 179638304u, 79234847u, 37094201u, 18088332u, 9765063u, 5570673u, 3407937u, 2228267u, 1441821u, 1048595u, 786446u, 589835u,
  2581312171u, 1709473192u, 1060131158u, 599732248u, 314382890u, 160959858u, 82249440u, 42795909u, 23724512u, 13828368u, 8323234u, 5439591u, 3539011u, 2555949u, 1835039u, 1310744u,
  2640294616u, 1860600897u, 1260674081u, 794180638u, 470754458u, 269227333u, 151981057u, 86574803u, 49808355u, 29360710u, 17891676u, 11600091u, 7667856u, 5308513u, 3735618u, 2621488u,
  2682499786u, 1985448365u, 1427399957u, 975914745u, 632958710u, 396107243u, 242225787u, 148638547u, 90769135u, 56230973u, 35717802u, 22938036u, 15270172u, 10354877u, 7274627u, 5308509u,
  2715071129u, 2088013260u, 1576561773u, 1140281408u, 790378699u, 531703491u, 349968862u, 227217636u, 147262194u, 95422232u, 62522528u, 41616143u, 28049931u, 18940254u, 13172977u, 9633965u,
  2737877575u, 2172883344u, 1702785769u, 1288525989u, 939409884u, 668675952u, 468197751u, 322508593u, 219549666u, 148507328u, 101189445u, 68879611u, 47907692u, 32899678u, 23003555u, 16777515u,
  2761536010u, 2246874180u, 1808824450u, 1417961422u, 1081821768u, 805844959u, 588654866u, 425139659u, 302781799u, 214372154u, 151325365u, 106760093u, 75760982u, 53412816u, 37880497u, 27394547u,
  2777854455u, 2307495621u, 1905884478u, 1539466883u, 1215320490u, 936853441u, 711143615u, 532423875u, 396827505u, 292557915u, 213061343u, 154929884u, 113838062u, 82052546u, 59507756u, 43123466u,
  2795024812u, 2363857133u, 1993507219u, 1648978991u, 1335318641u, 1062815503u, 833239077u, 644295635u, 497230252u, 378083802u, 286331801u, 214765249u, 160828179u, 119932999u, 88933931u, 65340571u,
  2807607704u, 2415041285u, 2071037279u, 1747480999u, 1449746199u, 1182289453u, 950746931u, 759247580u, 599074877u, 471932855u, 367663309u, 283579205u, 218238693u, 167578479u, 127535287u, 94832273u,
  2825302424u, 2463145197u, 2142865693u, 1838708372u, 1553884353u, 1295668383u, 1067337277u, 873216384u, 709177074u, 570435059u, 455417430u, 361502767u, 286659378u, 225054494u, 174394322u, 133105956u,
  2838868444u, 2504761022u, 2206501969u, 1923447542u, 1651665497u, 1402559188u, 1176915137u, 984236064u, 814953856u, 673131582u, 549921856u, 447225235u, 362289163u, 291443550u, 232722306u, 181406802u,
  2855252548u, 2542968938u, 2269089594u, 2000453426u, 1745448828u, 1505976510u, 1286886156u, 1092241058u, 922303470u, 776745614u, 647309883u, 537404208u, 445193520u, 366221357u, 299307956u, 240062480u,
  2870391451u, 2584519184u, 2324861494u, 2075165476u, 1834185864u, 1602250328u, 1390172438u, 1198869742u, 1031553615u, 883439856u, 748892291u, 633874712u, 535569075u, 449191235u, 375003247u, 308352095u,
  2891428652u, 2623054797u, 2381616388u, 2147190542u, 1916565787u, 1695640502u, 1491885803u, 1305367338u, 1138051212u, 988561198u, 851982013u, 735588147u, 632629393u, 540877528u, 458235302u, 386734370u,
  2912334808u, 2660869544u, 2435684306u, 2215676561u, 1998683500u, 1786605779u, 1587963028u, 1407867166u, 1240616622u, 1093158249u, 957824256u, 837105004u, 732180130u, 636627116u, 550904650u, 473112177u,
  2933634245u, 2699405164u, 2490407599u, 2280295953u, 2074706359u, 1874556290u, 1682467268u, 1505779429u, 1343706341u, 1197362075u, 1064977211u, 943274939u, 835990757u, 737029835u, 648685891u, 567288898u,
  2957620659u, 2736630096u, 2540150072u, 2342556038u, 2146993576u, 1954380337u, 1770286843u, 1599693931u, 1444764333u, 1300320709u, 1168198016u, 1049117195u, 939670337u, 842282248u, 752365426u, 669526624u,
  2983311099u, 2775296860u, 2589237190u, 2401342673u, 2211678592u, 2032959111u, 1858237425u, 1692625332u, 1540710481u, 1401509805u, 1271615382u, 1154893893u, 1046954391u, 947665754u, 859780550u, 776941745u,
  3009460276u, 2811866416u, 2636227156u, 2457901049u, 2280820037u, 2104591014u, 1938520166u, 1780313784u, 1633707429u, 1500208465u, 1375753631u, 1261719187u, 1155483644u, 1058357749u, 969817198u, 888813407u,
  3040393652u, 2852630351u, 2683479278u, 2515245812u, 2343932118u, 2177730211u, 2017950965u, 1865708456u, 1724410609u, 1595433713u, 1475500924u, 1365726344u, 1265913434u, 1171015814u, 1082540835u, 1003568668u,
  3068771113u, 2891297137u, 2729158514u, 2567347676u, 2405405736u, 2244053658u, 2093973791u, 1948612716u, 1812951023u, 1688168498u, 1572823331u, 1466325623u, 1370379389u, 1281707767u, 1196837318u, 1118323945u,
  3098590412u, 2929308543u, 2772937197u, 2620563647u, 2462881672u, 2310377004u, 2163574087u, 2024701121u, 1897559250u, 1777495395u, 1669949069u, 1567907933u, 1474845364u, 1389188431u, 1310937202u, 1236159451u,
  3126902350u, 2967057787u, 2816322677u, 2666767204u, 2520160898u, 2372047320u, 2232125729u, 2099347722u, 1977579894u, 1864135285u, 1761176567u, 1664509440u, 1580753063u, 1499421636u, 1423529713u, 1353274032u,
  3157966830u, 3004479352u, 2861412051u, 2714936894u, 2570493326u, 2431161614u, 2296155363u, 2171569421u, 2056224237u, 1949988704u, 1848733996u, 1760521096u, 1678009956u, 1603822007u, 1532255615u, 1468291414u,
);
fn fiber_entry(at:vec2u) -> vec3f {
  let i = at.y*32u + at.x;
  let share = unpack2x16unorm(FIBER_SHARE[i >> 1u]);
  return vec3f(unpack2x16snorm(FIBER_SHAPE[i]), select(share.x, share.y, (i & 1u) == 1u));
}
// Cache the view-dependent inverse transform and directional reflectance
// once per hit. Keep the existing minimum width for smooth fabric.
fn microfiber(mu:f32, roughness:f32, amount:f32) -> vec3f {
  let x = saturate(mu);
  let q = vec2f(x, clamp(roughness, .07, 1.)) * 31.;
  let p = min(vec2u(q), vec2u(30u));
  let f = q - vec2f(p);
  let fit = mix(mix(fiber_entry(p), fiber_entry(p + vec2u(1u,0u)), f.x),
                mix(fiber_entry(p + vec2u(0u,1u)), fiber_entry(p + vec2u(1u,1u)), f.x), f.y);
  // The shear times the unit tangent toward the eye, which is this much shorter.
  return vec3f(fit.x, fit.y / max(sqrt(max(1. - x*x, 0.)), 1e-3), amount * fit.z);
}

// Transform a cosine density including its solid angle Jacobian. z is
// unchanged by the inverse transform, giving four powers of its length.
fn microfiber_pdf(f:vec4f, n:vec3f, v:vec3f, l:vec3f) -> f32 {
  let nl = dot(n,l);
  let tangent = v - n*dot(n,v);
  let xy = f.x*(l - n*nl) + (f.y*nl)*tangent;
  let scale = f.x / (dot(xy,xy) + nl*nl);
  return (max(nl, 0.) / PI) * scale * scale;
}

fn microfiber_dir(f:vec4f, n:vec3f, v:vec3f, u:vec2f) -> vec3f {
  let d = cosine_dir(n,u);
  let tangent = v - n*dot(n,v);
  return normalize(d + dot(n,d)*((f.x-1.)*n - f.y*tangent));
}

// Microfiber is a directional mixture. Reserve the reflected fraction
// once for the entire substrate, including a correlated mirror return.
// The two-sided Charlie normalization is for a diffuse substrate only.
fn sheen_layer_weight(m:Material,nv:f32,nl:f32)->f32 {
  if(!cap_on(2048u) || m.layers.x<=0.){return 1.;}
  let fit = fabric_fit(m);
  if (fit.w == 1.) { return 1. - fit.z; }
  let q=sheen_row(m.maps.w);let index=u32(floor(q));let hi=min(index+1u,15u);
  let color = fabric_tint(m);
  let strength=m.layers.x*clamp(max(color.x,max(color.y,color.z)),0.,1.);
  let average=strength*mix(SHEEN_ENERGY_AVG[index],SHEEN_ENERGY_AVG[hi],fract(q))/sheen_normalization(m.maps.w);
  let incoming=clamp(strength*sheen_energy(m.maps.w,nl)/sheen_normalization(m.maps.w),0.,1.);
  let outgoing=clamp(strength*sheen_energy(m.maps.w,nv)/sheen_normalization(m.maps.w),0.,1.);
  let charlie = (1.-incoming)*(1.-outgoing)/max(1.-average,1e-6);
  if (fit.w == 0.) { return charlie; }
  return (1. - fit.w)*charlie + (fit.w - fit.z);
}

fn sheen_exit_energy(m:Material, nv:f32) -> f32 {
  let fit = fabric_fit(m);
  if (fit.w == 1.) { return fit.z; }
  let color = fabric_tint(m);
  let tint = max(color.x, max(color.y, color.z));
  let charlie = saturate(m.layers.x*tint*sheen_energy(m.maps.w,nv)/sheen_normalization(m.maps.w));
  return (1. - fit.w)*charlie + fit.z;
}

// Only the first GGX reflection is traced by metal photons. The coating,
// diffuse substrate, sheen and recovered multiple scattering still need
// both ordinary light sampling and the matching BSDF-hit estimate.
var<private> photon_lighting: bool = false;
// The share of lamp light through glass and mirrors that photons leave to this
// path: what the last matte surface does with it beyond scattering it evenly.
var<private> photon_owed: vec3f = vec3f(1.);

// What reflects between the facets of a rough metal before it leaves, in shares
// of what leaves at once. Like Cycles, let it follow the one reflection: spread
// evenly instead it veils whatever is seen from low down.
// escape: how much of the light seen from this angle leaves at once, and from all.
fn recovered(m: Material, escape: f32, average: f32) -> vec3f {
  let favg = m.base.xyz + (vec3f(1.) - m.base.xyz) / 21.;
  return favg * average / max(vec3f(1.) - favg * (1. - average), vec3f(1e-6)) * (1. / max(escape, 1e-3) - 1.);
}
fn recovered_evenly(m: Material, nv: f32) -> vec3f { return recovered_at(m, m.spec.x, nv); }
fn recovered_at(m: Material, rough: f32, nv: f32) -> vec3f {
  let q = clamp(rough, 0., 1.) * 31.;
  let index = u32(floor(q));
  return recovered(m, ggx_energy(rough, nv), mix(GGX_ENERGY_AVG[index], GGX_ENERGY_AVG[min(index + 1u, 31u)], fract(q)));
}
fn metal_fresnel(m: Material, vh: f32) -> vec3f {
  return m.base.w * (m.base.xyz + (vec3f(1.) - m.base.xyz) * pow(1. - saturate(vh), 5.));
}

// The single bare GGX lobe uses one distribution for both estimates.
// At near-mirror roughness, 1 - cos² loses the slope to rounding. Evaluate
// sin² from the cross product instead. Return BSDF times cosine and PDF.
fn polished_response(m: Material, n: vec3f, v: vec3f, l: vec3f) -> vec4f {
  let nl = dot(n, l);
  let nv = dot(n, v);
  if (nl <= 0. || nv <= 0.) { return vec4f(0.); }
  let h = safe_normalize(v + l);
  let a = m.spec.x * m.spec.x;
  let tangent = cross(n, h);
  let d = dot(n, h) * a;
  let denom = d * d + dot(tangent, tangent);
  let ndf_factor = a * a / (4. * PI * nv * denom * denom);
  var f = thin_film(m, max(dot(v, h), 0.)) * (ndf_factor * smith_g2(nv, nl, a));
  if (m.layers.y <= 0.) {
    f += metal_fresnel(m, dot(v, h)) * recovered_evenly(m, nv) * (ndf_factor * smith_g2(nv, nl, a));
  }
  return vec4f(f, ndf_factor * smith_g1(nv, a)) * sampling_lobes.y;
}

// Thin-film interference integrates polarized Airy reflectance over the
// visible spectrum. RGB metals infer a complex IOR
// from F0 and the existing Schlick grazing reflectance. This is not measured
// optical data, but preserves interface energy, phase and spectral bandwidth
// instead of multiplying RGB by a cosine.
// Rec.709 quadrature weights: Wyman et al., JCGT 2(2), 2013 analytic CIE fits.
const FILM_RESPONSE = array<vec3f,20>(
  vec3f(-0.000785372, 0.000024754, 0.004430319),
  vec3f(0.008359184, -0.006727168, 0.044917621),
  vec3f(0.027950585, -0.036934153, 0.303418314),
  vec3f(0.027306534, -0.038623185, 0.388818358),
  vec3f(-0.025350407, 0.007193522, 0.279132034),
  vec3f(-0.071348804, 0.076281823, 0.092398008),
  vec3f(-0.124250028, 0.182756270, 0.013058868),
  vec3f(-0.131489187, 0.290440893, -0.025214430),
  vec3f(-0.019964978, 0.284182402, -0.034767330),
  vec3f(0.163316562, 0.203133470, -0.030655314),
  vec3f(0.334370610, 0.086687405, -0.020228530),
  vec3f(0.386906991, -0.006059439, -0.009520296),
  vec3f(0.269381002, -0.027796940, -0.003544440),
  vec3f(0.117376535, -0.013459821, -0.001368065),
  vec3f(0.032273448, -0.002069502, -0.000589651),
  vec3f(0.005448043, 0.000541457, -0.000216115),
  vec3f(0.000498633, 0.000334740, -0.000057101),
  vec3f(0.000006038, 0.000080239, -0.000010662),
  vec3f(-0.000004679, 0.000011974, -0.000001442),
  vec3f(-0.000000710, 0.000001258, -0.000000146),
);

fn conductor_fresnel(c:f32,n:vec3f,k:vec3f)->vec3f {
  let c2=c*c;let s2=1.-c2;
  let t=n*n-k*k-s2;
  let ab=sqrt(t*t+4.*n*n*k*k);
  let ar=sqrt(max(vec3f(0.),0.5*(ab+t)));
  let t1=ab+c2;let t2=2.*c*ar;
  let rs=(t1-t2)/max(t1+t2,vec3f(1e-8));
  let t3=c2*ab+s2*s2;let t4=t2*s2;
  return 0.5*rs*(vec3f(1.)+(t3-t4)/max(t3+t4,vec3f(1e-8)));
}
fn film_airy(r1:f32,re:vec3f,im:vec3f,phase:f32)->vec3f {
  let x=re*cos(phase)-im*sin(phase);
  let y=re*sin(phase)+im*cos(phase);
  return ((r1+x)*(r1+x)+y*y)/max((1.+r1*x)*(1.+r1*x)+r1*r1*y*y,vec3f(1e-8));
}
fn thin_film(m:Material,cosv:f32)->vec3f {
  let F=fresnel_base(m,cosv);let nm=m.layers.y;
  if(!cap_on(64u) || nm<=0.){return F;}
  let f0=clamp(fresnel_base(m,1.),vec3f(1e-5),vec3f(0.9999));
  let root=sqrt(f0);
  var eta=(vec3f(1.)+root)/(vec3f(1.)-root);
  var extinction=vec3f(0.);
  if(opaque_metallic(m)>0.5){
    // RGB F0 alone has no unique complex IOR. Preserve its Schlick reflectance
    // at 82 degrees as the second constraint, solving exact conductor Fresnel.
    // This defines phase shifts without introducing a new material parameter.
    var lo=(vec3f(1.)-root)/(vec3f(1.)+root);var hi=eta;
    let grazing=schlick(f0,1./7.);
    for(var j=0u;j<12u;j++){
      let n=0.5*(lo+hi);
      let k=sqrt(max(vec3f(0.),(f0*(n+1.)*(n+1.)-(n-1.)*(n-1.))/(1.-f0)));
      let value=conductor_fresnel(1./7.,n,k);
      lo=select(lo,n,value>grazing);hi=select(n,hi,value>grazing);
    }
    eta=0.5*(lo+hi);
    extinction=sqrt(max(vec3f(0.),(f0*(eta+1.)*(eta+1.)-(eta-1.)*(eta-1.))/(1.-f0)));
  }
  let c1=max(cosv,1e-5);let sin2=1.-c1*c1;let nf=max(m.policy.z,1.0001);
  let c2=sqrt(max(0.,1.-sin2/(nf*nf)));
  // Complex Snell law: q = sqrt((n+ik)^2 - sin(theta)^2).
  let nr=eta*eta-extinction*extinction;let ni=2.*eta*extinction;
  let t=nr-sin2;let mag=sqrt(t*t+ni*ni);
  let qr=sqrt(max(vec3f(0.),0.5*(mag+t)));
  let qi=sqrt(max(vec3f(0.),0.5*(mag-t)));
  // s-polarized reflection at film/substrate.
  let ar=vec3f(nf*c2)-qr;let ai=-qi;let br=vec3f(nf*c2)+qr;let bi=qi;
  let sd=max(br*br+bi*bi,vec3f(1e-8));
  let sr=(ar*br+ai*bi)/sd;let si=(ai*br-ar*bi)/sd;
  // p-polarized reflection, multiplied through by the complex bulk IOR.
  let pr=nr*c2-nf*qr;let pi=ni*c2-nf*qi;
  let dr=nr*c2+nf*qr;let di=ni*c2+nf*qi;
  let pd=max(dr*dr+di*di,vec3f(1e-8));
  let tr=(pr*dr+pi*di)/pd;let ti=(pi*dr-pr*di)/pd;
  let rs=(c1-nf*c2)/(c1+nf*c2);let rp=(nf*c1-c2)/(nf*c1+c2);
  let bare=0.5*(film_airy(rs,sr,si,0.)+film_airy(rp,tr,ti,0.));
  var result=vec3f(0.);
  for(var i=0u;i<20u;i++){
    let wavelength=390.+20.*f32(i);let phase=4.*PI*nf*nm*c2/wavelength;
    let reflectance=0.5*(film_airy(rs,sr,si,phase)+film_airy(rp,tr,ti,phase));
    result+=FILM_RESPONSE[i]*reflectance;
  }
  return mix(F,clamp(result*F/max(bare,vec3f(1e-6)),vec3f(0.),vec3f(1.)),clamp(shading.sheen.w,0.,1.));
}

fn sheen(m: Material, n: vec3f, v: vec3f, l: vec3f, nh: f32, nl: f32, nv: f32) -> vec3f {
  if (!cap_on(2048u) || m.layers.x <= 0.0) { return vec3f(0.0); }
  let fit = fabric_fit(m);
  var fiber = vec3f(0.);
  if (fit.z > 0.) {
    fiber = vec3f(fit.z * microfiber_pdf(fit, n, v, l));
  }
  if (fit.w == 1.) { return fiber; }
  // Charlie distribution with soft visibility for the remaining share.
  let r = max(m.maps.w, 0.07);
  let inv = 1.0 / r;
  let s2 = max(1.0 - nh * nh, 0.0);
  let d = (2.0 + inv) * pow(s2, inv * 0.5) / (2.0 * PI);
  let vis = 1.0 / (4.0 * (nl + nv - nl * nv));
  let charlie = fabric_tint(m) * (m.layers.x * d * vis * nl / sheen_normalization(m.maps.w));
  if (fit.w == 0.) { return charlie; }
  return fiber + (1. - fit.w)*charlie;
}

// The normal of a rounded surface before its bumps, and before it is turned to
// face the eye: shading.level, zero where nothing is bent. A bent normal alone
// would let a lamp behind the surface light it, as a bright rim on everything
// rounded. So light has to come from in front of both, and what falls on matte
// bumps at a grazing angle fades out instead of stopping at a hard edge: Conty
// Estevez, Lecocq and Stein, "A Microfacet-Based Shadowing Function to Solve the
// Bump Terminator Problem" (2019), as Cycles has it in bump_shadowing_term().
fn packed_level(n: vec3f) -> u32 { return pack2x16snorm(oct_encode(n)) ^ 0x80008000u; }
fn level_normal() -> vec3f { return oct_decode(unpack2x16snorm(shading.level ^ 0x80008000u)); }
// A direction the mirror layer itself chose is kept, there as here.
var<private> own_mirror: bool = false;
fn before_level(n: vec3f, l: vec3f) -> f32 {
  if (shading.level == 0u || own_mirror) { return 1.; }
  let s = level_normal();
  return select(1., 0., dot(s, l) * dot(s, n) * dot(n, l) < 0.);
}
fn bump_falloff(n: vec3f, l: vec3f) -> f32 {
  if (shading.level == 0u) { return 1.; }
  let s = level_normal();
  let light = dot(s, l);
  let bend = dot(s, n);
  if (light * bend * dot(n, l) < 0. || abs(light) < 1e-6) { return 0.; }
  let width = saturate(.125 * (1. / (bend * bend) - 1.));
  return 2. / (1. + sqrt(1. + width * max(1. / (light * light) - 1., 0.)));
}

fn pdf_reflect(m: Material, w: Lobes, n: vec3f, v: vec3f, l: vec3f) -> f32 {
  if(thin_leaf(m)){return sampling_lobes.x*abs(dot(n,l))/PI * select(0.35,0.65,dot(n,l)>=0.);}
  if(is_hair(m)){return eval_hair_pdf(m, n, v, l).pdf;}
  let soft = cloth_normal(m, n);
  let soft_nl = dot(soft, l);
  let lit = dot(n, l) > 0.;
  let nl = select(1e-6, dot(n, l), lit);
  let nv = dot(n, v);
  if ((!lit && soft_nl <= 0.) || nv <= 0.0) { return 0.0; }
  var fiber_pdf = 0.;
  if (w.fiber > 0.) {
    fiber_pdf = sampling_lobes.x * w.fiber * microfiber_pdf(fabric_fit(m), soft, v, l);
  }
  let h = safe_normalize(v + l);
  let nh = max(dot(n, h), 0.0);
  let a = m.spec.x * m.spec.x;
  let ca = m.spec.z * m.spec.z;
  var sp = spec_pdf(nv, nh, a);
  if (spec_on(262144u) && m.extra.w != 0.0) {
    let fr = aniso_frame(n);
    let ax = aniso_alpha(a, m.extra.w);
    let vl = transpose(fr) * v;
    let hl = transpose(fr) * h;
    sp = aniso_g1(vl, ax) * aniso_d(hl, ax) / (4.0 * max(vl.z, 1e-4));
  }
  if (!lit) { sp = 0.; }
  sp *= before_level(n, l);
  let diff_pdf = select(sampling_lobes.x * w.diff * guide_diffuse_pdf(guide_pos, soft, l, max(soft_nl, 0.)), 0.0, m.emit.w > 0.0);
  var coat_pdf = 0.0;
  if (spec_on(134217728u) && w.coat > 0.0) {
    coat_pdf = w.coat * spec_pdf(max(dot(shading.coat_normal,v),1e-4),max(dot(shading.coat_normal,h),0.),ca) * before_level(shading.coat_normal, l);
  }
  return sampling_lobes.y*(coat_pdf + w.spec * sp) + select(0., diff_pdf + fiber_pdf, bump_falloff(soft, l) > 0.);
}

// `residual` leaves out what photons bring off polished metal, `matte` is what
// they bring to any other surface.
struct ReflectionPdf { total: vec3f, residual: vec3f, pdf: f32, matte: vec3f }
// Lamps aimed at from polished metal, where photons deliver one reflection of
// their light: what is left for this path.
fn beside_photons(rp: ReflectionPdf) -> vec3f {
  return select(rp.total, mix(rp.residual, rp.total, photon_owed), photon_lighting);
}

fn eval_reflect_pdf(m: Material, w: Lobes, n: vec3f, v: vec3f, l: vec3f) -> ReflectionPdf {
  if (thin_leaf(m)) {
    let p_leaf = sampling_lobes.x * abs(dot(n, l)) / PI * select(0.35, 0.65, dot(n, l) >= 0.);
    let f_leaf = m.base.xyz * p_leaf;
    return ReflectionPdf(f_leaf, f_leaf, p_leaf, f_leaf);
  }
  if (is_hair(m)) { return eval_hair_pdf(m, n, v, l); }
  let soft = cloth_normal(m, n);
  let soft_nl = dot(soft, l);
  let lit = dot(n, l) > 0.;
  let nl = select(1e-6, dot(n, l), lit);
  let nv = dot(n, v);
  if ((!lit && soft_nl <= 0.) || nv <= 0.0) { return ReflectionPdf(vec3f(0.), vec3f(0.), 0.0, vec3f(0.)); }
  let hs = v + l;
  let hl2 = dot(hs, hs);
  let h = select(vec3f(0.0), hs * inverseSqrt(hl2), hl2 > 1e-12);
  let nh = max(dot(n, h), 0.0);
  let vh = max(dot(v, h), 0.0);
  let metallic = m.base.w;
  let a = m.spec.x * m.spec.x;
  let F = thin_film(m, vh);
  var spec: vec3f;
  var sp: f32;
  var multi = vec3f(0.);
  let recover = metallic > 0. && m.layers.y <= 0.;
  let diffuse_base = metallic < 1. && m.spec.w < 1. && m.emit.w <= 0.;
  let blend = select(0., brushed_base_blend(m), diffuse_base);
  var diffuse_weight = 1.;
  if (diffuse_base && blend < 1.) {
    diffuse_weight = isotropic_diffuse_weight(m, nv, nl);
  }
  if (spec_on(262144u) && m.extra.w != 0.0) {
    let fr = aniso_frame(n);
    let local = transpose(fr);
    let ax = aniso_alpha(a, m.extra.w);
    let view = local * v;
    let light = local * l;
    let hl = local * h;
    let lambda_v = aniso_lambda(view, ax);
    let lambda_l = aniso_lambda(light, ax);
    let d_aniso = aniso_d(hl, ax);
    let dg = d_aniso / (1. + lambda_v + lambda_l);
    spec = F * dg / (4.0 * nv);
    sp = (d_aniso / (1.0 + lambda_v)) / (4.0 * max(view.z, 1e-4));
    if (recover || blend > 0.) {
      let q_fit = saturate(vec2f(m.spec.x, abs(m.extra.w))) * vec2f(10., 5.);
      let p_fit = min(vec2u(q_fit), vec2u(9u, 4u));
      let f_fit = q_fit - vec2f(p_fit);
      let i_fit = p_fit.x * 6u + p_fit.y;
      let loss = aniso_loss_at(i_fit, f_fit, view.xy * ax, lambda_v, m.extra.w < 0.);
      if (recover) {
        let c2_fit = aniso_loss_col(i_fit, f_fit, 2u);
        let mean_loss = c2_fit.z + c2_fit.w * dot(ax, ax);
        multi = metal_fresnel(m, vh) * recovered(m, 1. - loss, 1. - mean_loss) * (dg / (4. * nv));
      }
      if (blend > 0.) {
        let weight = 1. - brushed_albedo(m, ax, view, 1. - loss);
        diffuse_weight = mix(diffuse_weight, weight, blend);
      }
    }
  } else {
    let a2 = a * a;
    let d_iso = ggx_d(nh, a);
    let sv = sqrt(nv * nv * (1.0 - a2) + a2);
    let sl = sqrt(nl * nl * (1.0 - a2) + a2);
    let g2_over_4nv = (0.5 * nl) / (nl * sv + nv * sl);
    spec = F * (d_iso * g2_over_4nv);
    if (metallic <= 0. && m.spec.w <= 0. && m.layers.y <= 0.) { spec *= 1. + gloss_recovered(m, nv); }
    sp = (0.5 * d_iso) / (nv + sv);
    if (recover) {
      multi = metal_fresnel(m, vh) * recovered_evenly(m, nv) * (d_iso * g2_over_4nv);
    }
  }
  let shown = before_level(n, l);
  if (!lit || shown <= 0.) { spec = vec3f(0.); multi = vec3f(0.); sp = 0.; }
  let tr = m.spec.w * (1.0 - metallic);
  spec = spec * (1.0 - tr) + multi;
  let diff = select(m.base.xyz * (1.0 - metallic) * (1.0 - m.spec.w) * diffuse_weight * max(soft_nl, 0.) / PI, vec3f(0.0), m.emit.w > 0.0);
  var coat = 0.0;
  var atten = 1.0;
  var coat_pdf = 0.0;
  if (spec_on(134217728u) && (m.spec.y > 0.0 || w.coat > 0.0)) {
    let ca = m.spec.z * m.spec.z;
    let ca2 = ca * ca;
    let cnv = max(dot(shading.coat_normal, v), 1e-4);
    let cnh = max(dot(shading.coat_normal, h), 0.0);
    let cd = ggx_d(cnh, ca);
    let csv = sqrt(cnv * cnv * (1.0 - ca2) + ca2);
    if (m.spec.y > 0.0) {
      let fc = m.spec.y * fresnel_dielectric(vh, 1.5);
      let cnl = max(dot(shading.coat_normal, l), 0.0);
      let csl = sqrt(cnl * cnl * (1.0 - ca2) + ca2);
      coat = fc * cd * (0.5 * cnl) / (cnl * csv + cnv * csl);
      atten = under_coat_weight(m, cnv);
    }
    if (w.coat > 0.0) {
      coat_pdf = w.coat * (0.5 * cd) / (cnv + csv);
    }
    let coat_shown = before_level(shading.coat_normal, l);
    coat *= coat_shown;
    coat_pdf *= coat_shown;
  }
  let layer = sheen_layer_weight(m, nv, nl);
  let top = sampling_lobes.y * vec3f(coat);
  let falloff = bump_falloff(soft, l);
  let fabric = (sampling_lobes.x * falloff) * sheen(m, soft, v, l, nh, nl, nv);
  let matte = (sampling_lobes.x * falloff) * diff;
  let diff_pdf = select(sampling_lobes.x * w.diff * guide_diffuse_pdf(guide_pos, soft, l, max(soft_nl, 0.)), 0.0, m.emit.w > 0.0);
  var fiber_pdf = 0.0;
  if (cap_on(2048u) && w.fiber > 0.0) {
    fiber_pdf = sampling_lobes.x * w.fiber * microfiber_pdf(fabric_fit(m), soft, v, l);
  }
  let pdf = sampling_lobes.y * (coat_pdf + w.spec * sp) + select(0., diff_pdf + fiber_pdf, falloff > 0.);
  return ReflectionPdf(
    top + (fabric + (sampling_lobes.y * spec + matte) * layer) * atten,
    top + (fabric + (sampling_lobes.y * multi + matte) * layer) * atten,
    pdf,
    matte * (layer * atten),
  );
}

// How much an instance enlarges its model. One, where nothing is instanced.
fn world_size(inst: u32) -> f32 {
  if (!spec2_on(1024u)) { return 1.; }
  let ow = inst_base(inst) + 6u;
  return max(length(sdata[ow].xyz), max(length(sdata[ow + 1u].xyz), length(sdata[ow + 2u].xyz)));
}
// How wide a triangle is, for note_epsilon(). Huge planes near the origin need an
// offset above the precision of Metal's acceleration structures.
fn widest(e1: vec3f, e2: vec3f) -> f32 {
  let a = max(abs(e1), abs(e2));
  return max(a.x, max(a.y, a.z));
}

// ── Subsurface random walk (Chiang et al. 2016, as Cycles walks it) ──
// Maps the surface colour to how much light each scattering keeps: d'Eon, "A
// Hitchhiker's Guide to Multiple Scattering", eq. 53.7. Half of the steps, and
// later three quarters, are drawn towards the way out (Krivanek and d'Eon 2014;
// Meng et al. 2016), so a walk through pale wax ends before it is cut short.
var<private> exit_n: vec3f;
var<private> walk_tp: vec3f;
fn sss_single_scatter_albedo(a: vec3f) -> vec3f {
  let c = clamp(a, vec3f(0.), vec3f(1.));
  let s = 4.20863 * c - sqrt(9.59217 + c * (41.6808 + 17.7126 * c)) + 4.09712;
  return clamp(1. - s * s, vec3f(0.), vec3f(.999999));
}
fn random_walk(start: vec3f, dir0: vec3f, inward: vec3f, m: Material) -> vec4f {
  var p = start;
  var d = dir0;
  let free = m.emit.w;
  let kept = sss_single_scatter_albedo(m.base.xyz);
  // Below this a walk ends at once. Make it longer and carry less, as Cycles
  // does: a dark colour also takes some of the light that meets nothing inside.
  let alpha = max(kept, vec3f(.2));
  var throughput = kept / alpha;
  let most = max(alpha.x, max(alpha.y, alpha.z));
  // Dwivedi's distribution for light that has to get back to a flat surface.
  let len = max(1. / sqrt(1. - pow(most, 2.44294 - .0215813 * most + .578637 / most)), 1.0001);
  let phase = log((len + 1.) / (len - 1.));
  // How far away the other side is, if it is near enough to get out there.
  var other = 0.;
  for (var k = 0; k < 256; k++) {
    var guided = 0.;
    var ahead = 0.;
    var ahead_stretch = 1.;
    var back = 0.;
    var back_stretch = 1.;
    var back_share = 0.;
    var rate = 1.;
    if (k > 0) {
      guided = select(.75, .5, k < 10);
      if (other > 0.) {
        let x = clamp(dot(p - start, inward), 0., other);
        back_share = 1. / (1. + exp((other - 2. * x) / (len * free)));
      }
      let u = rnd2();
      var z: f32;
      let aimed = rnd() < guided;
      let away = aimed && rnd() < back_share;
      if (aimed) {
        z = len - (len + 1.) * exp(-u.x * phase);
        if (away) { z = -z; }
      } else {
        z = 1. - 2. * u.x;
      }
      z = clamp(z, -1., 1.);
      let r = sqrt(max(0., 1. - z * z));
      d = basis(-inward) * vec3f(r * cos(2. * PI * u.y), r * sin(2. * PI * u.y), z);
      // Densities as shares of an even one, 1/(4 pi).
      ahead = 2. / ((len - z) * phase);
      back = 2. / ((len + z) * phase);
      ahead_stretch = 1. - z / len;
      back_stretch = 1. + z / len;
      if (aimed) { rate = select(ahead_stretch, back_stretch, away); }
    }
    let dist = -log(max(1. - rnd(), 1e-6)) * free / rate;
    let reach = select(dist, max(dist, 10. * free), k == 0);
    // Only the first step starts at the surface.
    let h = intersect_from(p, d, select(0., ray_epsilon(), k == 0), reach, false);
    if (k == 0 && h.tri >= 0) { other = max(dot(d, inward) * h.t, 0.); }
    let out = h.tri >= 0 && h.t < dist;
    let t = select(dist, h.t, out) / free;
    let clear = exp(-t);
    var odds = clear;
    if (k > 0) {
      let one = ahead * exp(-ahead_stretch * t) * select(ahead_stretch, 1., out);
      let two = back * exp(-back_stretch * t) * select(back_stretch, 1., out);
      odds = mix(clear, mix(one, two, back_share), guided);
    }
    throughput *= clear / max(odds, 1e-20);
    if (out) {
      let i = u32(h.tri);
      let p0 = pos[3u * i].xyz;
      let e1 = pos[3u * i + 1u].xyz - p0;
      let e2 = pos[3u * i + 2u].xyz - p0;
      note_epsilon(p, h.t, widest(e1, e2) * world_size(h.inst));
      var ng = normal_to_world(h.inst, cross(e1, e2));
      if (dot(ng, d) < 0.0) { ng = -ng; }
      let ns = smooth_normal(h);
      exit_n = select(ng, select(ns, -ns, dot(ns, ng) < 0.0), dot(ns, ns) > 0.5);
      walk_tp = throughput;
      if (trace_mode == 0u) {
        let t = tris[i];
        let n_l = t.n0.xyz * (1. - h.b.x - h.b.y) + t.n1.xyz * h.b.x + t.n2.xyz * h.b.y;
        let above = length(n_l) * world_size(h.inst) * round_height(e1, e2, t.n0.xyz, t.n1.xyz, t.n2.xyz, h.b);
        rise = mat3x3f(exit_n, ng, vec3f(above, 0., 0.));
      }
      return vec4f(p + d * h.t, 1.0);
    }
    p = p + d * dist;
    throughput *= alpha;
    let left = max(throughput.x, max(throughput.y, throughput.z));
    if (left < .05) {
      if (rnd() * .05 >= left) { return vec4f(0.); }
      throughput *= .05 / left;
    }
  }
  return vec4f(0.0);
}

// ── Anisotropic GGX (brushed metal): roughness stretched along the tangent ──
fn aniso_frame(n: vec3f) -> mat3x3f {
  var t = shading.tangent - n * dot(n, shading.tangent);
  if (dot(t, t) < 1e-8) { return basis(n); }
  t = safe_normalize(t);
  return mat3x3f(t, cross(n, t), n);
}
fn aniso_alpha(a: f32, k: f32) -> vec2f {
  return vec2f(max(a * (1.0 + k), 0.002), max(a * (1.0 - k), 0.002));
}
fn aniso_d(h: vec3f, ax: vec2f) -> f32 {
  let q = h.x * h.x / (ax.x * ax.x) + h.y * h.y / (ax.y * ax.y) + h.z * h.z;
  return 1.0 / (PI * ax.x * ax.y * q * q);
}
fn aniso_lambda(v: vec3f, ax: vec2f) -> f32 {
  let z2 = max(v.z * v.z, 1e-8);
  return 0.5 * (-1.0 + sqrt(1.0 + (ax.x * ax.x * v.x * v.x + ax.y * ax.y * v.y * v.y) / z2));
}
fn aniso_g1(v: vec3f, ax: vec2f) -> f32 { return 1.0 / (1.0 + aniso_lambda(v, ax)); }
fn sample_vndf2(v: vec3f, ax: vec2f, u: vec2f) -> vec3f {
  let vs = safe_normalize(vec3f(v.x * ax.x, v.y * ax.y, v.z));
  let phi = 2.0 * PI * u.x;
  let z = (1.0 - u.y) * (1.0 + vs.z) - vs.z;
  let st = sqrt(clamp(1.0 - z * z, 0.0, 1.0));
  let h = vec3f(st * cos(phi), st * sin(phi), z) + vs;
  return safe_normalize(vec3f(h.x * ax.x, h.y * ax.y, max(h.z, 1e-6)));
}

// Glass, reflected highlights and denoiser guides must share a slope
// distribution. The tangent follows the UVs (including imported rotation).
fn interface_normal(m: Material, n: vec3f, v: vec3f, alpha: f32, u: vec2f) -> vec3f {
  if (spec_on(262144u) && m.extra.w != 0.) {
    let frame = aniso_frame(n);
    return frame * sample_vndf2(transpose(frame) * v, aniso_alpha(alpha, m.extra.w), u);
  }
  let frame = basis(n);
  return frame * sample_vndf(transpose(frame) * v, alpha, u);
}

fn cosine_dir(n: vec3f, u: vec2f) -> vec3f {
  let r = sqrt(u.x);
  let phi = 2.0 * PI * u.y;
  return basis(n) * vec3f(r * cos(phi), r * sin(phi), sqrt(max(0.0, 1.0 - u.x)));
}

// One light sample with MIS against the BSDF.
// Neural frames skip most shadow rays whose light would change the picture by
// less than one part in fifty. The survivors carry the energy of the rest, so
// scale the light by what this returns.
fn worth_a_ray(light: vec3f, salt: u32) -> f32 {
  if (mode() != 2u || path_depth == 0u) { return 1.; }
  let seen = dot(light, vec3f(.2126, .7152, .0722)) * P.env_zenith.w * path_share;
  let keep = clamp(seen * 10., .20, 1.);
  return select(0., 1. / keep, tile_rnd(path_depth * 4u + salt) < keep);
}
fn sample_lights(p: vec3f, n: vec3f, v: vec3f, m: Material, w: Lobes) -> vec3f {
  receiver_normal = n;
  var samples = light_sample_count();
  var ind_li = 0u;
  var ind_pmf = 0.0;
  if (indirect_light_sampling) {
    let pick = choose_indirect_light(p);
    if (pick.x < 0.0 || pick.y <= 0.0) { return vec3f(0.0); }
    samples = 1u;
    ind_li = u32(pick.x);
    ind_pmf = pick.y;
  }
  var result = vec3f(0.);
  for (var i = 0u; i < samples; i++) {
    var li = i;
    var sel_pmf = 1.0;
    if (indirect_light_sampling) {
      li = ind_li;
      sel_pmf = ind_pmf;
    } else if (samples == 1u) {
      let pick = pick_light(p, primary_lighting);
      li = pick.index;
      sel_pmf = pick.pmf;
    }
    result += sample_one_light_pmf(li, sel_pmf, p, n, v, m, w);
  }
  return result;
}
// A quick guess at what a surface reflects of a distant light, for choosing
// among many. Only the chosen one is worth the full material.
struct GlowReceiver { p: vec3f, n: vec3f, v: vec3f, diff: f32, spec: f32, peak: f32, a2: f32, coat: f32, coat_a2: f32 }
fn glow_receiver(p: vec3f, n: vec3f, v: vec3f, m: Material) -> GlowReceiver {
  let lum = vec3f(.2126, .7152, .0722);
  let nv = max(dot(n, v), 1e-4);
  let facing = pow(1. - nv, 5.);
  let f0 = mix(fresnel_dielectric_f0(m), dot(m.base.xyz, lum), m.base.w);
  let top = mix(select(0., 1., m.extra.y > 0.), 1., m.base.w);
  let spec = f0 + max(top - f0, 0.) * facing;
  let diff = dot(m.base.xyz, lum) * (1. - m.base.w) * (1. - m.spec.w) / PI;
  let a = max(m.spec.x * m.spec.x, .002);
  var r = GlowReceiver(p, n, v, diff + 1e-4, spec, spec / (4. * max(nv, .08)), a * a, 0., 1.);
  if (spec_on(134217728u) && m.spec.y > 0.) {
    let b = max(m.spec.z * m.spec.z, .002);
    r.coat = m.spec.y * (.04 + .96 * facing);
    r.coat_a2 = b * b;
  }
  return r;
}

// Rough glass seen from the inside, as if it were a mirror facing outwards: a
// viewer placed so that the mirror image falls where the refracted ray goes.
// Slopes turn a refracted ray less than a reflected one, so the lobe narrows.
fn glow_exit_receiver(p: vec3f, n: vec3f, v: vec3f, m: Material) -> GlowReceiver {
  let ior = max(m.extra.x, 1.001);
  let out = refract(-v, n, ior);
  let a = max(m.spec.x * m.spec.x * max(.5 * (ior - 1.), .1) * 1.4, .002);
  return GlowReceiver(p, -n, -reflect(out, n), 1e-4, 1., 1. / (4. * max(-dot(out, n), .08)), a * a, 0., 1.);
}

// A point in haze scatters light from all around: no normal, and one even lobe.
var<private> glow_air_g: f32 = 0.;
fn glow_air_receiver(p: vec3f, rd: vec3f) -> GlowReceiver {
  return GlowReceiver(p, vec3f(0.), -rd, 1e-4, 1., .25, 1., 0., 1.);
}

// Reflectance toward a light of angular radius `size`, as a whole.
fn glow_response(r: GlowReceiver, dir: vec3f, cosine: f32, size: f32) -> f32 {
  let half_v = r.v + dir;
  let half_length = max(length(half_v), .05);
  let nh = clamp(dot(r.n, half_v) / half_length, 0., 1.);
  let off = max(sqrt(1. - nh * nh) - size / half_length, 0.);
  let tail = r.a2 + off * off * (1. - r.a2);
  // A lobe narrower than the node only meets part of its light.
  var lobe = min(r.peak * r.a2 / (PI * tail * tail), r.spec / (PI * size * size));
  // Varnish or a film of water mirrors lamps that the surface below does not.
  if (spec_on(134217728u) && r.coat > 0.) {
    let film = r.coat_a2 + off * off * (1. - r.coat_a2);
    let peak = r.coat / (4. * max(dot(r.n, r.v), .08));
    lobe += min(peak * r.coat_a2 / (PI * film * film), r.coat / (PI * size * size));
  }
  return r.diff * cosine + lobe;
}

// A wet road at night mirrors whichever lamp lies along its highlight. Picking
// one by power alone finds that lamp once in many frames. A medium rig is
// cheap to weigh in full: guess what every lamp brings, then sample one picked
// in proportion and trace a single shadow ray.
// Each lamp has its own sampling domain, so its MIS partner sees a PMF of 1.
const RIG_LIGHTS: u32 = 32u;
// An export frame can afford to weigh a larger rig at what the camera sees.
const EXPORT_RIG_LIGHTS: u32 = 128u;
fn medium_rig() -> bool {
  return (mode() == 2u && P.counts.x > 8u && P.counts.x <= RIG_LIGHTS)
      || (mode() == 3u && !opaque_native && P.counts.x >= 4u && P.counts.x <= EXPORT_RIG_LIGHTS);
}
// Bounced light stops at the first lamp panel it meets, direct light passes
// panels by. Where one lamp stands behind another, the two disagree, and how
// they are weighed decides how much of the hidden lamp is seen. So weigh them
// as a still does: by the odds of the light tree, which it uses above 8 lamps.
fn rig_odds(i: u32, p: vec3f) -> f32 {
  let was = rig_lighting;
  rig_lighting = true;
  let odds = light_selection_pdf(i, p);
  rig_lighting = was;
  return odds;
}
struct RigDraw { light: vec3f, dir: vec3f, dist: f32, shadowless: bool }
fn draw_rig(p: vec3f, n: vec3f, v: vec3f, m: Material, w: Lobes) -> RigDraw {
  receiver_normal = n;
  let r = glow_receiver(p, n, v, m);
  var total = 0.;
  // Stratify light selection across samples in mode=3 so every dominant lamp
  // in a 4..32-light rig is sampled proportionally with minimal variance.
  // Mix the frame seed so selection never locks to screen coordinates in motion.
  var pick = select(
    rnd(),
    fract(f32(pcg(cur_pixel_idx ^ pcg((P.dims.z - exposure_moment) * 0x9e3779b9u + 0x85ebca6bu)) >> 8u) * (1. / 16777216.) + f32(sequence_index()) * 0.61803399),
    mode() == 3u,
  );
  var score = 0.;
  var lamp = 0u;
  for (var i = 0u; i < P.counts.x; i++) {
    if (!light_links_surface(i, shading.light_group)) { continue; }
    let s = sample_light_uv(light_at(i), p, vec2f(.5));
    if (!(s.pdf > 0.)) { continue; }
    let size = min(inverseSqrt(PI * s.pdf), 1.);
    // A lamp whose middle has set may still show its upper edge.
    let cosine = dot(n, s.dir) + size;
    if (cosine <= 0. && !thin_leaf(m) && !is_hair(m)) { continue; }
    let light = dot(s.radiance, vec3f(.2126, .7152, .0722)) / s.pdf;
    let weight = light * glow_response(r, s.dir, clamp(cosine, .02, 1.), size);
    if (!(weight > 0.) || weight > 1e20) { continue; }
    total += weight;
    // Remap one stratified number instead of drawing another per lamp.
    let chance = weight / total;
    if (pick < chance) {
      pick /= chance;
      score = weight; lamp = i;
    } else {
      pick = (pick - chance) / (1. - chance);
    }
  }
  if (score <= 0.) { return RigDraw(); }
  let l = light_at(lamp);
  let s = surface_light(l, p, qmc_rnd2(5u + lamp), n, v, m, w);
  if (s.pdf <= 0. || all(s.radiance <= vec3f(0.)) || (dot(n, s.dir) <= 0. && dot(cloth_normal(m, n), s.dir) <= 0. && !thin_leaf(m) && !is_hair(m))) { return RigDraw(); }
  let rp = eval_reflect_pdf(m, w, n, v, s.dir);
  let f = beside_photons(rp);
  let pl = s.pdf * rig_odds(lamp, p);
  let mis = select(1., pl * pl / (pl * pl + rp.pdf * rp.pdf), !shadowless(l));
  return RigDraw(f * s.radiance * (mis / s.pdf) * (total / score), s.dir, s.dist, shadowless(l));
}
// A small lamp seen in a mirror from a rough floor lights a streak on it.
// Bounces find the lamp by luck, and blurring the mirror smears the streak.
// In a flat mirror the lamp has one exact image, so aim at that.
fn mirror_aiming() -> bool { return mode() == 3u && spec2_on(128u); }
// The plane a flat triangle lies in, or zero where its shading is curved.
fn flat_normal(h: Hit) -> vec3f {
  let t = tris[u32(h.tri)];
  let n = normalize(t.n0.xyz);
  if (dot(n, normalize(t.n1.xyz)) < .99999 || dot(n, normalize(t.n2.xyz)) < .99999) { return vec3f(0.); }
  return normal_to_world(h.inst, n);
}
// Follow a ray from the rough surface through the same mirrors again.
// Returns where it leaves the last one and how far it went, or -1.
fn follow_mirrors(start: vec3f, count: u32) -> vec4f {
  var p = gloss.p;
  var d = start;
  var far = 0.;
  for (var i = 0u; i < count; i++) {
    let mirror = mirrors[i];
    if (dot(d, mirror.n) >= 0.) { return vec4f(-1.); }
    let h = secondary_intersect(p, d, BIG);
    if (h.tri < 0) { return vec4f(-1.); }
    p += d * h.t;
    if (abs(dot(p - mirror.p, mirror.n)) > 1e-3 * h.t || abs(dot(flat_normal(h), mirror.n)) < .9999) { return vec4f(-1.); }
    far += h.t;
    d = reflect(d, mirror.n);
    p += mirror.n * ray_epsilon();
  }
  return vec4f(p, far);
}
fn gloss_response(d: vec3f) -> vec4f {
  let nl = dot(gloss.n, d);
  let nv = dot(gloss.n, gloss.v);
  if (nl <= 0. || nv <= 0.) { return vec4f(0.); }
  let h = safe_normalize(gloss.v + d);
  let tangent = cross(gloss.n, h);
  let c = dot(gloss.n, h) * gloss.a;
  let denom = c * c + dot(tangent, tangent);
  let ndf = gloss.a * gloss.a / (4. * PI * nv * denom * denom);
  return vec4f(schlick(gloss.f0, max(dot(gloss.v, h), 0.)) * (ndf * smith_g2(nv, nl, gloss.a)), ndf * smith_g1(nv, gloss.a));
}
fn unfold(dir: vec3f, count: u32) -> vec3f {
  var d = dir;
  for (var i = count; i > 0u; i--) { d = reflect(d, mirrors[i - 1u].n); }
  return d;
}
// What the rough surface reflects of lamps seen in the first `count` mirrors.
fn mirrored_lamps(count: u32) -> vec3f {
  // Seen from behind the mirrors, the lamps are where they really are.
  var image = gloss.p;
  for (var i = 0u; i < count; i++) { image -= 2. * mirrors[i].n * dot(mirrors[i].n, image - mirrors[i].p); }
  let last = mirrors[count - 1u];
  let mirror = last.n;
  let spec = dot(gloss.f0, vec3f(.2126, .7152, .0722));
  let r = GlowReceiver(gloss.p, gloss.n, gloss.v, 1e-6, spec,
      spec / (4. * max(dot(gloss.n, gloss.v), .08)), gloss.a * gloss.a, 0., 1.);
  var total = 0.;
  var pick = rnd();
  var score = 0.;
  var lamp = 0u;
  for (var i = 0u; i < min(P.counts.x, EXPORT_RIG_LIGHTS); i++) {
    if (!light_links_surface(i, last.lamps)) { continue; }
    let s = sample_light_uv(light_at(i), image, vec2f(.5));
    if (!(s.pdf > 0.)) { continue; }
    let size = min(inverseSqrt(PI * s.pdf), 1.);
    let d = unfold(s.dir, count);
    let cosine = dot(gloss.n, d) + size;
    if (cosine <= 0. || dot(s.dir, mirror) + size <= 0.) { continue; }
    let weight = dot(s.radiance, vec3f(.2126, .7152, .0722)) / s.pdf * glow_response(r, d, clamp(cosine, .02, 1.), size);
    if (!(weight > 0.) || weight > 1e20) { continue; }
    total += weight;
    let chance = weight / total;
    if (pick < chance) {
      pick /= chance;
      score = weight; lamp = i;
    } else {
      pick = (pick - chance) / (1. - chance);
    }
  }
  if (score <= 0.) { return vec3f(0.); }
  let l = light_at(lamp);
  let s = sample_light_uv(l, image, rnd2());
  if (!(s.pdf > 0.) || dot(s.dir, mirror) <= 0.) { return vec3f(0.); }
  let d = unfold(s.dir, count);
  let f = gloss_response(d);
  let pb = f.w * gloss.spec + gloss.diff * max(dot(gloss.n, d), 0.) / PI;
  let mis = select(1., s.pdf * s.pdf / (s.pdf * s.pdf + pb * pb), !shadowless(l));
  var light = gloss.tp * f.xyz * last.tint * s.radiance * (mis / s.pdf * (total / score));
  let seen = dot(light, vec3f(.2126, .7152, .0722)) * max(P.env_zenith.w, 1e-4);
  if (!(seen > .002)) { return vec3f(0.); }
  // This path met the mirrors by chance. The number of tries it takes to meet
  // them again is, on average, one over that chance. Try 0 is the aimed ray.
  let frame = basis(gloss.n);
  let local = transpose(frame) * gloss.v;
  var aim = d;
  var tries = 0u;
  for (; tries <= MIRROR_TRIES; tries++) {
    if (tries > 0u) {
      let lobe = rnd();
      let u = rnd2();
      if (lobe >= gloss.spec + gloss.diff) { continue; }
      aim = cosine_dir(gloss.n, u);
      if (lobe < gloss.spec) { aim = reflect(-gloss.v, frame * sample_vndf(local, gloss.a, u)); }
      if (dot(aim, gloss.n) <= 0.) { continue; }
    }
    let leave = follow_mirrors(aim, count);
    if (tries == 0u) {
      if (leave.w <= 0. || leave.w >= s.dist) { return vec3f(0.); }
      if (!shadowless(l) && shadows_on()) {
        light *= surface_transmittance(leave.xyz, s.dir, s.dist - leave.w);
        if (all(light <= vec3f(0.))) { return vec3f(0.); }
      }
    } else if (leave.w > 0.) { break; }
  }
  return light * f32(max(tries, 1u));
}
const MIRROR_TRIES: u32 = 8u;
// Lamps mirrored in the varnish or water film of a surface whose reflection
// is followed on its own. That one ray finds a small lamp by luck, so aim at
// one as well.
fn film_lobe(m: Material) -> Material {
  var film = m;
  film.spec.x = m.spec.z;
  film.layers.y = 0.;
  return film;
}
fn film_pdf(m: Material, n: vec3f, v: vec3f, l: vec3f) -> f32 {
  return polished_response(film_lobe(m), n, v, l).w;
}
// What the coat sends from l to v, as eval_reflect_pdf() counts it, for each
// ray sent that way.
fn film_share(m: Material, n: vec3f, v: vec3f, l: vec3f) -> f32 {
  let nl = dot(n, l);
  let nv = dot(n, v);
  if (nl <= 0. || nv <= 0.) { return 0.; }
  let a = m.spec.z * m.spec.z;
  return m.spec.y * fresnel_dielectric(max(dot(v, safe_normalize(v + l)), 0.), 1.5) * smith_g2(nv, nl, a) / max(smith_g1(nv, a), 1e-6);
}
fn film_lamps_on(m: Material) -> bool {
  return mode() == 3u && m.spec.z > 0.02 && P.counts.x > 0u && P.counts.x <= EXPORT_RIG_LIGHTS;
}
fn film_lamps(p: vec3f, n: vec3f, v: vec3f, m: Material) -> vec3f {
  let film = film_lobe(m);
  var total = 0.;
  var pick = rnd();
  var score = 0.;
  var lamp = 0u;
  for (var i = 0u; i < P.counts.x; i++) {
    let light = light_at(i);
    if (!light_links_surface(i, shading.light_group)) { continue; }
    let s = sample_light_uv(light, p, vec2f(.5));
    if (!(s.pdf > 0.)) { continue; }
    // How much of the film's lobe this lamp covers, at most.
    let size = min(inverseSqrt(PI * s.pdf), 1.);
    let h = safe_normalize(v + s.dir);
    let off = max(length(cross(n, h)) - size, 0.);
    let a2 = film.spec.x * film.spec.x * film.spec.x * film.spec.x;
    let tail = a2 + off * off;
    let weight = dot(s.radiance, vec3f(.2126, .7152, .0722)) * min(a2 / (tail * tail * s.pdf), 4.);
    if (!(weight > 0.) || weight > 1e20) { continue; }
    total += weight;
    let chance = weight / total;
    if (pick < chance) { pick /= chance; score = weight; lamp = i; }
    else { pick = (pick - chance) / (1. - chance); }
  }
  if (score <= 0.) { return vec3f(0.); }
  let chosen = light_at(lamp);
  let s = sample_light_uv(chosen, p, qmc_rnd2(5u + lamp));
  if (s.pdf <= 0. || dot(n, s.dir) <= 0.) { return vec3f(0.); }
  let bounce = film_pdf(m, n, v, s.dir);
  // The reflected ray leaves lamps without shadows to this sample.
  let pl = s.pdf * rig_odds(lamp, p);
  let mis = select(pl * pl / (pl * pl + bounce * bounce), 1., shadowless(chosen));
  let light = s.radiance * (bounce * mis / s.pdf * total / score);
  if (dot(light, vec3f(.2126, .7152, .0722)) * P.env_zenith.w < 1e-4) { return vec3f(0.); }
  return light * film_share(m, n, v, s.dir) * lamp_visibility(chosen, p, s.dir, s.dist);
}
fn sample_rig(p: vec3f, n: vec3f, v: vec3f, m: Material, w: Lobes) -> vec3f {
  let s = draw_rig(p, n, v, m, w);
  var value = s.light;
  if (all(value <= vec3f(0.))) { return vec3f(0.); }
  if (s.shadowless) { return value * medium_transmittance(p, s.dir, s.dist); }
  value *= worth_a_ray(value, 0u);
  if (all(value <= vec3f(0.))) { return vec3f(0.); }
  if (shadows_on() && (u32(m.policy.y) & 2u) != 0u) {
    value *= transmittance(p + cloth_rise(m, s.dir) - select(vec3f(0.), n * ray_epsilon() * 2., (thin_leaf(m) || is_hair(m)) && dot(n, s.dir) < 0.), s.dir, s.dist);
  }
  return value;
}
// The same question for a rig small enough to draw every lamp. With odds of 1 one
// that stands behind another's panel would keep nearly all its light, more than
// it does among a few lamps more, or offline. So weigh it by its share of what
// the lamps and the sky, which counts as much as they do, bring to this point.
fn hidden_odds(li: u32, odds: f32, p: vec3f, dir: vec3f, dist: f32) -> f32 {
  if (P.counts.x < 2u || P.counts.x > 8u) { return odds; }
  var hidden = false;
  for (var i = 0u; i < P.counts.x; i++) {
    let l = light_at(i);
    if (i == li || light_kind(l) != 0u || !light_links_surface(i, shading.light_group)) { continue; }
    let across = dot(dir, cross(l.u.xyz, l.v.xyz));
    let to = l.pos.xyz - p;
    let t = dot(to, cross(l.u.xyz, l.v.xyz)) / across;
    let at = t * dir - to;
    let inside = abs(vec2f(dot(at, cross(l.v.xyz, dir)), dot(at, cross(l.u.xyz, dir)))) < vec2f(abs(across));
    hidden = hidden || (t > 0. && t < dist * .999 && all(inside));
  }
  if (!hidden) { return odds; }
  if (odds < 1.) { return .5 * odds; }
  return .5 * max(indirect_light_pmf(li, p), .001);
}
// How much of a lamp's light a matte floor gets there, where nothing but lamp
// samples is drawn: all of it, but for a hidden one's.
fn hidden_share(li: u32, p: vec3f, n: vec3f, s: LightSample) -> f32 {
  let odds = hidden_odds(li, 2., p, s.dir, s.dist);
  if (odds > 1. || shadowless(light_at(li))) { return 1.; }
  let lamp = odds * s.pdf;
  let floor = max(dot(n, s.dir), 0.) / PI;
  return lamp * lamp / max(lamp * lamp + floor * floor, 1e-30);
}
fn sample_one_light_pmf(li:u32,sel_pmf:f32,p: vec3f, n: vec3f, v: vec3f, m: Material, w: Lobes) -> vec3f {
  if (!light_links_surface(li, shading.light_group)) { return vec3f(0.0); }
  let l = light_at(li);
  var uv = rnd2();
  if (primary_lighting) {
    // Independent, low-discrepancy points on each emitter. Keep the
    // original random draws above so later bounces stay decorrelated.
    uv = qmc_rnd2(5u + li);
    if (mode() == 0u) { uv = light_uv_stratum(2u + li); }
  }
  let s = surface_light(l, p, uv, n, v, m, w);
  if (s.pdf <= 0.0 || all(s.radiance <= vec3f(0.0))) { return vec3f(0.0); }
  var f = vec3f(0.0);
  var pb = 0.0;
  var shadow_origin = p;
  if (glass_exit_nee && dot(n, s.dir) < 0.0) {
    let tp_tr = eval_transmit_pdf(m, w, n, v, s.dir);
    f = tp_tr.total * photon_owed;
    pb = tp_tr.pdf;
    shadow_origin = glass_exit_p;
  } else if (mode() != 0u && glint.width > 0.) {
    let value = polished_response(m, n, v, s.dir) * before_level(n, s.dir);
    f = value.xyz;
    pb = value.w;
  } else {
    let rp = eval_reflect_pdf(m, w, n, v, s.dir);
    f = beside_photons(rp);
    pb = rp.pdf;
  }
  if (all(f <= vec3f(0.0))) { return vec3f(0.0); }
  // A BSDF ray cannot reach a lamp through a blocker. For a shadowless
  // lamp give its direct sample all the weight, paired with lamp_radiance.
  let pl = s.pdf * sel_pmf;
  let mis = select(1., pl * pl / (pl * pl + pb * pb), !shadowless(l));
  var contrib = f * s.radiance * mis / pl;
  if (shadowless(l)) { return contrib * medium_transmittance(p, s.dir, s.dist); }
  if (!primary_lighting) {
    contrib *= worth_a_ray(contrib, 0u);
    if (all(contrib <= vec3f(0.))) { return vec3f(0.); }
  }
  if (shadows_on() && (u32(m.policy.y) & 2u) != 0u) {
    if (mode() == 3u) {
      let u_lum = dot(contrib, vec3f(0.2126, 0.7152, 0.0722));
      if (u_lum * max(P.env_zenith.w, 1e-4) < 0.0005) { return vec3f(0.0); }
      if (u_lum < 0.02) {
        let p_trace = select(
          clamp(u_lum * 50.0, 0.05, 1.0),
          clamp(u_lum * 50.0, 0.15, 1.0),
          primary_lighting,
        );
        if (rnd() > p_trace) { return vec3f(0.0); }
        contrib /= p_trace;
      }
    }
    let track_shadow = mode() == 2u && primary_lighting
        && m.base.w < 0.5 && m.spec.w < 0.5 && m.spec.x >= 0.35;
    if (track_shadow) {
      let kind = light_kind(l);
      let ang_size = select(
        select(min(inverseSqrt(PI * s.pdf), 1.), l.u.x / max(s.dist, 1e-3), kind == 1u || kind == 2u),
        sqrt(max(0., 1. - l.u.x * l.u.x)),
        kind == 3u,
      );
      if (ang_size < 0.12) {
        primary_unshadowed += dot(contrib, vec3f(0.2126, 0.7152, 0.0722));
      }
    }
    let t = transmittance(shadow_origin+cloth_rise(m,s.dir)-select(vec3f(0.),n*ray_epsilon()*2.,(thin_leaf(m) || is_hair(m)) && dot(n,s.dir)<0.), s.dir, s.dist);
    if (all(t <= vec3f(0.0))) { return vec3f(0.0); }
    contrib *= t;
    if (track_shadow) {
      let kind = light_kind(l);
      let ang_size = select(
        select(min(inverseSqrt(PI * s.pdf), 1.), l.u.x / max(s.dist, 1e-3), kind == 1u || kind == 2u),
        sqrt(max(0., 1. - l.u.x * l.u.x)),
        kind == 3u,
      );
      if (ang_size < 0.12) {
        primary_shadowed += dot(contrib, vec3f(0.2126, 0.7152, 0.0722));
      }
    }
  }
  // Elsewhere bounced light hardly shows it, and asking costs a frame full of glass
  // a third of its speed.
  if (mode() == 0u && !shadowless(l)) {
    // As ratios: a tiny lamp far away has odds whose fourth power is no number.
    let pw = s.pdf * hidden_odds(li, sel_pmf, p, s.dir, s.dist);
    let own = vec2f(pb / pl, pb / max(pw, 1e-30));
    contrib *= (1. + own.x * own.x) / (1. + own.y * own.y);
  }
  return contrib;
}

// What the lamps give a matte floor that a bounced ray met: sample_lights() with
// nothing to ask about the material.
fn sample_floor_lights(p: vec3f) -> vec3f {
  let n = vec3f(0., 1., 0.);
  receiver_normal = n;
  let each = light_sample_count();
  var result = vec3f(0.);
  for (var i = 0u; i < select(each, 1u, indirect_light_sampling); i++) {
    var li = i;
    var odds = 1.;
    if (indirect_light_sampling) {
      let pick = choose_indirect_light(p);
      if (pick.x < 0. || pick.y <= 0.) { return vec3f(0.); }
      li = u32(pick.x);
      odds = pick.y;
    } else if (each == 1u) {
      let pick = pick_light(p, primary_lighting);
      li = pick.index;
      odds = pick.pmf;
    }
    if (!light_links_surface(li, 0u)) { continue; }
    let l = light_at(li);
    let s = sample_light_uv(l, p, rnd2());
    let lobe = max(s.dir.y, 0.) / PI;
    if (s.pdf <= 0. || lobe <= 0.) { continue; }
    let alone = shadowless(l);
    let pw = s.pdf * hidden_odds(li, odds, p, s.dir, s.dist);
    let mis = select(pw * pw / (pw * pw + lobe * lobe), 1., alone);
    var light = s.radiance * (P.env_horizon.w * lobe * mis / (s.pdf * odds));
    if (!alone) { light *= worth_a_ray(light, 0u); }
    if (all(light <= vec3f(0.))) { continue; }
    if (alone) { light *= medium_transmittance(p, s.dir, s.dist); }
    else if (shadows_on()) { light *= transmittance(p, s.dir, s.dist); }
    result += light;
  }
  return result;
}

fn sample_environment(p:vec3f,n:vec3f,v:vec3f,m:Material,w:Lobes)->vec3f {
  if(map_count()==0u){return vec3f(0.);}
  var es: EnvSample;
  if (path_depth == 0u && mode() != 1u) { es = sample_environment_at(camera_direction(0x2e9f6a41u)); }
  else { es = sample_environment_with_pdf(); }
  let d=es.d;
  let exit_trans = glass_exit_nee && dot(n, d) < 0.0;
  let origin = select(p, glass_exit_p, exit_trans);
  // A reflected ray sees the diffuse floor instead of the environment
  // below it. The direct sky estimator must use the same visibility.
  if((dot(n,d)<=0. && dot(cloth_normal(m,n),d)<=0. && !thin_leaf(m) && !is_hair(m) && !exit_trans) || floor_t(origin,d)<BIG){return vec3f(0.);}
  let pe=es.pdf;
  var f: vec3f;
  var pb: f32;
  if (exit_trans) {
    let tp_tr = eval_transmit_pdf(m, w, n, v, d);
    f = tp_tr.total;
    pb = tp_tr.pdf;
  } else {
    let rp = eval_reflect_pdf(m, w, n, v, d);
    // Photons never carry environment/sky light, so always use the full BSDF.
    f = rp.total;
    pb = rp.pdf;
  }
  if(pe<=0. || all(f<=vec3f(0.))){return vec3f(0.);}
  var light=f*environment(d)*(pe/(pe*pe+pb*pb));
  if (path_depth > 0u) { light*=worth_a_ray(light, 1u); }
  if(all(light<=vec3f(0.))){return vec3f(0.);}
  var tr=vec3f(1.);
  if(shadows_on() && (u32(m.policy.y)&2u)!=0u){
    tr=transmittance(origin+cloth_rise(m,d)-select(vec3f(0.),n*ray_epsilon()*2.,(thin_leaf(m) || is_hair(m)) && dot(n,d)<0.),d,BIG);
    if(all(tr<=vec3f(0.))){return vec3f(0.);}
  }
  return light*tr;
}

// A cosine-weighted floor bounce that escapes to the map receives an
// MIS weight on a miss. Include its complementary direct map estimate.
// The analytic receiver is Lambertian, without a dielectric interface.
fn floor_environment(p:vec3f) -> vec3f {
  if (map_count() == 0u) { return vec3f(0.); }
  let sky = sample_environment_with_pdf();
  let cosine_pdf = sky.d.y / PI;
  if (cosine_pdf <= 0. || sky.pdf <= 0.) { return vec3f(0.); }
  var tr = vec3f(1.);
  if (shadows_on()) { tr = transmittance(p, sky.d, BIG); }
  let mis = sky.pdf * cosine_pdf / (sky.pdf * sky.pdf + cosine_pdf * cosine_pdf);
  return tr * environment(sky.d) * (P.env_horizon.w * mis);
}

// A shadow on the backdrop is grey. Whatever tints it counts as in Cycles' shadow
// catcher, all colours alike: by how bright they look, the glow of a blue screen
// would all but vanish.
const CATCHER = vec3f(1. / 3.);
// What a point of the floor receives, and would with nothing in the way.
// Divide only after pooling the light observations.
var<private> receiver_energy: vec2f;
var<private> receiver_ray: vec3f;

// A specular object can send light back to the shadow catcher, including
// light from other diffuse surfaces that the caustic photon pass never sees.
// Media need their own camera-ray radiance, so keep them on the original path.
fn bounce_receiver() -> bool {
  return (mode() == 0u || mode() == 2u || mode() == 3u) && medium_majorant() <= 0.;
}

// Scramble the sample order separately for each light.
// The odd multiplier on reversed bits permutes every power-of-two prefix.
// A separate digital shift preserves a uniform marginal on each axis.
// Sobol's sequence beyond its first dimension, which is the index with its bits
// reversed: what each bit of the index flips in the next four.
const SOBOL = array<vec4u, 24>(
  vec4u(0x80000000u, 0x80000000u, 0x80000000u, 0x80000000u),
  vec4u(0xc0000000u, 0xc0000000u, 0xc0000000u, 0x40000000u),
  vec4u(0xa0000000u, 0x60000000u, 0x20000000u, 0x20000000u),
  vec4u(0xf0000000u, 0x90000000u, 0x50000000u, 0xb0000000u),
  vec4u(0x88000000u, 0xe8000000u, 0xf8000000u, 0xf8000000u),
  vec4u(0xcc000000u, 0x5c000000u, 0x74000000u, 0xdc000000u),
  vec4u(0xaa000000u, 0x8e000000u, 0xa2000000u, 0x7a000000u),
  vec4u(0xff000000u, 0xc5000000u, 0x93000000u, 0x9d000000u),
  vec4u(0x80800000u, 0x68800000u, 0xd8800000u, 0x5a800000u),
  vec4u(0xc0c00000u, 0x9cc00000u, 0x25400000u, 0x2fc00000u),
  vec4u(0xa0a00000u, 0xee600000u, 0x59e00000u, 0xa1600000u),
  vec4u(0xf0f00000u, 0x55900000u, 0xe6d00000u, 0xf0b00000u),
  vec4u(0x88880000u, 0x80680000u, 0x78080000u, 0xda880000u),
  vec4u(0xcccc0000u, 0xc09c0000u, 0xb40c0000u, 0x6fc40000u),
  vec4u(0xaaaa0000u, 0x60ee0000u, 0x82020000u, 0x81620000u),
  vec4u(0xffff0000u, 0x90550000u, 0xc3050000u, 0x40bb0000u),
  vec4u(0x80008000u, 0xe8808000u, 0x208f8000u, 0x22878000u),
  vec4u(0xc000c000u, 0x5cc0c000u, 0x51474000u, 0xb3c9c000u),
  vec4u(0xa000a000u, 0x8e606000u, 0xfbea2000u, 0xfb65a000u),
  vec4u(0xf000f000u, 0xc5909000u, 0x75d93000u, 0xddb2d000u),
  vec4u(0x88008800u, 0x6868e800u, 0xa0858800u, 0x78022800u),
  vec4u(0xcc00cc00u, 0x9c9c5c00u, 0x914e5400u, 0x9c0b3c00u),
  vec4u(0xaa00aa00u, 0xeeee8e00u, 0xdbe79e00u, 0x5a0fb600u),
  vec4u(0xff00ff00u, 0x5555c500u, 0x25db6d00u, 0x2d0ddb00u),
);
// Shuffles the halves of every interval at random. The set stays as even, and
// has no lattice left that glass could bend into stripes.
fn owen_scramble(value: u32, key: u32) -> u32 {
  var x = reverseBits(value);
  x ^= x * 0x3d20adeau;
  x += key;
  x *= (key >> 16u) | 1u;
  x ^= x * 0x05526c56u;
  x ^= x * 0x53a22864u;
  return reverseBits(x);
}
// Point `k` of an even set in the square.
fn even_point(k: u32, stream: u32) -> vec2f {
  var second = 0u;
  for (var left = k & 0xffffffu; left != 0u; left &= left - 1u) { second ^= SOBOL[countTrailingZeros(left)].x; }
  let key = pcg(stream + 0x6b43a9b5u);
  let point = vec2u(owen_scramble(reverseBits(k), key), owen_scramble(second, pcg(key)));
  return vec2f(point >> vec2u(8u)) * (1. / 16777216.);
}
var<private> floor_rank: u32;
// The place of a point of the stored floor in an order where every block of
// 2, 4, 8... by as many points holds successive numbers. The four parts of a
// block come in a random order, so no pattern shows.
fn floor_order(at: vec2u) -> u32 {
  var rank = 0u;
  for (var bit = 10u; bit > 0u; bit--) {
    let part = ((at.x >> (bit - 1u)) & 1u) | (((at.y >> (bit - 1u)) & 1u) << 1u);
    rank = (rank << 2u) | (part ^ (pcg(pcg(rank) + bit) & 3u));
  }
  return rank;
}
fn light_uv_stratum(stream: u32) -> vec2f {
  // Neighbours on the stored floor share out one even set of points: what
  // cleaning averages over is then nearly right before it is cleaned.
  if (floor_solve) { return even_point(floor_rank + path_sample, stream ^ ((P.dims.z - 1u) * 0x9e3779b9u)); }
  let key = pcg(cur_pixel_idx ^ pcg(stream + 0x3217d8adu));
  let permuted = reverseBits(reverseBits(path_sample) * (key | 1u));
  return film_sample(pcg(key ^ 0x7491a52bu), permuted);
}

// In a video the same goes for the pixels that see the floor: with points of
// their own they clump, and cleaning makes blotches of the clumps. Every ray
// takes `each` of the set, and a frame has a set of its own. Rays past the
// usual few start another one, or they would take their neighbours' points.
fn floor_pixel_point(stream: u32, each: u32, k: u32) -> vec2f {
  let rays = 4u * max(P.dims.w, 1u);
  let at = vec2u(cur_pixel_idx % P.dims.x, cur_pixel_idx / P.dims.x);
  let ray = qmc_index();
  // Which ray gets which point is up to each pixel: a ray goes through its own
  // corner of the pixel, and at an outline only some of those see the floor.
  let turn = pcg(qmc_pixel() ^ 0x5bd1e995u);
  return even_point((floor_order(at) * rays + (ray + (turn & 0xffffu)) % rays) * each + k, pcg(stream ^ frame_turn) + ray / rays);
}

// One lamp's light on the studio floor, with and without the objects. The
// temporal resolve works on the inverse of a steep display curve, where a
// single shadow ray turns a penumbra into bright and dark specks and pulls
// its average toward white. Average here, before that curve. Four spread
// rays settle lit and fully shadowed floor. Only a mixed result, a real
// penumbra, pays for the rest.
fn catcher_light(p: vec3f, light: Light, index: u32) -> vec2f {
  let n = vec3f(0., 1., 0.);
  let casts = shadows_on() && !shadowless(light);
  let first = (P.dims.z * max(P.dims.w, 1u) + cur_sample_idx) * 16u;
  var sum = vec2f(0.);
  var low = 1.;
  var high = 0.;
  var count = 4u;
  var k = 0u;
  while (k < count) {
    let s = sample_light_uv(light, p, qmc_point(qmc_pixel(), 5u + index, first + k));
    k++;
    if (s.pdf > 0.) {
      let e = max(dot(n, s.dir), 0.) * dot(s.radiance, CATCHER) / s.pdf * hidden_share(index, p, n, s);
      var seen = 1.;
      if (e > 0. && casts) { seen = dot(transmittance(p, s.dir, s.dist), CATCHER); }
      low = min(low, seen);
      high = max(high, seen);
      sum += e * vec2f(seen, 1.);
    }
    if (k == 4u && high - low > 0.02) { count = 16u; }
  }
  return sum / f32(count);
}

// Separating axes for a ray and the world box. A floor sample can lie
// far outside the scene. Reject only definite misses, with padding for
// grazing rays and large offsets. Media can attenuate even a clear ray.
fn catcher_miss(p: vec3f, dir: vec3f) -> bool {
  // Native opaque kernels always trace mode 3, including dynamic variants.
  if (opaque_native || mode() != 0u || cap_on(8u) || P.extent.w == 0.) { return false; }
  let to = P.bounds.xyz - p;
  let m = abs(to);
  let pad = 1e-4 * max(max(m.x, m.y), max(m.z, P.bounds.w)) + 1e-4;
  let e = P.extent.xyz + vec3f(pad);
  if (any((m > e) & (to * dir < vec3f(0.)))) { return true; }
  let a = abs(dir);
  let projected = e.yzx * a.zxy + e.zxy * a.yzx;
  return any(abs(cross(to, dir)) > projected);
}

fn lamp_ahead(p: vec3f, dir: vec3f) -> bool {
  for (var i = 0u; i < P.counts.x; i++) {
    if (hit_light(p, dir, light_at(i)) < BIG) { return true; }
  }
  return false;
}

// Shadow catcher: how much of the floor's light at `p` the objects leave.
fn catcher_ratio(p: vec3f) -> f32 {
  var free = 0.0;
  var lit = 0.0;
  let n = vec3f(0.0, 1.0, 0.0);
  let live = mode() == 1u;
  // Live: one light, picked at random, stands in for all of them.
  // Final and Instant Neural evaluate all lights for noise-free studio floor shadows.
  var first = 0u;
  var last = P.counts.x;
  if (live && P.counts.x > 0u) { first = min(u32(rnd() * f32(P.counts.x)), P.counts.x - 1u); last = first + 1u; }
  for (var i = first; i < last; i++) {
    if (!light_links_surface(i, 0u)) { continue; }
    let light = light_at(i);
    if (mode() == 2u && P.counts.x <= 8u) {
      let e = catcher_light(p, light, i);
      free += e.y;
      lit += e.x;
      continue;
    }
    var uv = rnd2();
    if (bounce_receiver() && mode() == 3u) { uv = floor_pixel_point(5u + i, 1u, 0u); }
    if (mode() == 0u && bounce_receiver()) { uv = light_uv_stratum(2u + i); }
    let s = sample_light_uv(light, p, uv);
    if (s.pdf <= 0.0) { continue; }
    let e = max(dot(n, s.dir), 0.0) * dot(s.radiance, CATCHER) / s.pdf * hidden_share(i, p, n, s);
    free += e;
    if (e > 0.0) {
      if (catcher_miss(p, s.dir)) { lit += e; continue; }
      lit += e * select(1.0, dot(transmittance(p, s.dir, s.dist), CATCHER), shadows_on() && !shadowless(light));
    }
  }
  if (live) { free *= f32(P.counts.x); lit *= f32(P.counts.x); }
  // Cosine-weighted dome samples: soft contact occlusion.
  let native = mode() == 3u;
  let dome = select(select(2, 1, live), 4, mode() == 2u);
  for (var k = 0; k < dome; k++) {
    var u = rnd2();
    if (mode() == 0u && bounce_receiver()) {
      // The two cosine samples cover opposite quadrants. The first
      // covers the full hemisphere for indirect return.
      u = light_uv_stratum(0u);
      if (k == 1) { u = fract(u + vec2f(0.5)); }
    } else if (native) {
      u = floor_pixel_point(4u, 2u, u32(k));
    } else if (mode() == 2u) {
      let cell = k;
      u = (vec2f(f32(cell & 1), f32((cell >> 1) & 1)) + u) * 0.5;
    }
    let dir = cosine_dir(n, u);
    // A cosine-weighted sample estimates irradiance as pi times radiance.
    // Use the authored sky for analytic gradients as well as HDR maps.
    // Bounced light stops at a lamp's panel, and finds none of the sky behind it.
    let sky = map_count() != 0u || !lamp_ahead(p, dir);
    let e = select(0., PI * dot(environment(dir), CATCHER) / f32(dome), sky);
    free += e;
    var visible = 1.;
    if (!catcher_miss(p, dir)) {
      visible = select(1.0, ambient_visibility(p, dir, 4000.0), shadows_on());
    }
    lit += e * visible;
    // Follow a blocked cosine sample through the same path integrator.
    // Rotate the chosen stratum so its marginal covers the hemisphere.
    let chosen = select(
      select(i32((pcg(cur_pixel_idx ^ 0x875ff179u) ^ (cur_sample_idx / 2u)) & 1u),
             i32((pcg(cur_pixel_idx ^ 0x875ff179u) ^ P.dims.z ^ cur_sample_idx) & 3u),
             mode() == 2u),
      0, mode() == 0u);
    if (bounce_receiver() && visible == 0. && k == chosen) {
      receiver_ray = dir;
    }
  }
  if (free <= 0.0) { return 1.0; }
  // Retain full energy until the final display matte is resolved. A
  // physical receiver or reflected floor uses the unclamped irradiance.
  if (spec_on(8192u) && P.caustic.z > 0.5 && mode() != 1u) { lit += dot(floor_caustic(p), CATCHER); }
  if (bounce_receiver() || (mode() == 0u && P.caustic.z > 1.5)) {
    receiver_energy = vec2f(lit, free);
  }
  return lit / free;
}

fn decode_srgb(c: vec3f) -> vec3f {
  return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}

fn map_texel(layer: f32, uv: vec2f) -> vec4f {
  return textureSampleLevel(maps, map_samp, fract(uv), i32(layer), sample_mip_lod);
}

// Continuous object-space noise, shared by native Metal and portable WebGPU.
// Fine bump fades below a pixel footprint to avoid sparkling while orbiting.
fn nature_hash(p:vec3i)->f32 {return f32(pcg((bitcast<u32>(p.x)*1597334677u) ^ (bitcast<u32>(p.y)*3812015801u) ^ (bitcast<u32>(p.z)*2798796415u)))*(1./4294967296.);}
fn nature_noise(p:vec3f)->f32 {
  let i=vec3i(floor(p));let f=fract(p);let u=f*f*(3.-2.*f);
  return mix(mix(mix(nature_hash(i),nature_hash(i+vec3i(1,0,0)),u.x),mix(nature_hash(i+vec3i(0,1,0)),nature_hash(i+vec3i(1,1,0)),u.x),u.y),mix(mix(nature_hash(i+vec3i(0,0,1)),nature_hash(i+vec3i(1,0,1)),u.x),mix(nature_hash(i+vec3i(0,1,1)),nature_hash(i+vec3i(1,1,1)),u.x),u.y),u.z);
}
fn wrap_imported(value:f32,mode:f32,dimension:f32)->f32 {
  if(mode<0.5){return fract(value);}
  let half_pixel=0.5/dimension;
  if(mode<1.5){return clamp(value,half_pixel,1.-half_pixel);}
  return clamp(1.-abs(2.*fract(value*0.5)-1.),half_pixel,1.-half_pixel);
}
fn sample_imported_map(map:TextureMap,uv0:vec2f,uv1:vec2f)->vec4f {
  if(map.info.x<0.){return vec4f(1.);}
  let uv=vec3f(select(uv0,uv1,map.info.y>0.5),1.);
  let transformed=vec2f(dot(map.u.xyz,uv),dot(map.v.xyz,uv));
  var at = fract(transformed);
  if (map.info.z >= 0.5 || map.info.w >= 0.5) {
    let dimensions=vec2f(textureDimensions(maps));
    at=vec2f(wrap_imported(transformed.x,map.info.z,dimensions.x),wrap_imported(transformed.y,map.info.w,dimensions.y));
  }
  return textureSampleLevel(maps,map_samp,at,i32(map.info.x),0.);
}
fn imported_texel(material:u32,slot:u32,uv0:vec2f,uv1:vec2f)->vec4f {
  return sample_imported_map(materials[material].physical_maps[slot],uv0,uv1);
}
fn imported_normal(material:u32,slot:u32,uv0:vec2f,uv1:vec2f,n:vec3f,ng:vec3f,instance:u32,tri_idx:u32,scale:vec2f)->vec3f {
  let map=materials[material].physical_maps[slot];
  var local_tangent:vec4f;
  if(map.info.y>0.5){local_tangent=tris[tri_idx].tangent_secondary;}
  else{local_tangent=tris[tri_idx].tangent;}
  let raw=world_tangent(instance,local_tangent);
  let tangent=raw.xyz;
  if(dot(tangent,tangent)<1e-10){return n;}
  let tg=safe_normalize(tangent-n*dot(n,tangent));let bt=cross(n,tg)*raw.w;
  let determinant=map.u.x*map.v.y-map.u.y*map.v.x;
  if(abs(determinant)<1e-10){return n;}
  let transformed=safe_normalize(tg*map.v.y-bt*map.v.x)*sign(determinant);
  let bitangent=cross(n,transformed)*raw.w*sign(determinant);
  let pixel=sample_imported_map(map,uv0,uv1).xyz*2.-1.;
  let normal=transformed*pixel.x*scale.x+bitangent*pixel.y*scale.y+n*pixel.z;
  if(dot(normal,normal)<1e-10){return n;}
  let mapped=safe_normalize(normal);return select(n,mapped,dot(mapped,ng)>0.);
}

// Layer overrides share a word with the instance-color flag. Decode in integer
// space so absent overrides do not require a negative float-to-uint conversion.
fn hit_object(h:Hit)->u32 {
  let flags=u32(sdata[inst_base(h.inst)+4u].w);
  if((flags>>1u)>0u){return (flags>>1u)-1u;}
  return u32(tris[u32(h.tri)].uv2m.w);
}

// Keep perturbed/smooth normals from reflecting rays below the geometric face
// (matching Cycles' ensure_valid_reflection), eliminating grazing dark fringes.
fn ensure_valid_reflection(ng: vec3f, v: vec3f, n: vec3f) -> vec3f {
  return strand_normal(ng, v, n);
}

// Cycles' own form of the same limit, for fabric: a strand has few sides, so
// much of it turns away from the eye well before its edge. The tilt from the
// real face shrinks in its own plane until the mirror ray clears that face:
// with t the tilt, a*cos(2t) + b*sin(2t) = limit. This never jumps.
fn strand_normal(ng: vec3f, v: vec3f, n: vec3f) -> vec3f {
  let a = dot(ng, v);
  if (a <= 1e-6) { return select(n, ng, dot(n, v) <= 0.); }
  let limit = min(.01, .9 * a);
  if (dot(n, v) > 0. && 2. * dot(n, v) * dot(n, ng) - a >= limit) { return n; }
  let across = n - ng * dot(n, ng);
  if (dot(across, across) <= 1e-12) { return ng; }
  let tangent = normalize(across);
  let b = dot(tangent, v);
  let root = sqrt(max(0., b * b + (a - limit) * (a + limit)));
  let slope = select((a - limit) / max(root - b, 1e-8), (root + b) / (a + limit), b >= 0.);
  return normalize(ng + slope * tangent);
}

struct Surface { p: vec3f, n: vec3f, ng: vec3f, uv: vec2f, m: Material, object: u32 }

fn smooth_normal(h: Hit) -> vec3f {
  let t = tris[u32(h.tri)];
  return safe_normalize(normal_to_world(h.inst, t.n0.xyz * (1. - h.b.x - h.b.y) + t.n1.xyz * h.b.x + t.n2.xyz * h.b.y));
}

// ── Looks written by agents ─────────────────────────────
// A pattern, a sky or a surface's own way of taking light, as a short program
// that is run for each point seen. Packed by World::program(); the operations
// are those of tape.rs in pm-code3d, by number. Light that has bounced off
// something rough takes the colours at the corners and the sky's picture.
fn looks_on() -> bool { return spec2_on(4096u); }
var<private> coarse_look: bool = false;
const LOOK_REGISTERS: u32 = 32u;
const LOOK_INPUTS: u32 = 25u;
fn look_base() -> u32 { let volumes = world_row(4u); return world_base() + u32(volumes.x) + 4u * u32(volumes.y); }
fn look_mix(x: i32, y: i32, z: i32) -> u32 {
  var h = (bitcast<u32>(x) * 0x8da6b343u) ^ (bitcast<u32>(y) * 0xd8163841u) ^ (bitcast<u32>(z) * 0xcb1ab31fu);
  h = (h ^ (h >> 15u)) * 0x2c1b3c6du;
  h = (h ^ (h >> 12u)) * 0x297a2d39u;
  return h ^ (h >> 15u);
}
fn look_slope(i: vec3i, f: vec3f, corner: vec3i) -> f32 {
  let h = look_mix(i.x + corner.x, i.y + corner.y, i.z + corner.z);
  let g = vec3f(vec3u(h, h >> 10u, h >> 20u) & vec3u(1023u)) * (2. / 1023.) - 1.;
  return dot(g, f - vec3f(corner));
}
fn look_noise(p: vec3f) -> f32 {
  let whole = floor(p);
  let i = vec3i(whole);
  let f = p - whole;
  let e = f * f * f * (f * (f * 6. - 15.) + 10.);
  let low = vec4f(look_slope(i, f, vec3i(0, 0, 0)), look_slope(i, f, vec3i(0, 1, 0)), look_slope(i, f, vec3i(0, 0, 1)), look_slope(i, f, vec3i(0, 1, 1)));
  let high = vec4f(look_slope(i, f, vec3i(1, 0, 0)), look_slope(i, f, vec3i(1, 1, 0)), look_slope(i, f, vec3i(1, 0, 1)), look_slope(i, f, vec3i(1, 1, 1)));
  let x = mix(low, high, e.x);
  let y = mix(x.xz, x.yw, e.y);
  return mix(y.x, y.y, e.z) * 1.35;
}
fn look_cell(p: vec3f) -> f32 {
  let whole = floor(p);
  let i = vec3i(whole);
  var best = 9.;
  for (var k = 0; k < 27; k++) {
    let c = vec3i(k % 3, (k / 3) % 3, k / 9) - 1;
    let h = look_mix(i.x + c.x, i.y + c.y, i.z + c.z);
    let d = whole - p + vec3f(c) + vec3f(vec3u(h, h >> 10u, h >> 20u) & vec3u(1023u)) / 1023.;
    best = min(best, dot(d, d));
  }
  return sqrt(best);
}
// Rows: how many instructions, whether a glow is a share of the colour; which
// registers hold the twelve answers (-1: none); instructions, two to a row;
// constants, four to a row.
fn look_run(at: u32, given: ptr<function, array<f32, 25>>) -> array<f32, 12> {
  var r: array<f32, 32>;
  let count = u32(sdata[at].x);
  let fixed = at + 4u + (count + 1u) / 2u;
  for (var k = 0u; k < count; k++) {
    let row = sdata[at + 4u + (k >> 1u)];
    let word = vec2u(select(row.xy, row.zw, (k & 1u) == 1u));
    let op = word.x & 255u;
    if (op == 0u) { r[(word.x >> 8u) & 31u] = (*given)[min(word.y, LOOK_INPUTS - 1u)]; continue; }
    let from_ = vec3u(word.y & 255u, (word.y >> 8u) & 255u, word.y >> 16u);
    var v: vec3f;
    for (var j = 0u; j < 3u; j++) {
      let s = from_[j];
      if (s < LOOK_REGISTERS) { v[j] = r[s]; }
      else { let c = s - LOOK_REGISTERS; v[j] = sdata[fixed + (c >> 2u)][c & 3u]; }
    }
    let a = v.x;
    let b = v.y;
    var o = 0.;
    switch (op) {
      case 3u: { o = a + b; }
      case 4u: { o = a - b; }
      case 5u: { o = a * b; }
      case 6u: { if (b != 0.) { o = a / b; } }
      case 7u: { if (b != 0.) { o = a - b * floor(a / b); } }
      case 8u: { if (a > 0.) { o = exp(clamp(b * log(a), -87., 88.)); } }
      case 9u: { o = min(a, b); }
      case 10u: { o = max(a, b); }
      case 11u: { if (a != 0. || b != 0.) { o = atan2(a, b); } }
      case 12u: { o = select(0., 1., a < b); }
      case 13u: { o = select(0., 1., a <= b); }
      case 14u: { o = select(0., 1., a == b); }
      case 15u: { o = select(v.z, b, a != 0.); }
      case 16u: { o = -a; }
      case 17u: { o = abs(a); }
      case 18u: { o = floor(a); }
      case 19u: { o = ceil(a); }
      case 20u: { o = sign(a) * floor(abs(a) + .5); }
      case 21u: { o = a - floor(a); }
      case 22u: { o = sqrt(max(a, 0.)); }
      case 23u: { o = sin(a); }
      case 24u: { o = cos(a); }
      case 25u: { o = tan(a); }
      case 26u: { o = asin(clamp(a, -1., 1.)); }
      case 27u: { o = acos(clamp(a, -1., 1.)); }
      case 28u: { o = exp(clamp(a, -87., 88.)); }
      case 29u: { o = log(max(a, 1e-37)); }
      case 30u: { o = sign(a); }
      case 31u: { o = look_noise(v); }
      case 32u: {
        // Two zeros of different sign are the same number.
        let q = select(v.xy, vec2f(0.), v.xy == vec2f(0.));
        o = f32(look_mix(bitcast<i32>(q.x), bitcast<i32>(q.y), 0x51f1) >> 8u) * (1. / 16777216.);
      }
      case 33u: { o = look_cell(v); }
      default: {}
    }
    r[(word.x >> 8u) & 31u] = o;
  }
  var out: array<f32, 12>;
  for (var k = 0u; k < 12u; k++) {
    let s = sdata[at + 1u + (k >> 2u)][k & 3u];
    if (s < 0.) { continue; }
    let from_ = u32(s);
    var x = 0.;
    if (from_ < LOOK_REGISTERS) { x = r[from_]; }
    else { let c = from_ - LOOK_REGISTERS; x = sdata[fixed + (c >> 2u)][c & 3u]; }
    out[k] = clamp(select(0., x, x == x), -1e6, 1e6);
  }
  return out;
}
fn look_has(at: u32, k: u32) -> bool { return sdata[at + 1u + (k >> 2u)][k & 3u] >= 0.; }
// The sky as painted, or its picture where there is no program for it.
fn environment_seen(d: vec3f) -> vec3f {
  if (!looks_on() || map_count() == 0u) { return environment(d); }
  let controls = world_row(1u);
  let program = u32(controls.z);
  if (program < 2u) { return environment(d); }
  let turn = vec2f(cos(controls.x), sin(controls.x));
  var given: array<f32, 25>;
  given[0] = d.x * turn.x - d.z * turn.y;
  given[1] = d.y;
  given[2] = d.z * turn.x + d.x * turn.y;
  let c = look_run(look_base() + program - 1u, &given);
  return decode_srgb(clamp(vec3f(c[0], c[1], c[2]), vec3f(0.), vec3f(200.))) * controls.y;
}
// Which programs a surface has: for its pattern, and for how it takes light.
fn looks_of(tri: i32) -> vec2u {
  let mi = u32(tris[u32(tri)].uv2m.z);
  let look = materials[mi].imported.sheen_color;
  return select(vec2u(look.xy), vec2u(0u), materials[mi].imported.physical3.w > .5);
}
// The point as the shape was made, before it was moved, bent or copied.
fn look_place(h: Hit) -> array<f32, 25> {
  let t = tris[u32(h.tri)];
  let w = vec3f(1. - h.b.x - h.b.y, h.b);
  let p = t.uv01_secondary.xyz * w.x + t.uv2_secondary.xyz * w.y + t.tangent_secondary.xyz * w.z;
  var n = vec3f(0.);
  let packed = vec3f(t.uv01_secondary.w, t.uv2_secondary.w, t.tangent_secondary.w);
  for (var k = 0u; k < 3u; k++) {
    let q = u32(packed[k]);
    n += oct_decode(vec2f(f32(q & 4095u), f32(q >> 12u)) * (2. / 4095.) - 1.) * w[k];
  }
  n = safe_normalize(n);
  let uv = t.uv01.xy * w.x + t.uv01.zw * w.y + t.uv2m.xy * w.z;
  var given: array<f32, 25>;
  given[0] = p.x; given[1] = p.y; given[2] = p.z;
  given[3] = n.x; given[4] = n.y; given[5] = n.z;
  given[6] = uv.x; given[7] = uv.y; given[8] = t.uv2m.w;
  return given;
}
fn look_paint(h: Hit, m: ptr<function, Material>) {
  let program = looks_of(h.tri).x;
  if (program == 0u) { return; }
  let at = look_base() + program;
  var given = look_place(h);
  let o = look_run(at, &given);
  if (look_has(at, 0u)) { (*m).base = vec4f(decode_srgb(clamp(vec3f(o[0], o[1], o[2]), vec3f(0.), vec3f(1.))), (*m).base.w); }
  if (look_has(at, 3u)) {
    let glow = max(vec3f(o[3], o[4], o[5]), vec3f(0.));
    (*m).emit = vec4f(select(decode_srgb(min(glow, vec3f(200.))), (*m).base.xyz * glow.x, sdata[at].y > .5), (*m).emit.w);
  }
  if (look_has(at, 6u)) { (*m).spec.x = clamp(o[6], .02, 1.); }
  if (look_has(at, 7u)) { (*m).base.w = clamp(o[7], 0., 1.); }
  if (look_has(at, 8u)) { (*m).spec.y = clamp(o[8], 0., 1.); }
}
fn encode_srgb(c: vec3f) -> vec3f {
  return select(1.055 * pow(max(c, vec3f(0.)), vec3f(1. / 2.4)) - .055, c * 12.92, c <= vec3f(.0031308));
}
// How a point is lit, for a surface that draws itself: 1 where it faces the
// strongest light and nothing stands between. Always the same for the same
// point, so that an edge drawn from it is clean.
struct Lit { to: vec3f, level: f32, tint: vec3f }
fn look_light(p: vec3f, n: vec3f, ng: vec3f) -> Lit {
  let weigh = vec3f(.2126, .7152, .0722);
  var best = 0.;
  var main_light = vec3f(1.);
  var to = vec3f(0., 1., 0.);
  var lit = vec3f(0.);
  let origin = p + ng * ray_epsilon();
  let rig = look_base();
  let lamps = min(P.counts.x, 32u);
  for (var i = 0u; i <= lamps; i++) {
    var dir: vec3f;
    var e: vec3f;
    var far = BIG;
    var blocked = shadows_on();
    if (i == lamps) {
      // The sun of a painted sky.
      let sun = sdata[rig + 1u];
      if (map_count() == 0u || all(sun.xyz <= vec3f(0.))) { break; }
      let controls = world_row(1u);
      let d = sdata[rig].xyz;
      let turn = vec2f(cos(controls.x), sin(controls.x));
      dir = vec3f(d.x * turn.x + d.z * turn.y, d.y, d.z * turn.x - d.x * turn.y);
      e = sun.xyz * controls.y;
    } else {
      if (!light_links_surface(i, shading.light_group)) { continue; }
      let l = light_at(i);
      // The middle of a panel, or of a round lamp's disk.
      let s = sample_light_proposal(l, p, select(vec2f(0.), vec2f(.5), light_kind(l) == 0u), PanelGlint());
      if (!(s.pdf > 0.)) { continue; }
      dir = s.dir;
      e = s.radiance / s.pdf;
      far = s.dist;
      blocked = blocked && !shadowless(l);
    }
    let strength = dot(e, weigh);
    if (!(strength > 0.) || strength > 1e20) { continue; }
    if (strength > best) { best = strength; to = dir; main_light = e; }
    let facing = dot(n, dir);
    if (facing <= 0.) { continue; }
    // Close to its edge the round side of a coarse mesh would shade itself.
    if (blocked && facing > .1) { e *= surface_transmittance(origin, dir, far); }
    lit += e * facing;
  }
  if (best == 0.) { return Lit(to, .5 + .5 * n.y, vec3f(1.)); }
  let hue = lit + .02 * main_light;
  return Lit(to, clamp(dot(lit, weigh) / best, 0., 1.), encode_srgb(hue / max(hue.x, max(hue.y, hue.z))));
}
// What a surface that draws itself comes to: a plain colour, which the display
// curve turns back into the one asked for.
fn look_shade(program: u32, h: Hit, sf: Surface, n: vec3f, ng: vec3f, rd: vec3f, own: Material) -> Material {
  let light = look_light(sf.p, n, ng);
  let color = encode_srgb(own.base.xyz);
  var given = look_place(h);
  given[9] = n.x; given[10] = n.y; given[11] = n.z;
  given[12] = -rd.x; given[13] = -rd.y; given[14] = -rd.z;
  given[15] = light.to.x; given[16] = light.to.y; given[17] = light.to.z;
  given[18] = color.x; given[19] = color.y; given[20] = color.z;
  given[21] = light.level;
  given[22] = light.tint.x; given[23] = light.tint.y; given[24] = light.tint.z;
  let o = look_run(look_base() + program, &given);
  let seen = decode_srgb(clamp(vec3f(o[0], o[1], o[2]), vec3f(0.), vec3f(1.)));
  // The brighter a channel, the more the curve whitens the others, so a strong
  // colour has a brightest it can be shown at. Keep its hue and go up to that.
  let top = max(seen.x, max(seen.y, seen.z));
  let grey = min(seen.x, min(seen.y, seen.z)) / max(top, 1e-6);
  let room = clamp(grey + .004, 0., .98);
  let lift = room / (1. - room) / .15 + .48;
  let most = min(.975, 1. - .5 * (lift - sqrt(max(lift * lift - .2304, 0.))));
  let light_ = inv_neutral_trace(seen * min(1., most / max(top, 1e-6))) + max(top - .975, 0.) * 80. * smoothstep(.9, 1., grey);
  return look_plain(own, seen, light_ / max(P.env_zenith.w, 1e-4));
}
fn look_plain(own: Material, color: vec3f, light: vec3f) -> Material {
  var m = own;
  m.base = vec4f(color, 0.);
  m.spec = vec4f(1., 0., 0., 0.);
  m.layers = vec4f(0.);
  m.emit = vec4f(light, 0.);
  m.policy.y = f32(u32(m.policy.y) | 8u);
  return m;
}

// The hit's position, normals and material with its texture maps applied.
fn surface(ro: vec3f, rd: vec3f, h: Hit) -> Surface {
  let i = u32(h.tri);
  let w = 1.0 - h.b.x - h.b.y;
  let p = ro + rd * h.t;
  let p0 = pos[3u * i].xyz;
  let e1 = pos[3u * i + 1u].xyz - p0;
  let e2 = pos[3u * i + 2u].xyz - p0;
  let world_scale = world_size(h.inst);
  note_epsilon(p, h.t, widest(e1, e2) * world_scale);
  let ng_l = cross(e1, e2);
  let tn0 = tris[i].n0;
  let tn1 = tris[i].n1;
  let tn2 = tris[i].n2;
  let uv2m = tris[i].uv2m;
  let n_l = tn0.xyz * w + tn1.xyz * h.b.x + tn2.xyz * h.b.y;
  var ng: vec3f;
  var n: vec3f;
  if (spec2_on(1024u)) {
    // Geometry is stored in its model's space; normals go to world space.
    let no = inst_base(h.inst) + 3u;
    let nm0 = sdata[no].xyz;
    let nm1 = sdata[no + 1u].xyz;
    let nm2 = sdata[no + 2u].xyz;
    ng = safe_normalize(vec3f(dot(nm0, ng_l), dot(nm1, ng_l), dot(nm2, ng_l)));
    n = safe_normalize(vec3f(dot(nm0, n_l), dot(nm1, n_l), dot(nm2, n_l)));
  } else {
    ng = safe_normalize(ng_l);
    n = safe_normalize(n_l);
  }
  if (dot(n,n) < 0.5) { n=ng; }
  if (dot(n, ng) < 0.0) { n = -n; } // normals and winding may disagree
  let mi = u32(uv2m.z);
  var m=materials[mi].base;
  var spec_color = vec4f(1., 1., 1., m.spec.x);
  var sheen_color = vec4f(1.);
  var thickness = 0.;
  var aniso_rot = 0.;
  var normal_scale_y = 1.;
  var uv = vec2f(0.0);
  var uv_secondary = vec2f(0.0);
  var map_mask = 0u;
  var is_imported = false;
  if (cap_on(16u)) {
    let p3 = materials[mi].imported.physical3;
    if (p3.w > 0.5) {
      is_imported = true;
      map_mask = u32(p3.z);
      normal_scale_y = p3.x;
      spec_color = materials[mi].imported.specular_color;
      if (cap_on(2048u) || cap_on(64u)) {
        sheen_color = materials[mi].imported.sheen_color;
      }
      if (spec_on(131072u)) {
        thickness = materials[mi].imported.physical.x;
      }
      if (spec_on(262144u)) {
        aniso_rot = materials[mi].imported.physical.y;
      }
      if (map_mask != 0u) {
        let uv01 = tris[i].uv01;
        uv = uv01.xy * w + uv01.zw * h.b.x + uv2m.xy * h.b.y;
        uv_secondary = uv;
        if (spec_on(2097152u) && (map_mask & 1048576u) != 0u) {
          let uv01_s = tris[i].uv01_secondary;
          let uv2_s = tris[i].uv2_secondary;
          uv_secondary = uv01_s.xy * w + uv01_s.zw * h.b.x + uv2_s.xy * h.b.y;
        }
      }
    }
  }
  if (!is_imported && (spec_on(524288u) || cap_on(32u) || cap_on(4096u))) {
    let uv01 = tris[i].uv01;
    uv = uv01.xy * w + uv01.zw * h.b.x + uv2m.xy * h.b.y;
  } else if (is_imported && map_mask == 0u && (cap_on(32u) || cap_on(4096u))) {
    let uv01 = tris[i].uv01;
    uv = uv01.xy * w + uv01.zw * h.b.x + uv2m.xy * h.b.y;
  }
  // Legacy Three/OBJ maps upload top-down rows into native textures. Sampling
  // V with the opposite origin preserves the original tangent basis. Physical
  // glTF slots below have their own UV transform and must not inherit this.
  let map_uv=select(uv,vec2f(uv.x,1.-uv.y),(u32(m.policy.y)&128u)!=0u);
  if(cap_on(16u) && is_imported){
    if (map_mask != 0u) {
      if ((map_mask & 1u) != 0u) {
        let c=imported_texel(mi,0u,uv,uv_secondary);
        m.base=vec4f(m.base.xyz*decode_srgb(c.rgb),m.base.w);m.extra.z*=c.a;
      }
      if ((map_mask & 2u) != 0u) {
        m.emit=vec4f(m.emit.xyz*decode_srgb(imported_texel(mi,1u,uv,uv_secondary).rgb),m.emit.w);
      }
      if (spec_on(2097152u)) {
        var orm_tex = vec4f(1.0);
        if ((map_mask & 4u) != 0u) {
          orm_tex = imported_texel(mi,2u,uv,uv_secondary);
          m.spec.x*=orm_tex.g;
        }
        if ((map_mask & 8u) != 0u) {
          if ((map_mask & 262144u) != 0u) { m.base.w*=orm_tex.b; }
          else { m.base.w*=imported_texel(mi,3u,uv,uv_secondary).b; }
        }
        if ((map_mask & 32u) != 0u) {
          var ao_r = orm_tex.r;
          if ((map_mask & 524288u) == 0u) { ao_r = imported_texel(mi,5u,uv,uv_secondary).r; }
          m.policy.x*=mix(1.,ao_r,materials[mi].imported.physical2.w);
        }
        if (spec_on(134217728u) && (map_mask & 64u) != 0u) { m.spec.y*=imported_texel(mi,6u,uv,uv_secondary).r; }
        if (spec_on(134217728u) && (map_mask & 128u) != 0u) { m.spec.z*=imported_texel(mi,7u,uv,uv_secondary).g; }
        if (spec_on(131072u) && (map_mask & 512u) != 0u) { m.spec.w*=imported_texel(mi,9u,uv,uv_secondary).r; }
        if (spec_on(131072u) && (map_mask & 1024u) != 0u) { thickness*=imported_texel(mi,10u,uv,uv_secondary).g; }
        if ((map_mask & 2048u) != 0u) { m.extra.y*=imported_texel(mi,11u,uv,uv_secondary).a; }
        if ((map_mask & 4096u) != 0u) {
          spec_color=vec4f(spec_color.rgb*decode_srgb(imported_texel(mi,12u,uv,uv_secondary).rgb),spec_color.w);
        }
        if (cap_on(2048u) && (map_mask & 16384u) != 0u) {
          spec_color.w*=imported_texel(mi,14u,uv,uv_secondary).a;
        }
        if (cap_on(2048u) && (map_mask & 8192u) != 0u) {
          sheen_color=vec4f(sheen_color.rgb*decode_srgb(imported_texel(mi,13u,uv,uv_secondary).rgb),sheen_color.w);
        }
        if (cap_on(64u) && (map_mask & 32768u) != 0u) {
          sheen_color.w*=imported_texel(mi,15u,uv,uv_secondary).r;
        }
        if (spec_on(262144u) && (map_mask & 131072u) != 0u) {
          let a=imported_texel(mi,17u,uv,uv_secondary);m.extra.w*=a.b;
          let direction=a.rg*2.-1.;if(dot(direction,direction)>1e-8){aniso_rot+=atan2(direction.y,direction.x);}
        }
      }
    }
    if (cap_on(64u)) {
      if (spec_on(2097152u) && sheen_color.w > 0.) {
        var irid_g = 1.0;
        if ((map_mask & 65536u) != 0u) { irid_g = imported_texel(mi,16u,uv,uv_secondary).g; }
        m.layers.y = mix(materials[mi].imported.physical.w, materials[mi].imported.physical2.x, irid_g);
      } else {
        m.layers.y = 0.;
      }
    }
  }else if(spec_on(524288u)){
  if (m.maps.x >= 0.0) {
    let c = map_texel(m.maps.x, map_uv);
    m.base = vec4f(m.base.xyz * decode_srgb(c.rgb), m.base.w);
    m.extra.z *= c.a;
  }
  if (m.maps.y >= 0.0) { m.emit = vec4f(m.emit.xyz * decode_srgb(map_texel(m.maps.y, map_uv).rgb), m.emit.w); }
  if (m.maps.z >= 0.0 && m.maps2.x < 0.0 && m.maps2.y < 0.0) {
    let orm = map_texel(m.maps.z, map_uv);
    m.spec.x *= orm.g;
    m.base.w *= orm.b;
  }
  if (m.maps2.x >= 0.0) { m.spec.x *= map_texel(m.maps2.x, map_uv).g; }
  if (m.maps2.y >= 0.0) { m.base.w *= map_texel(m.maps2.y, map_uv).b; }
  if (m.maps2.z >= 0.0) { m.policy.x *= map_texel(m.maps2.z, map_uv).r; }
  }
  if (spec_on(16777216u) && (u32(m.policy.y) & 16u) != 0u) {
    let c = unpack4x8unorm(bitcast<u32>(tn0.w)) * w + unpack4x8unorm(bitcast<u32>(tn1.w)) * h.b.x + unpack4x8unorm(bitcast<u32>(tn2.w)) * h.b.y;
    m.base = vec4f(m.base.xyz * c.rgb, m.base.w); m.extra.z *= c.a;
    if ((u32(m.policy.y) & 8u) != 0u) { m.emit = vec4f(m.emit.xyz*c.rgb,m.emit.w); }
  }
  if (looks_on() && !coarse_look) { look_paint(h, &m); }
  if (spec_on(33554432u)) {
    let instance_base=P.counts.x*4u+h.inst*9u;
    if((u32(max(sdata[instance_base+4u].w,0.))&1u)!=0u){
      let color=vec3f(sdata[instance_base+6u].w,sdata[instance_base+7u].w,sdata[instance_base+8u].w);
      m.base=vec4f(m.base.xyz*color,m.base.w);
      if((u32(m.policy.y)&8u)!=0u){m.emit=vec4f(m.emit.xyz*color,m.emit.w);}
    }
  }
  if (spec_on(67108864u) && m.extra.z < m.policy.z) { m.extra.z = 0.0; }
  var coat_normal=n;
  shading.sampled_level=packed_level(n);
  var tangent=vec3f(0.);
  if (spec_on(4194304u) || spec_on(262144u) || spec_on(524288u) || spec2_on(1u)) {
    if(cap_on(16u) && is_imported){
      if (spec_on(4194304u)) {
        if ((map_mask & 16u) != 0u) {
          n=imported_normal(mi,4u,uv,uv_secondary,n,ng,h.inst,i,vec2f(m.maps2.w,normal_scale_y));
        }
        if (spec_on(134217728u) && (map_mask & 256u) != 0u && m.spec.y>0.) {
          coat_normal=imported_normal(mi,8u,uv,uv_secondary,coat_normal,ng,h.inst,i,materials[mi].imported.physical2.yz);
        }
      }
      if (spec_on(262144u) && m.extra.w != 0.) {
        let anisotropy=materials[mi].physical_maps[17u];
        var aniso_tangent:vec4f;
        if(anisotropy.info.y>0.5){aniso_tangent=tris[i].tangent_secondary;}
        else{aniso_tangent=tris[i].tangent;}
        let raw=world_tangent(h.inst,aniso_tangent);
        tangent=raw.xyz;
        if(dot(tangent,tangent)>1e-10){
          tangent=safe_normalize(tangent-n*dot(n,tangent));var handed=raw.w;
          if(spec_on(2097152u) && (map_mask & 131072u) != 0u){
            let determinant=anisotropy.u.x*anisotropy.v.y-anisotropy.u.y*anisotropy.v.x;
            if(abs(determinant)>1e-10){tangent=safe_normalize(tangent*anisotropy.v.y-cross(n,tangent)*raw.w*anisotropy.v.x)*sign(determinant);handed*=sign(determinant);}
          }
          tangent=tangent*cos(aniso_rot)+cross(n,tangent)*handed*sin(aniso_rot);
        }
      }
    }else if((spec_on(524288u) && m.maps.w>=0.) || (spec_on(262144u) && m.extra.w != 0.) || (cap_on(32u) && spec2_on(1u) && m.policy.w == 7.)){
      let tri_tangent = world_tangent(h.inst,tris[i].tangent);
      tangent=tri_tangent.xyz;
      if(spec_on(524288u) && m.maps.w>=0. && dot(tangent,tangent)>0.){
        let texnormal=map_texel(m.maps.w,map_uv).xyz*2.-1.;let tn=vec3f(texnormal.xy*m.maps2.w,texnormal.z);
        let tg=safe_normalize(tangent-n*dot(n,tangent));let bt=cross(n,tg)*tri_tangent.w;
        let mapped=safe_normalize(tg*tn.x+bt*tn.y+n*tn.z);if(dot(mapped,ng)>0.){n=mapped;}
      }
    }
  }
  if(cap_on(32u) && m.policy.w>0.){
    let local=to_object(h.inst,p,1.);let kind=u32(m.policy.w);
    let footprint=length(p-P.cam_pos.xyz)*2.*P.cam_up.w/max(f32(P.dims.y),1.);
    if(kind==1u){m.spec.x=clamp(uv.x,.02,1.);m.base.w=clamp(uv.y,0.,1.);}
    if(kind==1u || kind==2u){
      let broad=nature_noise(local*0.65);let grain_fade=1.-smoothstep(.04,.3,footprint);var grain=.5;if(grain_fade>0.){grain=mix(.5,nature_noise(local*13.),grain_fade);}
      m.base=vec4f(m.base.xyz*mix(0.72,1.22,broad)*mix(0.86,1.12,grain),m.base.w);
      m.spec.x=clamp(m.spec.x+(grain-.5)*.15,.02,1.);
      let fade=1.-smoothstep(.015,.12,footprint);
      if(fade>0. && mode()!=1u){
        let q=local*38.;let h0=nature_noise(q);
        let grad=vec3f(nature_noise(q+vec3f(.08,0.,0.))-h0,nature_noise(q+vec3f(0.,.08,0.))-h0,nature_noise(q+vec3f(0.,0.,.08))-h0);
        let o=inst_base(h.inst)+3u;let bump=vec3f(dot(sdata[o].xyz,grad),dot(sdata[o+1u].xyz,grad),dot(sdata[o+2u].xyz,grad));let candidate=safe_normalize(n-(bump-n*dot(n,bump))*1.8*fade);
        if(dot(candidate,ng)>0.){n=candidate;}
      }
    }else if(kind==3u || kind==6u){
      let grooves=nature_noise(vec3f(local.x*48.,local.y*2.,local.z*48.));
      var bark=mix(.48,1.18,grooves);
      if(kind==6u){let stripe=nature_noise(vec3f(local.x*9.,local.y*65.,local.z*9.));bark=mix(.12,1.08,smoothstep(.25,.48,stripe));}
      m.base=vec4f(m.base.xyz*bark,m.base.w);
    }else if(kind==4u || kind==5u){
      let midrib=1.-smoothstep(.012,.045,abs(uv.x-.5));
      let veins=pow(max(0.,cos((uv.y+abs(uv.x-.5)*.7)*80.)),12.)*.09;
      m.base=vec4f(m.base.xyz*(.84+.22*uv.y+veins+midrib*.12),m.base.w);
    }else if(spec2_on(2u) && kind==8u){
      // Band-limited procedural bead-blasted anodized aluminum micro-grain
      // (Apple CNC anodized glass-bead finish: ~75-180 um micro-sparkle).
      // Multi-scale isotropic 3D bead frequencies resolve crisp fine grain in
      // macro close-ups on both mm-scale (MacBook preset) and m-scale (glTF)
      // geometry while prefiltering smoothly into GGX roughness at distance.
      let freqs = array<f32, 4>(5.5, 13.0, 5500.0, 13000.0);
      let amps = array<f32, 4>(0.022, 0.028, 0.022, 0.028);
      var grain_acc = 0.0;
      var grain_w = 0.0;
      var faded_var = 0.0;
      var bump_grad = vec3f(0.0);
      for (var oct = 0u; oct < 4u; oct++) {
        let f = freqs[oct];
        let pf = f * footprint;
        // Fade in only near the physical grain band (prevents mm-scale octaves
        // from creating coarse blotches in metre-scale scenes), fade out before Nyquist.
        let lo_in = smoothstep(0.08, 0.20, pf);
        let hi_out = 1.0 - smoothstep(0.45, 1.05, pf);
        let vis = lo_in * hi_out;
        let filtered = lo_in * (1.0 - hi_out);
        faded_var += filtered * (amps[oct] * amps[oct] * 0.35);
        if (vis > 0.001) {
          let q = local * f;
          let h0 = nature_noise(q);
          grain_acc += (h0 - 0.5) * vis;
          grain_w += vis;
          if (mode() != 1u) {
            let eps = 0.18;
            let gx = nature_noise(q + vec3f(eps, 0., 0.)) - h0;
            let gy = nature_noise(q + vec3f(0., eps, 0.)) - h0;
            let gz = nature_noise(q + vec3f(0., 0., eps)) - h0;
            bump_grad += vec3f(gx, gy, gz) * (amps[oct] * vis / eps);
          }
        }
      }
      if (grain_w > 0.0) {
        let g = grain_acc / max(grain_w, 1.0);
        m.base = vec4f(m.base.xyz * (1.0 + g * 0.045), m.base.w);
        m.spec.x = clamp(m.spec.x + g * 0.075, 0.04, 0.95);
      }
      if (faded_var > 0.0) {
        m.spec.x = clamp(sqrt(m.spec.x * m.spec.x + faded_var), 0.04, 0.95);
      }
      if (dot(bump_grad, bump_grad) > 1e-10) {
        let o = inst_base(h.inst) + 3u;
        let bump = vec3f(dot(sdata[o].xyz, bump_grad), dot(sdata[o+1u].xyz, bump_grad), dot(sdata[o+2u].xyz, bump_grad));
        let candidate = safe_normalize(n - (bump - n * dot(n, bump)));
        if (dot(candidate, ng) > 0.) { n = candidate; }
      }
    }
    if(kind==9u){
      // Fine relief of a stated strength and size, which may drift like
      // ripples. What is too fine to see widens the highlight instead.
      let own=materials[mi].imported.specular_color;
      var f=own.y;var part=own.x*.45;var slope=vec3f(0.);var lost=0.;
      for(var oct=0u;oct<select(5u,2u,mode()==1u);oct++){
        let seen=1.-smoothstep(.3,1.,f*footprint);
        lost+=part*part*(1.-seen*seen);
        if(seen>0.){
          let q=(local+own.z*select(vec3f(.9,.2,-.4),vec3f(-.5,.3,.8),(oct&1u)==1u))*f+vec3f(f32(oct)*7.3);
          let h0=nature_noise(q);
          slope+=vec3f(nature_noise(q+vec3f(.1,0.,0.))-h0,nature_noise(q+vec3f(0.,.1,0.))-h0,nature_noise(q+vec3f(0.,0.,.1))-h0)*(10.*part*seen);
        }
        f*=2.17;part*=.75;
      }
      let o=inst_base(h.inst)+3u;let bump=vec3f(dot(sdata[o].xyz,slope),dot(sdata[o+1u].xyz,slope),dot(sdata[o+2u].xyz,slope));
      let candidate=safe_normalize(n-(bump-n*dot(n,bump)));
      if(dot(candidate,ng)>0.){n=candidate;}
      m.spec.x=clamp(pow(pow(m.spec.x,4.)+min(lost*.5,.25),.25),.02,1.);
    }
    // Procedural tint must remain a bounded surface reflectance (including snow).
    m.base=vec4f(clamp(m.base.xyz,vec3f(0.),vec3f(1.)),m.base.w);
  }
  if (cap_on(4096u) && m.layers.w > 0.0) {
    n = droplets(n, uv, m.layers.w);
    if (spec_on(134217728u)) { coat_normal=droplets(coat_normal,uv,m.layers.w); }
  }
  if (spec_on(134217728u) && !is_imported) { coat_normal=n; }
  // Interpolated or mapped normals may face behind this ray on an otherwise
  // visible polygon (notably coarse terrain ridges). Such a shading frame
  // makes every reflective BSDF return zero. Fall back to the real face normal
  // only for that invalid frame; retain authored smooth/bump normals elsewhere.
  let facing = select(-1., 1., dot(ng, -rd) >= 0.);
  if (trace_mode == 0u) {
    let above = length(n_l) * world_scale * round_height(e1, e2, tn0.xyz, tn1.xyz, tn2.xyz, h.b);
    found_rise = mat3x3f(safe_normalize(normal_to_world(h.inst, n_l)), ng, vec3f(select(0., above, facing > 0.), 0., 0.));
  }
  var strand_nv = 0.;
  if (cap_on(2048u) && m.layers.x > 0. && !is_imported) {
    // Settled before the sheen's strength is worked out below: that depends
    // steeply on this angle, and the wrong one gives strands silver outlines.
    if (path_depth == 0u) {
      let rise = length(n_l) * world_scale * round_height(e1, e2, tn0.xyz, tn1.xyz, tn2.xyz, h.b);
      strand = vec3u(pack2x16snorm(oct_encode(n * facing)), pack2x16snorm(oct_encode(ng * facing)), bitcast<u32>(select(0., rise, facing > 0.)));
      strand_nv = dot(n, -rd) * facing;
    }
    n = strand_normal(ng, -rd * facing, n);
  } else {
    let settled = strand_normal(ng, -rd * facing, n);
    if (path_depth == 0u) {
      strand = select(vec3u(0u), vec3u(pack2x16snorm(oct_encode(n * facing)), 0u, TURNED_AWAY), any(settled != n));
    }
    if (dot(n, -rd) * facing <= 0.) { n = settled; }
  }
  if (spec_on(134217728u) && (m.spec.y > 0. || dot(coat_normal, -rd) * facing <= 0.)) {
    coat_normal = strand_normal(ng, -rd * facing, coat_normal);
  }
  m.spec.x = max(m.spec.x, 0.002);
  if(!is_imported){spec_color.w=m.spec.x;}
  m.maps=spec_color;
  if (cap_on(2048u) || cap_on(64u)) {
    shading.sampled_sheen = sheen_color;
    // Native sheen is white. Reuse its tint slots for the LTC transform,
    // keeping the film weight in w. Imported materials retain their tint.
    if (cap_on(2048u) && m.layers.x > 0. && !is_imported) {
      let fraction = (1. - m.base.w) * (1. - m.spec.w);
      if (fraction > 0.) {
        let f = microfiber(select(abs(dot(n,rd)), strand_nv, path_depth == 0u), m.maps.w, fraction * m.layers.x);
        shading.sampled_sheen = vec4f(f, sheen_color.w);
        m.policy.y = f32(u32(m.policy.y) | NATIVE_FIBER);
      }
    }
  }
  if (cap_on(64u)) {
    if (is_imported) { m.policy.z = materials[mi].imported.physical.z; }
    else { m.policy.z = 1.38; }
  }
  if (spec_on(131072u)) {
    var volume = vec4f(1.,1.,1.,0.);
    if (is_imported && thickness > 0.) { volume = materials[mi].imported.volume; }
    shading.volume = volume;
    if (is_imported && thickness <= 0.) { m.policy.y = f32(u32(m.policy.y) | 64u); }
  }
  if (spec_on(262144u) || spec2_on(1u)) { shading.sampled_tangent = tangent; }
  if (spec_on(134217728u)) { shading.sampled_coat_normal = coat_normal; }
  if (spec2_on(8u)) { shading.sampled_light_group = material_light_group(mi); }
  return Surface(p,n,ng,uv,m,hit_object(h));
}

// A deterministic glass/coat reflection stops here, so there is no
// second BSDF technique to balance against. Integrate the whole lamp
// sample plus the dome and focused light on the physical floor.
fn mirror_floor(q: vec3f) -> vec3f {
  let n = vec3f(0., 1., 0.);
  let origin = q + n * ray_epsilon();
  var irradiance = vec3f(0.);
  let count = light_sample_count();
  for (var i = 0u; i < count; i++) {
    var li = i;
    if (count == 1u && P.counts.x > 1u) { li = choose_light(origin); }
    if (!light_links_surface(li, 0u)) { continue; }
    let light = light_at(li);
    let ls = sample_light(light, origin);
    if (ls.pdf <= 0. || ls.dir.y <= 0.) { continue; }
    var value = ls.radiance * (ls.dir.y / (ls.pdf * light_selection_pdf(li, origin)) * hidden_share(li, origin, n, ls));
    if (shadows_on() || shadowless(light)) {
      value *= lamp_visibility(light, origin, ls.dir, ls.dist);
    }
    irradiance += value;
  }
  if (spec_on(8192u) && P.caustic.z > 0.5 && mode() != 1u) { irradiance += floor_caustic(q); }
  let sky_dir = cosine_dir(n, rnd2());
  let sky = environment(sky_dir);
  if (any(sky > vec3f(0.))) {
    var visibility = 1.;
    if (shadows_on()) { visibility = ambient_visibility(origin, sky_dir, BIG); }
    irradiance += PI * sky * visibility;
  }
  return irradiance * (P.env_horizon.w / PI);
}

// The extra bounce ends at the emitter. Apply its coverage and exit
// layers as in path_core, without another ray or a stochastic alpha test.
fn split_emission(p: vec3f, d: vec3f, h: Hit) -> vec3f {
  if (all(tri_material(h.tri).emit.xyz <= vec3f(0.))) { return vec3f(0.); }
  let sf = surface(p, d, h);
  if (defer_aniso && sf.m.extra.w != 0.0) {
    hit_aniso = true;
    return vec3f(0.0);
  }
  let front = dot(d, sf.ng) < 0.;
  if (!front && (u32(sf.m.policy.y) & 4u) == 0u) { return vec3f(0.); }
  let nv = max(abs(dot(d, shading.sampled_coat_normal)), 1e-4);
  let coat = 1. - sf.m.spec.y * fresnel_dielectric(nv, 1.5);
  var fiber = 1.;
  if (cap_on(2048u) && sf.m.layers.x > 0.) {
    shading.sheen = shading.sampled_sheen;
    fiber -= sheen_exit_energy(sf.m, max(abs(dot(d, sf.n)), 1e-4));
  }
  return sf.m.emit.xyz * (coat * fiber * sf.m.extra.z);
}

// Radiance arriving along a mirror direction: a light, the dome, the floor
// or another object (its emission plus one light sample).
fn mirror_radiance(p: vec3f, d: vec3f) -> vec3f {
  let h = secondary_intersect(p, d, BIG);
  let tf = floor_t(p, d);
  let lamps = light_hits(p, d, min(h.t, tf));
  if (min(lamps.panel.t, lamps.bulb.t) < min(h.t, tf)) {
    return reflected_lights(lamps, p, d, min(h.t, tf), 0., vec3f(0.), vec3f(1.));
  }
  if (h.tri < 0 && tf >= BIG) {
    var sky = environment(d);
    if (lamps.sun) { sky += sun_seen(d); }
    return sky;
  }
  if (tf < h.t) {
    return mirror_floor(p + d * tf);
  }
  let sf = surface(p, d, h);
  if (defer_aniso && sf.m.extra.w != 0.0) {
    hit_aniso = true;
    return vec3f(0.0);
  }
  var n = sf.n;
  var ng = sf.ng;
  if (dot(d, ng) > 0.0) { n = -n; ng = -ng; }
  if (sf.m.base.w > 0. || sf.m.extra.y > 0.) { n = ensure_valid_reflection(ng, -d, n); }
  let nv = max(dot(n, -d), 1e-4);
  let saved_sheen = shading.sheen;
  let saved_level = shading.level;
  let saved_lg = shading.light_group;
  let saved_prev_lg = shading.prev_light_group;
  shading.sheen = shading.sampled_sheen;
  shading.tangent = shading.sampled_tangent;
  shading.light_group = shading.sampled_light_group;
  shading.level = shading.sampled_level;
  shading.prev_light_group = shading.light_group;
  var cn = select(shading.sampled_coat_normal, -shading.sampled_coat_normal, dot(d, sf.ng) > 0.);
  if (sf.m.spec.y > 0.) { cn = ensure_valid_reflection(ng, -d, cn); }
  shading.coat_normal = cn;
  let m = sf.m;
  let o2 = sf.p + ng * ray_epsilon();
  let w = lobe_probs(m, nv, max(dot(shading.coat_normal, -d), 1e-4));
  let polished = m.base.w > 0.5 && m.spec.x < 0.25;
  // A bare isotropic conductor has exactly one continuation proposal.
  // Stratify both sides of MIS on split glass and clearcoat reflections.
  // Keep the existing mirror approximation for mixed and brushed surfaces.
  let single_lobe = polished && (mode() == 2u || mode() == 3u) &&
      m.base.w == 1. && m.extra.w == 0. && m.spec.y == 0. && m.layers.x == 0.;
  // At the mirror direction |v + l| = 2 N·V. Convert the GGX slope
  // width to a ray displacement per unit distance to the light.
  if (single_lobe && !thin_leaf(m) && P.counts.x > 0u) {
    glint = PanelGlint(n, reflect(d, n), 2. * nv * m.spec.x * m.spec.x);
  }
  primary_lighting = single_lobe;
  indirect_light_sampling = !single_lobe && indirect_single_light();
  var result = sf.m.emit.xyz + sample_lights(o2, n, -d, m, w);
  indirect_light_sampling = false;
  primary_lighting = false;
  if (polished) {
    var r2 = reflect(d, n);
    var weight = fresnel_base(m, nv) * (1. - m.spec.w * (1. - m.base.w));
    var pdf = 0.;
    if (single_lobe) {
      // The lamp sample above is already weighted against this GGX
      // density. A second unweighted perfect reflection counts the
      // lamp twice and produces a sharp flash inside a wider highlight.
      let tb = basis(n);
      let u = light_uv_stratum(0x591558edu ^ P.dims.z);
      r2 = reflect(d, tb * sample_vndf(transpose(tb) * -d, m.spec.x * m.spec.x, u));
      if (mode() != 0u && glint.width > 0.) {
        let value = polished_response(m, n, -d, r2);
        pdf = value.w;
        weight = value.xyz;
      } else {
        let rp = eval_reflect_pdf(m, w, n, -d, r2);
        pdf = rp.pdf;
        weight = beside_photons(rp);
      }
      if (pdf <= 1e-8 || dot(r2, ng) <= 0.) {
        glint.width = 0.;
        shading.sheen = saved_sheen;
        shading.light_group = saved_lg;
        shading.level = saved_level;
        shading.prev_light_group = saved_prev_lg;
        return result;
      }
      weight /= pdf;
    }
    let h2 = secondary_intersect(o2, r2, BIG);
    let tf2 = floor_t(o2, r2);
    let lh2 = light_hits(o2, r2, min(h2.t, tf2));
    if (min(lh2.panel.t, lh2.bulb.t) < min(h2.t, tf2)) {
      result += reflected_lights(lh2, o2, r2, min(h2.t, tf2), pdf, vec3f(0.), weight);
    } else if (h2.tri < 0 && tf2 >= BIG) {
      result += weight * environment(r2);
      if (lh2.sun) { result += weight * other_lights(o2, r2, pdf, lh2, vec3f(0.)); }
    } else if (tf2 < h2.t) {
      result += weight * mirror_floor(o2 + r2 * tf2);
    } else if (single_lobe) {
      // Emissive geometry has no competing explicit light sample.
      result += weight * split_emission(o2, r2, h2);
    }
  }
  glint.width = 0.;
  shading.sheen = saved_sheen;
  shading.light_group = saved_lg;
  shading.level = saved_level;
  shading.prev_light_group = saved_prev_lg;
  return result;
}

// Each light sample has a complementary BSDF estimate with its own PDF.
// Fog and glass absorption have already covered the common segment to
// the first bulb, so attenuate only the extra distance beyond it.
fn lamp_transmission(ro: vec3f, rd: vec3f, near: f32, far: f32, absorption: vec3f) -> vec3f {
  var tr = vec3f(medium_transmittance(ro + near * rd, rd, far - near));
  if (any(absorption > vec3f(0.))) {
    tr *= exp(-absorption * (min(far, 1e6) - min(near, 1e6)));
  }
  return tr;
}
fn lamp_radiance(hit: EmittingHit, ro: vec3f, rd: vec3f, pdf: f32, weight: vec3f) -> vec3f {
  if (!light_links_surface(hit.light, shading.prev_light_group)) { return vec3f(0.); }
  let light = light_at(hit.light);
  var mis = 1.;
  if (mirror_back > 0.) {
    if (shadowless(light)) { return vec3f(0.); }
    let pl = light_pdf(light, ro - rd * mirror_back, rd, hit.t + mirror_back);
    mis = mirror_pdf * mirror_pdf / (mirror_pdf * mirror_pdf + pl * pl);
  } else if (pdf > 0.) {
    // Delta reflections and BSDF-only paths have no direct-light sample.
    if (shadowless(light)) { return vec3f(0.); }
    let pl = light_pdf(light, ro, rd, hit.t) * light_selection_pdf(hit.light, ro);
    mis = pdf * pdf / (pdf * pdf + pl * pl);
  }
  if (light_kind(light) == 3u) { return weight * light.radiance.xyz * mis; }
  return weight * incident_light(light, ro, rd, hit.t) * mis;
}
fn reflected_lights(hits: LightHits, ro: vec3f, rd: vec3f, limit: f32,
                    pdf: f32, absorption: vec3f, weight: vec3f) -> vec3f {
  if (!has_non_panel_light() || hits.panel.t <= hits.bulb.t) { return lamp_radiance(hits.panel, ro, rd, pdf, weight); }
  let near = hits.bulb.t;
  var total = lamp_radiance(hits.bulb, ro, rd, pdf, weight);
  if (hits.panel.t < limit) {
    total += lamp_radiance(hits.panel, ro, rd, pdf, weight)
           * lamp_transmission(ro, rd, near, hits.panel.t, absorption);
  }
  if (hits.overlap || (hits.sun && hits.panel.t >= BIG)) {
    total += weight * other_lights(ro, rd, pdf, hits, absorption);
  }
  return total;
}

// Revisit finite leaves only on actual bulb overlap. A clear ray may also
// see solar discs. Never intersect the scene or trace a new shadow ray.
fn other_light(i: u32, ro: vec3f, rd: vec3f, pdf: f32, hits: LightHits, absorption: vec3f) -> vec3f {
  let l = light_at(i);
  var t = BIG;
  if (light_kind(l) == 3u) {
    if (hits.panel.t < BIG || dot(rd, safe_normalize(l.pos.xyz)) < l.u.x) { return vec3f(0.); }
    // A fill has no disc to see, directly or in a mirror.
    if (l.u.y > 0. && pdf <= 0.) { return vec3f(0.); }
  } else {
    if (!hits.overlap || i == hits.bulb.light || light_kind(l) == 0u) { return vec3f(0.); }
    t = hit_light(ro, rd, l);
    if (t >= hits.panel.t) { return vec3f(0.); }
  }
  var value = lamp_radiance(EmittingHit(t, i), ro, rd, pdf, vec3f(1.));
  if (hits.bulb.t < BIG) { value *= lamp_transmission(ro, rd, hits.bulb.t, t, absorption); }
  return value;
}
fn other_lights(ro: vec3f, rd: vec3f, pdf: f32, hits: LightHits, absorption: vec3f) -> vec3f {
  var e = vec3f(0.);
  if (!spec_on(65536u) || !world_on() || world_row(4u).w <= 0.) {
    for (var i = 0u; i < P.counts.x; i++) { e += other_light(i, ro, rd, pdf, hits, absorption); }
    return e;
  }
  let base = u32(world_row(4u).w);
  let inv = 1. / rd;
  let nodes = 2u * P.counts.x - 1u;
  for (var node = 0u; node < nodes;) {
    let at = base + 3u * node;
    let a = world_row(at);
    let b = world_row(at + 1u);
    let c = world_row(at + 2u);
    if ((hits.panel.t < BIG || c.y <= 0.) &&
        (!hits.overlap || c.x <= 0. || box_t(ro, inv, a.xyz, b.xyz, hits.panel.t) >= BIG)) {
      node = u32(c.w);
      continue;
    }
    if (b.w < 0.) { e += other_light(u32(a.w), ro, rd, pdf, hits, absorption); }
    node++;
  }
  return e;
}
// Primary rays only see the sun through a visible environment.
fn sun_seen(d: vec3f) -> vec3f {
  if (!has_non_panel_light()) { return vec3f(0.); }
  let miss = EmittingHit(BIG, 0u);
  return other_lights(vec3f(0.), d, 0., LightHits(miss, miss, false, true), vec3f(0.));
}

// ── Many tries, one ray ─────────────────────────────────
// Nearly all the noise of a few samples is lamp and sky light on the first
// surface: one point on one lamp is a poor guess at a highlight. What it takes
// to weigh a point is far cheaper than the ray that asks whether it is hidden.
// So weigh many, from every way there is to find light here, keep one in
// proportion to what it brings, and trace only that (resampled importance
// sampling, Talbot 2005). Each try keeps the weight its own way of sampling has
// against the other, so the light is the same on average.
// Tries of each kind. A noisy frame gets many more rays after its first ones
// (frame_doubt.rs), and those even out by themselves what tries are for.
fn tries() -> u32 { return select(8u, 4u, frame_steps > 0u); }
const MANY_LAMPS: u32 = 32u;
// Beside lamps the sky is mostly a soft fill. Alone it is all the light.
fn sky_tries() -> u32 { return select(1u, tries(), P.counts.x == 0u); }
var<private> lamp_odds: array<f32, MANY_LAMPS>;
// The first surface already has all the light that reaches it directly.
var<private> direct_done: bool = false;

fn many_tries(m: Material, w: Lobes) -> bool {
  return mode() == 3u && !gi_active() && P.counts.x <= MANY_LAMPS && w.trans <= 0. && m.emit.w <= 0.
      && !thin_leaf(m) && !is_hair(m) && medium_majorant() <= 0.;
}
// The better of two tries, by what each brings.
struct Kept { light: vec3f, dir: vec3f, dist: f32, by_lobe: bool, total: f32 }
fn keep(kept: ptr<function, Kept>, light: vec3f, dir: vec3f, dist: f32, by_lobe: bool) {
  let score = dot(light, vec3f(.2126, .7152, .0722));
  if (!(score > 0.) || score > 1e20) { return; }
  (*kept).total += score;
  if (rnd() * (*kept).total < score) {
    (*kept).light = light / score;
    (*kept).dir = dir;
    (*kept).dist = dist;
    (*kept).by_lobe = by_lobe;
  }
}
fn kept_light(kept: Kept, p: vec3f, m: Material) -> vec3f {
  if (kept.total <= 0.) { return vec3f(0.); }
  let light = kept.light * kept.total;
  // The path itself stops at whatever it meets, and goes on from there.
  if (kept.by_lobe) {
    return select(vec3f(0.), light, secondary_intersect(p, kept.dir, kept.dist).tri < 0);
  }
  if (!shadows_on() || (u32(m.policy.y) & 2u) == 0u) { return light; }
  return light * transmittance(p + cloth_rise(m, kept.dir), kept.dir, kept.dist);
}
// A direction the path could leave in, as path_core() picks one.
fn lobe_try(n: vec3f, v: vec3f, m: Material, w: Lobes, k: u32) -> vec3f {
  let pick = f32((pcg(qmc_pixel() ^ 0x3c6ef372u) + k * 0x9e3779b9u) >> 8u) * (1. / 16777216.);
  let u = qmc_point(qmc_pixel(), 0x1f83d9abu, k);
  if (pick < w.coat) {
    let tb = basis(shading.coat_normal);
    return reflect(-v, tb * sample_vndf(transpose(tb) * v, m.spec.z * m.spec.z, u));
  }
  if (pick < w.coat + w.spec) {
    return reflect(-v, interface_normal(m, n, v, m.spec.x * m.spec.x, u));
  }
  if (w.fiber > 0. && pick < w.coat + w.spec + w.fiber) { return microfiber_dir(fabric_fit(m), cloth_normal(m, n), v, u); }
  return sample_guided_diffuse(guide_pos, cloth_normal(m, n), u);
}
fn direct_light(p: vec3f, n: vec3f, ng: vec3f, v: vec3f, m: Material, w: Lobes) -> vec3f {
  receiver_normal = n;
  let first = qmc_index();
  var open = vec3f(0.);
  var lamps = Kept();
  var sky = Kept();
  var step = 0.;
  var next = 0.;
  if (P.counts.x > 0u) {
    let r = glow_receiver(p, n, v, m);
    var total = 0.;
    for (var i = 0u; i < P.counts.x; i++) {
      lamp_odds[i] = 0.;
      if (!light_links_surface(i, shading.light_group)) { continue; }
      let s = sample_light_uv(light_at(i), p, vec2f(.5));
      if (!(s.pdf > 0.)) { continue; }
      let size = min(inverseSqrt(PI * s.pdf), 1.);
      let cosine = dot(n, s.dir) + size;
      if (cosine <= 0.) { continue; }
      let weight = dot(s.radiance, vec3f(.2126, .7152, .0722)) / s.pdf * glow_response(r, s.dir, clamp(cosine, .02, 1.), size);
      if (!(weight > 0.) || weight > 1e20) { continue; }
      lamp_odds[i] = weight;
      total += weight;
    }
    step = total / f32(tries());
    next = fract(f32(pcg(cur_pixel_idx ^ pcg(P.dims.z * 0x9e3779b9u + 0x85ebca6bu)) >> 8u) * (1. / 16777216.) + f32(sequence_index()) * 0.61803399) * step;
  }
  // The first lamp tries take even steps through the lamps, so each lamp gets
  // its share of them. One loop for all kinds: the material is long, and the
  // shader should have it once.
  let sky_from = select(tries(), 0u, step <= 0.);
  let lobe_from = sky_from + select(0u, sky_tries(), map_count() > 0u);
  var lamp = 0xffffffffu;
  var reached = 0.;
  var odds = 0.;
  let was = shading.prev_light_group;
  shading.prev_light_group = shading.light_group;
  for (var k = 0u; k < lobe_from + tries(); k++) {
    var dir: vec3f;
    var pdf = 0.;
    var dist = BIG;
    var light = vec3f(0.);
    var alone = false;
    if (k < sky_from) {
      while (next >= reached && lamp + 1u < P.counts.x) {
        lamp++;
        reached += lamp_odds[lamp];
        if (next < reached) { odds = light_selection_pdf(lamp, p); }
      }
      next += step;
      let l = light_at(lamp);
      let s = surface_light(l, p, qmc_point(qmc_pixel(), 5u + lamp, first * tries() + k), n, v, m, w);
      alone = shadowless(l);
      if (lamp_odds[lamp] > 0.) { pdf = s.pdf; }
      dir = s.dir;
      dist = s.dist;
      light = s.radiance * (step / max(lamp_odds[lamp], 1e-30));
    } else if (k < lobe_from) {
      let s = sample_environment_at(qmc_point(qmc_pixel(), 0x2e9f6a41u, first * sky_tries() + k - sky_from));
      dir = s.d;
      pdf = s.pdf;
      light = environment(s.d) * (1. / f32(sky_tries()));
      if (floor_t(p, dir) < BIG) { continue; }
    } else {
      dir = lobe_try(n, v, m, w, first * tries() + k - lobe_from);
      if (dot(dir, ng) <= 0.) { continue; }
      pdf = 1.;
    }
    if (!(pdf > 0.) || (dot(n, dir) <= 0. && dot(cloth_normal(m, n), dir) <= 0.)) { continue; }
    let rp = eval_reflect_pdf(m, w, n, v, dir);
    if (k >= lobe_from) {
      if (rp.pdf <= 1e-8) { continue; }
      let weight = rp.total / (rp.pdf * f32(tries()));
      let floor = floor_t(p, dir);
      let hits = light_hits(p, dir, floor);
      dist = min(hits.panel.t, hits.bulb.t);
      if (dist < floor) {
        keep(&lamps, reflected_lights(hits, p, dir, floor, rp.pdf, vec3f(0.), weight), dir, dist, true);
      } else if (floor >= BIG) {
        let pe = environment_pdf(dir);
        light = environment(dir) * (m.policy.x * rp.pdf * rp.pdf / (rp.pdf * rp.pdf + pe * pe));
        if (hits.sun) { light += other_lights(p, dir, rp.pdf, hits, vec3f(0.)); }
        keep(&sky, weight * light, dir, BIG, true);
      }
    } else if (alone) {
      open += rp.total * light / pdf;
    } else {
      var pl = pdf;
      if (k < sky_from) { pl *= hidden_odds(lamp, odds, p, dir, dist); }
      light *= rp.total * (pl * pl / (pl * pl + rp.pdf * rp.pdf) / pdf);
      if (k < sky_from) { keep(&lamps, light, dir, dist, false); } else { keep(&sky, light, dir, BIG, false); }
    }
  }
  shading.prev_light_group = was;
  return open + kept_light(lamps, p, m) + kept_light(sky, p, m);
}

struct Sample { radiance:vec3f, bg:vec3f, normal:vec3f, depth:f32, void_hit:f32, emit:vec3f, object:u32 }

// Preserve temporal jitter and the random stream used by motion preview.
fn motion_iris_sample(u: vec2f) -> vec3f {
  let blades = round(P.iris.x);
  let polar = vec2f(sqrt(u.x), 2. * PI * u.y);
  let a = polar.y;
  if (blades >= 3. && P.iris.z < 1.) {
    let sector = 2. * PI / blades;
    let local = a - floor(a / sector) * sector - 0.5 * sector;
    let boundary = mix(cos(PI / blades) / cos(local), 1., clamp(P.iris.z, 0., 1.));
    if (polar.x > boundary) { return vec3f(0.); }
  }
  return vec3f(polar.x * vec2f(cos(a), sin(a)), 1.);
}

// Where on the lens a pixel starts. Neighbours step evenly over it, so any few
// of them next to each other cover it well, and averaging them leaves half the
// grain or less that chance would. Of all such lattices, this one had the
// least left over edges in every direction.
fn lens_shift() -> vec2f {
  let pixel = vec2u(cur_pixel_idx % P.dims.x, cur_pixel_idx / P.dims.x);
  // This stride keeps successive frames about an eighth-turn apart
  // instead of nearly swapping the two sides of the same diameter.
  let frame = qmc_point(pcg(12301u), 37u, P.dims.z * 9u);
  return frame + vec2f(vec2u(pixel.x * 2732672943u + pixel.y * 4099503335u, pixel.x * 3181539975u + pixel.y * 1812647999u) >> vec2u(8u)) / 16777216.;
}

// Rotate the disk pattern per frame with a shift for each pixel. Opposite
// angles straddle a silhouette, and the first four paths cover one point
// in each quadrant and each equal-area annulus. A final pair for dispersion
// sits halfway between the first two axes. Keep the bounce RNG independent.
fn motion_disk_sample() -> vec2f {
  let offset = lens_shift();
  let pair = cur_sample_idx / 2u;
  let turn = select(0.25 * f32(pair), 0.125, pair == 2u);
  let point = fract(offset + vec2f(turn + 0.5 * f32(cur_sample_idx & 1u)));
  let angle = 2. * PI * point.y;
  return sqrt(point.x) * vec2f(cos(angle), sin(angle));
}

// The studio floor's light, stored ahead of the frame by gpu/floor_light.rs.
// Square maps end the film's table: two of the shade the camera sees near the
// scene, which take turns as it gets finer or coarser and fade into one another,
// one of the shade further out, then the light that reflections see, near and
// further. Nine rows describe them.
const FLOOR_ROWS = 9u;
fn floor_map(k: u32) -> vec4f { return ebuf[arrayLength(&ebuf) - FLOOR_ROWS + k]; }
struct FloorMap { corner: vec2f, spacing: f32, side: u32, start: u32 }
fn floor_layer(k: u32) -> FloorMap {
  let m = floor_map(4u + k);
  let start = arrayLength(&ebuf) - FLOOR_ROWS - u32(floor_map(1u).y) + u32(floor_map(2u + k / 4u)[k % 4u]);
  return FloorMap(m.xy, m.z, u32(m.w), start);
}
// w: whether the map holds the point.
fn stored_floor_at(p: vec2f, k: u32) -> vec4f {
  let m = floor_layer(k);
  let q = (p - m.corner) / m.spacing - 0.5;
  if (m.side == 0u || any(q < vec2f(0.)) || any(q >= vec2f(f32(m.side) - 1.))) { return vec4f(0.); }
  let i = vec2u(q);
  let f = fract(q);
  let at = m.start + i.y * m.side + i.x;
  return vec4f(mix(mix(ebuf[at].xyz, ebuf[at + 1u].xyz, f.x), mix(ebuf[at + m.side].xyz, ebuf[at + m.side + 1u].xyz, f.x), f.y), 1.);
}
// Stored light or shade, or w = 0 where it must be traced.
fn stored_floor(p: vec3f, light: bool) -> vec4f {
  let place = floor_map(0u);
  let odd = floor_map(1u).x;
  let off = abs(p.xz - place.xy) / place.z;
  let reach = max(off.x, off.y);
  if (reach >= 2.) { return vec4f(0.); }
  // The last tenth of the near map fades into the far one.
  let share = smoothstep(0.45, 0.499, reach);
  if (!light && share < 1.) {
    // Right before the camera points may stand too far apart to draw the
    // shadow under an edge. The closer it is, the more rays trace it instead.
    let depth = dot(p - P.cam_pos.xyz, P.cam_fwd.xyz);
    let pixels = mix(floor_map(4u).z, floor_map(5u).z, odd) / max(depth * 2. * P.cam_up.w / f32(P.dims.y), 1e-9);
    if (pixels > 12. && rnd() < smoothstep(12., 24., pixels)) { return vec4f(0.); }
  }
  var value = vec4f(0.);
  if (share > 0.) { value += share * stored_floor_at(p.xz, select(2u, 4u, light)); }
  if (share < 1. && light) { value += (1. - share) * stored_floor_at(p.xz, 3u); }
  if (share < 1. && !light && odd < 1.) { value += (1. - share) * (1. - odd) * stored_floor_at(p.xz, 0u); }
  if (share < 1. && !light && odd > 0.) { value += (1. - share) * odd * stored_floor_at(p.xz, 1u); }
  return select(vec4f(0.), value, value.w > 0.999);
}
fn floor_stored() -> bool { return trace_mode == 3u && spec2_on(2048u); }
// While solving: a point's place on the floor, and whether its light or shade.
var<private> floor_point: vec3f;

fn camera_ray(px: vec2f) -> array<vec3f, 2> {
  if (floor_solve) {
    return array<vec3f, 2>(vec3f(floor_point.x, P.ground.w + 5. * ray_epsilon(), floor_point.y), vec3f(0., -1., 0.));
  }
  // Live uses a pinhole. The temporal path spreads a pattern over
  // neighbours while native and progressive paths share the lens lattice.
  let use_lens = spec_on(32768u) && P.cam_pos.w > 0. && mode() != 1u;
  var aperture = vec2f(0.);
  if (use_lens) {
    var u = rnd2();
    if (mode() == 3u || mode() == 0u) {
      aperture = lens_aperture(cur_pixel_idx, path_sample);
    } else if (round(P.iris.x) < 3. || P.iris.z >= 1.) {
      aperture = motion_disk_sample();
    } else {
      u = lens_shift() + f32(cur_sample_idx) * vec2f(.75487767, .56984029);
      for (var attempt = 0u; attempt < 64u; attempt++) {
        let point = motion_iris_sample(fract(u));
        if (point.z > 0.) { aperture = point.xy; break; }
        u += vec2f(.38196601, .27639320);
      }
    }
  }
  return project_camera(px, aperture, use_lens);
}

// Suppress rare indirect outliers without clipping directly visible light
// sources or direct primary-bounce reflections (matching Cycles sample_clamp_indirect).
fn limit_indirect(value:vec3f,indirect:bool)->vec3f {
  if(mode()==1u || !indirect || P.counts.w==0u){return value;}
  let display_cap = 48.0 / max(P.env_zenith.w, 1e-4);
  let cap = select(f32(P.counts.w), min(f32(P.counts.w), display_cap), mode() == 2u || mode() == 3u);
  let l=dot(value,vec3f(.2126,.7152,.0722));
  return value*min(1.,cap/max(l,1e-6));
}

// Glowing meshes are sampled as lights on the hardware path (glow.wgsl
// replaces this block there). Elsewhere bounces alone find them.
// BEGIN GLOW HOOKS
const GLOW_NONE: u32 = 0xffffffffu;
const GLOW_VEILED: u32 = 0x40000000u;
const GLOW_CHANCE: u32 = 0x80000000u;
const GLOW_MARKS: u32 = 0xc0000000u;
fn glow_on() -> bool { return false; }
fn still_note(pixel: u32, note: vec4f) {}
fn glow_inline_on() -> bool { return false; }
fn glow_inline_from(r: GlowReceiver, m: Material, w: Lobes) -> vec3f { return vec3f(0.); }
fn glow_inline_mis(h: Hit, prev_r: GlowReceiver, last_pdf: f32) -> f32 { return 1.; }
fn glow_notes_on() -> bool { return false; }
fn glow_notes(i: u32) -> u32 { return 0u; }
fn glow_note_at(i: u32) -> vec2u { return vec2u(GLOW_NONE); }
fn glow_seen_at(i: u32) -> vec2u { return vec2u(GLOW_NONE); }
fn glow_resolved_at(i: u32) -> u32 { return 0u; }
fn glow_stroke_at(i: u32) -> vec2u { return vec2u(0u); }
fn glow_write_resolved(i: u32, v: u32) {}
fn glow_write_stroke(i: u32, v: vec2u) {}
fn noted_hit(ro: vec3f, rd: vec3f, seen: vec2u) -> Hit { return Hit(BIG, -1, vec2f(0.), 0u); }
fn glow_detail(p: vec3f, n: vec3f, level: vec3f, v: vec3f, m: Material, pixel: vec2u, want_motion: bool) -> vec3f { return vec3f(1., 0., 0.); }
fn glow_start() {}
fn glow_see(h: Hit) {}
fn glow_see_through(by_chance: bool) {}
fn glow_meets(h: Hit) -> bool { return false; }
fn glow_meet(lamps: vec3f) {}
fn glow_put_aside(h: Hit, pdf: f32, light: vec3f) -> bool { return false; }
fn glow_finish(i: u32, weight: f32) {}
// END GLOW HOOKS

// Native ReSTIR DI/GI call-site hooks (no-ops in the portable/reference tracer;
// overridden when resampled.wgsl is attached for eligible native paths).
fn resampling_begin_pixel(idx: u32) {}
fn gi_active() -> bool { return false; }
fn gi_single_indirect_light() -> bool { return false; }
fn gi_fast_rr() -> bool { return false; }
fn gi_covers_rough(roughness: f32) -> bool { return false; }
fn gi_try_reuse_diffuse(p: vec3f, n: vec3f, ng: vec3f, coeff: vec3f, rough: f32, obj: u32, recv_shadow: bool, rad: ptr<function, vec3f>) -> bool { return false; }
fn gi_begin_candidate(p: vec3f, n: vec3f, coeff: vec3f, rough: f32, obj: u32, recv_shadow: bool, init_nl: f32, saved_rad: vec3f) -> bool { return false; }
fn gi_record_direct_hit() {}
fn gi_record_miss(rd: vec3f, analytic_only: bool) {}
fn gi_record_surface_hit(pos: vec3f, ng: vec3f, diffuse_like: bool) {}
fn gi_finalize(rad: ptr<function, vec3f>) {}

// A camera lens is a stack of thin coated layers, each mostly see-through. To
// toss a coin at each leaves the few rays of a video pixel to agree by luck, and
// neighbours that disagree about what is there look like detail to the
// denoiser. One number, spread evenly over the rays of a pixel and over two by
// two pixels, settles the whole stack: a layer takes its share of what the ones
// before it let through, and the rest is stretched back over 0 to 1.
var<private> veil: f32;
// This pixel looks through a layer that shows.
var<private> veiled: bool;
fn passes_through(opacity: f32, primary: bool) -> bool {
  let random = rnd();
  if (mode() != 3u || !primary) { return random >= opacity; }
  if (veil < 0.) {
    let pixel = vec2u(cur_pixel_idx % P.dims.x, cur_pixel_idx / P.dims.x) & vec2u(1u);
    let quarter = 2u * (pixel.x ^ pixel.y) + pixel.y;
    // Not the golden ratio: camera_lobe steps by that.
    veil = f32((quarter * 0x40000000u + 0x10000000u + sequence_index() * 0x6a09e667u) >> 8u) * (1. / 16777216.);
  }
  veiled = veiled || opacity > .02;
  if (veil < opacity) { return false; }
  veil = (veil - opacity) / (1. - opacity);
  return true;
}

// Whether pixels take their light from neighbours: see gpu/share.rs.
fn shares_light() -> bool { return mode() == 2u && (P.opts.y & 1048576u) != 0u; }
var<private> borrows: bool = false;
var<private> traced_after: bool = false;
// What a matte surface reflects in all, in 23 bits plus 1, or 0 for any other.
var<private> lent: f32 = 0.;
fn matte_reflectance(m: Material) -> f32 {
  if (m.spec.x < .3 || m.spec.w * (1. - m.base.w) > 0. || m.spec.y > .5 || m.layers.y > 0. || is_hair(m) || thin_leaf(m)) { return 0.; }
  let c = m.base.xyz * (1. - m.base.w) + mix(vec3f(.04), m.base.xyz, m.base.w);
  let q = vec3u(sqrt(clamp(c, vec3f(.01), vec3f(1.))) * vec3f(255., 255., 127.) + .5);
  return 1. + f32(q.x | (q.y << 8u) | (q.z << 16u));
}

fn path(px: vec2f) -> Sample {
  lent = 0.;
  veil = -1.;
  receiver_energy = vec2f(0.);
  receiver_ray = vec3f(0.);
  var s = path_core(px);
  if (receiver_ray.y > 0. && receiver_energy.y > 0. && s.void_hit > 0.) {
    // A cosine-sampled return contributes pi * radiance to irradiance.
    // The floor is a matte, so never add it to the foreground HDR layer.
    let bounce = PI * dot(s.radiance, CATCHER);
    receiver_energy.x += bounce;
    s.bg += P.backdrop.xyz * (bounce / receiver_energy.y);
    s.radiance = vec3f(0.);
  }
  if (floor_solve && floor_point.z == 0.) { s.radiance = vec3f(receiver_energy, 0.); }
  return s;
}

// Attenuation distance uses scene units. A unit-length segment in the
// glass transmits exp(-sigma), on both light and camera paths.
fn glass_absorption(volume:vec4f) -> vec3f {
  return -log(clamp(volume.rgb, vec3f(1e-6), vec3f(1.0))) / volume.w;
}

// Stratify Fresnel choices in progressive renders. Share a decision
// across an RGB triplet after dispersion, with independent shifts for
// entry and exit so internal reflections have the correct probability.
fn glass_branch(random: f32, band: i32, bounce: u32, pick: f32, area: f32) -> f32 {
  if (mode() != 0u || bounce > 1u) { return random; }
  // The first Fresnel rotation uses the same step as camera_lobe.
  // For a mixture those two tests would stay locked at a fixed offset.
  // Subdivide the selected glass interval directly. Dispersive rays
  // keep their independent, shared triplet decision below.
  if (bounce == 0u && band < 0 && area < 1.) { return pick / area; }
  let index = select(path_sample, path_sample / 3u, band >= 0);
  let salt = cur_pixel_idx ^ pcg(P.dims.z / 4099u + 0x998e611bu + bounce);
  // Use different irrational rotations on each interface. Do the
  // rotations in fixed point to avoid losing precision on long renders.
  // A spectral triplet takes every third lobe sample. Repeating the
  // lobe increment here would still correlate the two choices 3:1.
  // A small irrational offset preserves the short golden-ratio pattern
  // and breaks the resonance on long runs. Use sqrt(2) for the exit.
  let golden = 0x9e3779b9u;
  let exit_step = 0x6a09e667u;
  let entry_step = select(golden, golden + (exit_step >> 8u), area < 1.);
  let step = select(entry_step, exit_step, bounce > 0u);
  return f32((index * step + pcg(salt)) >> 8u) * (1. / 16777216.);
}

// A few rays cannot average a coin toss between a faint reflection and the
// view through the glass: some pixels never meet it. So every four rays of a
// pixel deal the choices out among themselves. Each ray holds one of four
// cards; an interface splits the cards still in play between its two ways,
// at least one each, and `weight` makes up for giving a way more than its share.
// Once too few are left the rays deal again, now among two by two pixels.
struct Deal { card: u32, low: u32, high: u32, again: bool, weight: f32 }

fn deals_glass() -> bool { return mode() == 3u && !opaque_native && spec_on(131072u); }
// Every frame moves the cards on: rays that do not fill a round would else give
// a pixel the same uneven share each time.
fn first_card(ray: u32) -> u32 { return (ray + (P.dims.z - exposure_moment) + pcg(cur_pixel_idx ^ 0x5bd1e995u)) & 3u; }
fn deal_glass() -> Deal {
  if (!deals_glass()) { return Deal(0u, 0u, 4u, false, 1.); }
  return Deal(first_card(sequence_index()), 0u, 4u, true, 1.);
}

// Deal once more, now among two by two pixels.
fn deal_wider(deal: ptr<function, Deal>) {
  let pixel = vec2u(cur_pixel_idx % P.dims.x, cur_pixel_idx / P.dims.x);
  let block = pcg((pixel.x >> 1u) ^ pcg((pixel.y >> 1u) + 0x7f4a7c15u));
  (*deal).card = ((*deal).card + (pixel.x & 1u) + 2u * (pixel.y & 1u) + block + cur_sample_idx / 12u) & 3u;
  (*deal).low = 0u;
  (*deal).high = 4u;
  (*deal).again = false;
}

// A random number that the rays still in play spread evenly among themselves.
fn dealt_number(deal: ptr<function, Deal>, band: i32) -> f32 {
  let random = rnd();
  if (!deals_glass() || band >= 0) { return random; }
  if ((*deal).high - (*deal).low < 3u) {
    if (!(*deal).again) { return random; }
    deal_wider(deal);
  }
  let number = (f32((*deal).card - (*deal).low) + random) / f32((*deal).high - (*deal).low);
  (*deal).low = (*deal).card;
  (*deal).high = (*deal).card + 1u;
  return number;
}

fn glass_reflects(deal: ptr<function, Deal>, F: f32, random: f32, band: i32) -> bool {
  (*deal).weight = 1.;
  if (mode() != 3u || F < .01 || F > .99) { return random < F; }
  // Rays that carry one colour go the same way in threes. That leaves a pixel
  // too few ways to deal out, unless it looks right at such glass.
  if (band >= 0) {
    if (hard_pixel_spp != 6u * max(P.dims.w, 1u)) { return random < F; }
    if ((*deal).again && (*deal).high - (*deal).low == 4u) { (*deal).card = first_card(cur_sample_idx / 3u); }
  }
  if ((*deal).high - (*deal).low < 3u) {
    if (!(*deal).again) { return random < F; }
    deal_wider(deal);
  }
  let held = (*deal).high - (*deal).low;
  let turn = clamp(u32(round(F * f32(held))), 1u, held - 1u);
  let chance = f32(turn) / f32(held);
  let reflects = (*deal).card - (*deal).low < turn;
  if (reflects) { (*deal).high = (*deal).low + turn; } else { (*deal).low += turn; }
  (*deal).weight = select((1. - F) / (1. - chance), F / chance, reflects);
  return reflects;
}

fn motion_sample_budget(m: Material) -> u32 {
  let tr = m.spec.w * (1. - m.base.w);
  if (tr > 0.5 && m.layers.z > 0.) { return 6u; }
  if (tr > 0.5 || m.base.w > 0.5 || m.emit.w > 0.) { return 4u; }
  if (m.layers.y > 0. || m.spec.y > 0.05 || (m.spec.x < 0.55 && !gi_covers_rough(m.spec.x))) { return 2u; }
  return 1u;
}

// A first lens ray that hits metal would get 1/4 weight while the same
// ray missing it could get full weight. Choose work from a pinhole ray at
// the same film position, independent of every sampled aperture position.
fn motion_lens_budget(px: vec2f) -> u32 {
  let ray = project_camera(px, vec2f(0.), false);
  var ro = ray[0];
  let rd = ray[1];
  var remaining = min(camera_limit(ro, rd), floor_t(ro, rd));
  var minimum = ray_epsilon();
  for (var i = 0u; i < 16u; i++) {
    let h = primary_intersect_from(ro, rd, minimum, remaining);
    if (h.tri < 0 || h.t >= remaining) {
      // A thin defocused object can fall entirely outside the pinhole.
      // Resolve all four pupil strata on an exposed, broad silhouette.
      if (P.backdrop.w <= 0. && !sky_on_film()) {
        let z = dot(P.bounds.xyz - P.cam_pos.xyz, P.cam_fwd.xyz);
        let coc = max(blur_radius_pixels(z), blur_radius_pixels(z + P.bounds.w));
        if (coc * max(1., P.iris.w) > 1.) { return 4u; }
      }
      return 1u;
    }
    let sf = surface(ro, rd, h);
    if (sf.m.extra.z >= 0.5 && (dot(rd, sf.ng) < 0. || (u32(sf.m.policy.y) & 4u) != 0u)) {
      var budget = motion_sample_budget(sf.m);
      if ((P.opts.y & 32768u) == 0u && budget >= 2u) {
        let z = dot(sf.p - P.cam_pos.xyz, P.cam_fwd.xyz);
        if (blur_radius_pixels(z) * max(1., P.iris.w) > 2.0) {
          budget = max(budget, 4u);
        }
      }
      return budget;
    }
    minimum = coverage_minimum(sf.p, h.t);
    ro = sf.p;
    remaining -= h.t;
    if (remaining <= minimum) { return 1u; }
  }
  return 1u;
}

// The full lookup of focused light is long. A path needs it once or twice, but
// inside the loop its code slows down every bounce. So an export notes where the
// view is sharp, and looks those places up at the end of the path.
struct SharpCaustic { p: vec3f, n: vec3f, weight: vec3f }
const SHARP_CAUSTICS: u32 = 2u;
var<private> sharp_caustics: array<SharpCaustic, SHARP_CAUSTICS>;
var<private> sharp_met: u32 = 0u;
// The last places this pixel looked up, with the light there as their weight.
var<private> caustic_reads: array<SharpCaustic, SHARP_CAUSTICS>;
const CAUSTIC_REUSE: u32 = 4u;
// The end of the path no longer knows the light group of each place.
fn caustics_wait() -> bool { return mode() == 3u && !spec2_on(8u); }

fn path_core(px: vec2f)->Sample {
  near_epsilon = 1e30;
  sampling_lobes=vec2f(1.);
  specular_observation=0.;
  hard_pixel_spp=1u;
  strand = vec3u(0u);
  indirect_light_sampling=false;
  direct_done = false;
  rig_lighting=false;
  if (watches_caustics()) { caustic_light=vec3f(0.); }
  sharp_met = 0u;
  glow_luck = 0.;
  plain_sight=true;
  sees_glass=false;
  view_blur = 0.;
  if (mirror_aiming()) {
    mirrors_met = 0u;
    mirror_open = false;
    mirror_back = 0.;
  }
  var gi_open = false;
  sample_albedo=vec3f(0.);
  sample_haze=vec4f(0.);
  seen_surface=vec2u(0u);
  sample_normal=vec3f(0.);
  glass_guide_pending=false;
  primary_unshadowed=0.;
  primary_shadowed=0.;
  var s=Sample(vec3f(0.),vec3f(0.),vec3f(0.),-1.,0.,vec3f(0.),0u);
  let ray = camera_ray(px);
  var ro = ray[0];
  var rd = ray[1];
  var tp = vec3f(1.0);
  var volume_absorption=vec3f(0.);
  var ambient_response = 1.0;
  var last_pdf = 0.0;   // BSDF pdf of the last bounce (0: camera or delta)
  var glow_shared = false;
  var prev_glow_sampled = false;
  var fog_glow_r: GlowReceiver;
  // Whether the last surface already took its share of light from flames.
  var fire_shared = false;
  // The same, when haze rather than a surface scattered the light.
  var haze_pdf = 0.;
  var prev_glow_r: GlowReceiver; // the last surface will draw glowing triangles too
  var primary = !(floor_solve && floor_point.z > 0.);   // still on the camera ray (passes through cut-outs keep it)
  var reflection_detail = 0.;
  var indirect = false; // true after leaving the first non-delta surface (for indirect firefly clamping)
  var band = -1;        // dispersion: the RGB channel this path carries (-1: all)
  // Caustics: 1 after a matte bounce, 2 once glass or a mirror follows it.
  // Photons already deliver that light, so the path must not count it twice.
  var chain = 0;
  photon_owed = vec3f(1.);
  // Fraction of this segment's throughput still owed by explicit lights.
  // The environment and further surface bounces use the full throughput.
  var lamp_share = vec3f(1.);
  let photons_on = spec_on(8192u) && P.caustic.z > 0.5 && mode() != 1u;
  let max_b = P.counts.y;
  // Neural exposures reuse ambient.w for jitter weights. Native dispatches
  // set it to zero. Both keep the shared bounce limit in P.counts.y.
  let policy = select(u32(P.ambient.w), 0u, mode() == 2u || mode() == 3u);
  let limits=vec3u((policy>>4u)&63u,(policy>>10u)&63u,(policy>>16u)&63u);
  var used=vec3u(0u);
  var minimum = ray_epsilon();
  var split_tp = vec3f(0.0);
  // How likely that reflection was, where film_lamps() aimed at lamps too.
  var film_chance = 0.0;
  var split_ro = vec3f(0.0);
  var split_rd = vec3f(0.0);
  var split_lg = 0u;
  // What turned back inside clear glass, followed as its own path.
  var inner_tp = vec3f(0.);
  var inner_ro = vec3f(0.);
  var inner_rd = vec3f(0.);
  var inner_lg = 0u;
  var inner_band = -1;
  var inner_absorption = vec3f(0.);
  // The haze between the camera and the surface, followed as its own path.
  var fog_tp = vec3f(0.0);
  var fog_ro = vec3f(0.0);
  var fog_rd = vec3f(0.0);
  var fog_pdf = 0.0;
  var guide_train_slot: u32 = 0xffffffffu;
  var guide_train_rad: vec3f = vec3f(0.0);
  var guide_train_tp: f32 = 1.0;
  let guide_training = path_guiding_on() && path_sample < GUIDE_TRAIN_SPP;
  guide_read_active = path_guiding_on() && path_sample >= GUIDE_TRAIN_SPP;
  if (spec2_on(8u)) {
    shading.light_group = 0u;
    shading.prev_light_group = 0xffffffffu;
  }
  var split_leg = false;
  // Looking through several panes uses up bounces before the view begins.
  var clear_bounces = 0u;
  // High counts every one, as Cycles does.
  let whole_depth = mode() == 0u && (P.opts.y & 524288u) == 0u;
  var deal = deal_glass();
  var frosted = false; // this path has met frosted glass
  var leg_count = select(select(1u, 2u, ((mode() == 2u || mode() == 3u) && spec_on(134217728u)) || (mode() != 1u && !opaque_native && spec_on(131072u))),
      3u, mode() == 3u && cap_on(8u));
  if (deals_glass()) { leg_count = 4u; }
  for (var leg = 0u; leg < leg_count; leg++) {
    if (leg >= 1u) {
      if (leg == 2u) {
        split_tp = fog_tp;
        split_ro = fog_ro;
        split_rd = fog_rd;
        split_lg = 0xffffffffu;
      }
      if (leg == 3u) {
        split_tp = inner_tp;
        split_ro = inner_ro;
        split_rd = inner_rd;
        split_lg = inner_lg;
      }
      if (defer_aniso && hit_aniso) { break; }
      if (all(split_tp <= vec3f(0.0))) { continue; }
      ro = split_ro;
      rd = split_rd;
      tp = split_tp;
      primary = false;
      indirect = false;
      direct_done = false;
      fire_shared = false;
      glow_shared = false;
      prev_glow_sampled = false;
      shading.prev_light_group = split_lg;
      last_pdf = 0.0;
      // Every lamp was a candidate at the film this leg left.
      rig_lighting = leg == 1u && film_chance > 0.;
      if (leg != 1u) { film_chance = 0.; }
      band = -1;
      chain = 0;
      lamp_share = vec3f(1.0);
      volume_absorption = vec3f(0.0);
      if (leg == 3u) { band = inner_band; volume_absorption = inner_absorption; }
      used = vec3u(0u);
      minimum = ray_epsilon();
      reflection_detail = 0.0;
      glass_guide_pending = false;
      split_leg = true;
      deal = deal_glass();
      view_blur = select(0., 1., leg == 2u);
      mirror_open = false;
      mirror_back = 0.;
      if (mode() != 2u) { clear_bounces = 0u; }
      if (mode() == 3u) { plain_sight = leg != 2u; }
      if (leg == 2u) {
        // Leaving the fog, not a mirror: the light there is already counted.
        last_pdf = select(0., fog_pdf, map_count() > 0u);
        fire_shared = fire_on();
        haze_pdf = fog_pdf;
        prev_glow_r = fog_glow_r;
        prev_glow_sampled = glow_inline_on() && spec2_on(64u);
        indirect = true;
        chain = select(3, 0, map_count() > 0u);
      }
    }
    var leg_max = select(max_b, select(min(max_b, 2u), max_b, mode() != 2u), split_leg);
    // What a leg left behind it had met before it began.
    if (whole_depth) { leg_max -= min(leg_max, select(leg, 2u, leg == 3u)); }
    var hair_exits = 0u;
    var went_on = 1.; // the chance that the block came this far
    var clear_passes = 0u;
  // How much of the empty backdrop an uneven haze leaves open (-1: no haze).
  var open_sky = -1.;
  for (var b = 0u; b <= leg_max + 2u + clear_bounces; b++) {
    path_depth = b;
    // The last bounce still finds the lamps and the sky, but lights nothing.
    let last_look = b > leg_max + clear_bounces && !primary;
    if (last_look && !whole_depth) { break; }
    sampling_lobes=vec2f(select(1.,0.,limits.x>0u && used.x>=limits.x),select(1.,0.,limits.y>0u && used.y>=limits.y));
    var h:Hit;
    if (primary) {
      h = primary_intersect_from(ro, rd, minimum, camera_limit(ro, rd));
    } else {
      h = secondary_intersect_from(ro, rd, minimum, BIG);
    }
    minimum = ray_epsilon();
    let tf = floor_t(ro, rd);
    var light_distance = BIG;
    var lights: LightHits;
    if (!primary) {
      lights = light_hits(ro, rd, min(h.t, tf));
      light_distance = min(lights.panel.t, lights.bulb.t);
    }
    let segment = min(min(h.t, tf), light_distance);
    if(spec_on(131072u) && any(volume_absorption>vec3f(0.))){tp*=exp(-volume_absorption*min(max(segment,0.),1e6));}
    if(medium_majorant()>0.){
      if(mode()==1u){
        let occupied=tracking_segment(ro,rd,segment);let end=occupied.y;
        let begin=occupied.x;let dt=max(0.,end-begin)/2.;
        if(primary && dt>0.){
          for(var step=0u;step<2u;step++){
            let start=begin+f32(step)*dt;
            let point=ro+rd*(start+rnd()*dt);let med=medium_at(point);
            let tr=exp(-live_optical_depth(ro+rd*start,rd,dt));
            s.radiance+=limit_indirect(tp*med.albedo*(1.-tr)*medium_direct_live(point,rd,med.g,med.albedo),indirect);tp*=tr;
          }
        }else{tp*=exp(-live_optical_depth(ro,rd,end));}
      }else{
      let fire = fire_on();
      if (fire) {
        var share = 1.;
        let chosen = select(last_pdf, haze_pdf, haze_pdf > 0.);
        if (fire_shared && chosen > 0.) {
          let aimed = fire_pdf(ro, rd);
          share = chosen * chosen / (chosen * chosen + aimed * aimed);
        }
        haze_pdf = 0.;
        s.radiance += limit_indirect(tp * share * fire_radiance(ro, rd, segment, select(8u, 24u, primary)), indirect);
      }
      // Before the empty backdrop, flames and smoke are the only thing seen:
      // their brightness is part of what covers it, and the share they cover
      // is measured, not left to where each path happens to scatter.
      if (primary && b == 0u && !split_leg && spec2_on(4u) && h.tri < 0 && !sky_on_film()
          && !bounce_receiver() && has_heterogeneous_volumes()) {
        let glow = max(s.radiance.x, max(s.radiance.y, s.radiance.z)) * P.env_zenith.w;
        open_sky = 1. - pow(clamp(glow, 0., 1.), 1. / 2.2);
        if (tf >= h.t) {
          open_sky *= haze_march(ro, rd, segment).clear;
          s.bg = P.backdrop.xyz * open_sky;
          s.void_hit = open_sky;
        }
      }
      if (mode() == 3u && b == 0u && !split_leg) {
        // A few samples cannot average a coin toss between the haze and the
        // surface behind it. Take both, each with its exact share.
        let uneven = has_heterogeneous_volumes();
        var haze: Haze;
        if (uneven) { haze = haze_march(ro, rd, segment); }
        else { haze.clear = exp(-live_optical_depth(ro, rd, segment)); }
        let clear = haze.clear;
        let hazy = 1. - clear;
        if (hazy > 1e-5) {
          // Haze glows brightest right beside a lamp, where its density alone
          // seldom puts a point. Half the time, pick by the angle the lamp
          // sees the ray pass at instead (Kulla and Fajardo 2012).
          var halo: Halo;
          var distance = haze.distance;
          if (!uneven) {
            halo = fog_halo(ro, rd, segment);
            let u = camera_direction(0x1b56c4e9u);
            if (halo.reach > 0. && u.y < 0.5) { distance = halo_distance(halo, u.x); }
            else { distance = fog_event(ro, rd, segment, -log(1. - u.x * hazy)); }
          }
          let point = ro + rd * distance;
          let med = sample_medium(point);
          var share = hazy;
          if (halo.reach > 0.) {
            let here = med.sigma * exp(-live_optical_depth(ro, rd, distance));
            share = here / max(0.5 * here / hazy + 0.5 * halo_pdf(halo, distance), 1e-20);
          }
          // The sky behind costs little; the haze before it needs the rays.
          hard_pixel_spp = max(hard_pixel_spp, 8u * max(P.dims.w, 1u));
          sample_haze = vec4f(med.albedo, hazy);
          let seen = tp * share;
          let scattered = seen * med.albedo;
          s.radiance += scattered * medium_direct(point, rd, med.g, true);
          if (fire) {
            let aim = fire_sample(point);
            if (aim.pdf > 0.) {
              let toward = phase_hg(dot(rd, aim.d), med.g);
              s.radiance += scattered * fire_arriving(point, aim.d) *
                  (toward * aim.pdf / (aim.pdf * aim.pdf + toward * toward));
            }
          }
          if (glow_inline_on() && spec2_on(64u)) {
            fog_glow_r = glow_air_receiver(point, rd);
            glow_air_g = med.g;
            shading.light_group = 0xffffffffu;
            primary_lighting = true;
            rise[2].x = 0.;
            s.radiance += scattered * glow_inline_from(fog_glow_r, floor_material(), Lobes(0., 0., 1., 0., 0.));
            note_glow_odds(scattered);
            primary_lighting = false;
          }
          // Follow the haze further in proportion to how much of it there is.
          let follow = clamp(2. * hazy, 0.2, 1.);
          if (rnd() < follow) {
            fog_tp = scattered / follow;
            fog_ro = point;
            fog_rd = sample_hg_at(rd, med.g, camera_direction(0x6c8e9cf5u));
            fog_pdf = phase_hg(dot(rd, fog_rd), med.g);
          }
          tp *= clear;
        }
      }else{
        let event=medium_event(ro,rd,segment,b == 0u && !split_leg);
        if(event>=0.){
          if(last_look){break;}
          let point=ro+rd*event;let med=sample_medium(point);
          tp*=med.albedo;
          shading.light_group = 0xffffffffu;
          shading.prev_light_group = 0xffffffffu;
          s.radiance+=limit_indirect(tp*medium_direct(point,rd,med.g,b == 0u),indirect);
          let next_rd=sample_hg(rd,med.g);
          let has_env=map_count()>0u;
          last_pdf=select(0.,phase_hg(dot(rd,next_rd),med.g),has_env);
          glow_shared=false;
          prev_glow_sampled=false;
          lamp_share = vec3f(1.);
          if (fire) {
            let aim = fire_sample(point);
            if (aim.pdf > 0.) {
              let toward = phase_hg(dot(rd, aim.d), med.g);
              let gain = toward * aim.pdf / (aim.pdf * aim.pdf + toward * toward);
              s.radiance += limit_indirect(tp * gain * fire_arriving(point, aim.d), indirect);
            }
            haze_pdf = phase_hg(dot(rd, next_rd), med.g);
          }
          fire_shared = fire;
          ro=point;rd=next_rd;primary=false;indirect=true;chain=select(3,0,has_env);
          if(split_leg){film_chance=0.;}
          if(b>=3u){let q=clamp(max(tp.x,max(tp.y,tp.z)),0.05,0.95);if(rnd()>q){break;}tp/=q;}
          continue;
        }
      }
      }
    }
    if (!split_leg && bounce_receiver() && b == 1u && s.void_hit > 0. &&
        (h.tri < 0 || light_distance < h.t)) { break; }
    if(light_distance<h.t && light_distance<tf){
      if (!split_leg) { gi_record_direct_hit(); }
      if(chain==3 || direct_done || all(lamp_share <= vec3f(0.))){break;}
      let incoming = reflected_lights(lights, ro, rd, min(h.t, tf), select(last_pdf, film_chance, split_leg && film_chance > 0.), volume_absorption, tp * lamp_share);
      let value = limit_indirect(incoming, indirect);
      let detail = value * select(0., reflection_detail, b == 1u);
      s.emit += detail;
      s.radiance += value - detail;
      break;
    }
    // A clipped miss carries the camera's finite far distance. The analytic
    // floor may exist beyond it; that is still a miss, never surface(-1).
    if (h.tri < 0 && tf >= h.t) {
      if (primary) {
        if (mode() == 3u) {
          sample_albedo = decode_srgb(P.backdrop.xyz);
          sample_normal = -rd;
        }
        if(sky_on_film()){s.radiance+=tp*(environment_seen(rd)+sun_seen(rd));}
        else{let transmission=select(clamp(max(tp.x,max(tp.y,tp.z)),0.,1.),open_sky,open_sky>=0.);s.bg = P.backdrop.xyz*transmission;s.void_hit = transmission;}
      } else {
        if (direct_done) { break; }
        let pe=environment_pdf(rd);
        var mis=1.;if(last_pdf>0. && pe>0.){mis=last_pdf*last_pdf/(last_pdf*last_pdf+pe*pe);}
        var sky = vec3f(0.);
        if (chain != 3) {
          if (looks_on() && !indirect && !floor_solve && last_pdf == 0.) { sky = environment_seen(rd); } else { sky = environment(rd); }
          s.radiance += limit_indirect(tp * sky * ambient_response * mis, indirect);
        }
        var sun_r = vec3f(0.);
        if (lights.sun && chain != 3) {
          sun_r = lamp_share * other_lights(ro, rd, select(last_pdf, film_chance, split_leg && film_chance > 0.), lights, volume_absorption);
        }
        s.radiance+=limit_indirect(tp*sun_r,indirect);
        if (!split_leg) { gi_record_miss(rd, pe <= 0.0 && chain != 3 && all(sun_r == vec3f(0.0))); }
      }
      break;
    }
    glint.width = 0.;
    direct_done = false;
    // Keep the explicit specialization here. Even with floor_t folded to
    // BIG, the GPU compiler cannot bound the hardware intersection distance.
    if (spec_on(16384u) && tf < h.t) {
      if (last_look) { break; }
      lamp_share = vec3f(1.);
      let p = ro + rd * tf;
      if (floor_stored()) {
        let stored = stored_floor(p, !primary);
        if (stored.w > 0. && primary) {
          specular_observation = 16.;
          sample_albedo = decode_srgb(P.backdrop.xyz);
          sample_normal = vec3f(0., 1., 0.);
          hard_pixel_spp = 2u * max(P.dims.w, 1u);
          let through = clamp(max(tp.x, max(tp.y, tp.z)), 0., 1.);
          receiver_energy = vec2f(stored.x, 1.);
          s.bg = P.backdrop.xyz * stored.x * through;
          s.void_hit = through;
          break;
        }
        if (stored.w > 0.) {
          if (glass_guide_pending) {
            sample_albedo = vec3f(P.env_horizon.w);
            sample_normal = vec3f(0., 1., 0.);
            glass_guide_pending = false;
          }
          if (!split_leg) { gi_record_surface_hit(p, vec3f(0., 1., 0.), true); }
          s.radiance += limit_indirect(tp * stored.xyz, true);
          break;
        }
      }
      if (primary) {
        specular_observation=16.;
        if (mode() == 3u) {
          sample_albedo = decode_srgb(P.backdrop.xyz);
          sample_normal = vec3f(0.0, 1.0, 0.0);
          hard_pixel_spp = 2u * max(P.dims.w, 1u);
        }
        let transmission=clamp(max(tp.x,max(tp.y,tp.z)),0.,1.)*select(1.,open_sky,open_sky>=0.);
        s.bg = P.backdrop.xyz * catcher_ratio(p)*transmission;
        s.void_hit = transmission;
        if (bounce_receiver() && receiver_ray.y > 0. && max_b > 0u) {
          ro = p;
          rd = receiver_ray;
          primary = false;
          indirect = true;
          prev_glow_sampled = false;
          chain = select(0, 1, photons_on);
          photon_owed = vec3f(0.);
          continue;
        }
        break;
      }
      if (glass_guide_pending) {
        sample_albedo = vec3f(P.env_horizon.w);
        sample_normal = vec3f(0.0, 1.0, 0.0);
        glass_guide_pending = false;
      }
      indirect = true;
      if (!split_leg) { gi_record_surface_hit(p, vec3f(0.0, 1.0, 0.0), true); }
      if(limits.x>0u && used.x>=limits.x){break;}
      used.x++;
      // A matte floor in reflections: one diffuse bounce, lit by the lights.
      let n = vec3f(0.0, 1.0, 0.0);
      rig_lighting = false;
      // A lamp met from here on was not a candidate at the film.
      if (split_leg) { film_chance = 0.; }
      indirect_light_sampling = indirect_single_light();
      path_share = max(tp.x, max(tp.y, tp.z));
      let origin = p + n * ray_epsilon();
      rise[2].x = 0.;
      shading.light_group = 0u;
      shading.prev_light_group = 0u;
      shading.level = 0u;
      let direct = sample_floor_lights(origin);
      s.radiance += limit_indirect(tp * (direct + floor_environment(origin)), indirect);
      ambient_response = 1.;
      if (photons_on) {
        let focus = limit_indirect(tp * P.env_horizon.w / PI * floor_caustic(p),true);
        s.radiance += focus;
        if (watches_caustics()) { caustic_light += focus; }
      }
      tp *= P.env_horizon.w;
      ro = origin;
      rd = cosine_dir(n, rnd2());
      chain = select(0, 1, photons_on);
      photon_owed = vec3f(0.);
      prev_glow_sampled = false;
      last_pdf = dot(n, rd) / PI;
      view_blur = 1.;
      fire_shared = fire_on();
      if (fire_shared) {
        let aim = fire_sample(origin);
        let cosine = aim.d.y;
        if (aim.pdf > 0. && cosine > 0.) {
          let other = cosine / PI;
          let gain = other * aim.pdf / (aim.pdf * aim.pdf + other * other);
          s.radiance += limit_indirect(tp * gain * fire_arriving(origin, aim.d), indirect);
        }
      }
      continue;
    }
    sample_mip_lod = select(0.0, 2.5, (opaque_native || gi_fast_rr()) && !primary);
    if (looks_on()) { coarse_look = indirect || floor_solve; }
    let sf = surface(ro, rd, h);
    if (defer_aniso && sf.m.extra.w != 0.0) {
      hit_aniso = true;
      break;
    }
    sample_mip_lod = 0.0;
    if (cap_on(2048u) || cap_on(64u)) { shading.sheen = shading.sampled_sheen; }
    shading.light_group = shading.sampled_light_group;
    shading.level = shading.sampled_level;
    let tangent = select(vec3f(0.), shading.sampled_tangent, spec_on(262144u) || spec2_on(1u));
    let coat_normal = select(sf.n, shading.sampled_coat_normal, spec_on(134217728u));
    let volume = select(vec4f(1.,1.,1.,0.), shading.volume, spec_on(131072u));
    var m = sf.m;
    let sharp = m.spec.x;
    // Behind a blurred bounce the colours of a lens need not part: the view
    // cannot show it, and a few paths leave coloured specks. Its surface stays as
    // sharp as it is, or the light it focuses on a floor loses its shape.
    if (mode() == 3u && view_blur > 0.15) { m.layers.z = 0.; }
    if (spec_on(262144u) || spec2_on(1u)) { shading.tangent = tangent; }
    // Partly transparent surfaces: pass straight through with 1 − opacity.
    let front = dot(rd, sf.ng) < 0.0;
    if ((spec_on(67108864u) && m.extra.z < 0.999 && passes_through(m.extra.z, primary)) || (!front && ((u32(m.policy.y) & 4u) == 0u || is_hair(m)))) {
      if (primary) { glow_see_through(spec_on(67108864u) && m.extra.z >= 0.5 && (front || (u32(m.policy.y) & 4u) != 0u)); }
      // Exiting the back wall of a cylindrical hair strand is a geometric pass-through,
      // not a physical scatter event; do not consume bounce depth.
      if (!front && is_hair(m) && b > 0u && hair_exits < 8u) {
        b -= 1u;
        hair_exits += 1u;
      } else if (view_blur < 0.1 && b >= leg_max && clear_passes < 64u) {
        // The crown of a tree holds dozens of leaf cards in a row. A view
        // through their empty parts must not run out of bounces and end in
        // black before it meets something.
        b -= 1u; // from 0 it wraps, and the loop's own step brings it back
        clear_passes += 1u;
      }
      minimum = coverage_minimum(sf.p, h.t);
      ro = sf.p;
      continue;
    }
    lamp_share = vec3f(1.);
    ambient_response = m.policy.x;
    var n = sf.n;
    var ng = sf.ng;
    if (!front) { n = -n; ng = -ng; }
    var drawn = false;
    if (looks_on() && !indirect && !floor_solve) {
      let program = looks_of(h.tri).y;
      drawn = program != 0u;
      if (drawn) { m = look_shade(program, h, sf, n, ng, rd, m); }
    }
    if (!primary && !split_leg) {
      let diffuse_like = m.spec.w * (1.0 - m.base.w) < 0.5 && !(m.base.w > 0.5 && m.spec.x < 0.15);
      gi_record_surface_hit(sf.p, ng, diffuse_like);
    }
    if (primary) {
      glow_see(h);
      seen_surface = vec2u(u32(h.inst), u32(tris[u32(h.tri)].uv2m.z)) + 1u;
      if (spec_on(67108864u) && m.extra.z < 0.999) { glow_see_through(m.extra.z < 0.5); }
      s.object=hit_object(h)+1u;s.normal=n;
      let product_instant = (u32(P.ambient.w) & (1u << 23u)) != 0u;
      // A quiet first batch cannot rule out rare light paths through glass.
      specular_observation=select(0.,16.,m.spec.y>.5 && m.spec.z<.05);
      // Finite matte receivers behind glass need enough independent shadow
      // observations. This does not change analytic catchers or MC policy.
      if(!product_instant && (P.opts.y & 131072u) == 0u && photons_on && (u32(m.policy.y)&8u)==0u && m.base.w<.5 && m.spec.w<.5 && m.spec.y<.5){specular_observation=max(specular_observation,24.);}
      if(m.base.w>.5 && m.spec.x<.1){specular_observation=32.;}
      if(((P.opts.y & 131072u) != 0u || product_instant) && m.base.w>.5 && m.spec.x<.45){specular_observation=max(specular_observation,select(16.,24.,product_instant));}
      if(m.spec.w*(1.-m.base.w)>.5 && m.spec.x<.2 && !thin_leaf(m)){specular_observation=128.;}
      if (mode() == 2u) {
        hard_pixel_spp = motion_sample_budget(m);
        // Motion through a heavy scene. See Renderer::lean_paths.
        if ((P.opts.y & 32768u) != 0u) { hard_pixel_spp = 1u; }
      } else if (mode() == 3u) {
        let tr_primary = m.spec.w * (1.0 - m.base.w);
        let sc = max(P.dims.w, 1u);
        // Keep primary surface guides clean and continuous across curved glass
        // so OIDN cleanAux=true runs in a single ~28ms Metal pass without
        // mistaking stochastic internal-reflection hits for surface texture.
        sample_material = u32(tris[u32(h.tri)].uv2m.z);
        sample_albedo = m.base.xyz;
        sample_normal = n;
        if (native_guides()) {
          // Separate adaptive guides_native pass handles DoF/edge AA;
          // focus multi-bounce path samples where lighting/reflection variance lives.
          if ((u32(m.policy.y) & 8u) != 0u) {
            hard_pixel_spp = 1u;
          } else if (all(m.base == vec4f(0.)) && m.extra.y == 0. && m.spec.y > 0.0) {
            hard_pixel_spp = 3u * sc;
          } else if (m.base.w > 0.5 || m.spec.y > 0.05 || m.spec.x < 0.55) {
            hard_pixel_spp = 4u * sc;
          } else {
            hard_pixel_spp = 3u * sc;
          }
        } else if (tr_primary > 0.5 && m.layers.z > 0.0) {
          hard_pixel_spp = 6u * sc;
        } else if (tr_primary > 0.5 || m.base.w > 0.5 || m.emit.w > 0.0) {
          hard_pixel_spp = 4u * sc;
        } else if (m.layers.y > 0.0 || m.spec.y > 0.05 || m.spec.x < 0.55) {
          hard_pixel_spp = 2u * sc;
        } else {
          hard_pixel_spp = 1u * sc;
        }
      }
      // Its steps from tone to tone are edges, and a path costs little.
      if (drawn && mode() >= 2u) { hard_pixel_spp = max(hard_pixel_spp, 8u * max(P.dims.w, 1u)); }
      s.depth=select(distance(sf.p,P.cam_pos.xyz),dot(sf.p-P.cam_pos.xyz,P.cam_fwd.xyz),(P.opts.w&1u)!=0u);
    } else if (glass_guide_pending) {
      let tr_sec = m.spec.w * (1.0 - m.base.w);
      if (!(tr_sec > 0.5 && m.spec.x < 0.075)) {
        sample_albedo = m.base.xyz;
        sample_normal = n;
        glass_guide_pending = false;
      }
    }
    let v = -rd;
    // Keep guide normals (s.normal / sample_normal above) faithful to authored
    // normal maps, and apply Cycles' reflection validity fix only to shading.
    if (m.base.w > 0. || m.extra.y > 0.) {
      n = ensure_valid_reflection(ng, v, n);
    }
    if (spec_on(134217728u)) {
      var cn = select(-coat_normal, coat_normal, front);
      if (m.spec.y > 0.) { cn = ensure_valid_reflection(ng, v, cn); }
      shading.coat_normal = cn;
    }
    var nv = max(dot(n, v), 1e-4);
    // Emission originates below the reflective layers and loses their exiting share.
    if (any(m.emit.xyz > vec3f(0.0)) && (front || (u32(m.policy.y) & 4u) != 0u)) {
      var sheen_exit = 0.0;
      if (cap_on(2048u) && m.layers.x > 0.0) {
        sheen_exit = sheen_exit_energy(m,nv);
      }
      let emitted = m.emit.xyz * (1.0 - m.spec.y * fresnel_dielectric(max(dot(shading.coat_normal,v),1e-4), 1.5)) * (1.-sheen_exit);
      if (primary) {
        // The guide pass adds defocused emission to HDR itself. Only
        // split it here when no guide pass will run for this frame.
        var filtered = 0.0;
        if ((mode() == 3u || mode() == 0u) && !native_guides() && P.cam_pos.w > 0.0) {
          let depth = max(dot(sf.p - P.cam_pos.xyz, P.cam_fwd.xyz), 1e-5);
          let radius = blur_radius_pixels(depth);
          filtered = smoothstep(0.7, 1.8, radius);
          // Match the white albedo of directly visible emitters in aovs().
          sample_albedo = mix(sample_albedo, vec3f(1.0), filtered);
        }
        // A surface that draws its own colour leaves the denoiser nothing.
        // Guides of nothing say so: see energy_sum in oidn-temporal.wgsl.
        if (drawn && filtered == 0.0) { sample_albedo = vec3f(0.); sample_normal = vec3f(0.); }
        s.radiance += tp * emitted * filtered;
        s.emit += tp * emitted * (1.0 - filtered);
        if (b == 0u) { plain_glow = PlainGlow(tp * emitted * (1.0 - filtered), tp * emitted * filtered); }
      } else {
        var value = limit_indirect(tp * emitted, indirect);
        if (glow_on() && glow_shared && glow_put_aside(h, last_pdf, value)) { value = vec3f(0.); }
        if (prev_glow_sampled) { value *= glow_inline_mis(h, prev_glow_r, select(last_pdf, fog_pdf, all(prev_glow_r.n == vec3f(0.)))); }
        let detail = value * select(0., reflection_detail, b == 1u);
        s.emit += detail;
        s.radiance += value - detail;
      }
    }
    if ((u32(m.policy.y) & 8u) != 0u || last_look) { break; }
    let was_primary = primary;
    if (shares_light() && was_primary) {
      // Far out of focus each pixel meets another point under another light.
      // One bright point lent to the pixels around would show as a blotch.
      if (blur_radius_pixels(dot(sf.p - P.cam_pos.xyz, P.cam_fwd.xyz)) < 12.) { lent = matte_reflectance(m); }
      if (borrows && lent > 0.) { break; }
    }
    glow_shared = false;
    prev_glow_sampled = false;
    fire_shared = false;
    if (split_leg) { film_chance = 0.; }
    plain_sight = plain_sight && last_pdf == 0.;
    let p = sf.p + ng * ray_epsilon();
    if (trace_mode == 0u && !is_hair(m)) { rise = found_rise; }
    // In opaque_native, follow pure-black display cover glass reflections
    // through the main path loop (multi-bounce, zero mirror_radiance code).
    if (opaque_native && mode() == 3u && !is_hair(m) && m.spec.y > 0.0 && front && primary &&
        all(m.base == vec4f(0.)) && m.extra.y == 0. && m.spec.w == 0. && m.emit.w == 0.) {
      let fc = m.spec.y * fresnel_dielectric(max(dot(shading.coat_normal, v), 1e-4), 1.5);
      var coat_d = reflect(-v, shading.coat_normal);
      if (m.spec.z > 0.005) {
        let tb_c = basis(shading.coat_normal);
        let hm_c = tb_c * sample_vndf(transpose(tb_c) * v, m.spec.z * m.spec.z, qmc_rnd2(1u));
        coat_d = reflect(-v, hm_c);
      }
      if (dot(coat_d, ng) <= 0.0) { break; }
      tp *= fc;
      ro = p;
      rd = coat_d;
      primary = false;
      last_pdf = 0.0;
      indirect_light_sampling = indirect_single_light();
      continue;
    }
    // Live and Instant modes split primary clearcoat to eliminate coat-vs-base
    // coin-flip blotches on lacquered panels, glass trackpads, and keycaps.
    // Skip splitting during lean interactive playback so coated metals stay
    // single-path and rely on temporal accumulation across frames.
    let fast_split = !opaque_native && ((mode() == 2u && (P.opts.y & 32768u) == 0u) || mode() == 3u);
    if (spec_on(134217728u) && !opaque_native && !is_hair(m) && m.spec.y > 0.0 && front && primary && ((mode() == 1u && m.spec.z < 0.05) || (fast_split && m.spec.z < 0.30))) {
      let fc = m.spec.y * fresnel_dielectric(max(dot(shading.coat_normal,v),1e-4), 1.5);
      var coat_d = reflect(-v, shading.coat_normal);
      if (fast_split && m.spec.z > 0.005) {
        let tb_c = basis(shading.coat_normal);
        let hm_c = tb_c * sample_vndf(transpose(tb_c) * v, m.spec.z * m.spec.z, qmc_rnd2(1u));
        coat_d = reflect(-v, hm_c);
      }
      if (dot(coat_d, ng) > 0.0) {
        shading.prev_light_group = shading.light_group;
        if (mode() == 1u) {
          s.radiance += tp * fc * mirror_radiance(p, coat_d);
        } else {
          split_tp = tp * select(fc, film_share(m, shading.coat_normal, v, coat_d), m.spec.z > 0.005);
          if (film_lamps_on(m)) {
            s.radiance += tp * film_lamps(p, shading.coat_normal, v, m);
            film_chance = film_pdf(m, shading.coat_normal, v, coat_d);
          }
          split_ro = p;
          split_rd = coat_d;
          split_lg = shading.light_group;
        }
      }
      // Once the glass reflection is resolved, a pure black display
      // backing has no diffuse, specular or transmitted energy left.
      if ((mode() == 2u || mode() == 3u) && all(m.base == vec4f(0.)) && m.extra.y == 0. &&
          m.spec.w == 0. && m.emit.w == 0. && all(m.layers == vec4f(0.)) && !thin_leaf(m)) {
        break;
      }
      tp *= select(1. - fc, under_coat_weight(m, max(dot(shading.coat_normal, v), 1e-4)), fast_split && m.spec.z > 0.005);
      m.spec.y = 0.0;
    }
    primary = false;
    // Still on the camera's own path: everything so far was a sharp bounce.
    let was_indirect = indirect;
    if (!was_primary && !(m.spec.w * (1.0 - m.base.w) > 0.5 && m.spec.x < 0.05)) { indirect = true; }
    if (spec_on(262144u) || spec2_on(1u)) { shading.tangent = tangent; }
    if (spec_on(134217728u)) { shading.coat_normal = select(-coat_normal, coat_normal, front); }
    let w = lobe_probs(m, nv, select(nv, max(dot(shading.coat_normal, v), 1e-4), spec_on(134217728u)));
    s.radiance += sampling_lobes.x*tp*m.base.xyz*(1.-m.base.w)*(1.-m.spec.w)*P.ambient.xyz*m.policy.x;
    // Near-mirror conductors use their complete visible-normal BSDF estimator.
    // Emitter samples almost always miss its narrow lobe. Disable complementary
    // MIS on the next segment too; dropping NEE without that would lose energy.
    // Live, rough and layered surfaces retain emitter/environment NEE and MIS.
    let direct_bsdf_only=mode()!=1u && m.base.w>=1. && m.spec.x<.075 && m.spec.y<=0. && m.layers.x<=0.;
    // A pinhole can resolve lettering and light panels in polished metal.
    // Keep half the first reflected emitter out of the denoiser, fading
    // to full filtering as the GGX lobe reaches a pixel. Opaque Native
    // reserves this layer for its directional camera-emission filter.
    // A path that haze scattered shows no lettering, only stray dots.
    if (!opaque_native && mode() == 3u && b == 0u && leg != 2u && direct_bsdf_only &&
        m.extra.w == 0. && P.cam_pos.w <= 0. && (P.opts.w & 1u) == 0u) {
      let slope = m.spec.x * m.spec.x * f32(P.dims.y);
      reflection_detail = 0.5 * (1. - smoothstep(0.5 * P.cam_up.w, P.cam_up.w, slope));
    }
    // A matte bounce followed by polished metal is also sampled from
    // the light by photons(). Exclude its single scatter from both MIS
    // techniques, including next-event estimation at the metal itself.
    let focused = photons_on && (chain == 1 || chain == 2) && m.base.w > 0.5 && m.spec.x < 0.25;
    // Low-budget interaction samples a single emitter. In higher-sample
    // temporal exports cover the whole small rig at the visible surface.
    // The same flag controls the selection PDF on the subsequent BSDF hit.
    let stratified_rig = mode() == 2u && P.counts.x <= 8u;
    let single_primary = false;
    let split_glint = split_leg && leg == 1u && b == 0u && (mode() == 2u || mode() == 3u) &&
        m.base.w == 1. && m.spec.x < 0.25 && m.extra.w == 0. && m.spec.y == 0. && m.layers.x == 0.;
    if (split_glint && !thin_leaf(m) && P.counts.x > 0u) {
      glint = PanelGlint(n, reflect(-v, n), 2. * nv * m.spec.x * m.spec.x);
    }
    // For small rigs sample_lights can visit every panel. Choosing a single
    // lamp by its centre is unreliable when a long strip crosses the lobe.
    rig_lighting = was_primary && medium_rig() && !(P.counts.x <= 8u && panel_highlight(m, w));
    path_share = max(tp.x, max(tp.y, tp.z));
    indirect_light_sampling = (!was_primary || single_primary) && !split_glint && indirect_single_light();
    guide_pos = sf.p;
    let photon_caustic_chain = photons_on && (chain == 1 || chain == 2);
    if (!photon_caustic_chain) { photon_owed = vec3f(1.); }
    // Little is owed behind a plain matte surface: not worth more rays.
    let exit_paid = photon_caustic_chain && all(photon_owed <= vec3f(.05));
    glass_exit_nee = exiting_rough_glass(m, front) && !exit_paid;
    var mirror_aimed = false;
    mirror_back = 0.;
    if (mirror_aiming() && mirror_open) {
      mirror_length += distance(ro, sf.p);
      mirror_open = mirrors_met < MIRROR_CHAIN && m.base.w >= .99 && sharp <= .04 && m.extra.w == 0. && m.spec.y <= 0.
          && m.emit.w <= 0. && dot(n, ng) > .9999 && abs(dot(flat_normal(h), ng)) > .9999;
      if (mirror_open) {
        var tint = schlick(m.base.xyz, dot(ng, v));
        if (mirrors_met > 0u) { tint *= mirrors[mirrors_met - 1u].tint; }
        mirrors[mirrors_met] = Mirror(sf.p, shading.light_group, ng, tint);
        mirrors_met++;
        // The matte part of the rough surface still needs the usual ways.
        mirror_aimed = gloss.sharp;
        mirror_back = select(0., mirror_length, gloss.sharp);
        mirror_pdf = gloss.pdf;
      }
    }
    glass_exit_p = sf.p - ng * ray_epsilon();
    if (spec_on(131072u) && w.trans > 0.5 && m.spec.x >= 0.075) { frosted = true; }
    if (!direct_bsdf_only && (w.trans < 0.999 || glass_exit_nee)) {
      // Stratify the visible emitter even when the scene needs neither
      // precomputed caustics nor a large light tree.
      primary_lighting = split_glint || (was_primary && (mode() == 3u || mode() == 0u || stratified_rig || (mode() == 2u && P.counts.x > 8u)));
      photon_lighting = focused;
      var lamps = vec3f(0.);
      var sky = vec3f(0.);
      let in_glow_pass = was_primary && !thin_leaf(m) && m.emit.w <= 0. && glow_meets(h);
      direct_done = was_primary && !in_glow_pass && !glass_exit_nee && !split_glint && !photon_lighting && many_tries(m, w);
      if (direct_done) { lamps = direct_light(p, n, ng, v, m, w); } else {
      if (rig_lighting && !glass_exit_nee) { if (!in_glow_pass) { lamps = sample_rig(p, n, v, m, w); } }
      else if (!mirror_aimed) { lamps = sample_lights(p, n, v, m, w); }
      sky = sample_environment(p, n, v, m, w); }
      // What shows sharply in frosted glass, or in a floor beside it, is not
      // smoothed the way a distant bounce is. Aim at glowing meshes there too.
      let glow_leaves = glass_exit_nee && any(refract(-v, n, max(m.extra.x, 1.001)) != vec3f(0.));
      let glow_lands = !glass_exit_nee && w.trans < 0.999 && !thin_leaf(m) && !is_hair(m)
          && (mode() != 3u || !was_indirect || (frosted && view_blur < 0.35));
      if (glow_inline_on() && (mode() != 2u || was_primary) && m.emit.w <= 0. && (glow_lands || glow_leaves)) {
        // One call for both: the search is too long to have in the shader twice.
        if (glow_leaves) {
          glass_exit_v = v;
          prev_glow_r = glow_exit_receiver(glass_exit_p, n, v, m);
        } else {
          prev_glow_r = glow_receiver(p, n, v, m);
        }
        lamps += glow_inline_from(prev_glow_r, m, w);
        note_glow_odds(tp);
        prev_glow_sampled = true;
      }
      photon_lighting = false;
      var flames = vec3f(0.);
      let fire_here = w.trans < 0.999 && m.emit.w <= 0. && !glass_exit_nee && fire_on();
      if (fire_here) {
        let aim = fire_sample(p);
        if (aim.pdf > 0.) {
          let rp = eval_reflect_pdf(m, w, n, v, aim.d);
          if (any(rp.total > vec3f(0.))) {
            let beneath = (thin_leaf(m) || is_hair(m)) && dot(n, aim.d) < 0.;
            let from_p = p - select(vec3f(0.), n * ray_epsilon() * 2., beneath);
            flames = rp.total * (aim.pdf / (aim.pdf * aim.pdf + rp.pdf * rp.pdf)) * fire_arriving(from_p, aim.d);
          }
        }
        fire_shared = true;
      }
      s.radiance += limit_indirect(tp * (lamps + flames + sky), indirect);
      primary_lighting = false;
      if (in_glow_pass) {
        glow_shared = true;
        glow_meet(tp * lamps);
      }
    }
    glass_exit_nee = false;
    // Caustics: light focused onto this surface by glass or mirrors.
    // Neural frames look the map up where the camera can see it, directly or
    // through glass and mirrors. Each gather costs as much as a ray, and a
    // second-hand focus is far below the noise of one sample.
    if ((plain_sight || mode() != 2u) && photons_on && w.diff > 0.0 && m.emit.w <= 0.0 && !thin_leaf(m) && sampling_lobes.x>0.) {
      let weight = tp * matte_weight(m, n, v) * m.base.xyz * (1.0 - m.base.w) * (1.0 - m.spec.w) / PI;
      if (caustics_wait() && view_blur <= .06 && !gi_open && sharp_met < SHARP_CAUSTICS) {
        sharp_caustics[sharp_met] = SharpCaustic(sf.p, n, weight);
        sharp_met++;
      } else {
        var light: vec3f;
        // Behind a blur nobody sees more than the average of a few cells.
        if (caustics_wait()) { light = gather_one(sf.p, n); } else { light = caustic_at(sf.p, n); }
        let focus = limit_indirect(weight * light, true);
        s.radiance += focus;
        if (watches_caustics()) { caustic_light += focus; }
      }
    }
    // Russian roulette after the third bounce, the second in fast opaque
    // native and GI candidate paths, or the first in neural frames.
    let rr_start = select(select(3u, 2u, mode() == 3u || (mode() == 0u && (P.opts.y & 131072u) != 0u) || gi_fast_rr()), 1u, mode() == 2u);
    // Neural frames mostly decide at the end of this loop, knowing what the
    // next bounce will bring. What still shows sharply is not left to luck:
    // the faint reflection of a bright sky in a panel behind glass would be
    // darkness with a few white dots.
    let in_view = mode() == 2u && view_blur < 0.1 && b <= 3u;
    // Dark strands bounce little light, so an export decides after the first.
    let dim_cloth = mode() == 3u && b == 1u && strand.x != 0u && strand.z != TURNED_AWAY;
    // A stored floor keeps its grain in place, so its points decide alone. So
    // do strands: neighbours seldom see the same one.
    let together = mode() == 3u && b >= 2u && view_blur >= .1 && !floor_solve && !is_hair(m);
    if (together) {
      // Paths join in at any depth, so go by how often this one was asked.
      went_on *= GO_ON;
      if (block_luck() >= went_on) { break; }
      tp /= GO_ON;
    }
    if (!together && (b >= rr_start || dim_cloth) && !in_view && (mode() != 2u || w.trans > 0. || thin_leaf(m) || m.emit.w > 0.)) {
      let q = clamp(max(tp.x, max(tp.y, tp.z)) * select(1., .5, mode() == 2u), select(0.10, 0.05, mode() == 2u), 0.95);
      if (select(rnd(), tile_rnd(b * 4u + 2u), mode() == 2u) > q) { break; }
      tp /= q;
    }
    if(thin_leaf(m)){
      if(sampling_lobes.x<=0.){break;}
      used.x++;
      let through=rnd()<0.35;rd=cosine_dir(select(n,-n,through),rnd2());
      tp*=m.base.xyz;last_pdf=abs(dot(n,rd))/PI*select(0.65,0.35,through);
      view_blur = 1.;
      ro=sf.p+select(ng,-ng,through)*ray_epsilon();chain=0;shading.prev_light_group=shading.light_group;continue;
    }
    if (is_hair(m)) {
      if (sampling_lobes.y <= 0.) { break; }
      used.y++;
      rd = sample_hair_dir(m, n, v, rnd2(), rnd2());
      let hp = eval_hair_pdf(m, n, v, rd);
      if (hp.pdf <= 1e-6 || all(hp.total <= vec3f(0.))) { break; }
      tp *= hp.total / hp.pdf;
      last_pdf = hp.pdf;
      view_blur = 1.;
      ro = sf.p + select(ng, -ng, dot(ng, rd) < 0.) * ray_epsilon();
      chain = 0;
      shading.prev_light_group = shading.light_group;
      continue;
    }
    shading.prev_light_group = shading.light_group;
    let use_qmc = was_primary && mode() != 1u;
    var pick = 0.;
    if (use_qmc) { pick = camera_lobe(); }
    else if (w.trans > .999) { pick = rnd(); }
    else { pick = dealt_number(&deal, band); }
    if (!opaque_native && spec_on(131072u) && pick < w.trans) {
      // This lobe is the glass share of the surface (under any coat), chosen with probability w.trans.
      if (mode() == 3u && !split_leg && plain_sight && w.trans > .5) { sees_glass = true; }
      let cnv = max(dot(shading.coat_normal, v), 1e-4);
      tp *= (under_coat_weight(m, cnv)) * m.spec.w * (1.0 - m.base.w) / w.trans;
      // Couple the three wavelength strata after their first dispersive
      // interface. Shared random numbers preserve each marginal path while
      // preventing identical neutral reflections from becoming RGB speckles.
      if (m.layers.z > 0. && band < 0) {
        // A reflected path may meet another dispersive surface before it
        // refracts. Never replay the previous interface's random decisions.
        seed = select(pcg(spectral_seed ^ pcg(b)), spectral_seed, b == 0u);
      }
      // Rough dielectric transmission/reflection through a sampled microfacet.
      let a = max(m.spec.x * m.spec.x, 0.0005);
      // Keep the shared RGB facet for dispersive interfaces. Stratify
      // rough glass independently of the film, lens and lobe choice.
      let rough_glass = m.layers.z == 0. && m.spec.x >= .075;
      let slope_sample = select(rnd2(), camera_direction(2u), use_qmc && (mode() != 0u || rough_glass));
      let hm = interface_normal(m, n, v, a, slope_sample);
      view_blur = max(view_blur, m.spec.x);
      // Dispersion: blue bends more than red. The first refraction picks one
      // channel for the rest of the path (weighted ×3 so the average holds).
      let entering = front || thin_glass(m);
      var ior = m.extra.x;
      let cos_h = abs(dot(v, hm));
      let full_color = band < 0 && m.layers.z > 0. && mode() == 0u;
      var reflectance = vec3f(0.);
      // A reflection leaves before the colours part.
      let whole = tp;
      let parting = band < 0 && m.layers.z > 0.;
      if (m.layers.z > 0.0) {
        if (band < 0) {
          band = spectral_band;
          // Complete sets of colours, for glass seen through other glass too.
          if (mode() == 3u && plain_sight && leg == 0u && b > 0u) { hard_pixel_spp = max(hard_pixel_spp, 6u * max(P.dims.w, 1u)); }
          if (full_color) {
            reflectance = glass_spectrum(m.extra.x, m.layers.z, cos_h, entering);
          } else {
            var pick_w = vec3f(0.);
            pick_w[band] = 3.;
            tp *= pick_w;
          }
        }
        ior += m.layers.z * 0.04 * (f32(band) - 1.0);
      }
      let eta = select(1.0 / ior, ior, entering);
      var F = fresnel_dielectric(cos_h, eta);
      if (full_color) { F = dot(reflectance, vec3f(1. / 3.)); }
      let refr_d = select(refract(-v, hm, 1.0 / eta), -v, thin_glass(m));
      // Deterministically split the primary dielectric entry into reflection +
      // refraction to eliminate binary grazing Fresnel noise. A faint highlight
      // left to chance is also what adaptive sampling stops too early on: some
      // pixels have yet to meet it, and look finished.
      var trans_pdf = 0.0;
      // Where a view through clear glass leaves it again, an export follows what
      // turns back inside as well: lamps seen in there are faint but sharp.
      let inner_split = deals_glass() && leg == 0u && b == 1u && !front && plain_sight && m.spec.x < .2 && w.trans > .999
          && !thin_glass(m) && all(inner_tp <= vec3f(0.)) && dot(refr_d, refr_d) >= .5 && F > .001;
      if (!opaque_native && was_primary && front && mode() != 1u && all(split_tp <= vec3f(0.0)) && dot(refr_d, refr_d) >= 0.5 && F > 0.001 && F < 0.999) {
        if (sampling_lobes.y > 0.0) {
          shading.prev_light_group = shading.light_group;
          split_tp = tp * F;
          if (full_color) { split_tp = whole * reflectance; }
          else if (parting) { split_tp = whole * glass_spectrum(m.extra.x, m.layers.z, cos_h, entering); }
          split_ro = sf.p + ng * ray_epsilon();
          split_rd = reflect(-v, hm);
          split_lg = shading.light_group;
        }
        if (limits.z > 0u && used.z >= limits.z) { break; }
        used.z++;
        rd = refr_d; ro = sf.p - ng * ray_epsilon(); tp *= (1.0 - F) * m.base.xyz;
        if (full_color) { tp *= transmitted_band(reflectance, F, band); }
        if (volume.w > 0.0) {
          volume_absorption = glass_absorption(volume);
        }
      } else if (!inner_split && glass_reflects(&deal, F, glass_branch(rnd(), band, b, pick, w.trans), band)) {
        if(sampling_lobes.y<=0.){break;}
        tp *= deal.weight;
        if (full_color) {
          tp *= reflectance / F;
          band = -1;
        }
        used.y++;
        rd = reflect(-v, hm);
        ro = sf.p + ng * ray_epsilon();
      } else {
        if (inner_split) {
          inner_tp = tp * F;
          inner_ro = sf.p + ng * ray_epsilon();
          inner_rd = reflect(-v, hm);
          inner_lg = shading.light_group;
          inner_band = band;
          inner_absorption = volume_absorption;
          tp *= 1. - F;
        } else {
          tp *= deal.weight;
        }
        if (full_color) {
          if (reflectance[band] >= 1.) { break; }
          tp *= transmitted_band(reflectance, F, band);
        }
        if (dot(refr_d, refr_d) < 0.5) { if(sampling_lobes.y<=0.){break;} used.y++; rd = reflect(-v, hm); ro = sf.p + ng * ray_epsilon(); }
        else {
          if(limits.z>0u && used.z>=limits.z){break;}
          used.z++;
          rd = refr_d; ro = sf.p - ng * ray_epsilon(); tp *= m.base.xyz;
          if (exiting_rough_glass(m, front) && !exit_paid) {
            trans_pdf = eval_transmit_pdf(m, w, n, v, rd).pdf;
          }
          if(volume.w>0.){
            volume_absorption = select(vec3f(0.), glass_absorption(volume), front);
          }else if(!entering){volume_absorption=vec3f(0.);}
        }
      }
      // Light goes back and forth inside frosted glass as often. Cut short, it is smoked.
      if (mode() == 3u || (P.opts.y & 524288u) != 0u || (mode() == 2u && plain_sight && m.spec.x < 0.1)) { clear_bounces = min(clear_bounces + 1u, 24u); }
      let photon_glass = m.spec.w * (1.0 - m.base.w) > 0.5;
      if (chain == 1 || chain == 2) { chain = select(0, 2, photon_glass); } else if (chain == 3) { chain = 0; }
      if (chain == 2) { lamp_share = photon_owed; }
      // A ray that left through the rough face shares glowing meshes with
      // the one aimed at them; one sent back inside does not.
      prev_glow_sampled = prev_glow_sampled && trans_pdf > 0.;
      fire_shared = false;
      last_pdf = trans_pdf;
      continue;
    }
    var l = vec3f(0.0);
    let r = (pick - w.trans) / max(1.0 - w.trans, 1e-6);
    let wr = 1.0 - w.trans;
    if (r < w.coat / wr) {
      if(sampling_lobes.y<=0.){break;}
      used.y++;
      let tb = basis(shading.coat_normal);
      l = reflect(-v, tb * sample_vndf(transpose(tb) * v, m.spec.z * m.spec.z, select(rnd2(), camera_direction(1u), use_qmc)));
      view_blur = max(view_blur, m.spec.z);
    } else if (r < (w.coat + w.spec) / wr) {
      if(sampling_lobes.y<=0.){break;}
      used.y++;
      let u_spec = select(select(rnd2(), camera_direction(2u), use_qmc), light_uv_stratum(0x591558edu ^ P.dims.z), split_glint);
      l = reflect(-v, interface_normal(m, n, v, m.spec.x * m.spec.x, u_spec));
      view_blur = max(view_blur, m.spec.x);
    } else if (w.fiber > 0. && r < (w.coat + w.spec + w.fiber) / wr) {
      if (sampling_lobes.x <= 0.) { break; }
      used.x++;
      l = microfiber_dir(fabric_fit(m), cloth_normal(m, n), v, select(rnd2(), camera_direction(3u), use_qmc));
      view_blur = 1.;
    } else if (cap_on(1024u) && m.emit.w > 0.0) {
      if(sampling_lobes.x<=0.){break;}
      used.x++;
      // Subsurface: calibrated random walk inside the object with exit NEE.
      let cnv = max(dot(shading.coat_normal, v), 1e-4);
      let under_coat = under_coat_weight(m, cnv);
      let entry_trans = (1.0 - m.base.w) * (1.0 - m.spec.w) * (1.0 - dielectric_layer_albedo(m, nv));
      let sheen_exit = 1.0 - sheen_exit_energy(m, nv);
      // Enter the medium through the same rough dielectric as the
      // reflected part. Refraction steers grazing rays into the object.
      let frame = basis(n);
      let entry_h = frame * sample_vndf(transpose(frame) * v, max(m.spec.x * m.spec.x, 0.0005), rnd2());
      let entry_dir = refract(-v, entry_h, 1. / max(m.extra.x, 1.));
      if (dot(entry_dir, ng) >= 0.) { break; }
      let walk = random_walk(sf.p - ng * ray_epsilon(), entry_dir, -n, m);
      if (walk.w <= 0.0) { break; }
      tp *= walk_tp * under_coat * entry_trans * sheen_exit / max(w.diff, 1e-6);
      let exit_p = walk.xyz + exit_n * ray_epsilon();
      shading.level = 0u;
      var exit_m = floor_material();
      exit_m.base = vec4f(1.0, 1.0, 1.0, 0.0);
      exit_m.extra = vec4f(1.5, 0.0, 1.0, 0.0);
      exit_m.policy = m.policy;
      let exit_w = Lobes(0.0, 0.0, 1.0, 0.0, 0.0);
      let saved_guide_sss = guide_read_active;
      guide_read_active = false;
      var leaving = sample_lights(exit_p, exit_n, exit_n, exit_m, exit_w) + sample_environment(exit_p, exit_n, exit_n, exit_m, exit_w);
      prev_glow_sampled = glow_inline_on() && mode() != 2u && (mode() != 3u || !was_indirect);
      if (prev_glow_sampled) {
        primary_lighting = was_primary;
        prev_glow_r = glow_receiver(exit_p, exit_n, exit_n, exit_m);
        leaving += glow_inline_from(prev_glow_r, exit_m, exit_w);
        note_glow_odds(tp);
        primary_lighting = false;
      }
      s.radiance += limit_indirect(tp * leaving, indirect);
      guide_read_active = saved_guide_sss;
      ro = exit_p;
      rd = cosine_dir(exit_n, rnd2());
      last_pdf = max(dot(exit_n, rd), 1e-4) / PI;
      chain = 0;
      view_blur = 1.;
      fire_shared = false;
      continue;
    } else {
      if(sampling_lobes.x<=0.){break;}
      used.x++;
      let gi_eligible = gi_active() && was_primary && medium_majorant() <= 0.0 && m.base.w < 0.25 && m.spec.w < 0.05 && m.spec.x >= 0.25 && w.diff >= 0.5;
      var gi_coeff = vec3f(0.0);
      if (gi_eligible) {
        let coat_atten = under_coat_weight(m, max(dot(shading.coat_normal, v), 1e-4));
        let blend = brushed_base_blend(m);
        var base_weight = 1.;
        if (blend < 1.) { base_weight = isotropic_diffuse_weight(m, nv, 0.65); }
        if (blend > 0.) {
          // Reuse stores irradiance, so integrate over incident directions.
          let view = transpose(aniso_frame(n)) * v;
          let ax = aniso_alpha(m.spec.x * m.spec.x, m.extra.w);
          let q_fit = saturate(vec2f(m.spec.x, abs(m.extra.w))) * vec2f(10., 5.);
          let p_fit = min(vec2u(q_fit), vec2u(9u, 4u));
          let f_fit = q_fit - vec2f(p_fit);
          let i_fit = p_fit.x * 6u + p_fit.y;
          let loss = aniso_loss_at(i_fit, f_fit, view.xy * ax, aniso_lambda(view, ax), m.extra.w < 0.);
          let weight = 1. - brushed_albedo(m, ax, view, 1. - loss);
          base_weight = mix(base_weight, weight, blend);
        }
        let fiber_energy = fabric_fit(m).z;
        if (fiber_energy > 0.) { base_weight *= 1. - fiber_energy; }
        gi_coeff = tp * m.base.xyz * (1.0 - m.base.w) * (1.0 - m.spec.w) * base_weight * coat_atten / max(w.diff * PI, 1e-6);
        // A pointer to a part of a struct is something Vulkan's shaders can't be handed.
        var light = s.radiance;
        let reused = gi_try_reuse_diffuse(p, n, ng, gi_coeff, m.spec.x, s.object, (u32(m.policy.y) & 2u) != 0u, &light);
        s.radiance = light;
        if (reused) { break; }
      }
      let diff_u = select(rnd2(), camera_direction(3u), use_qmc);
      view_blur = 1.;
      l = sample_guided_diffuse(sf.p, cloth_normal(m, n), diff_u);
      if (dot(l, ng) <= 0.0) { break; }
      if (guide_training && guide_train_slot == 0xffffffffu && b < 2u) {
        let uv_g = equal_area_sphere_to_square(l);
        let bin_g = (min(u32(uv_g.y * 4.0), 3u) << 2u) | min(u32(uv_g.x * 4.0), 3u);
        guide_train_slot = guide_cell_base(sf.p) + bin_g;
        guide_train_rad = s.radiance;
        guide_train_tp = max(dot(tp, vec3f(0.2126, 0.7152, 0.0722)), 1e-4);
      }
      if (gi_eligible && gi_begin_candidate(p, n, gi_coeff, m.spec.x, s.object, (u32(m.policy.y) & 2u) != 0u, max(dot(n, l), 1e-4), s.radiance)) {
        gi_open = true;
        tp = vec3f(1.0);
        s.radiance = vec3f(0.0);
        last_pdf = select(pdf_reflect(m, w, n, v, l), 0.0, direct_bsdf_only);
        chain = select(0, 1, photons_on);
        photon_owed = vec3f(0.);
        ro = p;
        rd = l;
        continue;
      }
    }
    // Polished metal continues a caustic chain. Where photons land, one begins.
    // Anything else ends it.
    let landed = photons_on && w.diff > 0. && m.emit.w <= 0.;
    chain = select(select(0, 1, landed), 2, focused);
    if (dot(l, ng) <= 0.0) { break; }
    if (mirror_aiming() && mirrors_met == 0u) {
      let by_spec = r * wr < w.coat + w.spec;
      mirror_open = r >= w.coat / wr && (by_spec || r >= (w.coat + w.spec + w.fiber) / wr) && !focused && !split_glint
          && !gi_open && m.emit.w <= 0. && m.spec.x > .05 && m.spec.x < select(.35, .6, m.base.w > .5) && m.extra.w == 0.
          && medium_majorant() <= 0.;
      if (mirror_open) {
        gloss = Gloss(p, m.spec.x * m.spec.x, n, w.spec, v, w.diff, mix(vec3f(fresnel_dielectric_f0(m)), m.base.xyz, opaque_metallic(m)), 0., tp, by_spec || landed);
        mirror_length = 0.;
      }
    }
    var f: vec3f;
    var pdf: f32;
    if (split_glint && glint.width > 0.) {
      let value = polished_response(m, n, v, l);
      f = value.xyz;
      pdf = value.w;
    } else {
      own_mirror = r < (w.coat + w.spec) / wr;
      let rp = eval_reflect_pdf(m, w, n, v, l);
      own_mirror = false;
      f = rp.total;
      // Photons bring the even part of a surface's light, so a path keeps the
      // rest, whichever part of the surface chose its direction.
      if (focused) {
        lamp_share = mix(rp.residual, f, photon_owed) / max(f, vec3f(1e-30));
        photon_owed = lamp_share;
      } else if (landed) {
        photon_owed = saturate(1. - rp.matte / max(f, vec3f(1e-30)));
      }
      pdf = rp.pdf;
    }
    if (pdf <= 1e-8) { break; }
    if (mirror_aiming() && mirrors_met == 0u) { gloss.pdf = pdf; }
    tp *= f / pdf;
    if (mode() == 2u && b >= 1u && view_blur < 0.1) { clear_bounces = min(clear_bounces + 1u, 24u); }
    if (mode() == 2u && b >= 1u && (view_blur >= 0.1 || b > 3u)) {
      let reach = max(tp.x, max(tp.y, tp.z));
      let q = clamp(reach, .20, .95);
      if (q < 1.) {
        if (tile_rnd(b * 4u + 3u) >= q) { break; }
        tp /= q;
      }
    }
    last_pdf = select(pdf,0.,direct_bsdf_only);
    ro = p;
    rd = l;
  }
  glint.width = 0.;
  if (leg == 0u) {
    var light = s.radiance;
    gi_finalize(&light);
    s.radiance = light;
  }
  }
  // Out here, where the loop above need not make room for it.
  for (var i = 0u; i < sharp_met; i++) {
    let at = sharp_caustics[i];
    // The rays of a pixel share its patch of a surface, each at a random spot.
    // So what an earlier one found there is as right on average, and one read
    // in a few is enough. Rays that leave a point of the floor share nothing.
    let kept = caustic_reads[i];
    if (floor_solve || s.void_hit > 0. || cur_sample_idx % CAUSTIC_REUSE == 0u || dot(at.n, kept.n) < .99 || abs(dot(at.p - kept.p, at.n)) > cell_size(0)) {
      caustic_reads[i] = SharpCaustic(at.p, at.n, caustic_at(at.p, at.n));
    }
    let focus = limit_indirect(at.weight * caustic_reads[i].weight, true);
    s.radiance += focus;
    if (watches_caustics()) { caustic_light += focus; }
  }
  if (mirror_aiming()) {
    for (var i = 1u; i <= mirrors_met; i++) { s.radiance += limit_indirect(mirrored_lamps(i), true); }
  }
  if (spec2_on(256u) && guide_train_slot != 0xffffffffu) {
    let gained = max(s.radiance - guide_train_rad, vec3f(0.0));
    let inc_lum = dot(gained, vec3f(0.2126, 0.7152, 0.0722)) / guide_train_tp;
    let quant = u32(clamp(inc_lum * 64.0 + 0.5, 0.0, 65535.0));
    if (quant > 0u && atomicLoad(&grid[guide_train_slot]) < 0x40000000u) {
      atomicAdd(&grid[guide_train_slot], quant);
    }
  }
  guide_read_active = false;
  return s;
}

// What a ray gives the pixels to the left, right, above and below it, from its
// place in its own: their part of the Blackman-Harris window (1.5 pixels wide).
fn film_shares(place: vec2f) -> vec4f {
  const THIRD = 2. * PI / 3.;
  let u = (place - .5) * THIRD;
  let c = cos(u);
  let s = sin(u);
  // At this pixel, and one before and one after it.
  let x = film_window(vec3f(c.x, -.5 * c.x - .8660254 * s.x, -.5 * c.x + .8660254 * s.x));
  let y = film_window(vec3f(c.y, -.5 * c.y - .8660254 * s.y, -.5 * c.y + .8660254 * s.y));
  // Over the whole window, squared.
  return vec4f(x.yz * y.x, y.yz * x.x) * (1. / 1.15832);
}
// As shares_in() in oidn-pack.wgsl reads them. None is as large as a half, and
// the rest keeps the bits those of an ordinary number.
fn pack_shares(v: vec4f) -> f32 { return bitcast<f32>(pack4x8unorm(.8 * min(v, vec4f(.5)) + 13. / 255.)); }
// The frames of a video are laid over each other (window.wgsl). If all looked at
// the same places in a pixel, what lies between those would never even out. Move
// them by steps that spread any nine frames in a row evenly, at every usual frame
// rate: the seed counts in 240ths of a second, and goes up by 4099 for each.
fn frame_shift() -> vec2f {
  if ((P.opts.y & 262144u) == 0u) { return vec2f(0.); }
  let steps = ((P.dims.z - 1u) / 4099u) * vec2u(2624931583u, 305925796u);
  return vec2f(steps >> vec2u(8u)) * (1. / 16777216.);
}
// A video's few rays draw an outline as unevenly as they happen to fall on either
// side of it. Ones that only ask what is there cost next to nothing, and tell how
// much of the pixel each side really has: see trace_pixel().
const SIDE_LOOKS = 16u;
const SIDE_COUNT = 256u;
const SIDE_RAYS = 24u;
fn counts_sides() -> bool {
  return mode() == 3u && !opaque_native && (P.opts.y & 262144u) != 0u && P.cam_pos.w <= 0.
      && !spec_on(67108864u) && !spec2_on(1u) && medium_majorant() <= 0.;
}
fn side_place(k: u32) -> vec2f {
  return film_jitter(fract(vec2f(k * vec2u(3242174889u, 2447445414u) >> vec2u(8u)) * (1. / 16777216.) + frame_shift()));
}
// The object that a pixel shows at this place, as path_core() numbers it.
fn shown_at(px: vec2f) -> u32 {
  let ray = project_camera(px, vec2f(0.), false);
  let limit = camera_limit(ray[0], ray[1]);
  let h = primary_intersect_from(ray[0], ray[1], ray_epsilon(), limit);
  if (h.tri < 0 || h.t >= limit || h.t > floor_t(ray[0], ray[1])) { return 0u; }
  return hit_object(h) + 1u;
}
// A lit tube is many times brighter than white, and its light skips the filter.
// A pixel that only the skirt of its film window lays on one still shows plain
// light, yet hardly a ray in hundreds lands there: a row of such pixels came
// out as dots, in High too, where the quiet ones were given up. So look at the
// whole window evenly, for every pixel alike, and weigh what is found.
// What the last path, or the looks, found of light seen directly: as sharp as it
// is, and blurred by the lens, which the filter cleans.
struct PlainGlow { sharp: vec3f, blurred: vec3f }
var<private> plain_glow: PlainGlow;
fn counts_rims() -> bool {
  return cap_mask2 != 0xffffffffu && spec2_on(8192u) && !opaque_native && !native_guides() && film_data()
      && !spec_on(67108864u) && !spec2_on(1u) && !looks_on() && medium_majorant() <= 0.;
}
// False where a pixel's own rays must tell: nothing changes in it, or what glows
// has a picture or a coat on it.
fn count_rim(pixel: vec2u) -> bool {
  let lens = spec_on(32768u) && P.cam_pos.w > 0.;
  let idx = pixel.y * P.dims.x + pixel.x;
  plain_glow = PlainGlow(vec3f(0.), vec3f(0.));
  var weight = 0.;
  var first = 0u;
  var rays = RIM_LOOKS;
  for (var k = 0u; k < rays; k++) {
    let look = rim_look(k);
    let share = look.z;
    var aperture = vec2f(0.);
    if (lens) { aperture = rim_aperture(idx, k); }
    let ray = project_camera(vec2f(pixel) + look.xy, aperture, lens);
    let limit = camera_limit(ray[0], ray[1]);
    let h = primary_intersect_from(ray[0], ray[1], ray_epsilon(), limit);
    var found = 0u;
    if (h.tri >= 0 && h.t < limit && h.t <= floor_t(ray[0], ray[1])) {
      let tri = u32(h.tri);
      let mi = u32(tris[tri].uv2m.z);
      let m = materials[mi].base;
      // Or shows through what is before it.
      if (m.extra.z < .999) { return false; }
      if (any(m.emit.xyz > vec3f(0.))) {
        let physical = materials[mi].imported.physical3;
        if (m.maps.y >= 0. || m.layers.x > 0. || (u32(m.policy.y) & 24u) == 24u || m.spec.y > 0. || (physical.w > .5 && (u32(physical.z) & 2u) != 0u)) { return false; }
        let p0 = pos[3u * tri].xyz;
        let facing = -dot(safe_normalize(normal_to_world(h.inst, cross(pos[3u * tri + 1u].xyz - p0, pos[3u * tri + 2u].xyz - p0))), ray[1]);
        if (facing > 0. || (u32(m.policy.y) & 4u) != 0u) {
          found = mi + 1u;
          var light = m.emit.xyz;
          let own = inst_base(h.inst);
          if (spec_on(33554432u) && (u32(m.policy.y) & 8u) != 0u && (u32(max(sdata[own + 4u].w, 0.)) & 1u) != 0u) {
            light *= vec3f(sdata[own + 6u].w, sdata[own + 7u].w, sdata[own + 8u].w);
            found += h.inst << 12u;
          }
          var soft = 0.;
          if (lens) {
            soft = smoothstep(.7, 1.8, blur_radius_pixels(max(dot(ray[0] + h.t * ray[1] - P.cam_pos.xyz, P.cam_fwd.xyz), 1e-5)));
          }
          plain_glow.sharp += share * (1. - soft) * light;
          plain_glow.blurred += share * soft * light;
        }
      }
    }
    weight += share;
    if (k == 0u) { first = found; }
    else if (found != first && rays == RIM_LOOKS) {
      // What these looks met made the choice, so they must not count as well.
      rays = k + 1u + RIM_RAYS;
      weight = 0.;
      plain_glow = PlainGlow(vec3f(0.), vec3f(0.));
    }
  }
  // All alike: a few looks cannot rule out a light smaller than the gaps between
  // them, which the pixel's own rays still find now and then.
  if (rays == RIM_LOOKS) { return false; }
  plain_glow.sharp /= weight;
  plain_glow.blurred /= weight;
  return true;
}
// Opposite pairs keep the centroid fixed. Each four-ray group covers
// every quadrant. The full set occupies each 1/16-pixel row and column
// once so a moving stroke advances in even increments.
const PIXEL_GRID = array<vec2f, 16>(
  vec2f(6.50, 1.50),vec2f(9.50, 14.50),vec2f(1.50, 9.50),vec2f(14.50, 6.50),
  vec2f(3.50, 4.50),vec2f(12.50, 11.50),vec2f(4.50, 12.50),vec2f(11.50, 3.50),
  vec2f(0.50, 2.50),vec2f(15.50, 13.50),vec2f(2.50, 15.50),vec2f(13.50, 0.50),
  vec2f(7.50, 5.50),vec2f(8.50, 10.50),vec2f(5.50, 8.50),vec2f(10.50, 7.50),
);

// A frame with motion blur is traced once per moment of its exposure, each
// with a share of the frame's rays. P.ambient.w then holds minus 4, less the
// moment, 16 times their number, 512 in a second look, 1024 when the doubt of
// refine.wgsl is wanted, and 2048 times the steps already in the film.
// Otherwise it is -1 (note the doubt), -2 (second look) or those steps.
struct Exposure { moment: u32, moments: u32, second: bool, doubt: bool, steps: u32 }
fn exposure() -> Exposure {
  if (mode() != 3u) { return Exposure(0u, 1u, false, false, 0u); }
  if (P.ambient.w > -3.5) {
    let steps = select(u32(max(P.ambient.w, 0.)), 0u, P.counts.z == 1u);
    return Exposure(0u, 1u, P.ambient.w < -1.5, P.ambient.w < -.5 && P.ambient.w > -1.5, steps);
  }
  let v = u32(-P.ambient.w) - 4u;
  return Exposure(v & 31u, (v >> 5u) & 31u, (v & 1024u) != 0u, (v & 2048u) != 0u, v >> 12u);
}

// 1: caustic_watch.rs, 2 and 4: glow_aim.rs, for a video's frames. 8: the same
// for a High frame.
fn watch_flags() -> u32 { return u32(max(P.caustic.w, 0.)); }
// Two kernels share the frame, and only one of them aims at glowing meshes.
// Which one traces this pixel was decided by glow-aim.wgsl.
fn aim_row(gid: vec2u) -> vec4f {
  let tiles = (P.dims.xy + 7u) / 8u;
  let row = 2u * P.dims.x * P.dims.y + 257u + tiles.x * tiles.y;
  return ebuf[row + (gid.y / 16u) * ((P.dims.x + 15u) / 16u) + gid.x / 16u];
}

fn trace_pixel(gid: vec2u, skip_convergence_check: bool) {
  let w = P.dims.x;
  let h = P.dims.y;
  if (gid.x >= w || gid.y >= h) { return; }
  let idx = gid.y * w + gid.x;
  // How many samples refine.wgsl asked for, in a second look.
  let shutter = exposure();
  let refine = select(0u, u32(accum[idx].w * 0.25), shutter.second);
  // A listed tile can hold pixels that keep what they have.
  if (shutter.second && refine == 0u) { return; }
  // Samples to take for each one: more, where aiming would have calmed them.
  var each = 1.;
  if (mode() == 3u && (watch_flags() & 4u) != 0u) {
    let aim = aim_row(gid);
    if ((aim.y > .5) != glow_inline_on()) { return; }
    if (!glow_inline_on()) { each += aim.w; }
  }
  if(!skip_convergence_check && mode()==0u && P.counts.z==0u && world_on()){
    let settings=world_row(5u);let a=accum[idx];
    // A filling photon grid is a correlated estimator: a quiet early pixel
    // can still change as neighbouring bins fill. Stopping those pixels at
    // 128 spp leaves bright patches while others continue converging. Keep
    // sampling them to 512 spp (or the request's ceiling/time budget).
    // A fixed precomputed map (mode 2) has no per-batch drift. The user floor
    // then controls all paths, including lens and volume samples. Explicit
    // saved quality (enabled=2) also owns its floor with progressive caustics.
    var minimum=max(settings.y,select(0.,512.,settings.x<1.5 && P.caustic.z>.5 && P.caustic.z<1.5));
    let full_film=film_data();
    var observations=0u;
    if(full_film){observations=u32(ebuf[w*h+idx].w)>>1u;minimum=max(minimum,f32(observations));}
    if(full_film && (u32(ebuf[w*h+idx].w)&1u)!=0u){let edge=u32(P.ambient.w)&15u;minimum=max(minimum,settings.y*f32(select(4u,edge,edge>0u)));}
    if(settings.x>0.5 && a.w>=minimum && a.w>1.){
      let mean_rgb=(a.xyz+ebuf[idx].xyz+bgsum[idx].xyz)/a.w;
      let mean=dot(mean_rgb,vec3f(0.2126,0.7152,0.0722));
      let variance=max(0.,(ebuf[idx].w-a.w*mean*mean)/max(a.w-1.,1.));
      // Mirror highlights need a tighter local error rule than broad matte
      // areas. The 32-observation tag identifies that primary material class.
      let relative=select(settings.z,min(settings.z,.06),observations==32u);
      let error=sqrt(variance/a.w);let limit=max(settings.w,abs(mean)*relative);
      var quiet=error<limit;
      if(full_film){
        let rgb_variance=max(vec3f(0.),(ebuf[w*h+idx].xyz-a.w*mean_rgb*mean_rgb)/max(a.w-1.,1.));
        let rgb_error=sqrt(rgb_variance/a.w);
        if((u32(P.ambient.w)&(1u<<22u))!=0u){
          // Guard chroma in proportion to its contribution to displayed luma.
          // The independent post-denoise image/flicker gates remain unchanged.
          quiet=quiet && all(rgb_error*vec3f(.2126,.7152,.0722)<vec3f(limit));
        }else{
          quiet=quiet && all(rgb_error<max(vec3f(settings.w),abs(mean_rgb)*settings.z));
        }
      }
      if(quiet){return;}
    }
  }
  seed = pcg(idx ^ pcg(P.dims.z * 9781u + 1u));
  tile_seed = tile_block(gid);
  resampling_begin_pixel(idx);
  var rad = vec3f(0.0);
  var bg = vec3f(0.0);
  var nbg = 0.0;
  var em = vec3f(0.0);
  // Sampling luminance² includes backdrop shadow/coverage noise too.
  var l2 = 0.0;
  var rgb2=vec3f(0.);var mixed=false;var specular_pixel=0.;
  var first_object=select(0u,u32(gbuf[idx].z+0.5),P.counts.z==0u);
  var nd = vec4f(0.0, 0.0, 0.0, -1.0);
  var object = 0u;
  cur_pixel_idx = idx;
  var total_samples = select(P.dims.w, 1u, mode() == 3u);
  var caustic_sum = 0.;
  var luck_sum = 0.;
  var shadow_vis_sum = 0.;
  var albedo_sum = vec3f(0.0);
  var normal_sum = vec3f(0.0);
  var pixel_dispersive = false;
  var glow_seen = 0.;
  var blur_sum = 0.0;
  var blur_n = 0.0;
  var receiver = vec2f(0.);
  var receiver_count = 0.;
  var receiver_sum = vec3f(0.);
  var footprint = vec4f(0.);
  var footprint_light = 0.;
  var footprint_cover = vec4f(0.);
  var footprint_covered = 0.;
  var first_material = 0u;
  var first_seen = vec2u(0u);
  var outline = false;
  var misses = 0u;
  var first_sample = 0u;
  if (mode() == 0u && P.counts.z == 0u) { first_sample = u32(accum[idx].w); }
  // Go on where the steps before stopped: the same points on the lens again
  // would show nothing new.
  if (mode() == 3u) { first_sample = 128u * select(shutter.steps, 1u, shutter.second); }
  exposure_moment = shutter.moment;
  exposure_moments = shutter.moments;
  if (mode() == 3u) {
    // Each step is a frame to P.dims.z, and a second look has a turn of its own.
    let before = select(shutter.steps, shutter.moment, shutter.second);
    frame_turn = pcg(P.dims.z - before) | 1u;
    frame_steps = before - shutter.moment;
  }
  hit_aniso = false;
  glow_start();
  var i = 0u;
  // What lies on the first ray's side of an outline: light, what is seen
  // directly, colour, normal and rays; and how much of the pixel that side has.
  var sides = counts_sides() && shutter.moments == 1u;
  var side = array<vec3f, 4>();
  var side_rays = 0u;
  var side_share = 1.;
  var side_known = false;
  var side_start = vec2f(0.);
  var beyond = vec2f(0.);
  var asked_for = 0u;
  // The budget is the whole frame's; this moment draws its share of it.
  veiled = false;
  let rim_known = counts_rims() && shutter.moments == 1u && count_rim(gid);
  let rim = plain_glow;
  while (true) {
    if (i * shutter.moments >= total_samples) {
      if (!sides || side_known) { break; }
      side_known = true;
      // What lets a ray through shows something else than its outline.
      sides = shown_at(vec2f(gid) + side_start) == first_object;
      if (!sides) { break; }
      var same = 0u;
      var looks = 0u;
      var most = SIDE_LOOKS;
      if (side_rays < i) { most = SIDE_COUNT; }
      for (; looks < most; looks++) {
        let place = side_place(looks);
        if (shown_at(vec2f(gid) + place) == first_object) { same++; }
        else { beyond = place; most = SIDE_COUNT; }
      }
      side_share = f32(same) / f32(looks);
      // No ray went where these found something else: send one there.
      if (same == looks || side_rays < i) { break; }
      asked_for = i;
      total_samples = i + 1u;
    }
    cur_sample_idx = i;
    let place = sequence_index();
    path_sample = first_sample + place;
    var jitter = rnd2();
    // Four-sample batches cover all pixel quadrants. Thin artwork and live
    // texture edges must not disappear because every ray landed on one side.
    if (P.dims.w == 4u && mode() != 2u && mode() != 3u) { jitter = (vec2f(f32(i & 1u), f32((i >> 1u) & 1u)) + jitter) * 0.5; }
    // MetalFX temporal paths (mode 2 and single-sample Live mode 1) lock their
    // primary sub-pixel sample to the Halton(2,3) position matching
    // metalfx-guides and MTLFXTemporalDenoisedScaler.jitterOffset so depth,
    // motion, normal, coverage, and color align bit-for-bit across frames.
    if (mode() == 2u || (mode() == 1u && P.dims.w == 1u)) {
      jitter = metalfx_jitter(P.dims.z);
      // Multi-sample neural exports without the glowing-mesh pass spread
      // samples 1..N in a tight rotated grid around the frame's Halton jitter,
      // keeping sample 0 pinned to exact metalfx_jitter so glow_memory, depth,
      // and motion guides align bit-for-bit with metalfx-guides.
      // When glow_on() is active, keep every sample on metalfx_jitter so
      // glow_meets(h) matches glow_first and preserves 100% of emissive energy.
      if (mode() == 2u && P.dims.w >= 4u && !glow_on()) {
        let rgss = array<vec2f, 4>(
          vec2f(0.0, 0.0), vec2f(-0.18, 0.10),
          vec2f(0.14, 0.14), vec2f(0.04, -0.24),
        );
        jitter = clamp(jitter + rgss[i & 3u], vec2f(0.01), vec2f(0.99));
      }
    }
    if (mode() == 3u) {
      if (native_guides() && film_data()) {
        // Native guide reconstruction integrates the Blackman-Harris pixel
        // footprint directly via digitally shifted Sobol points (no grid moiré).
        jitter = film_jitter(film_sample(idx, i));
      } else {
        // Rotate subsequent groups across the pixel, keeping the pattern
        // stable between frames. Light transport still uses randomized QMC.
        // The moments of an exposure cover the pattern between them.
        let period = select(8u, 16u, opaque_native);
        // Every step has places of its own, and so has a second look: the same
        // ones again would settle the light and leave the edges jagged.
        // The pattern repeats in sixteenths along either side, so go by an even
        // share of one, besides some whole ones.
        let step = select(f32(shutter.steps), 0.5, shutter.second);
        let group = step * vec2f(0.351127, 0.234680) + f32(place / period) * vec2f(0.160615, 0.463388);
        jitter = film_jitter(fract(PIXEL_GRID[place % period] * 0.0625 + group + frame_shift()));
        if (asked_for > 0u && i == asked_for) { jitter = beyond; }
      }
    }
    // Exactly one of each RGB wavelength per three paths. Each stratum gets
    // an independent random cyclic rotation, preserving each path's uniform
    // marginal while removing channel-count noise in dispersive highlights.
    var path_index = select((P.dims.z - 1u) * P.dims.w + i, (P.dims.z - 1u) * 6u + i, mode() == 2u || mode() == 3u);
    if (mode() == 0u) { path_index = path_sample + (P.dims.z / 4099u) * (4099u * 4u); }
    let rotation=pcg(idx ^ pcg(path_index/3u+0xa511e9b3u))%3u;
    spectral_band=i32((path_index%3u+rotation)%3u);
    spectral_seed=pcg(idx ^ pcg(path_index/3u+0x63d83595u));
    if(mode()==0u && film_data()){
      let sample_index=path_sample;
      jitter=film_jitter(film_sample(idx,sample_index));
    }
    let independent_budget = mode() == 2u && spec_on(32768u) && P.cam_pos.w > 0. &&
        (P.opts.y & 32768u) == 0u && (P.dims.w < 4u || spec_on(131072u));
    if (i == 0u && independent_budget) {
      total_samples = max(total_samples, motion_lens_budget(vec2f(gid) + jitter));
    }
    plain_glow = PlainGlow(vec3f(0.), vec3f(0.));
    var smp=path(vec2f(f32(gid.x),f32(gid.y))+jitter);
    if (rim_known) {
      smp.emit += rim.sharp - plain_glow.sharp;
      smp.radiance = max(smp.radiance + rim.blurred - plain_glow.blurred, vec3f(0.));
    }
    if (defer_aniso && hit_aniso) { return; }
    if (i == 0u && mode() == 2u && !independent_budget) {
      total_samples = max(total_samples, hard_pixel_spp);
    }
    if (mode() == 3u) {
      let dof_inline = spec_on(32768u) && P.cam_pos.w > 0.;
      pixel_dispersive = pixel_dispersive || (hard_pixel_spp == 6u * max(P.dims.w, 1u));
      if (dof_inline && smp.depth > 0.) {
        blur_sum += blur_radius_pixels(smp.depth) * max(1., P.iris.w);
        blur_n += 1.0;
      }
      if (i == 0u) {
        first_object = smp.object;
        first_material = sample_material;
        glow_seen = dot(smp.emit, vec3f(0.2126, 0.7152, 0.0722)) * P.env_zenith.w;
        if (native_guides()) {
          total_samples = max(1u, hard_pixel_spp);
          // That pass draws neither what is lit nor the floor behind it.
          if (dof_inline && floor_apart()) { total_samples = max(total_samples, 6u * max(P.dims.w, 1u)); }
        } else {
          // A miss on the first pair does not rule out a thin foreground
          // feature in the other two quadrants. Depth-of-field without the
          // separate guide pass needs more samples to keep shaded bokeh and
          // inline albedo/normal guides clean.
          total_samples = u32(ceil(each * f32(max(select(4u, 6u, dof_inline), hard_pixel_spp))));
          // What the first ray meets must not decide how well an outline is
          // seen: with fewer rays for a pixel that starts beside the surface
          // than for one that starts on it, or the other way round, it would
          // come out thin or fat. See the edges below.
          if (smp.object == 0u) { total_samples = max(total_samples, 4u * max(P.dims.w, 1u)); }
          // Light in glass turns back inside at random, and what it then meets
          // is as random. Over a floor without grain each rare path is a dot
          // that cleaning takes for detail, or a faint streak that it makes of
          // many. So spend there what the stored floor saves.
          if (sees_glass && floor_stored()) { total_samples *= 3u; }
          // Initial rays can all miss a narrow luminous primitive. The
          // projected bounds only change the budget, never visibility.
          if (opaque_native && (P.opts.y & 16384u) != 0u && accum[idx].x > 0.5) {
            total_samples = max(total_samples, 16u);
          }
        }
      } else {
        // The nearest surface decides how blurred this pixel is: a sharp
        // edge in front of a defocused background is still a sharp edge,
        // and keeps its edge samples and unsmoothed guides.
        let mean_blur = select(select(0.0, blur_sum / blur_n, blur_n > 0.0),
            blur_radius_pixels(nd.w) * max(1., P.iris.w), object != 0u && nd.w > 0.);
        let heavy_bokeh = dof_inline && mean_blur > 3.5;
        let albedo_edge = !native_guides() && !heavy_bokeh && i > 0u
          && dot(abs(sample_albedo - albedo_sum / f32(i)), vec3f(1.0)) > 0.35;
        // Nothing here may depend on how bright a sample came out. Drawing more
        // after a bright one, and averaging them all, waters down every bright
        // sample and darkens whatever is lit unevenly, however many are drawn.
        // The rim of something brighter than white shows every missing
        // sample, and what the camera sees directly is never denoised.
        let glow = dot(smp.emit, vec3f(0.2126, 0.7152, 0.0722)) * P.env_zenith.w;
        if (!native_guides() && !heavy_bokeh && min(glow, glow_seen) < 0.5 && max(glow, glow_seen) > 1.) {
          total_samples = max(total_samples, 16u);
        }
        // A trim ring or a lens can occupy less than a pixel, share its
        // object's ID and have nearly the same albedo as its surroundings.
        // Keep evidence of the boundary even if no path caught a highlight.
        if ((shutter.doubt || shutter.second) && !heavy_bokeh && first_object != 0u && smp.object != 0u) {
          mixed = mixed || sample_material != first_material || dot(nd.xyz, smp.normal) < .97;
        }
        let geom_edge = !heavy_bokeh && (first_object != smp.object || (smp.object != 0u && dot(nd.xyz, smp.normal) < 0.92));
        if (geom_edge || albedo_edge) {
          if (native_guides()) {
            // Bevels can belong to the same mesh as the front face. The
            // denoiser sees their normals, but still needs enough lighting
            // samples to resolve the shadow along the turn.
            let bevel = first_object == smp.object;
            let budget = select(6u, 8u, bevel);
            total_samples = max(total_samples, budget * max(P.dims.w, 1u));
          } else {
            // Refine silhouettes, bevels, and high-contrast thin features
            // (e.g. blind slats & pull-cords within one mesh). Preserve
            // complete RGB sets if either side of this edge is dispersive.
            // Heavily defocused bokeh relies on DoF-smoothed aux guides
            // and caps at 8 spp (6 spp baseline).
            let dispersive = pixel_dispersive;
            let edge_target = select(
              select(8u, 12u, dispersive || albedo_edge),
              select(select(10u, 8u, heavy_bokeh), 12u, dispersive),
              dof_inline,
            );
            total_samples = max(total_samples, u32(ceil(each * f32(edge_target))));
            if (first_object == 0u || smp.object == 0u) { total_samples = max(total_samples, 4u * max(P.dims.w, 1u)); }
            // Refine thin, luminous artwork crossing another surface. Ordinary
            // silhouettes, floor pixels and dispersive paths keep their budgets.
            if (opaque_native && !dispersive && first_object != 0u && smp.object != 0u &&
                first_object != smp.object && any(smp.emit + em > vec3f(0.))) {
              total_samples = max(total_samples, 16u);
            }
          }
        }
      }
      if (veiled) { total_samples = max(total_samples, u32(ceil(each * 12.))); }
      if (refine > 0u) { total_samples = select(refine, max(16u, refine), opaque_native); }
      albedo_sum += mix(sample_albedo, sample_haze.xyz, sample_haze.w);
      normal_sum += sample_normal * (1. - sample_haze.w);
      if (i == 0u) { first_seen = seen_surface; }
      outline = outline || any(seen_surface != first_seen);
    }
    specular_pixel=max(specular_pixel,specular_observation);
    if (watches_caustics()) { caustic_sum += dot(caustic_light, vec3f(0.2126, 0.7152, 0.0722)); }
    luck_sum += glow_luck;
    if (mode() == 2u) {
      let u_exp = primary_unshadowed * P.env_zenith.w;
      let sharp_w = clamp(u_exp / (u_exp + 0.08), 0.0, 1.0);
      let vis = select(1.0, clamp(primary_shadowed / max(primary_unshadowed, 1e-6), 0.0, 1.0), primary_unshadowed > 1e-5);
      shadow_vis_sum += mix(1.0, vis, sharp_w);
    }
    // A non-finite sample would spread through the denoiser; drop it.
    if (any(smp.radiance != smp.radiance) || any(abs(smp.radiance) > vec3f(1e20))) { smp.radiance = vec3f(0.0); }
    if(any(smp.emit!=smp.emit) || any(abs(smp.emit)>vec3f(1e20))){smp.emit=vec3f(0.);}
    if(any(smp.bg!=smp.bg) || any(abs(smp.bg)>vec3f(1e20))){smp.bg=vec3f(0.);}
    if(any(smp.normal!=smp.normal) || any(abs(smp.normal)>vec3f(1e20))){smp.normal=vec3f(0.);}
    // Clamp fireflies from tiny bright paths. Keep reference mode 0 unclamped;
    // cap extreme single-sample outliers in Live (mode 1) and denoised
    // low-spp paths (modes 2 & 3), tighter when lens bokeh is active so rare
    // glossy/emissive hits cannot punch firefly sparks through OIDN or MetalFX.
    let lum = dot(smp.radiance, vec3f(0.2126, 0.7152, 0.0722));
    var sample_cap = f32(P.counts.w);
    var do_clamp = mode() == 1u;
    if ((mode() == 2u || mode() == 3u) && P.counts.w > 0u) {
      let dof_on = spec_on(32768u) && P.cam_pos.w > 0.;
      let display_limit = select(128.0, 64.0, dof_on) / max(P.env_zenith.w, 1e-4);
      sample_cap = min(f32(P.counts.w), display_limit);
      do_clamp = true;
    }
    let clamped = select(lum, min(lum, sample_cap), do_clamp);
    rad += smp.radiance * select(1., min(1., sample_cap / max(lum, 1e-6)), do_clamp);
    let x = clamped + dot(smp.emit+smp.bg, vec3f(0.2126, 0.7152, 0.0722));
    l2 += x * x;
    if(mode()==0u && film_data()){
      let total=smp.radiance+smp.emit+smp.bg;rgb2+=total*total;
      if(i==0u && P.counts.z!=0u){first_object=smp.object;}
      mixed=mixed || smp.object!=first_object;
    }
    if (mode() == 3u && opaque_native && (place < 16u || glow_drawn_apart())) {
      // Before a stored floor the guide pass draws what glows. What lies along
      // an outline goes by its own place there: see finish_floor().
      let light = dot(select(smp.emit, smp.radiance, glow_drawn_apart()), vec3f(.2126, .7152, .0722));
      let aside = film_shares(jitter);
      footprint += aside * light;
      footprint_light += light;
      footprint_cover += aside * (1. - smp.void_hit);
      footprint_covered += 1. - smp.void_hit;
    }
    em += smp.emit;
    if (sides) {
      if (smp.object == first_object) {
        side[0] += smp.radiance * select(1., min(1., sample_cap / max(lum, 1e-6)), do_clamp);
        side[1] += smp.emit;
        side[2] += mix(sample_albedo, sample_haze.xyz, sample_haze.w);
        side[3] += sample_normal * (1. - sample_haze.w);
        side_rays++;
        if (i == 0u) { side_start = jitter; }
      } else if (shown_at(vec2f(gid) + jitter) != smp.object) {
        sides = false;
      }
      // The filter darkens an outline by as much as its light is uneven.
      if (side_rays < i + 1u) { total_samples = max(total_samples, SIDE_RAYS); }
    }
    // A fixed photon estimate divided by a different noisy light sum on
    // every camera ray exaggerates caustics. Pool the irradiance pairs
    // within each batch. Sky and foreground samples keep their own weights.
    if ((P.caustic.z > 1.5 || bounce_receiver()) && receiver_energy.y > 0. && smp.void_hit > 0.) {
      receiver += smp.void_hit * receiver_energy;
      receiver_count += smp.void_hit;
      receiver_sum += smp.bg;
    } else {
      bg += smp.bg;
    }
    nbg += smp.void_hit;
    // An outline against a plain backdrop is as even as the count of rays that
    // drew it, and few pixels hold one. So is a soft one, but for what glows: its
    // light skips the filter, and beside pixels that found some of it with this
    // many rays, the ones that found none with a few would be dots.
    if (smp.object == 0u) { misses++; }
    if (floor_apart() && misses > 0u && misses <= i && (blur_sum <= blur_n || all(em <= vec3f(0.)))) { total_samples = max(total_samples, 48u); }
    if (i == 0u && object == 0u) { nd = vec4f(smp.normal,smp.depth); }
    if (smp.object != 0u && (object == 0u || smp.depth < nd.w)) { nd = vec4f(smp.normal,smp.depth); object = smp.object; }
    i++;
  }
  if (sides && side_rays < i && side_share > 0. && side_share < 1.) {
    let near = side_share * f32(i) / f32(side_rays);
    let far = (1. - side_share) * f32(i) / f32(i - side_rays);
    rad = far * rad + (near - far) * side[0];
    em = far * em + (near - far) * side[1];
    albedo_sum = far * albedo_sum + (near - far) * side[2];
    normal_sum = far * normal_sum + (near - far) * side[3];
    let open = select(far, near, first_object == 0u);
    bg *= open;
    nbg *= open;
    receiver_count *= open;
    receiver_sum *= open;
  }
  if (receiver_count > 0.) {
    let pooled = P.backdrop.xyz * (receiver_count * receiver.x / receiver.y);
    // Translate both second moments to the new batch mean while retaining
    // within-batch variance for adaptive sampling. Sum(x^2) = M2 + n*mean^2.
    let prior = rad + em + bg + receiver_sum;
    let delta = pooled - receiver_sum;
    let inv_n = 1. / f32(i);
    let luma = vec3f(.2126, .7152, .0722);
    let dl = dot(delta, luma);
    rgb2 += (2. * prior + delta) * delta * inv_n;
    l2 += (2. * dot(prior, luma) + dl) * dl * inv_n;
    bg += pooled;
  }
  if(mode()==0u && film_data()){
    let previous=select(ebuf[w*h+idx],vec4f(0.),P.counts.z!=0u);
    // Low bit: detail edge. Remaining bits: a rare-path safety floor.
    // Keep flags separate so classifying an edge cannot erase a glass floor.
    // Legacy convergence and independent MC references keep their old policy.
    let observed=select(0u,u32(specular_pixel),(u32(P.ambient.w)&((1u<<22u)|(1u<<23u)))!=0u);
    let old_flags=u32(previous.w);let floor=max(old_flags>>1u,observed);
    let flags=(floor<<1u)|(old_flags&1u)|select(0u,1u,mixed);
    ebuf[w*h+idx]=vec4f(previous.xyz+rgb2,f32(flags));
  }
  let n = f32(i);
  // See Renderer::still_aim() in glow_aim.rs.
  if (mode() == 0u && glow_inline_on() && (watch_flags() & 8u) != 0u) {
    let gain = P.env_zenith.w / n;
    let mean = dot(rad + em + bg, vec3f(0.2126, 0.7152, 0.0722)) / n;
    let noise = max(l2 / n - mean * mean, 0.) / max(n - 1., 1.) * P.env_zenith.w * P.env_zenith.w;
    still_note(idx, vec4f(mean * P.env_zenith.w, noise, luck_sum * gain * gain, 0.));
  }
  if (mode() == 3u) {
    let inv_n = 1.0 / max(n, 1.0);
    let coverage = clamp((n - nbg) * inv_n, 0.0, 1.0);
    var shade = 1.0;
    if (nbg > 0.0) {
      shade = dot(bg / nbg, vec3f(1.0)) / max(dot(P.backdrop.xyz, vec3f(1.0)), 1e-6);
    }
    // Directly visible screens and lettering are already antialiased.
    // Filter noisy reflections separately, then composite before tone mapping.
    let scene_lin = rad * inv_n * P.env_zenith.w;
    // The native pass has no variance history. Reuse its plane for the
    // energy reaching each adjacent pixel, normalized by total emission.
    if (opaque_native && film_data()) {
      let light = footprint_light;
      var transfer = vec4f(0.);
      if (light > 1e-8 && (total_samples <= 16u || refine > 0u || glow_drawn_apart())) { transfer = footprint / light; }
      if (glow_drawn_apart()) { transfer = vec4f(pack_shares(transfer), pack_shares(footprint_cover / max(footprint_covered, 1e-3)), 0., 0.); }
      if (light > 1e-8 || shutter.steps == 0u) { ebuf[w*h+idx] = transfer; }
    }
    var prev_steps = f32(shutter.steps);
    var blend = 1.0 / (prev_steps + 1.0);
    if (refine > 0u) {
      prev_steps = 1.;
      blend = n / (n * f32(shutter.moment + 1u) + 6. * f32(max(P.dims.w, 1u)));
    }
    // What refine.wgsl put beside the coverage stays until its last use.
    var beside = 0.;
    if (prev_steps > 0.) {
      beside = 2. * floor(accum[idx].w * .5);
      accum[idx].w -= beside;
      if (refine > 0u && shutter.moment + 1u == shutter.moments) { beside = 0.; }
    }
    // See caustic_watch.rs and glow_aim.rs, which only ask when nothing else
    // uses this plane.
    if (P.caustic.w > 0. && refine == 0u) {
      let seen = dot(rad + em, vec3f(0.2126, 0.7152, 0.0722));
      let gain = P.env_zenith.w * inv_n;
      let mean = dot(rad + em + bg, vec3f(0.2126, 0.7152, 0.0722)) * inv_n;
      let noise = max(l2 * inv_n - mean * mean, 0.) / max(n - 1., 1.) * P.env_zenith.w * P.env_zenith.w;
      let measured = vec4f(caustic_sum * gain, seen * gain, luck_sum * gain * gain, noise);
      ebuf[w*h+idx] = select(mix(ebuf[w*h+idx], measured, blend), measured, prev_steps <= 0.0);
    }
    let cur_ebuf = vec4f(em * inv_n * P.env_zenith.w, select(coverage, 1., P.backdrop.w >= 0.5 && !floor_apart()));
    var cur_accum: vec4f;
    if (floor_apart()) {
      let open = min(max(shade, 0.), FLOOR_MOST) * (1. - coverage);
      let hdr = scene_lin + inv_neutral_trace(decode_srgb(clamp(P.backdrop.xyz, vec3f(0.), vec3f(1.)))) * open;
      cur_accum = vec4f(min(max(hdr, vec3f(0.0)), vec3f(60000.0)), open / FLOOR_MOST);
    } else if (P.backdrop.w >= 0.5) {
      let bg_target = decode_srgb(clamp(P.backdrop.xyz * min(shade, 1.), vec3f(0.0), vec3f(1.0)));
      let hdr = scene_lin + inv_neutral_trace(bg_target) * (1.0 - coverage);
      cur_accum = vec4f(min(max(hdr, vec3f(0.0)), vec3f(60000.0)), 1.0);
    } else {
      cur_accum = vec4f(min(max(scene_lin, vec3f(0.0)), vec3f(60000.0)), coverage);
    }
    // As above, the nearest surface's blur (see heavy_bokeh).
    let mean_blur_px = select(select(0.0, blur_sum / blur_n, blur_n > 0.0),
        blur_radius_pixels(nd.w) * max(1., P.iris.w), blur_n > 0.0 && object != 0u && nd.w > 0.);
    // The albedo guide's spare channel carries the nearest first-hit
    // distance for export history (oidn-temporal.wgsl). OIDN reads RGB only.
    // Its lowest bit marks a pixel shared by two surfaces of which one glows,
    // in any moment so far, for steady_glow() in oidn-pack.wgsl. Edges in
    // perfect focus need no help: rays spread evenly over a pixel, not a lens.
    var marked = bitcast<u32>(select(-1.0, nd.w, object != 0u)) & ~1u;
    if (outline && mean_blur_px > 0.1 && any(em > vec3f(0.))) { marked |= 1u; }
    if (prev_steps > 0.) {
      // The nearest so far: a step whose rays all pass an outline by must not
      // empty the pixel (split-background.wgsl).
      let had = bitcast<u32>(bgsum[idx].w);
      let far = bitcast<f32>(had & ~1u);
      if (far > 0. && (object == 0u || far < nd.w)) { marked = (had & ~1u) | (marked & 1u); }
      marked |= had & 1u;
    }
    let cur_alb = vec4f(clamp(albedo_sum * inv_n, vec3f(0.0), vec3f(1.0)), bitcast<f32>(marked));
    let cur_nrm = vec4f(safe_normalize(normal_sum), mean_blur_px);
    if (shutter.doubt) {
      // How far this pixel may still be from its answer, as the eye sees it.
      let mean = dot(rad + em + bg, vec3f(0.2126, 0.7152, 0.0722)) * inv_n;
      let spread = sqrt(max(l2 * inv_n - mean * mean, 0.) / max(n - 1., 1.)) * P.env_zenith.w;
      let seen = mean * P.env_zenith.w;
      let doubt = 0.45 * spread / (pow(seen + 0.02, 0.55) * (1. + seen));
      // Coverage is in [0,1]. Bit 1 marks a surface boundary. The
      // remaining bits hold the uncertainty until refine.wgsl consumes it.
      // Visible emitters use a separate 16-point footprint for glow.
      // Their edges alone must not change the lighting sample pattern.
      let detail = (mixed && all(em == vec3f(0.))) || fract(beside * .25) >= .5;
      // Independent moments: the error of their mean.
      let before = prev_steps * floor(beside * .25) / 1020.;
      let joint = sqrt(before * before + doubt * doubt) / (prev_steps + 1.);
      beside = select(0., 2., detail) + 4. * round(min(joint, 1.) * 1020.);
    }
    if (prev_steps > 0.0) {
      ebuf[idx] = mix(ebuf[idx], cur_ebuf, blend);
      accum[idx] = mix(accum[idx], cur_accum, blend);
      accum[idx].w += beside;
      bgsum[idx] = vec4f(mix(bgsum[idx].xyz, cur_alb.xyz, blend), cur_alb.w);
      gbuf[idx] = vec4f(safe_normalize(mix(gbuf[idx].xyz, cur_nrm.xyz, blend)), mix(gbuf[idx].w, mean_blur_px, blend));
    } else {
      ebuf[idx] = cur_ebuf;
      cur_accum.w += beside;
      accum[idx] = cur_accum;
      bgsum[idx] = cur_alb;
      gbuf[idx] = cur_nrm;
    }
    return;
  }
  // See caustic_watch.rs. The second plane of ebuf is free in this mode.
  if (mode() == 2u && P.caustic.w > 0.) {
    let seen = dot(rad + em, vec3f(0.2126, 0.7152, 0.0722));
    ebuf[w*h+idx] = vec4f(caustic_sum, seen, 0., 0.) * (P.env_zenith.w / n);
  }
  if (P.counts.z == 1u) {
    // Negative variance is a marker only for one-pass temporal guides.
    // Read the projection before overwriting the scratch plane.
    if (mode() == 2u && (P.opts.y & 16384u) != 0u && accum[idx].x > 0.5) { l2 = -accum[idx].x; }
    else if (mode() == 2u) { l2 = shadow_vis_sum; }
    if (shares_light()) {
      if (traced_after) { l2 = min(ebuf[idx].w, l2); }
      else if (lent > 0. && borrows) { rad = vec3f(-lent, 0., 0.); }
      else if (lent > 0. && l2 >= 0.) { l2 = 1. + lent; }
    }
    accum[idx] = vec4f(rad, n);
    glow_finish(idx, 1.);
    bgsum[idx] = vec4f(bg, nbg);
    gbuf[idx] = vec4f(oct_encode(nd.xyz), f32(object), nd.w);
    ebuf[idx] = vec4f(em, l2);
  } else {
    // MetalFX expects each subpixel position to contribute its share of
    // exposure_jitter. Extra paths at a single position reduce variance,
    // but must not move the film footprint toward a glossy silhouette.
    if (mode() == 2u && P.ambient.w > 0.0) {
      let prev = accum[idx];
      let previous_samples = P.ambient.w;
      let samples = f32(P.dims.w);
      let scale = (prev.w + n) / (previous_samples + samples);
      let prior = (previous_samples * scale) / prev.w;
      let current = (samples * scale) / n;
      accum[idx] = vec4f(prev.xyz * prior + rad * current, prev.w + n);
      glow_finish(idx, current);
      bgsum[idx] = bgsum[idx] * prior + vec4f(bg, nbg) * current;
      let e_w = select(l2, shadow_vis_sum, ebuf[idx].w >= 0.0);
      ebuf[idx] = ebuf[idx] * prior + vec4f(em, e_w) * current;
    } else {
      accum[idx] += vec4f(rad, n);
      bgsum[idx] += vec4f(bg, nbg);
      ebuf[idx] += vec4f(em, l2);
    }
    if (object != 0u && (gbuf[idx].z == 0.0 || nd.w < gbuf[idx].w)) { gbuf[idx] = vec4f(oct_encode(nd.xyz), f32(object), nd.w); }
  }
  // A pure catcher has no surface normal. Retain both irradiance sums
  // across batches there so the display divides once per exposure. The
  // batch observations in bgsum still drive adaptive convergence.
  if (mode() == 0u && P.caustic.z > 1.5) {
    let prior = gbuf[idx];
    let reset = P.counts.z != 0u;
    if (receiver_count == n && object == 0u && (reset || prior.w == -2.)) {
      gbuf[idx] = vec4f(receiver + select(prior.xy, vec2f(0.), reset), 0., -2.);
    } else if (prior.w == -2.) {
      // A sky or clipped miss mixed with floor samples needs its exact
      // coverage back. A foreground hit already wrote its normal above.
      gbuf[idx] = vec4f(0., 0., 0., -1.);
    }
  }
}

// gpu/share.rs: a quarter of the pixels first, then the others, which stop at a
// matte surface. Kept apart so that each part of the GPU has one kind of work.
fn shared_pixel(gid: vec2u) -> vec2u {
  let nowhere = vec2u(0xffffffffu);
  let head = P.dims.x * P.dims.y;
  if (ebuf[head].x > 0.) {
    // Those that found nothing to share.
    let slot = gid.y * 64u + gid.x;
    let row = head + 1u + slot;
    let at = u32(ebuf[row].x);
    if (at == 0u) { return nowhere; }
    ebuf[row] = vec4f(0.);
    traced_after = true;
    return vec2u((at - 1u) % P.dims.x, (at - 1u) / P.dims.x);
  }
  let cells = (P.dims.xy + 1u) / 2u;
  let rows = (cells.y + 7u) / 8u * 8u;
  let part = gid.y / rows;
  let cell = vec2u(gid.x, gid.y % rows);
  if (any(cell >= cells)) { return nowhere; }
  borrows = part != 0u;
  return 2u * cell + SHARE_ORDER[(P.dims.z + part) & 3u];
}

// A second look visits only the tiles that refine.wgsl listed.
fn second_look(gid: vec2u) -> vec2u {
  if (shares_light()) { return shared_pixel(gid); }
  if (!exposure().second) { return gid; }
  let list = 2u * P.dims.x * P.dims.y + 256u;
  let slot = P.part.y + (gid.y / 8u) * 256u + gid.x / 8u;
  if (slot >= u32(ebuf[list].x)) { return vec2u(0xffffffffu); }
  let tile = u32(ebuf[list + 1u + slot].x);
  let across = (P.dims.x + 7u) / 8u;
  return vec2u(tile % across, tile / across) * 8u + gid % 8u;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3u, @builtin(local_invocation_index) lid: u32) {
  load_wg_lights(lid);
  trace_pixel(second_look(gid.xy + vec2u(0u, P.part.x)), false);
}

// ── Normals packed in two floats (octahedral) ──
fn oct_encode(n: vec3f) -> vec2f {
  if (dot(n, n) < 1e-12) { return vec2f(0.0); }
  let a = n / (abs(n.x) + abs(n.y) + abs(n.z));
  if (a.z >= 0.0) { return a.xy; }
  return (1.0 - abs(a.yx)) * select(vec2f(-1.0), vec2f(1.0), a.xy >= vec2f(0.0));
}

fn oct_decode(e: vec2f) -> vec3f {
  var n = vec3f(e, 1.0 - abs(e.x) - abs(e.y));
  if (n.z < 0.0) {
    n = vec3f((1.0 - abs(n.yx)) * select(vec2f(-1.0), vec2f(1.0), n.xy >= vec2f(0.0)), n.z);
  }
  return normalize(n);
}

// ── Caustics: photons from the lights through glass and mirrors ──
// Level 0: fine cells for sharp caustics; level 1: 4× larger, for sparse light.
// Both hosts supply the same nominal bounds/160 scale. The surface kernel
// uses half that spacing to retain focused peaks without enlarging the grid.
fn cell_size(level: i32) -> f32 { return P.caustic.x * select(0.5, 2.0, level == 1); }
fn cell_of(p: vec3f, level: i32) -> vec3i { return vec3i(floor(p / cell_size(level))); }
fn cell_hash(c: vec3i, level: i32, group: u32) -> u32 {
  let g = select(0u, group * 2654435761u, group != 0u);
  return pcg((bitcast<u32>(c.x) * 73856093u) ^ pcg((bitcast<u32>(c.y) * 19349663u) ^ pcg(bitcast<u32>(c.z) * 83492791u + u32(level)) ^ g));
}
// Use the low bits for the first slot and the upper bits for the
// stride. Odd strides cannot revisit a slot in a power-of-two table.
// Readers and writers stop early at empty slots, with a finite bound
// on work even if the grid is saturated.
const PHOTON_PROBES = 64u;
const_assert ((GRID_CELLS & (GRID_CELLS - 1u)) == 0u);
fn photon_slot(h: u32, k: u32) -> u32 {
  let stride = (h / GRID_CELLS) | 1u;
  return (h + k * stride) % GRID_CELLS;
}
// The hash chooses the starting slot, not the identity. Two distinct
// cells can have the same 32-bit hash. Pack coordinates independently.
// Mesh levels span up to 640 cells across the scene diameter. Ten
// bits per axis keep even the fine level and its halo distinct. Floor
// levels use only XZ, leaving 14 bits per axis on the unbounded plane.
// Outside those spans the full coordinate hash still selects the probe
// sequence. The high bits separate the levels and reserve zero for empty.
fn photon_key(c: vec3i, level: i32, group: u32) -> u32 {
  let u = bitcast<vec3u>(c);
  let g = select(0u, pcg(group) & 0x3fffffffu, group != 0u);
  if (level < 2) {
    return (((u32(level) + 1u) << 30u) | (u.x & 1023u)
      | ((u.y & 1023u) << 10u) | ((u.z & 1023u) << 20u)) ^ g;
  }
  return 0xc0000000u | ((u32(level) - 2u) << 28u)
    | (u.x & 16383u) | ((u.z & 16383u) << 14u);
}
// Floor and mesh occupancy share a Bloom filter. A positive result only
// schedules a probe of the original photon grid, which checks the full key.
const FILTER_BASE = GRID_CELLS * 8u;
const FILTER_WORDS = GRID_CELLS * 2u;
fn floor_brick(c: vec3i, level: i32) -> vec2u {
  let u = bitcast<vec3u>(c);
  let bkey = 0xc0000000u | ((u32(level) - 2u) << 28u)
    | ((u.x >> 3u) & 2047u) | (((u.z >> 2u) & 4095u) << 11u);
  let bit = (u.x & 7u) | ((u.z & 3u) << 3u);
  return vec2u(bkey, 1u << bit);
}
fn brick_load(bkey: u32, qmask: u32) -> u32 {
  let h1 = pcg(bkey);
  let m1 = atomicLoad(&grid[FILTER_BASE + (h1 & (FILTER_WORDS - 1u))]) & qmask;
  if (m1 == 0u) { return 0u; }
  let h2 = pcg(h1);
  let i2 = h2 & (FILTER_WORDS - 1u);
  let i3 = ((h1 >> 20u) | ((h2 >> 20u) << 12u)) & (FILTER_WORDS - 1u);
  return m1 & atomicLoad(&grid[FILTER_BASE + i2]) & atomicLoad(&grid[FILTER_BASE + i3]);
}

// A receiver tests three adjacent depths in each of nine columns on
// its tangent plane. Mark all three possible projection axes once on
// deposit. Each 16-cell block has a guard bit at both ends so even a
// triple straddling a block boundary needs only two filter reads.
fn mesh_coords(c: vec3i, group: u32) -> vec3u {
  // Apply group XOR exactly as photon_key does. Equal keys, including
  // negative coordinates wrapping at 1024, must mark the same bits.
  let key = photon_key(c, 0, group);
  return vec3u(key, key >> 10u, key >> 20u) & vec3u(1023u);
}
fn column_hash(c: vec3u, axis: u32, level: i32) -> u32 {
  let packed = (c.x & 1023u) | ((c.y & 1023u) << 10u) | (((c.z >> 4u) & 63u) << 20u)
             | (axis << 26u) | (u32(level) << 28u);
  return pcg(packed);
}
fn mark_column(c: vec3u, axis: u32, level: i32, bit: u32) {
  let h = column_hash(c, axis, level);
  // Rotate the block to spread the 18 occupied positions over 32 bits.
  let flag = 1u << ((bit + (h >> 24u)) & 31u);
  atomicOr(&grid[FILTER_BASE + (h & (FILTER_WORDS - 1u))], flag);
  atomicOr(&grid[FILTER_BASE + (pcg(h) & (FILTER_WORDS - 1u))], flag);
}
fn mark_axis(c: vec3u, axis: u32, level: i32) {
  let d = c.z & 15u;
  mark_column(c, axis, level, d + 1u);
  if (d == 0u) { mark_column(vec3u(c.xy, c.z - 1u), axis, level, 17u); }
  if (d == 15u) { mark_column(vec3u(c.xy, c.z + 1u), axis, level, 0u); }
}
fn column_mask(c: vec3u, axis: u32, level: i32) -> u32 {
  let h = column_hash(c, axis, level);
  let a = atomicLoad(&grid[FILTER_BASE + (h & (FILTER_WORDS - 1u))]);
  let b = atomicLoad(&grid[FILTER_BASE + (pcg(h) & (FILTER_WORDS - 1u))]);
  let m = a & b;
  let off = ((c.z & 15u) + (h >> 24u)) & 31u;
  return ((m >> off) | (m << ((32u - off) & 31u))) & 7u;
}
fn brick_mark(c: vec3i, level: i32, group: u32) {
  if (level < 2) {
    let v = mesh_coords(c, group);
    mark_axis(v, 2u, level);
    mark_axis(v.xzy, 1u, level);
    mark_axis(v.zyx, 0u, level);
    return;
  }
  let b = floor_brick(c, level);
  let h1 = pcg(b.x);
  let h2 = pcg(h1);
  let i1 = h1 & (FILTER_WORDS - 1u);
  let i2 = h2 & (FILTER_WORDS - 1u);
  let i3 = ((h1 >> 20u) | ((h2 >> 20u) << 12u)) & (FILTER_WORDS - 1u);
  atomicOr(&grid[FILTER_BASE + i1], b.y);
  atomicOr(&grid[FILTER_BASE + i2], b.y);
  atomicOr(&grid[FILTER_BASE + i3], b.y);
}
fn probe_cell_idx(h: u32, key: u32) -> i32 {
  let step = ((h / GRID_CELLS) | 1u) << 3u;
  let mask = (GRID_CELLS - 1u) << 3u;
  var idx = (h & (GRID_CELLS - 1u)) << 3u;
  for (var k = 0u; k < PHOTON_PROBES; k++) {
    let cur = atomicLoad(&grid[idx + 3u]);
    if (cur == key) { return i32(idx); }
    if (cur == 0u) { return -1; }
    idx = (idx + step) & mask;
  }
  return -1;
}
fn find_cell(c: vec3i, level: i32, group: u32) -> i32 {
  if (level < 2) {
    if ((column_mask(mesh_coords(c, group), 2u, level) & 2u) == 0u) { return -1; }
  } else {
    let b = floor_brick(c, level);
    if (brick_load(b.x, b.y) == 0u) { return -1; }
  }
  let idx = probe_cell_idx(cell_hash(c, level, group), photon_key(c, level, group));
  if (idx < 0) { return -1; }
  return i32(u32(idx) >> 3u);
}
fn claim_cell(c: vec3i, level: i32, group: u32) -> i32 {
  let h = cell_hash(c, level, group);
  let key = photon_key(c, level, group);
  let step = ((h / GRID_CELLS) | 1u) << 3u;
  let mask = (GRID_CELLS - 1u) << 3u;
  var i = (h & (GRID_CELLS - 1u)) << 3u;
  for (var k = 0u; k < PHOTON_PROBES; k++) {
    let cur = atomicLoad(&grid[i + 3u]);
    if (cur == key) { return i32(i); }
    if (cur == 0u) {
      // A weak exchange can fail on an empty slot. Skipping it would
      // hide later deposits because find_cell stops at the first hole.
      loop {
        let r = atomicCompareExchangeWeak(&grid[i + 3u], 0u, key);
        if (r.exchanged) {
          brick_mark(c, level, group);
        }
        if (r.exchanged || r.old_value == key) { return i32(i); }
        if (r.old_value != 0u) { break; }
      }
    }
    i = (i + step) & mask;
  }
  return -1;
}
fn add_f32(i: u32, v: f32) {
  var old = atomicLoad(&grid[i]);
  loop {
    let next = bitcast<u32>(bitcast<f32>(old) + v);
    let r = atomicCompareExchangeWeak(&grid[i], old, next);
    if (r.exchanged) { break; }
    old = r.old_value;
  }
}
fn projection_axis(n: vec3f) -> u32 {
  return select(select(2u, 1u, abs(n.y) > abs(n.z)), 0u, abs(n.x) > max(abs(n.y),abs(n.z)));
}

// A fine mesh cell stores one position for all three colours. Only the
// energy shared by all three channels can move the footprint. This
// keeps a moving red caustic from dragging an overlapping blue one.
// Preserve the full moment along n for the receiver depth test.
fn photon_moment(local: vec3f, flux: vec3f, n: vec3f) -> vec3f {
  let mass = dot(flux, vec3f(1.));
  let shared_flux = 3. * min(flux.x, min(flux.y, flux.z));
  var moment = local * shared_flux;
  if (mass > shared_flux) {
    let axis = projection_axis(n);
    if (abs(n[axis]) > 1e-6) {
      moment[axis] += (mass - shared_flux) * dot(local, n) / n[axis];
    }
  }
  return moment;
}
fn deposit(p: vec3f, flux: vec3f, n: vec3f, group: u32) {
  let g = select(0u, group, spec2_on(8u));
  for (var level = 0; level < 2; level++) {
    let scaled = p / cell_size(level);
    let c = vec3i(floor(scaled));
    let s = claim_cell(c, level, g);
    if (s < 0) { continue; }
    let i = u32(s);
    add_f32(i, flux.x); add_f32(i + 1u, flux.y); add_f32(i + 2u, flux.z);
    atomicAdd(&grid[i + 4u], 1u);
    let local = scaled - (vec3f(c) + 0.5);
    var moment = local;
    if (P.caustic.z > 1.5 && level == 0) {
      moment = photon_moment(local, flux, n);
    }
    add_f32(i + 5u, moment.x); add_f32(i + 6u, moment.y); add_f32(i + 7u, moment.z);
  }
}
fn spline1(f: f32) -> vec3f {
  return vec3f(0.5 * (1. - f) * (1. - f), 0.75 - (f - 0.5) * (f - 0.5), 0.5 * f * f);
}
fn spline_weights(f: vec2f) -> array<vec2f, 3> {
  return array<vec2f, 3>(0.5 * (1. - f) * (1. - f),
                         0.75 - (f - 0.5) * (f - 0.5), 0.5 * f * f);
}

fn projected_column(point: vec3f, slope: vec2f, axis: u32, level: i32, x: f32, y: f32) -> u32 {
  let col = floor(point.xy) + vec2f(x, y);
  let depth = i32(floor(point.z + dot(slope, col + 0.5 - point.xy)));
  return column_mask(bitcast<vec3u>(vec3i(vec2i(col), depth)), axis, level);
}
// Issue independent reads together. The bit order is the original (y,x,z)
// summation order, even on steep slopes with a distinct depth per column.
fn mesh_candidates(point: vec3f, slope: vec2f, axis: u32, level: i32) -> u32 {
  return (projected_column(point, slope, axis, level, -1., -1.) << 0u)
       | (projected_column(point, slope, axis, level, 0., -1.) << 3u)
       | (projected_column(point, slope, axis, level, 1., -1.) << 6u)
       | (projected_column(point, slope, axis, level, -1., 0.) << 9u)
       | (projected_column(point, slope, axis, level, 0., 0.) << 12u)
       | (projected_column(point, slope, axis, level, 1., 0.) << 15u)
       | (projected_column(point, slope, axis, level, -1., 1.) << 18u)
       | (projected_column(point, slope, axis, level, 0., 1.) << 21u)
       | (projected_column(point, slope, axis, level, 1., 1.) << 24u);
}

// The two minor axes span the projected filter. Centre the depth search
// separately for each column on the tangent plane. Its slope is at most
// one per axis, so three cells per column cover even a diagonal plane.
fn gather(p: vec3f, n: vec3f, level: i32) -> vec4f {
  let size = cell_size(level);
  let group = select(0u, shading.light_group, spec2_on(8u));
  let locate = P.caustic.z > 1.5 && level == 0;
  let axis = projection_axis(n);
  let major = abs(n[axis]);
  if (major < 1e-6) { return vec4f(0.); }
  let p_scaled = p / size;
  let point = select(select(p_scaled, p_scaled.xzy, axis == 1u), p_scaled.zyx, axis == 0u);
  let normal = select(select(n, n.xzy, axis == 1u), n.zyx, axis == 0u);
  let slope = -normal.xy / normal.z;
  let c0_f = floor(point.xy);
  let level_bits = (u32(level) + 1u) << 30u;
  let g_key = select(0u, pcg(group) & 0x3fffffffu, group != 0u);
  // Group XOR can permute the taps. Use the individual key test in
  // that case and at coordinates too large for a unit-spaced stencil.
  let individual = group != 0u || any(abs(point) > vec3f(1048576.));
  var hits = 0x7ffffffu;
  if (!individual) { hits = mesh_candidates(point, slope, axis, level); }
  if (hits == 0u) { return vec4f(0.); }
  let f_xy = fract(point.xy);
  let wx = spline1(f_xy.x);
  let wy = spline1(f_xy.y);
  let g_hash = select(0u, group * 2654435761u, group != 0u);
  let half_size = 0.5 * size;
  var sum = vec3f(0.0);
  var count = 0.0;
  while (hits != 0u) {
    let first = countTrailingZeros(hits);
    let col_idx = first / 3u;
    let shift = col_idx * 3u;
    var col_bits = (hits >> shift) & 7u;
    hits &= ~(7u << shift);
    let iy = i32(col_idx / 3u);
    let ix = i32(col_idx) - iy * 3;
    let col = c0_f + vec2f(f32(ix - 1), f32(iy - 1));
    let depth = i32(floor(point.z + dot(slope, col + 0.5 - point.xy)));
    let w = select(select(wx.x, wx.y, ix == 1), wx.z, ix == 2) *
            select(select(wy.x, wy.y, iy == 1), wy.z, iy == 2);
    // A sloping surface can span three depth cells. Combine them before
    // locating the light so the voxel boundaries cannot imprint stripes.
    var column = vec4f(0.);
    var moment = vec3f(0.);
    while (col_bits != 0u) {
      let zi = countTrailingZeros(col_bits);
      col_bits &= col_bits - 1u;
      let cell = vec3i(vec2i(col), depth + i32(zi) - 1);
      let cc = select(select(cell, cell.xzy, axis == 1u), cell.zyx, axis == 0u);
      if (individual) {
        if ((column_mask(mesh_coords(cc, group), 2u, level) & 2u) == 0u) { continue; }
      }
      let u = bitcast<vec3u>(cc);
      let key = (level_bits | (u.x & 1023u) | ((u.y & 1023u) << 10u) | ((u.z & 1023u) << 20u)) ^ g_key;
      let h = pcg((u.x * 73856093u) ^ pcg((u.y * 19349663u) ^ pcg(u.z * 83492791u + u32(level)) ^ g_hash));
      let idx = probe_cell_idx(h, key);
      if (idx < 0) { continue; }
      let base = u32(idx);
      let cnt = atomicLoad(&grid[base + 4u]);
      if (cnt == 0u) { continue; }
      let photons = f32(cnt);
      let local = vec3f(
        bitcast<f32>(atomicLoad(&grid[base + 5u])),
        bitcast<f32>(atomicLoad(&grid[base + 6u])),
        bitcast<f32>(atomicLoad(&grid[base + 7u])),
      );
      let centre = vec3f(cc) + 0.5;
      if (!locate) {
        if (abs(dot((centre + local / photons) * size - p, n)) > half_size) { continue; }
        let flux = vec3f(
          bitcast<f32>(atomicLoad(&grid[base])),
          bitcast<f32>(atomicLoad(&grid[base + 1u])),
          bitcast<f32>(atomicLoad(&grid[base + 2u])),
        );
        sum += w * flux;
        count += w * photons;
      } else {
        let flux = vec3f(
          bitcast<f32>(atomicLoad(&grid[base])),
          bitcast<f32>(atomicLoad(&grid[base + 1u])),
          bitcast<f32>(atomicLoad(&grid[base + 2u])),
        );
        let mass = dot(flux, vec3f(1.));
        if (mass <= 0. || abs(dot((centre + local / mass) * size - p, n)) > half_size) { continue; }
        column += vec4f(flux, photons);
        moment += local;
      }
    }
    if (locate && column.w > 0.) {
      // A unit-area tent shifted by at most half a cell fits the original
      // three taps. Blend by the column's own population, so every point
      // uses the same mixture for that column, even at zero displacement.
      var kernel = w;
      if (column.w > 32.) {
        let xy = select(select(moment.xy, moment.xz, axis == 1u), moment.zy, axis == 0u);
        let delta = clamp(xy / dot(column.xyz, vec3f(1.)), vec2f(-0.5), vec2f(0.5));
        let tent = max(1. - abs(point.xy - (col + 0.5 + delta)), vec2f(0.));
        kernel = mix(w, tent.x * tent.y, smoothstep(32., 160., column.w));
      }
      sum += kernel * column.xyz;
      count += w * column.w;
    }
  }
  return vec4f(sum * major / (P.caustic.y * size * size), count);
}
// One column of the coarse level, drawn by the weights that gather() gives
// all nine of them: the same light on average, for a ninth of the reads.
fn gather_one(p: vec3f, n: vec3f) -> vec3f {
  if (P.caustic.y <= 0.0) { return vec3f(0.0); }
  let axis = projection_axis(n);
  let major = abs(n[axis]);
  if (major < 1e-6) { return vec3f(0.); }
  let size = cell_size(1);
  let p_scaled = p / size;
  let point = select(select(p_scaled, p_scaled.xzy, axis == 1u), p_scaled.zyx, axis == 0u);
  let normal = select(select(n, n.xzy, axis == 1u), n.zyx, axis == 0u);
  let slope = -normal.xy / normal.z;
  // Two uniform steps and the cell's own width make the spline.
  let col = floor(point.xy + rnd2() + rnd2() - 1.);
  let depth = i32(floor(point.z + dot(slope, col + .5 - point.xy)));
  var bits = column_mask(bitcast<vec3u>(vec3i(vec2i(col), depth)), axis, 1);
  var sum = vec3f(0.);
  while (bits != 0u) {
    let zi = countTrailingZeros(bits);
    bits &= bits - 1u;
    let cell = vec3i(vec2i(col), depth + i32(zi) - 1);
    let cc = select(select(cell, cell.xzy, axis == 1u), cell.zyx, axis == 0u);
    let idx = probe_cell_idx(cell_hash(cc, 1, 0u), photon_key(cc, 1, 0u));
    if (idx < 0) { continue; }
    let base = u32(idx);
    let photons = f32(atomicLoad(&grid[base + 4u]));
    if (photons == 0.) { continue; }
    let local = vec3f(bitcast<f32>(atomicLoad(&grid[base + 5u])), bitcast<f32>(atomicLoad(&grid[base + 6u])), bitcast<f32>(atomicLoad(&grid[base + 7u])));
    if (abs(dot((vec3f(cc) + .5 + local / photons) * size - p, n)) > .5 * size) { continue; }
    sum += vec3f(bitcast<f32>(atomicLoad(&grid[base])), bitcast<f32>(atomicLoad(&grid[base + 1u])), bitcast<f32>(atomicLoad(&grid[base + 2u])));
  }
  return sum * major / (P.caustic.y * size * size);
}
// Caustic irradiance at `p`: the fine level where photons are dense enough
// to be smooth, blending to the coarse level where they are sparse.
fn caustic_at(p: vec3f, n: vec3f) -> vec3f {
  if (P.caustic.y <= 0.0) { return vec3f(0.0); }
  // 400 effective photons give a 20:1 Poisson signal/noise floor. The former
  // 96-photon transition promoted visibly grainy fine bins in chrome/glass.
  let confidence=400.;
  let fine = gather(p, n, 0);
  if (fine.w >= confidence) { return fine.xyz; }
  let coarse = gather(p, n, 1);
  // A sparse nonzero estimate still carries energy; dropping bins with
  // fewer than eight photons creates dark holes and temporal popping.
  if (coarse.w <= 0.0) { return vec3f(0.0); }
  // Both gathers project onto the same tangent plane. A fourfold
  // spacing covers sixteen times the surface area, even on a slope.
  let expected = coarse.w / 16.;
  let delta = fine.w - expected;
  // Quadratic B-spline weights reduce count variance. The squared
  // weights sum to about 0.55 on each axis. Subtracting the correlated
  // coarse estimate leaves roughly a quarter of the Poisson variance.
  let variance = max((fine.w + expected) * 0.125, 1.);
  let detail = smoothstep(4., 16., delta * delta / variance);
  return mix(coarse.xyz, fine.xyz, max(detail, smoothstep(0., confidence, fine.w)));
}

// The analytic catcher is a single horizontal plane. In a precomputed
// map, give it its own 2D cells, separate from mesh deposits. There is no
// depth or centroid test and no light leak from a nearby parallel surface.
// Three 2D scales cost fewer atomics than two 3D scales with centroids.
// Each coarser cell spans three times the width and nine times the area.
fn floor_spacing(level: i32) -> f32 {
  return P.caustic.x * select(select(0.5, 1.5, level == 1), 4.5, level == 2);
}
fn deposit_floor(p: vec3f, flux: vec3f) {
  for (var level = 0; level < 3; level++) {
    let cell = vec2i(floor(p.xz / floor_spacing(level)));
    let slot = claim_cell(vec3i(cell.x, 0, cell.y), level + 2, 0u);
    if (slot < 0) { continue; }
    let i = u32(slot);
    add_f32(i, flux.x);
    add_f32(i + 1u, flux.y);
    add_f32(i + 2u, flux.z);
    atomicAdd(&grid[i + 4u], 1u);
  }
}
fn floor_gather_brick(at: vec2f, cell: vec2i, level: i32) -> vec4f {
  let x0 = cell.x - 1;
  let z0 = cell.y - 1;
  let ux0 = bitcast<u32>(x0);
  let uz0 = bitcast<u32>(z0);
  let bx0 = (ux0 >> 3u) & 2047u;
  let bz0 = (uz0 >> 2u) & 4095u;
  let lx0 = ux0 & 7u;
  let lz0 = uz0 & 3u;
  let mx_all = 7u << lx0;
  let mx0 = mx_all & 255u;
  let mx1 = mx_all >> 8u;
  let mz0 = 0x00010101u << (lz0 * 8u);
  let mz1 = select(0u, 0x00000101u >> ((3u - lz0) * 8u), lz0 >= 2u);
  let prefix = 0xc0000000u | (u32(level) << 28u);
  let bz0_bits = bz0 << 11u;
  var pack0 = brick_load(prefix | bx0 | bz0_bits, mx0 * mz0) >> lx0;
  if (mx1 != 0u) {
    let bx1 = (bx0 + 1u) & 2047u;
    pack0 |= brick_load(prefix | bx1 | bz0_bits, mx1 * mz0) << (8u - lx0);
  }
  var rows = pack0 >> (lz0 * 8u);
  if (mz1 != 0u) {
    let bz1_bits = ((bz0 + 1u) & 4095u) << 11u;
    var pack1 = brick_load(prefix | bx0 | bz1_bits, mx0 * mz1) >> lx0;
    if (mx1 != 0u) {
      let bx1 = (bx0 + 1u) & 2047u;
      pack1 |= brick_load(prefix | bx1 | bz1_bits, mx1 * mz1) << (8u - lx0);
    }
    rows |= pack1 << ((4u - lz0) * 8u);
  }
  if (rows == 0u) { return vec4f(0.); }
  // Quadratic B-spline weights sum to one on each axis. The footprint
  // widens only for sparse deposits, leaving dense focal spots sharp.
  let f = fract(at);
  let wx = spline1(f.x);
  let wy = spline1(f.y);
  let level_arg = u32(level + 2);
  var sum = vec4f(0.);
  while (rows != 0u) {
    let bit = countTrailingZeros(rows);
    rows &= rows - 1u;
    let xi = bit & 7u;
    let yi = bit >> 3u;
    let ux = bitcast<u32>(x0 + i32(xi));
    let uz = bitcast<u32>(z0 + i32(yi));
    let key = prefix | (ux & 16383u) | ((uz & 16383u) << 14u);
    let h = pcg((ux * 73856093u) ^ pcg(pcg(uz * 83492791u + level_arg)));
    let idx = probe_cell_idx(h, key);
    if (idx < 0) { continue; }
    let base = u32(idx);
    let energy = vec3f(
      bitcast<f32>(atomicLoad(&grid[base])),
      bitcast<f32>(atomicLoad(&grid[base + 1u])),
      bitcast<f32>(atomicLoad(&grid[base + 2u])),
    );
    let cnt = f32(atomicLoad(&grid[base + 4u]));
    let w = select(select(wx.x, wx.y, xi == 1u), wx.z, xi == 2u) *
            select(select(wy.x, wy.y, yi == 1u), wy.z, yi == 2u);
    sum += w * vec4f(energy, cnt);
  }
  return sum;
}
// The prepass uses the original hash lookup, including all probe and
// collision rules. Locations beyond its extent still read the grid.
fn floor_value(pos: vec2i, level: i32) -> vec4f {
  let slot = find_cell(vec3i(pos.x, 0, pos.y), level + 2, 0u);
  if (slot < 0) { return vec4f(0.); }
  let base = u32(slot) * 8u;
  return vec4f(
    bitcast<f32>(atomicLoad(&grid[base])),
    bitcast<f32>(atomicLoad(&grid[base + 1u])),
    bitcast<f32>(atomicLoad(&grid[base + 2u])),
    f32(atomicLoad(&grid[base + 4u])),
  );
}
fn floor_index(pos:vec2i, level:i32) -> u32 {
  let side = 1024 >> u32(level);
  // Each square follows the larger one in the tail of the film buffer.
  let wide = 256u * 256u;
  let medium = 512u * 512u + wide;
  let fine = 1024u * 1024u + medium;
  let start = arrayLength(&ebuf) - select(select(fine, medium, level == 1), wide, level == 2);
  return start + u32((pos.y+side/2)*side + pos.x+side/2);
}
// Whether the camera, through any part of its lens, may see the floor within
// `reach` of a point.
fn floor_in_view(at: vec2f, reach: f32) -> bool {
  let to = vec3f(at.x, P.ground.w, at.y) - P.cam_pos.xyz;
  let depth = dot(to, P.cam_fwd.xyz);
  let slack = reach + P.cam_pos.w * (1. + max(depth, 0.) / max(P.cam_fwd.w, 1e-5));
  let half_size = vec2f(P.cam_right.w, P.cam_up.w);
  let off = abs(vec2f(dot(to, P.cam_right.xyz), dot(to, P.cam_up.xyz)));
  return depth > -slack && all(off <= max(depth, 0.) * half_size + slack * (1. + half_size));
}
// One tile of the floor's maps per workgroup, one map after the other.
@compute @workgroup_size(8, 8)
fn solve_floor(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_id) local: vec3u, @builtin(local_invocation_index) lid: u32) {
  if (!floor_solve) { return; }
  load_wg_lights(lid);
  var tile = group.y * 1024u + group.x;
  var layer = 0u;
  var place = floor_layer(0u);
  while (layer < 4u && tile >= place.side * place.side / 64u) {
    tile -= place.side * place.side / 64u;
    layer++;
    place = floor_layer(layer);
  }
  let side = place.side;
  let spacing = place.spacing;
  if (tile >= side * side / 64u) { return; }
  let cell = vec2u(tile % (side / 8u), tile / (side / 8u)) * 8u + local.xy;
  let point = place.start + cell.y * side + cell.x;
  let wide = layer == 2u || layer == 4u;
  let light = layer >= 3u;
  // Only the camera sees the shade. Leave room for what cleaning looks at.
  let middle = place.corner + (vec2f(cell - local.xy) + 4.) * spacing;
  if (!light && !floor_in_view(middle, 40. * spacing)) {
    ebuf[point] = vec4f(1.);
    return;
  }
  // What grain is left must lie still on the floor, however the maps shift or
  // grow, so a point draws the same numbers in every frame.
  let own = vec2u(vec2i(cell) + vec2i(round(place.corner / spacing))) & vec2u(1023u);
  let own_idx = (layer << 20u) | (own.y << 10u) | own.x;
  seed = pcg(own_idx ^ pcg(P.dims.z * 9781u + 1u));
  tile_seed = tile_block(own);
  cur_pixel_idx = own_idx;
  exposure_moment = 0u;
  exposure_moments = 1u;
  hit_aniso = false;
  glow_start();
  var sum = vec3f(0.);
  // Far out a ray seldom meets an object. With few of them, one that does is a
  // dark speck that cleaning keeps, so the small far map of shade takes more.
  let rays = P.dims.w * select(1u, 3u, wide && !light);
  floor_rank = floor_order(own) * rays;
  let rotation = pcg(own_idx ^ 0xa511e9b3u);
  for (var i = 0u; i < rays; i++) {
    cur_sample_idx = i;
    path_sample = i;
    // Where glass splits colours a path carries one of them, each as often.
    spectral_band = i32((i + rotation % 3u) % 3u);
    spectral_seed = pcg(own_idx ^ pcg(i / 3u + 0x63d83595u));
    floor_point = vec3f(place.corner + (vec2f(cell) + rnd2()) * spacing, f32(light));
    sum += path(vec2f(0.)).radiance;
  }
  // Shade is what the objects leave of the light, as in catcher_ratio().
  let shade = select(1., sum.x / sum.y, sum.y > 0.);
  ebuf[point] = vec4f(select(vec3f(shade), sum / f32(rays), light), 1.);
}
@compute @workgroup_size(8,8)
fn cache_floor(@builtin(global_invocation_id) gid:vec3u) {
  let side = 1024u >> gid.z;
  if (any(gid.xy >= vec2u(side))) {return;}
  let pos = vec2i(gid.xy) - i32(side/2u);
  ebuf[floor_index(pos,i32(gid.z))] = floor_value(pos,i32(gid.z));
}
fn floor_gather(p: vec3f, level: i32) -> vec4f {
  let spacing = floor_spacing(level);
  let at = p.xz / spacing;
  let cell = vec2i(floor(at));
  var sum = vec4f(0.);
  let side = 1024 >> u32(level);
  // -128 marks a populated table in Final only. Keep all nine taps
  // in their original order, even when the footprint crosses a boundary.
  if (mode() == 0u && P.caustic.w == -128. && all(cell >= vec2i(1-side/2)) && all(cell < vec2i(side/2-1))) {
    let f = fract(at);
    let weights = spline_weights(f);
    let origin = floor_index(cell - vec2i(1), level);
    let pitch = u32(side);
    sum += weights[0].x * weights[0].y * ebuf[origin];
    sum += weights[1].x * weights[0].y * ebuf[origin + 1u];
    sum += weights[2].x * weights[0].y * ebuf[origin + 2u];
    sum += weights[0].x * weights[1].y * ebuf[origin + pitch];
    sum += weights[1].x * weights[1].y * ebuf[origin + pitch + 1u];
    sum += weights[2].x * weights[1].y * ebuf[origin + pitch + 2u];
    sum += weights[0].x * weights[2].y * ebuf[origin + 2u * pitch];
    sum += weights[1].x * weights[2].y * ebuf[origin + 2u * pitch + 1u];
    sum += weights[2].x * weights[2].y * ebuf[origin + 2u * pitch + 2u];
  } else {
    sum = floor_gather_brick(at, cell, level);
  }
  return vec4f(sum.xyz / (P.caustic.y * spacing * spacing), sum.w);
}
// Prefer the smaller kernel when counts disagree beyond sampling noise.
// Otherwise a bright focus is counted again in the surrounding dark area.
// Scale to equal area, then blend over a two to four standard deviation
// difference using the Poisson count variance as a noise estimate.
fn floor_detail(count: f32, coarser_count: f32) -> f32 {
  let expected = coarser_count / 9.;
  let delta = count - expected;
  return smoothstep(1., 4., delta * delta / max(expected, 1.) / select(4., 1.5, floor_solve));
}
// The stored light is cleaned after it is solved. Grain in it goes away then,
// but a border blurred by the wider kernels stays blurred.
fn floor_caustic(p: vec3f) -> vec3f {
  if (P.caustic.y <= 0.) { return vec3f(0.); }
  let enough = select(400., 8., floor_solve);
  let some = select(vec2f(32., 160.), vec2f(1., 6.), floor_solve);
  let fine = floor_gather(p, 0);
  if (fine.w >= enough) { return fine.xyz; }
  let medium = floor_gather(p, 1);
  var base = medium.xyz;
  if (medium.w < some.y) {
    let wide = floor_gather(p, 2);
    let detail = floor_detail(medium.w, wide.w);
    base = mix(wide.xyz, medium.xyz, max(detail, smoothstep(some.x, some.y, medium.w)));
  }
  let detail = floor_detail(fine.w, medium.w);
  return mix(base, fine.xyz, max(detail, smoothstep(0., enough, fine.w)));
}

// Launch `k` of a lamp, evenly spread in five dimensions at once.
fn photon_place(k: u32, light: u32) -> array<f32, 5> {
  var rest = vec4u(0u);
  for (var left = k & 0xffffffu; left != 0u; left &= left - 1u) { rest ^= SOBOL[countTrailingZeros(left)]; }
  let raw = array<u32, 5>(reverseBits(k), rest.x, rest.y, rest.z, rest.w);
  var place: array<f32, 5>;
  var key = pcg(P.dims.z ^ pcg(light + 0x2c1b3c6du));
  for (var i = 0u; i < 5u; i++) {
    key = pcg(key);
    place[i] = f32(owen_scramble(raw[i], key) >> 8u) * (1. / 16777216.);
  }
  return place;
}

// One photon per invocation. Only paths that pass through glass or bounce off
// polished metal and then land on a matte surface (or the studio floor) are
// kept: those are the caustics a camera path rarely finds.
// Only the specialized, precomputed photon pass uses the extra grid tail.
// The lens lanes then hold node count, action (1 capture, 2 replay, 3 moving
// lights), list length and the number of moving lights. Action 3 reuses the
// first lane for its weight. Each node holds two corners, a skip offset and
// a leaf flag. The light table is a bitmask followed by compact indices.
override photon_replay: bool = false;
const REPLAY_BASE: u32 = FILTER_BASE + FILTER_WORDS;
// A complete map may hold the centres and radii of everything that focuses
// light there instead. P.iris.x counts them, P.iris.z is one over the sum of
// the radii, which are their shares. P.iris.y is zero then.
const FOCUS_LIMIT: u32 = 32u;
const REPLAY_LIGHTS: u32 = REPLAY_BASE + 4096u;
const REPLAY_LIST: u32 = REPLAY_LIGHTS + 1088u;

fn replay_corner(i: u32) -> vec3f {
  return vec3f(bitcast<f32>(atomicLoad(&grid[i])),
               bitcast<f32>(atomicLoad(&grid[i + 1u])),
               bitcast<f32>(atomicLoad(&grid[i + 2u])));
}

fn focus_target(i: u32) -> vec4f {
  let at = REPLAY_BASE + 4u * i;
  return vec4f(replay_corner(at), bitcast<f32>(atomicLoad(&grid[at + 3u])));
}
// One minus the cosine of the cone around target `t` seen from `ro`. All
// directions lead into a sphere around the launch point.
fn focus_cone(t: vec4f, d2: f32) -> f32 {
  let sin2 = t.w * t.w / max(d2, 1e-30);
  return select(one_minus_cos(sin2), 2., sin2 >= 1.);
}

fn swept_hit(ro: vec3f, rd: vec3f, stop: f32) -> bool {
  // Ignoring the parallel slab can only enqueue extra paths. Never rely on
  // the NaN result of multiplying a zero distance by an infinite reciprocal.
  let parallel = abs(rd) < vec3f(1e-20);
  let inv = 1. / select(rd, vec3f(1.), parallel);
  var node = 0u;
  while (node < u32(P.iris.x)) {
    let i = REPLAY_BASE + 8u * node;
    let a = (replay_corner(i) - ro) * inv;
    let b = (replay_corner(i + 4u) - ro) * inv;
    let lo = select(min(a, b), vec3f(-BIG), parallel);
    let hi = select(max(a, b), vec3f(BIG), parallel);
    // With a distant origin, subtracting ro and multiplying by the
    // reciprocal can round two touching slabs apart by several ULPs.
    // A near miss only queues an extra path. A false negative bakes
    // light from a moving object into the stationary grid.
    let enter = max(max(lo.x, lo.y), max(0., lo.z));
    let leave = min(min(hi.x, hi.y), min(stop, hi.z));
    if (enter <= leave + 1e-6 * max(enter, 1.)) {
      if (atomicLoad(&grid[i + 7u]) != 0u) { return true; }
      node++;
    } else {
      node = u32(bitcast<f32>(atomicLoad(&grid[i + 3u])));
    }
  }
  return false;
}

@compute @workgroup_size(64)
fn photons(@builtin(global_invocation_id) gid: vec3u) {
  var photon_id=gid.x+gid.y*262144u;
  if (photon_replay && P.iris.y == 2.) {
    if (photon_id >= u32(P.iris.z)) { return; }
    photon_id = atomicLoad(&grid[REPLAY_LIST + 1u + photon_id]);
  }
  if (photon_replay && P.iris.y == 3.) {
    if (photon_id >= u32(P.iris.z)) { return; }
    let movers = u32(P.iris.w);
    photon_id = (photon_id / movers) * P.counts.x
              + atomicLoad(&grid[REPLAY_LIGHTS + 32u + photon_id % movers]);
  }
  if (photon_id >= u32(P.caustic.w) || P.counts.x == 0u) { return; }
  if (looks_on()) { coarse_look = true; }
  seed = pcg(photon_id ^ pcg(u32(P.caustic.y) * 7919u + P.dims.z * 104729u + 17u));
  let count = P.counts.x;
  // Give every light an equal, interleaved share. Each receives one complete
  // lattice and a subset can be traced without visiting the other launches.
  let unused_pick = rnd();
  let li = photon_id % count;
  let launch = photon_id / count;
  if (photon_replay && P.iris.y == 1. && P.iris.w > 0.
      && (atomicLoad(&grid[REPLAY_LIGHTS + (li >> 5u)]) & (1u << (li & 31u))) != 0u) { return; }
  let l = light_at(li);
  let kind = light_kind(l);
  var ro = vec3f(0.0);
  var rd = vec3f(0.0, -1.0, 0.0);
  var flux = vec3f(0.0);
  // Cover each distant emitter's projected disc and each bulb's
  // outgoing sphere with a shifted 2D lattice. Keep the other random
  // dimensions independent, including finite angular and bulb extent.
  var u = rnd2();
  if (kind != 0u) { u = qmc_point(P.dims.z, li, launch); }
  if (kind == 0u) {
    let place = photon_place(launch, li);
    u = vec2f(place[0], place[1]);
    let uv = box_sample(u);
    ro = l.pos.xyz + l.u.xyz * uv.x + l.v.xyz * uv.y;
    let normal = rect_normal(l);
    let to_center = P.bounds.xyz - ro;
    let d2 = dot(to_center, to_center);
    let sin2 = P.bounds.w * P.bounds.w / max(d2, 1e-18);
    let sample = vec2f(place[2], place[3]);
    var weight = PI;
    let aims = min(u32(P.iris.x), FOCUS_LIMIT);
    if (aims > 0u && P.iris.y == 0.) {
      // Mix the cones around all of them with a cosine tail. The combined
      // density holds however much they overlap, or hide one another.
      let cone_fraction = 0.9375;
      // Rounding must not drop a direction from the cone it was drawn from.
      var chosen = FOCUS_LIMIT;
      if (place[4] < cone_fraction) {
        var left = place[4] / cone_fraction;
        var k = 0u;
        loop {
          left -= focus_target(k).w * P.iris.z;
          if (left < 0. || k + 1u >= aims) { break; }
          k++;
        }
        chosen = k;
        let t = focus_target(k);
        let to = t.xyz - ro;
        let t2 = max(dot(to, to), 1e-30);
        rd = cone_dir(to * inverseSqrt(t2), focus_cone(t, t2), sample);
      } else {
        rd = cosine_dir(normal, sample);
      }
      let cos_light = dot(normal, rd);
      if (cos_light <= 0.) { return; }
      var pdf = (1. - cone_fraction) * cos_light / PI;
      for (var k = 0u; k < aims; k++) {
        let t = focus_target(k);
        let to = t.xyz - ro;
        let t2 = max(dot(to, to), 1e-30);
        let off = cross(to, rd);
        if (k == chosen || t2 <= t.w * t.w || (dot(to, rd) > 0. && dot(off, off) <= t.w * t.w)) {
          pdf += cone_fraction * t.w * P.iris.z / (2. * PI * focus_cone(t, t2));
        }
      }
      weight = cos_light / pdf;
    } else if (P.caustic.z > 1.5 && sin2 > 1e-10 && sin2 < 0.25) {
      // Only paths hitting the model before the ground can deposit focused
      // light. Mix a cone around its bounding sphere with a cosine tail, so
      // even loose or animated bounds never exclude a valid direction.
      let axis = to_center * inverseSqrt(d2);
      let omc = one_minus_cos(sin2);
      let solid_angle = 2. * PI * omc;
      let cone_fraction = 0.9375;
      // Amortize the extra specular paths over a fixed photon budget.
      // Share only the roulette decision across a workgroup, not directions.
      let keep = clamp(4. * sin2, 0.0625, 1.);
      let roulette = f32(pcg((launch / max(1u, 64u / count)) ^ 0xb8ff32a1u) >> 8u) / 16777216.;
      if (roulette >= keep) { return; }
      let cone = place[4] < cone_fraction;
      if (cone) {
        let delta = omc * sample.x;
        let radius = sqrt(delta * (2. - delta));
        let phi = 2. * PI * sample.y;
        rd = basis(axis) * vec3f(radius * cos(phi), radius * sin(phi), 1. - delta);
      } else {
        rd = cosine_dir(normal, sample);
      }
      let cos_light = dot(normal, rd);
      if (cos_light <= 0.) { return; }
      let in_cone = cone || (dot(axis, rd) > 0. && dot(cross(axis, rd), cross(axis, rd)) <= sin2);
      let pdf = (1. - cone_fraction) * cos_light / PI
                + select(0., cone_fraction / solid_angle, in_cone);
      weight = cos_light / (keep * pdf);
    } else {
      rd = cosine_dir(normal, sample);
    }
    flux = l.radiance.xyz * uv.w * abs(l.u.w) * (weight / uv.z);
  } else if (kind == 3u) {
    // Match the angular extent seen by the direct estimator. For each
    // sampled sun direction the target disc is normal to that direction.
    let omc = one_minus_cos(1.0 - l.u.x * l.u.x);
    let dir = cone_dir(safe_normalize(l.pos.xyz), omc, rnd2());
    let tb = basis(dir);
    let r = sqrt(u.x) * P.bounds.w;
    let a = 2.0 * PI * u.y;
    ro = P.bounds.xyz + dir * P.bounds.w * 2.0 + tb * vec3f(r * cos(a), r * sin(a), 0.0);
    rd = -dir;
    flux = l.radiance.xyz * (2.0 * PI * omc) * (PI * P.bounds.w * P.bounds.w);
  } else {
    let z = 1.0 - 2.0 * u.x;
    let rr = sqrt(max(0.0, 1.0 - z * z));
    rd = vec3f(rr * cos(2.0 * PI * u.y), rr * sin(2.0 * PI * u.y), z);
    // Uniform outgoing direction and uniform projected disc. Sampling
    // the surface normal with a cosine density around rd supplies the
    // projection Jacobian and preserves the finite penumbra of a bulb.
    ro = l.pos.xyz + cosine_dir(rd, rnd2()) * l.u.x;
    flux = light_emit(l, ro, -rd) * (4.0 * PI * PI * l.u.x * l.u.x);
  }
  flux *= f32(count);
  if (photon_replay && P.iris.y == 3.) { flux *= P.iris.x; }
  var absorption = vec3f(0.);
  var specular = 0;
  var band = -1;
  for (var b = 0u; b < min(16u, P.counts.y); b++) {
    let h = intersect(ro, rd, BIG, false);
    let tf = floor_t(ro, rd);
    let segment = min(h.t, tf);
    // Check misses too. A moving occluder or mirror can enter a path
    // which currently escapes. The host re-traces the whole list by ID.
    if (photon_replay && P.iris.y == 1. && swept_hit(ro, rd, segment)) {
      let at = atomicAdd(&grid[REPLAY_LIST], 1u);
      if (at < arrayLength(&grid) - REPLAY_LIST - 1u) {
        atomicStore(&grid[REPLAY_LIST + 1u + at], photon_id);
      }
      return;
    }
    if (segment >= BIG || (specular == 0 && tf < h.t)) { return; }
    // At an opaque double-sided diffuse blocker, the first hit terminates
    // a photon without depositing light. Maps can only lower metallic and
    // transmission. Keep the full path for coverage, procedural, and wet hits.
    if (trace_mode == 2u && specular == 0 && !cap_on(32u) && !cap_on(4096u)) {
      let raw = tri_material(h.tri);
      if (raw.base.w <= 0.5 && raw.spec.w <= 0.5 && (u32(raw.policy.y) & 4u) != 0u
          && raw.policy.z <= 1. && opaque_coverage(h)) { return; }
    }
    if (any(absorption > vec3f(0.))) { flux *= exp(-absorption * segment); }
    if (cap_on(8u) && world_on()) {
      // The sun's launch disc is a sampling aid. Its first segment
      // includes all atmosphere toward infinity, just like a shadow ray.
      if (b == 0u && kind == 3u) {
        flux *= exp(-live_optical_depth(ro + rd * segment, -rd, BIG));
      } else {
        flux *= exp(-live_optical_depth(ro, rd, segment));
      }
    }
    if (tf < h.t) {
      if (specular > 0 || light_links_surface(li, 0u)) {
        let p = ro + rd * tf;
        deposit_floor(p, flux * bulb_falloff(l, p));
      }
      return;
    }
    let sf = surface(ro, rd, h);
    let m = sf.m;
    let front = dot(rd, sf.ng) < 0.0;
    // Missing coverage and non-casters already pass direct illumination.
    // A new specular event here would count that illumination twice.
    if ((u32(m.policy.y) & 1u) == 0u || (!front && (u32(m.policy.y) & 4u) == 0u)
        || (m.extra.z < 1. && rnd() >= m.extra.z)) {
      ro = sf.p + rd * ray_epsilon();
      continue;
    }
    // Light linking applies at the surface directly illuminated by light `li`
    // (the first specular/diffuse vertex leaving the lamp), matching Cycles and
    // camera-path `lamp_radiance` / `sample_one_light_pmf` semantics.
    if (specular == 0 && !light_links_surface(li, shading.sampled_light_group)) {
      return;
    }
    var n = sf.n;
    var ng = sf.ng;
    if (!front) { n = -n; ng = -ng; }
    let v = -rd;
    shading.sheen=shading.sampled_sheen;
    shading.coat_normal=select(-shading.sampled_coat_normal,shading.sampled_coat_normal,front);
    let tr = m.spec.w * (1.0 - m.base.w);
    if (tr > 0.5) {
      // Photons follow the glass lobe deterministically. Apply its
      // throughput at each interface, without a lobe selection PDF.
      flux *= tr * (under_coat_weight(m, max(dot(shading.coat_normal, v), 0.)));
      // Glass: refract or reflect through a sampled microfacet, as camera paths do.
      let a = max(m.spec.x * m.spec.x, 0.0005);
      shading.tangent = shading.sampled_tangent;
      let hm = interface_normal(m, n, v, a, rnd2());
      let entering = front || thin_glass(m);
      var ior = m.extra.x;
      let cos_h = abs(dot(v, hm));
      let full_color = band < 0 && m.layers.z > 0.;
      var reflectance = vec3f(0.);
      if (m.layers.z > 0.) {
        if (full_color) {
          band = min(i32(rnd() * 3.), 2);
          reflectance = glass_spectrum(ior, m.layers.z, cos_h, entering);
        }
        ior += m.layers.z * 0.04 * (f32(band) - 1.);
      }
      let eta = select(1. / ior, ior, entering);
      var F = fresnel_dielectric(cos_h, eta);
      if (full_color) { F = dot(reflectance, vec3f(1. / 3.)); }
      if (rnd() < F) {
        if (full_color) { flux *= reflectance / F; band = -1; }
        rd = reflect(-v, hm); ro = sf.p + ng * ray_epsilon();
      } else {
        if (full_color) {
          if (reflectance[band] >= 1.) { return; }
          flux *= transmitted_band(reflectance, F, band);
        }
        let r = select(refract(-v, hm, 1.0 / eta), -v, thin_glass(m));
        if (dot(r, r) < 0.5) { rd = reflect(-v, hm); ro = sf.p + ng * ray_epsilon(); }
        else {
          rd = r; ro = sf.p - ng * ray_epsilon(); flux *= m.base.xyz;
          if (!entering) { absorption = vec3f(0.); }
          else if (shading.volume.w > 0.) { absorption = glass_absorption(shading.volume); }
        }
      }
      specular++;
    } else if (m.base.w > 0.5 && m.spec.x < 0.25) {
      // Match the conductor seen by camera rays. Sampling visible normals
      // cancels D and leaves the correlated Smith ratio G2(v,l) / G1(v).
      let alpha = m.spec.x * m.spec.x;
      var widths = vec2f(alpha);
      var frame = basis(n);
      if (m.extra.w != 0.) {
        shading.tangent = shading.sampled_tangent;
        frame = aniso_frame(n);
        widths = aniso_alpha(alpha, m.extra.w);
      }
      let view = transpose(frame) * v;
      let micro = sample_vndf2(view, widths, rnd2());
      let outgoing = reflect(-view, micro);
      rd = frame * outgoing;
      if (outgoing.z <= 0. || dot(rd, ng) <= 0.) { return; }
      let masking = 1. + aniso_lambda(view, widths);
      let visible = masking / (masking + aniso_lambda(outgoing, widths));
      let coat_out = under_coat_weight(m, max(dot(shading.coat_normal, rd), 0.));
      let layers = coat_out * sheen_layer_weight(m, view.z, outgoing.z);
      flux *= thin_film(m, dot(view, micro)) * ((1. - tr) * visible * layers);
      ro = sf.p + ng * ray_epsilon();
      specular++;
    } else {
      if (specular > 0 && m.emit.w <= 0.0 && !thin_leaf(m)) {
        deposit(sf.p, flux * bulb_falloff(l, sf.p), sf.n, shading.sampled_light_group);
      }
      return;
    }
  }
}
