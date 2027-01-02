//! Worker-owned rendering facade. The core lane supplies evaluated scenes by
//! stable ID; a compositor consumes per-layer textures from the shared trace.
use crate::extract::{Extracted, Extractor, SceneInput, SceneRequest, SceneSource};
use crate::gpu::{PhotonBudget, PresentTarget, Renderer};

// Keep the sampling grid unified across warm-up, orbit, scrub and playback so
// transitioning between paused, orbit and play reuses the exact warm MetalFX
// scaler with zero rebuild stall. Scaling strictly proportionally with
// `width x height` ensures every StudioAuto step reduces ray count by scale²
// (preventing repeated mid-playback scaler rebuilds) and locks 60 fps while
// staying within MetalFX's <= 3x upscale ratio.
fn interactive_size(width: u32, height: u32, dense: bool, reconstruct: bool) -> (u32, u32) {
    if !reconstruct {
        return (width.div_ceil(2), height.div_ceil(2));
    }
    let area = f64::from(width) * f64::from(height);
    let max_pixels = if dense { 235_000. } else { 288_000. };
    let factor: f64 = if dense { 0.45 } else { 0.50 };
    let scale = factor.min((max_pixels / area.max(1.)).sqrt()).min(1.);
    let min_w = width.div_ceil(3).max(1);
    let min_h = height.div_ceil(3).max(1);
    let w = ((f64::from(width) * scale).ceil() as u32).clamp(min_w, width);
    let h = ((f64::from(height) * scale).ceil() as u32).clamp(min_h, height);
    (w, h)
}

/// Playback trades resolution and path count for pace from this size up.
const DENSE_TRIANGLES: usize = 250_000;
/// Playing frames between two that may take longer to begin a history.
const OPENING_APART: u32 = 12;
/// Samples every pixel of a glance gets, and how long it may refine after them.
const GLANCE_SAMPLES: u32 = 8;
const GLANCE_MS: u64 = 1500;

/// Whether this build has MetalFX, which previews take on a Mac.
const SCALER: bool = cfg!(all(feature = "metalfx", target_os = "macos"));

/// A focus blur wider than this many pixels needs the native denoiser.
const SHALLOW_BLUR_PX: f32 = 2.;

/// The next frame of the same shot, at most an eighth of a second on.
fn next_video_frame(prev: &SceneRequest, next: &SceneRequest) -> bool {
    prev.composition == next.composition
        && prev.revision == next.revision
        && prev.width == next.width
        && prev.height == next.height
        && (1..=(pm_protocol::common::TICKS_PER_SECOND / 8))
            .contains(&next.ticks.saturating_sub(prev.ticks))
}

/// The largest picture at rest that Open Image Denoise cleans in Auto. It takes
/// about 0.2 s between two looks at the input at 1080p, and seconds at 4K.
#[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
const SETTLED_DENOISED_PIXELS: u32 = 2560 * 1440;

/// The samples of Auto's larger pictures at rest, its scaler cleaning what they leave.
/// More of them come no closer to Full's picture.
#[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
const SETTLED_SAMPLING: pm_studio::gpu::AdaptiveConfig = pm_studio::gpu::AdaptiveConfig {
    min_samples: 32,
    max_samples: 64,
    relative_error: 0.02,
    absolute_error: 0.004,
    budget_ms: 0,
    fast_adaptive: false,
};

/// How a frame of a High export is traced. A pixel's own noise says when it has
/// enough, see [`Renderer::rays_per_level`], between these two.
#[cfg(feature = "oidn")]
fn high_sampling(q: &crate::extract::FinalQuality) -> pm_studio::gpu::AdaptiveConfig {
    pm_studio::gpu::AdaptiveConfig {
        min_samples: q.min_samples,
        max_samples: q.max_samples,
        relative_error: 0.,
        absolute_error: 0.,
        budget_ms: 0,
        fast_adaptive: false,
    }
}

/// Draw fresh paths on every video frame. The export history averages them,
/// where a repeated pattern would stay on screen.
#[cfg(feature = "oidn")]
fn frame_salt(salt: u32, ticks: i64) -> u32 {
    if std::env::var_os("STUDIO_FIXED_SALT").is_some() {
        return salt;
    }
    salt.wrapping_add((ticks / (pm_protocol::common::TICKS_PER_SECOND / 240).max(1)) as u32)
}

/// What every native trace sets on the renderer, whichever way it is driven.
#[cfg(feature = "oidn")]
fn configure_native(r: &mut Renderer, q: &crate::extract::FinalQuality, caustics: bool, video: bool, salt: u32) {
    r.live = false;
    r.sampling_policy = q.sampling;
    r.whole_paths = q.high;
    // No limit, until a still turns out to be of a room that needs one.
    (r.rays_mean, r.rays_free, r.one_if_held) = (0., 0., false);
    r.detail_samples = q.max_samples;
    r.caustics_enabled = caustics;
    r.set_precomputed_caustics(caustics);
    // Tells a video's frames, which measure where to aim at glowing meshes.
    r.watch_caustics = (video && !q.unhurried()).then_some(pm_studio::gpu::Cadence::Export);
    r.set_time_seed(salt);
}

/// How often a still is taken in High. Nine times, as for a video's frames, come
/// hardly closer to the truth: 4% on a phone, 2% on a chrome ball. Once is half
/// as close. Averaging takes out what the denoiser makes of few rays, but cannot
/// bring back fine texture that each lost to it: where a room asks for more rays
/// than it can have, and has pictures on its surfaces, one take gets them all.
///
/// In Fast, three take three times as long and come 2 to 30% closer, so one does.
#[cfg(feature = "oidn")]
const TAKES: usize = 3;
/// The least and the mean rays of a Fast still of a room lit by what its walls
/// pass on, and their bounces: with the usual ones such a room is too dark. See
/// [`Renderer::lit_by_bounces`].
#[cfg(feature = "oidn")]
const FAST_ROOM: (u32, f32, u32) = (8, 32., 16);

/// Take the same instant `takes` times, each with other rays, and average them
/// as [`Renderer::lay_over`] does a video's frames. `budget_ms` ends it early
/// where it is not 0.
#[cfg(feature = "oidn")]
fn take_film(
    r: &mut Renderer,
    takes: usize,
    budget_ms: u64,
    salt: u32,
    mut take: impl FnMut(&mut Renderer) -> Result<Vec<LayerTexture>, String>,
    bottom_up: bool,
) -> Result<Vec<LayerTexture>, String> {
    let mut start = std::time::Instant::now();
    r.export_temporal = true;
    r.centred = true;
    r.takes = takes as u32;
    let mut film = Vec::with_capacity(takes);
    let mut failed = None;
    while film.len() < takes {
        // As far apart as the frames of a 30 fps video are.
        r.set_time_seed(salt.wrapping_add(8 * film.len() as u32));
        match take(r) {
            Ok(layers) => film.push((layers, r.take_film_guide())),
            Err(error) => {
                failed = Some(error);
                break;
            }
        }
        // It was held to fewer rays than it asked for, and got those of all takes.
        if r.takes == 1 {
            break;
        }
        let spent = start.elapsed().as_millis() as u64;
        // Not another one that would end far past the limit. The first may have
        // had shaders to build, which says nothing about the next.
        let more = if film.len() == 1 { 0 } else { spent / (2 * (film.len() as u64 - 1)) };
        if budget_ms > 0 && spent + more > budget_ms {
            break;
        }
        if film.len() == 1 {
            start = std::time::Instant::now();
        }
    }
    r.centred = false;
    r.export_temporal = false;
    if let Some(error) = failed {
        r.takes = 1;
        return Err(error);
    }
    let middle = film.len() / 2;
    let layers = (0..film[middle].0.len()).map(|layer| {
        let picture = |at: usize| film.get(at).and_then(|(layers, guide)| Some((&layers[layer].texture, guide.as_ref()?)));
        let around: Vec<_> = (1..=middle).map(|k| [picture(middle - k), picture(middle + k)]).collect();
        let own = &film[middle].0[layer];
        let laid = around.split_first().zip(picture(middle)).and_then(|((beside, further), now)| r.lay_over(now, *beside, further, bottom_up));
        LayerTexture { layer: own.layer.clone(), texture: laid.unwrap_or_else(|| own.texture.clone()) }
    }).collect();
    r.takes = 1;
    Ok(layers)
}

fn final_trace_size(
    request: &SceneRequest,
    native: bool,
    prefer_native_video: bool,
    heavy_temporal: bool,
    half_size: bool,
) -> (u32, u32) {
    let (w, h) = (request.width, request.height);
    if w <= 960 || (native && (prefer_native_video || !heavy_temporal)) {
        (w, h)
    } else if half_size {
        (w.div_ceil(2), h.div_ceil(2))
    } else {
        ((w * 2).div_ceil(3), (h * 2).div_ceil(3))
    }
}

#[derive(Clone)]
struct GeometryIdentity {
    extracted: std::sync::Arc<Extracted>,
    // Strong references make pointer identity safe across immutable snapshots:
    // neither address reuse nor Arc::make_mut can hide a geometry edit.
    instances: Vec<crate::extract::MeshInstance>,
}
impl GeometryIdentity {
    fn same_layout(old: &Extracted, new: &Extracted) -> bool {
        // The streamed path can grow the light/world buffer independently
        // of mesh acceleration structures. The software path cannot.
        old.tlas_capacity == new.tlas_capacity
            && old.rt_joins == new.rt_joins
            && old.placement_order.len() == new.placement_order.len()
            && old.prepared.materials.len() == new.prepared.materials.len()
            && (old.sdata_len == new.sdata_len || new.rt_stream.is_some())
    }
    // Only used after checking mesh bindings and texture identity.
    fn only_map_controls_changed(&self, next: &Extracted) -> bool {
        let old = &self.extracted;
        if old.world_generation == next.world_generation
            || old.environment_generation != next.environment_generation
            || old.prepared.lights.len() != next.prepared.lights.len()
            || old.placement_order != next.placement_order
        {
            return false;
        }
        // Lights and all placement rows precede the world header.
        let end = next.prepared.lights.len() * 4 + next.placement_order.len() * 9;
        let a = &old.prepared;
        let b = &next.prepared;
        bytemuck::cast_slice::<_, u8>(&a.sdata[..end]) == bytemuck::cast_slice::<_, u8>(&b.sdata[..end])
            && bytemuck::cast_slice::<_, u8>(&a.materials) == bytemuck::cast_slice::<_, u8>(&b.materials)
            && bytemuck::cast_slice::<_, u8>(&a.nodes[..old.tlas_capacity])
                == bytemuck::cast_slice::<_, u8>(&b.nodes[..next.tlas_capacity])
    }

    fn matches(&self, input: &SceneInput) -> bool {
        use std::sync::Arc;
        self.instances.len() == input.instances.len()
            && self.extracted.accepts_placements(&input.instances)
            && self.instances.iter().zip(&input.instances).all(|(a,b)| {
                Arc::ptr_eq(&a.mesh,&b.mesh)
                    && match (&a.attributes,&b.attributes) {
                        (Some(a),Some(b)) => Arc::ptr_eq(a,b),
                        (None,None) => true,
                        _ => false,
                    }
                    && a.material == b.material
                    && a.material_palette == b.material_palette
            })
    }
}
// Keep the prepared buffers themselves instead of an additional serialized
// copy. Only replacement snapshots need a comparison; once uploaded buffers
// have been released on the retained snapshot, fall back to the exact 256-bit
// geometry digest and buffer counts.
fn same_geometry(a: &Extracted, b: &Extracted) -> bool {
    if !GeometryIdentity::same_layout(a, b)
        || a.position_count != b.position_count
        || a.triangle_count != b.triangle_count
        || a.blas_node_count != b.blas_node_count
    {
        return false;
    }
    // Equal packed triangles can still be partitioned into different BLASes.
    // Reusing the old ranges would move triangles with the wrong instance.
    let ranges = |g: &pm_studio::gpu::RtGeometry| (g.first_vertex, g.vertex_count);
    match (&a.prepared.instancing, &b.prepared.instancing) {
        (Some(x), Some(y)) if x.geometries.iter().map(ranges).eq(y.geometries.iter().map(ranges)) => {}
        (None, None) => {}
        _ => return false,
    }
    if !a.prepared.positions.is_empty() && !b.prepared.positions.is_empty() {
        return bytemuck::cast_slice::<_, u8>(&a.prepared.positions)
            == bytemuck::cast_slice::<_, u8>(&b.prepared.positions)
            && bytemuck::cast_slice::<_, u8>(&a.prepared.tris)
                == bytemuck::cast_slice::<_, u8>(&b.prepared.tris)
            && bytemuck::cast_slice::<_, u8>(&a.prepared.nodes[a.tlas_capacity..])
                == bytemuck::cast_slice::<_, u8>(&b.prepared.nodes[b.tlas_capacity..]);
    }
    // A scene updated in part has no digest of the whole.
    a.digest_ready && b.digest_ready && a.geometry_digest == b.geometry_digest
}
pub mod calibration;
#[cfg(feature = "oidn")]
mod exposure;
mod motion;
use pm_studio::strategy::{Features, Path};
#[cfg(feature = "oidn")]
thread_local! { static DENOISER: std::cell::RefCell<Option<crate::oidn::Denoiser>> = const { std::cell::RefCell::new(None) }; }

pub use pm_render::scene3d::provider::{Denoise, Tier};
pub use pm_render::scene3d::provider::SurfaceHit;

#[derive(Clone)]
pub struct LayerTexture {
    pub layer: String,
    /// Premultiplied display sRGB, in top-down row order. This is the source
    /// Studio SDR contract, before the compositor's working-space conversion.
    pub texture: wgpu::Texture,
}

/// Synchronous worker stage diagnostics, distinct from display presentation.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTimings {
    pub export_path: Option<Path>,
    pub reused_history: bool,
    pub prepare_ms: f64,
    pub total_ms: f64,
    pub pipeline: crate::gpu::PipelineTimings,
    #[cfg(feature = "oidn")]
    pub oidn: crate::oidn::FilterTimings,
    pub oidn_init_ms: f64,
    pub oidn_reused: bool,
}

pub struct RenderedScene {
    pub request: SceneRequest,
    pub layers: Vec<LayerTexture>,
    pub samples: u32,
    pub adapter: String,
    pub hardware_rt: bool,
    pub timings: FrameTimings,
    pub failures: Vec<pm_render::LayerFailure>,
}

#[derive(Clone, Copy)]
struct ShotCamera {
    illumination: motion::Illumination,
    non_camera_start: usize,
    eye: crate::math::Vec3,
    forward: crate::math::Vec3,
    up: crate::math::Vec3,
    radius: f32,
    tan_half_fov: f32,
    focus_blur_px: f32,
}

// For a fixed lens, refocusing moves the marginal ray by the difference
// of these projected radii at every depth, independent of scene bounds.
// Retain slow focus pulls and ignore subpixel noise in the focus distance.
fn focus_follows(a: f32, b: f32) -> bool {
    (a - b).abs() <= 2.0_f32.max(0.25 * a.abs().max(b.abs()))
}

// A moving light can invalidate the photon grid on every frame. Forecast
// only when entering playback. Once underway, normal placement updates
// can start a new capture as soon as the lighting is stable again.
#[cfg(any(test, all(feature = "metalfx", target_os = "macos")))]
fn starts_playback(prev_tier: Option<Tier>, prev: Option<&SceneRequest>, next: &SceneRequest) -> bool {
    prev_tier != Some(Tier::QualityPlayback)
        || prev.is_none_or(|p| p.composition != next.composition || p.revision != next.revision)
}

impl ShotCamera {
    fn same_scene(self, last: Self, old: &[u8], key: &[u8]) -> bool {
        match (old.get(last.non_camera_start..), key.get(self.non_camera_start..)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    // If a slow frame advances the playback clock past the usual history
    // limit, repeated warm-ups can keep us over budget indefinitely. Permit
    // only small forward camera moves over unchanged scene and lens data.
    fn can_bridge(self, last: Self, dt: i64, old: &[u8], key: &[u8]) -> bool {
        dt > 0 && dt <= pm_protocol::common::TICKS_PER_SECOND / 2
            && self.forward.dot(last.forward) >= 0.9998
            && self.up.dot(last.up) >= 0.9998
            && self.tan_half_fov == last.tan_half_fov
            && (self.focus_blur_px - last.focus_blur_px).abs() <= 0.5
            && (self.eye - last.eye).length() <= self.radius.min(last.radius) * 0.02
            && self.same_scene(last, old, key)
    }

    /// The furthest anything may move in one frame and still be motion.
    fn step_limit(&self, prev: &Self) -> f32 {
        self.radius.min(prev.radius) * 0.4
    }

    // A nearby timeline tick can still be a hard cut. Keep the export
    // motion limits and reject large changes in projected field of view.
    fn follows(self, prev: Self) -> bool {
        (self.eye - prev.eye).length() <= self.step_limit(&prev)
            && self.forward.dot(prev.forward) >= 0.94
            && self.up.dot(prev.up) >= 0.94
            && focus_follows(self.focus_blur_px, prev.focus_blur_px)
            && self.illumination.follows(prev.illumination)
            && motion::zoom_follows(self.tan_half_fov, prev.tan_half_fov)
    }
}

/// What a picture was asked for, apart from its tick and scene content.
#[derive(Clone, Debug, PartialEq)]
struct HeldView {
    composition: String,
    revision: u64,
    width: u32,
    height: u32,
    flip_y: bool,
    combined: bool,
    interactive_preview: bool,
    /// As authored, before a scene's own minimum is applied.
    quality: Option<crate::extract::FinalQuality>,
}

struct HeldFrame {
    // A hold may cross tiers without advancing the renderer's history.
    // Track the last served tick separately so a stationary Live request
    // can resume accumulation after a scrub.
    last_served_ticks: i64,
    view: HeldView,
    tier: Tier,
    key: Vec<u8>,
    layers: Vec<LayerTexture>,
    samples: u32,
    /// Playing frames of this picture so far, or [`STILL_FRAMES`] when it was
    /// finished on its own.
    gathered: u32,
    export_path: Option<Path>,
    preview_camera: Option<ShotCamera>,
}

/// A playing frame has one path a pixel, and the first ones after a cut or a
/// pause are blotchy, with stepped edges. When nothing moves, the picture is
/// held after this many: a hold that began earlier would keep showing that.
const STILL_FRAMES: u32 = 16;

impl HeldFrame {
    /// Playing frames already in the history of the picture asked for.
    fn gathered(&self, tier: Tier, view: &HeldView, key: &[u8]) -> u32 {
        let same = tier == self.tier && self.view == *view && self.key == key;
        if same { self.gathered } else { 0 }
    }
    fn try_reuse(&mut self, ticks: i64, tier: Tier, view: &HeldView, key: &[u8]) -> bool {
        if self.view != *view || self.key != key {
            return false;
        }
        let finished = self.gathered >= STILL_FRAMES;
        let reuse = match tier {
            Tier::QualityPlayback => finished,
            Tier::QualityLive => {
                self.last_served_ticks != ticks
                    && (finished || matches!(self.tier, Tier::Final { .. }))
            }
            _ => false,
        };
        if reuse {
            self.last_served_ticks = ticks;
        }
        reuse
    }
}

enum PrepareOutcome {
    Ready(Box<PreparedScene>),
    Held(RenderedScene),
}

struct PreparedScene {
    view: HeldView,
    gathered: u32,
    preview_shading_cut: bool,
    preview_camera: ShotCamera,
    quality: Option<crate::extract::FinalQuality>,
    strict_sampling: bool,
    sequence_export: bool,
    prefer_native_video: bool,
    live_quality: Option<crate::extract::FinalQuality>,
    denoise: Denoise,
    live_guided: bool,
    instant_export: bool,
    instant_cycles: bool,
    settled: bool,
    orthographic: bool,
    reset: bool,
    width: u32,
    height: u32,
    features: Features,
    /// Expensive to trace: dense geometry or a large light rig.
    heavy: bool,
    export: Option<motion::Export>,
    outputs: Vec<(String, u32, bool)>,
    combined_all: bool,
    separate_backdrop: bool,
    key: Vec<u8>,
    resource_start: usize,
    adaptive: crate::environment::AdaptiveSampling,
    layers: Vec<String>,
    failures: Vec<pm_render::LayerFailure>,
}

/// The compositor's Fast path, attached on the shared worker device.
/// A missing path returns an error; it never yields a blank "success".
pub trait FastRenderer: Send {
    fn render(
        &mut self,
        input: &SceneInput,
        request: &SceneRequest,
    ) -> Result<RenderedScene, String>;
    fn render_outputs(
        &mut self, input: &SceneInput, request: &SceneRequest, flip_y: bool,
        _auxiliary: &[crate::extract::AuxiliaryLayer],
    ) -> Result<RenderedScene, String> {
        if flip_y { self.render_bottom_up(input, request) } else { self.render(input, request) }
    }
    fn render_bottom_up(&mut self, input: &SceneInput, request: &SceneRequest) -> Result<RenderedScene, String> {
        self.render(input, request)
    }
}

/// Playing frames after which the scaler kept ready for the paused picture
/// goes: it holds as much memory as the one in use, and pausing builds it
/// again in about a tenth of a second.
const SPARE_FRAMES: u32 = 60;

/// Synchronous worker API. A native engine host must queue calls onto its
/// worker; UI callbacks must never invoke/join these operations.
#[derive(Default)]
pub struct StudioService {
    renderer: Option<Renderer>,
    pub(crate) synchronous_metalfx_init: bool,
    shared_device: Option<(wgpu::Device, wgpu::Queue)>,
    room: Option<std::sync::Arc<crate::allowed::Room>>,
    extractor: Extractor,
    fast: Option<Box<dyn FastRenderer>>,
    previous: Option<(SceneRequest, Vec<u8>)>,
    previous_tier: Option<Tier>,
    last_preview_camera: Option<ShotCamera>,
    /// Whether the last picture looked through the composition's camera.
    last_through_shot: Option<bool>,
    /// Playing frames until one may again take the time to begin a history.
    next_opening: u32,
    /// The picture is of a shot not reached yet: nobody waits for it.
    pub(crate) standing_by: bool,
    last_trace_size: Option<(u32, u32)>,
    held_frame: Option<HeldFrame>,
    /// Playing frames since the last still or gesture, for [`SPARE_FRAMES`].
    played: u32,
    geometry_identity: Option<GeometryIdentity>,
    photon_layer_worlds: Vec<Option<[f64; 16]>>,
    resource_start: usize,
    geometry_uploads: u64,
    /// Those of them that wrote every mesh anew.
    replaced: u64,
    scene_updates: u64,
    texture_uploads: u64,
    // Retain the uploaded images, rather than another flattened copy.
    // Sources can reuse these bytes without a second decoded-image cache.
    uploaded_maps: Option<crate::extract::TextureMaps>,
    last_instant_export: Option<motion::Export>,
    rt_extraction: Option<bool>,
    /// The next video frame is averaged with those on either side of it later.
    /// See [`Renderer::centred`].
    pub centred: bool,
    /// It has a frame on one side only, at a cut or where the video begins or
    /// ends, so it cannot be averaged. It traces the rays of three instead.
    pub alone: bool,
    /// The next frame is a picture of some of the layers, see [`LayersApart`].
    pub(crate) apart: Option<LayersApart>,
}

/// Something 2D lies between the 3D layers of a frame, or one has an effect of
/// its own: they cannot be one picture. An export then takes a whole one of
/// each instead of dividing one between them, in which the light behind an outline
/// is that of the layer in front.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LayersApart {
    /// Those in this picture.
    pub shown: Vec<String>,
    /// Those drawn over it later.
    pub above: Vec<String>,
}
impl LayersApart {
    /// What the renderer is to leave out, or `None` where this is no picture of
    /// its own.
    fn of(
        &self,
        outputs: &[(String, u32, bool)],
        objects: usize,
        scene: &crate::scene::Scene,
    ) -> Option<pm_studio::gpu::Apart> {
        let shown = |id: &String| self.shown.contains(id);
        // The floor's shadows and what glows in the air are nobody's.
        let shared = scene.shadow_catcher || !scene.world.volumes.is_empty() || scene.world.atmosphere.density > 0.;
        if shared
            || objects > pm_studio::gpu::Apart::LAYERS
            || outputs.iter().all(|(id, ..)| shown(id))
            || !outputs.iter().any(|(id, ..)| shown(id))
        {
            return None;
        }
        let mut apart = pm_studio::gpu::Apart {
            without_sky: !outputs.iter().any(|(id, _, sky)| *sky && shown(id)),
            ..Default::default()
        };
        for (id, layer, _) in outputs.iter().filter(|(id, layer, _)| !shown(id) && (*layer as usize) < objects) {
            let side = if self.above.contains(id) { &mut apart.above } else { &mut apart.below };
            *side |= 1 << layer;
        }
        // Its sky would hide what lies under it.
        (apart.without_sky || apart.below == 0).then_some(apart)
    }
}

impl StudioService {
    /// Wait for MetalFX initialization when comparing pixels across fresh
    /// sessions. The interim scaler can round differently on identical input.
    pub fn for_image_comparison() -> Self {
        Self { synchronous_metalfx_init: true, ..Self::default() }
    }

    /// A calibration's next cold pass must include a fresh photon bootstrap.
    /// Geometry and pipelines remain retained; ordinary renders reuse the map.
    pub fn reset_caustic_map(&mut self) {
        self.held_frame = None;
        if let Some(r) = &mut self.renderer {
            r.set_precomputed_caustics(false);
            r.set_precomputed_caustics(true);
        }
    }
    // Only sample the already presented view. No scene preparation, camera
    // change, rendering, or invalidation of the temporal history.
    pub(crate) fn focus_grid(&mut self, request: &SceneRequest) -> Option<pm_render::scene3d::provider::FocusGrid> {
        let (last, _) = self.previous.as_ref()?;
        if last.composition != request.composition || last.ticks != request.ticks
            || last.revision != request.revision || self.previous_tier == Some(Tier::Fast) {
            return None;
        }
        let longest = request.width.max(request.height).max(1) as f32;
        let side = |n| (96. * n as f32 / longest).round().clamp(1., 96.) as u32;
        let (width, height) = (side(request.width), side(request.height));
        let points = self.renderer.as_mut()?.focus_points(width, height);
        Some(pm_render::scene3d::provider::FocusGrid { width, height, points })
    }

    /// Let go of what only the next frame needs. The scene stays.
    pub(crate) fn rest(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            renderer.release_at_rest();
            self.last_trace_size = None;
        }
    }

    /// How many triangles the scene on the GPU has, and how often all of it was
    /// replaced.
    pub(crate) fn holds(&self) -> (usize, u64) {
        let triangles = self.geometry_identity.as_ref().map_or(0, |g| g.extracted.triangle_count);
        (triangles, self.replaced)
    }

    /// See [`pm_render::scene3d::provider::Backend::release_at_rest`].
    pub fn release_at_rest(&mut self) {
        self.rest();
        // Quick to make again, and hundreds of megabytes at 1080p.
        #[cfg(feature = "oidn")]
        DENOISER.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                *slot = None;
            }
        });
    }

    /// See [`pm_render::scene3d::provider::Backend::expect_motion`].
    pub fn expect_motion(&mut self, width: u32, height: u32, moving: bool) -> bool {
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if let (Some(renderer), Some(scene)) = (&mut self.renderer, &self.geometry_identity) {
            let dense = scene.extracted.triangle_count >= DENSE_TRIANGLES;
            let traced = interactive_size(width, height, dense, true);
            return renderer.expect_scaler(traced, (width, height), moving);
        }
        let _ = (width, height, moving);
        true
    }

    /// The scene waits for its turn, and its moving frames will have this size:
    /// playback may have changed it since the scene was made ready.
    pub(crate) fn expect_size(&mut self, width: u32, height: u32) {
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if let (Some(renderer), Some(scene)) = (&mut self.renderer, &self.geometry_identity) {
            let dense = scene.extracted.triangle_count >= DENSE_TRIANGLES;
            renderer.replace_scaler(interactive_size(width, height, dense, true), (width, height));
        }
        if self.last_size().is_some_and(|size| size != (width, height)) {
            // The first frame of a cut, not of a scene that changed its size
            // as it played: that one waits to gather a history of its own.
            self.previous_tier = None;
        }
        let _ = (width, height);
    }

    /// The size of the last picture.
    pub(crate) fn last_size(&self) -> Option<(u32, u32)> {
        self.previous.as_ref().map(|(request, _)| (request.width, request.height))
    }

    /// Top-left normalized composition coordinates, pinhole camera, world-space
    /// point/normal. Synchronizes the immutable scene without tracing a frame.
    pub fn pick_surface(&mut self, source: &dyn SceneSource, request: SceneRequest, tier: Tier, x:f32, y:f32) -> Result<Option<SurfaceHit>, String> {
        if !x.is_finite() || !y.is_finite() || !(0. ..=1.).contains(&x) || !(0. ..=1.).contains(&y) {
            return Err("Surface coordinates must be finite and in 0..=1".into());
        }
        // Picking still queries the same scene in Fast; this prepares geometry
        // for a single surface query and never renders/refines the preview.
        let tier = if tier == Tier::Fast { Tier::QualityLive } else { tier };
        let prepared = match self.prepare_scene(source, request.clone(), tier, None, None)? {
            PrepareOutcome::Ready(prepared) => prepared,
            PrepareOutcome::Held(_) => unreachable!("pick_surface never reuses held frames"),
        };
        if self.previous.as_ref().is_none_or(|(r,k)| *r != request || *k != prepared.key) || self.previous_tier != Some(tier) {
            // Querying another view must not let its GPU state masquerade as
            // the previous view's progressive accumulation on the next render.
            self.forget_frame();
        }
        let Some(hit) = self.renderer.as_mut().unwrap().pick_surface(x,y) else { return Ok(None) };
        let layer = prepared.layers.get(hit.layer as usize).ok_or("Surface pick returned an unknown layer")?.clone();
        Ok(Some(SurfaceHit { layer, instance: hit.instance, point:hit.point, normal:hit.normal }))
    }
    pub fn with_device(
        device: wgpu::Device,
        queue: wgpu::Queue,
        _width: u32,
        _height: u32,
    ) -> Result<Self, String> {
        // Defer creating the full path-tracing Renderer (its ~29 compute/RT
        // shader modules and accumulation buffers) until a Full/Live/Refine or
        // surface-pick call actually needs it. Interactive Fast preview only
        // needs the lightweight forward rasterizer.
        Ok(Self {
            shared_device: Some((device, queue)),
            ..Self::default()
        })
    }

    /// The device this renders on, also before its first frame.
    pub(crate) fn gpu(&self) -> Option<(wgpu::Device, wgpu::Queue)> {
        self.shared_device.clone().or_else(|| {
            self.renderer.as_ref().map(|r| (r.device().clone(), r.queue().clone()))
        })
    }

    /// Never wait for a scaler again, as after `synchronous_metalfx_init`.
    pub(crate) fn initialize_in_background(&mut self) {
        self.synchronous_metalfx_init = false;
        if let Some(renderer) = &mut self.renderer {
            renderer.synchronous_metalfx_init = false;
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            renderer.initialize_scalers_in_background();
        }
    }

    /// See [`crate::allowed`].
    /// `scene` is what the scene brings to the card, 0 before it is made.
    fn may_draw(&mut self, request: &SceneRequest, scene: u64) -> Result<(), String> {
        match self.gpu() {
            Some((device, _)) => crate::allowed::may_draw(&device, (request.width, request.height), scene, &mut self.room),
            None => Ok(()),
        }
    }

    fn ensure_renderer(&mut self, width: u32, height: u32) -> Result<&mut Renderer, String> {
        if self.renderer.is_none() {
            let mut renderer = if let Some((device, queue)) = &self.shared_device {
                let rt = device
                    .features()
                    .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
                    && std::env::var_os("STUDIO_NO_RT").is_none();
                Renderer::with_device(
                    device.clone(),
                    queue.clone(),
                    "shared engine device".into(),
                    rt,
                    width,
                    height,
                )?
            } else {
                Renderer::new(width, height)?
            };
            renderer.synchronous_metalfx_init = self.synchronous_metalfx_init;
            self.renderer = Some(renderer);
        }
        Ok(self.renderer.as_mut().unwrap())
    }

    #[cfg(feature = "oidn")]
    fn frames_worth(&self) -> u32 { if self.centred && self.alone { 3 } else { 1 } }

    #[cfg(feature = "oidn")]
    pub fn take_film_guide(&mut self) -> Option<pm_studio::gpu::FilmGuide> {
        self.renderer.as_mut()?.take_film_guide()
    }

    /// See [`Renderer::lay_over`].
    #[cfg(feature = "oidn")]
    pub fn lay_over(
        &mut self,
        now: (&wgpu::Texture, &pm_studio::gpu::FilmGuide),
        beside: [Option<(&wgpu::Texture, &pm_studio::gpu::FilmGuide)>; 2],
        further: &[[Option<(&wgpu::Texture, &pm_studio::gpu::FilmGuide)>; 2]],
        bottom_up: bool,
    ) -> Option<wgpu::Texture> {
        self.renderer.as_mut()?.lay_over(now, beside, further, bottom_up)
    }

    /// Precompile the lightweight Fast forward raster pipelines so the first
    /// 3D frame encountered during scrubbing or playback does not stall.
    pub fn prewarm_fast(&mut self) -> Result<(), String> {
        if self.fast.is_some() {
            return Ok(());
        }
        let (device, queue) = if let Some((device, queue)) = &self.shared_device {
            (device.clone(), queue.clone())
        } else if let Some(r) = &self.renderer {
            (r.device().clone(), r.queue().clone())
        } else {
            return Ok(());
        };
        self.fast_renderer(Box::new(crate::fast::Raster::new(device, queue)));
        Ok(())
    }

    pub fn fast_renderer(&mut self, fast: Box<dyn FastRenderer>) {
        self.fast = Some(fast);
    }

    pub fn render(
        &mut self,
        source: &dyn SceneSource,
        request: SceneRequest,
        tier: Tier,
    ) -> Result<RenderedScene, String> {
        self.render_oriented(source, request, tier, false, None)
    }

    /// Same transport in the compositor's bottom-up FBO row convention.
    pub fn render_bottom_up(
        &mut self,
        source: &dyn SceneSource,
        request: SceneRequest,
        tier: Tier,
    ) -> Result<RenderedScene, String> {
        self.render_oriented(source, request, tier, true, None)
    }

    /// Bottom-up render that coalesces all contiguous plain Studio layers into
    /// one texture with an empty layer id. Temporal rendering can also leave
    /// a separate world output when the group contains every model. Other
    /// partial groups fall back to individual masks.
    pub fn render_bottom_up_combined(
        &mut self,
        source: &dyn SceneSource,
        request: SceneRequest,
        tier: Tier,
        layers: &[&str],
    ) -> Result<RenderedScene, String> {
        let rendered = self.render_oriented(source, request, tier, true, Some(layers));
        #[cfg(feature = "yardstick")]
        let rendered = rendered.and_then(|mut frame| {
            let gpu = self.renderer.as_ref().ok_or("yardstick: no renderer")?;
            crate::yardstick::substitute(&mut frame, gpu.device(), gpu.queue(), true)?;
            Ok(frame)
        });
        rendered
    }

    fn prepare_scene(
        &mut self,
        source: &dyn SceneSource,
        request: SceneRequest,
        tier: Tier,
        hold_flip_y: Option<bool>,
        combined_layers: Option<&[&str]>,
    ) -> Result<PrepareOutcome, String> {
        if request.width == 0 || request.height == 0 {
            return Err("Studio output is empty".into());
        }
        self.may_draw(&request, 0)?;
        if !matches!(tier, Tier::QualityLive | Tier::QualityPlayback)
            && source.is_cancellable_preview()
            && source.preview_cancelled(&request)
        {
            return Err(pm_studio::SUPERSEDED.into());
        }
        self.played = if tier == Tier::QualityPlayback { self.played.saturating_add(1) } else { 0 };
        if self.played > SPARE_FRAMES
            && let Some(renderer) = &mut self.renderer
        {
            renderer.release_spare_scaler();
        }
        let mut quality = if matches!(tier, Tier::Final { .. }) {
            source
                .final_quality(&request)?
                .map(|q| q.validate())
                .transpose()?
        } else {
            None
        };
        let live_quality = if matches!(tier, Tier::QualityLive | Tier::QualityPlayback) {
            source.final_quality(&request)?
        } else {
            None
        };
        let effective_quality = quality.or(live_quality);
        // Auto's picture at rest: Full's, but nobody asked to wait for it, so
        // it always has a time limit. Above [`SETTLED_DENOISED_PIXELS`] Open
        // Image Denoise would hold input up for seconds. There it traces more
        // samples instead, a short piece at a time, and leaves little to clean.
        // Scenes an export upscales take no such denoiser: they are the
        // export's picture in both. Without the scaler that is every scene.
        let settled = SCALER && matches!(tier, Tier::Final { denoise: Denoise::Guided, .. })
            && quality.is_some_and(|q| q.denoise)
            && source.is_cancellable_preview();
        let denoise = match tier {
            Tier::Final { denoise, .. } => quality.map_or(denoise, |q| {
                if q.denoise {
                    if settled {Denoise::Guided}else{Denoise::Oidn}
                } else {
                    Denoise::None
                }
            }),
            _ => Denoise::Guided,
        };
        // A build without Open Image Denoise cleans these frames with the
        // engine's own guided filter (Quality preview already takes it below).
        // Not one that draws for another machine: the pictures would differ.
        #[cfg(not(feature = "oidn"))]
        let denoise = match denoise {
            Denoise::Oidn if !cfg!(target_os = "macos") => {
                return Err("3D needs Open Image Denoise, which this build has not".into());
            }
            Denoise::Oidn => Denoise::Guided,
            other => other,
        };
        if matches!(
            tier,
            Tier::Final { samples: 0, .. } | Tier::QualityRefine { samples: 0 }
        ) {
            return Err("Studio sample count must be positive".into());
        }
        let prepare_start = std::time::Instant::now();
        let mut input = if matches!(tier, Tier::QualityLive | Tier::QualityPlayback) {
            source.moving_scene(&request, self.geometry_identity.as_ref().map_or(&[], |held| &held.instances))?
        } else {
            source.scene(&request)?
        };
        #[cfg(feature = "yardstick")]
        crate::yardstick::write_if_requested(&input, &request)?;
        let geometry_ms = prepare_start.elapsed().as_secs_f64()*1000.;
        // A picture at rest is often overtaken while a large scene is made.
        // What was made is kept, so only the upload is put off.
        if !matches!(tier, Tier::QualityLive | Tier::QualityPlayback)
            && source.is_cancellable_preview()
            && source.preview_cancelled(&request)
        {
            return Err(pm_studio::SUPERSEDED.into());
        }
        let compile_start = std::time::Instant::now();
        let failures = source.layer_failures(&request)?;
        let auxiliary = source.auxiliary_layers(&request)?;
        let hw_rt = self.will_use_hardware_rt();
        let same_meshes = self.geometry_identity.as_ref().is_some_and(|old| old.matches(&input));
        let reused = same_meshes
            && self
                .geometry_identity
                .as_ref()
                .is_some_and(|old| self.extractor.same_shading(&input, &old.extracted));
        let mut extracted = if reused {
            let old = self.geometry_identity.as_mut().unwrap();
            if old.instances.iter().zip(&input.instances).any(|(a, b)| {
                a.world.0 != b.world.0 || a.layer != b.layer || a.primary_visible != b.primary_visible
            }) {
                let snapshot = std::sync::Arc::get_mut(&mut old.extracted)
                    .expect("prepared snapshot is owned by the synchronous worker");
                self.extractor.refit(&input, snapshot)?;
                old.instances.clone_from(&input.instances);
            }
            old.extracted.clone()
        } else if hw_rt {
            std::sync::Arc::new(self.extractor.extract_for_rt(&input)?)
        } else {
            std::sync::Arc::new(self.extractor.extract(&input)?)
        };
        validate_frame(&input, &extracted, reused)?;
        let maps = input.maps.as_ref().map_or(0, |m| m.layers.iter().map(|l| l.len() as u64).sum());
        self.may_draw(&request, crate::memory::scene(extracted.triangle_count, input.instances.len(), maps))?;
        let scene_bound = (extracted.bounds.1 - extracted.bounds.0)
            .length()
            .max(0.001)
            * 0.5;
        // Lighting and materials can animate within one revision. Compare
        // the previous upload before replacing it, skipping camera-only moves.
        let preview_shading_cut = !reused && matches!(tier, Tier::QualityLive | Tier::QualityPlayback)
            && self.geometry_identity.as_ref().is_some_and(|old| {
                motion::light_cut(
                    &old.extracted.prepared.lights,
                    &extracted.prepared.lights,
                    scene_bound,
                ) || motion::reflection_cut(
                    &old.extracted.prepared.materials,
                    &extracted.prepared.materials,
                    input.scene.exposure,
                )
            });
        let compile_ms = compile_start.elapsed().as_secs_f64()*1000.;
        let upload_start = std::time::Instant::now();
        // Orthographic reference views keep full pixel coverage and spatial
        // filtering. Everything else, including vertex-colored terrain, shares
        // the export shader and denoiser, so it keeps its exposure at rest.
        let live_guided = input.view.orthographic_span.is_some();
        let interactive_preview = source.is_interactive_preview();
        // Authored custom quality (including low-sample ranges like 18-20 spp,
        // noiseThreshold == 0, or high-sample custom stills) may use full-resolution
        // zero-copy Metal OIDN (`instant_cycles`), but must never silently
        // downgrade offline stills to fixed-budget MetalFX (`instant_export`)
        // — even for uncombined multi-layer outputs or when zero-copy OIDN init fails.
        // A video export may treat ordinary custom bounds as a budget.
        let strict_sampling =
            quality.is_some_and(|q| q.strict_custom() || (q.custom && !source.is_video_sequence()));
        // Paused interactive viewport previews stay on the fast, interruptible
        // MetalFX path so releasing orbit/scroll never tears down MetalFX,
        // compiles a `mode=3` RT pipeline, or stalls behind full-res OIDN.
        // Exports, captures, and MCP stills (`!interactive_preview`) keep full
        // native zero-copy Metal OIDN.
        #[cfg(feature = "oidn")]
        let mut instant_cycles = matches!(tier, Tier::Final { .. })
            && !interactive_preview
            && (denoise == Denoise::Oidn || settled)
            && quality.is_some_and(|q| q.denoise && q.half_resolution_guides)
            && input.view.orthographic_span.is_none()
            && request.width >= 128
            && request.height >= 72
            && std::env::var_os("STUDIO_FORCE_OIDN").is_none();
        #[cfg(not(feature = "oidn"))]
        let instant_cycles = false;
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        let mut instant_export = matches!(tier, Tier::Final { .. })
            && quality.is_some_and(|q| q.denoise && q.half_resolution_guides)
            && (!strict_sampling || interactive_preview || settled)
            && input.view.orthographic_span.is_none()
            && request.width >= 128
            && request.height >= 72
            && std::env::var_os("STUDIO_NO_METALFX").is_none()
            && std::env::var_os("STUDIO_FORCE_OIDN").is_none();
        #[cfg(not(all(feature = "metalfx", target_os = "macos")))]
        let instant_export = false;
        // Camera/instance motion retains immutable geometry. On a new identity,
        // compare all geometry bytes once, preserving reuse even for a caller
        // that replaces an Arc with byte-identical data. Dynamic resources are
        // still compared exactly every frame, independently of revision IDs.
        let patch = self.geometry_identity.as_ref()
            .filter(|old| !same_meshes && self.geometry_uploads != 0
                && GeometryIdentity::same_layout(&old.extracted, &extracted))
            .and_then(|old| extracted.patch_of(&old.extracted));
        // Something came or went. An export starts again from the scene alone.
        let mut kept = self.geometry_identity.as_ref()
            .filter(|_| !same_meshes && patch.is_none() && self.geometry_uploads != 0
                && matches!(tier, Tier::QualityLive | Tier::QualityPlayback))
            .and_then(|old| extracted.kept_from(&old.extracted));
        if self.geometry_identity.as_ref().is_some_and(|old| old.extracted.digest_ready)
            && !same_meshes
            && patch.is_none()
            && kept.is_none()
            && let Some(owned) = std::sync::Arc::get_mut(&mut extracted)
        {
            owned.ensure_rt_digest();
        }
        let geometry_changed = self.geometry_identity.as_ref().is_none_or(|old| {
            if same_meshes {
                !GeometryIdentity::same_layout(&old.extracted, &extracted)
            } else if let Some(dirty) = &patch {
                !dirty.is_empty()
            } else {
                kept.is_some() || !same_geometry(&old.extracted, &extracted)
            }
        });
        if !reused
            && (same_meshes || patch.is_some())
            && !geometry_changed
            && let Some(old) = &self.geometry_identity
            && let Some(owned) = std::sync::Arc::get_mut(&mut extracted)
            && !owned.digest_ready
        {
            owned.geometry_digest = old.extracted.geometry_digest;
            owned.digest_ready = old.extracted.digest_ready;
        }
        let epoch = self.geometry_uploads + u64::from(geometry_changed);
        let textures_changed = self.texture_uploads == 0 || self.uploaded_maps != input.maps;
        let (screen_changed, coverage_changed) = if !reused && !textures_changed
            && matches!(tier, Tier::QualityLive | Tier::QualityPlayback)
            && let (Some(old), Some(maps), Some(renderer)) =
                (&self.geometry_identity, &input.maps, &self.renderer)
        {
            let before = &old.extracted.prepared.materials;
            let after = &extracted.prepared.materials;
            (
                motion::screen_changed(before, after, maps, input.scene.exposure),
                renderer.coverage_binding_changed(before, after),
            )
        } else {
            (false, false)
        };
        let texture_epoch = self.texture_uploads + u64::from(textures_changed);
        let mut outputs: Vec<_> = extracted
            .layers
            .iter()
            .enumerate()
            .map(|(index, id)| (id.clone(), index as u32, false))
            .collect();
        let mut auxiliary_ids = std::collections::HashSet::new();
        for layer in &auxiliary {
            if layer.id.is_empty() || !auxiliary_ids.insert(layer.id.clone()) {
                return Err("Duplicate or empty Studio output layer".into());
            }
            // An empty procedural layer still owes the compositor a transparent
            // answer. When it has geometry, its ordinary mask already owns it.
            if let Some(output)=outputs.iter_mut().find(|(id,_,_)|*id==layer.id){output.2|=layer.include_void;continue;}
            outputs.push((layer.id.clone(), extracted.layers.len() as u32, layer.include_void));
        }
        if outputs.iter().filter(|(_,_,void)|*void).count()>1{return Err("Studio backdrop has multiple output owners".into());}
        let apart = self.apart.as_ref()
            .filter(|_| instant_cycles && !strict_sampling && failures.is_empty()
                && quality.is_some_and(|q| q.high || source.is_video_sequence()))
            // The models and what is behind them come out of one picture.
            .filter(|_| outputs.len() != 2 || outputs[1].1 as usize != extracted.layers.len())
            .and_then(|apart| {
                let parts = apart.of(&outputs, extracted.layers.len(), &input.scene)?;
                outputs.retain(|(id, ..)| apart.shown.contains(id));
                Some(parts)
            });
        if apart.is_some_and(|apart| apart.without_sky) {
            input.view.backdrop_opaque = Some(false);
        }
        let (key, resource_start, stable) = content(&input, &extracted, epoch, texture_epoch, &auxiliary, apart);
        let combined_all = combined_layers.is_some_and(|l| covers_all_outputs(l, &outputs));
        // Adjustment layers may sit between a contiguous stack of models and
        // the world. Only combine the models when the remaining output has
        // no geometry. Keep the authored owner of the background.
        let separate_backdrop = failures.is_empty() && combined_layers.is_some_and(|layers| {
            can_group_geometry(layers, &outputs, extracted.layers.len())
        });
        let view = HeldView {
            composition: request.composition.clone(),
            revision: request.revision,
            width: request.width,
            height: request.height,
            flip_y: hold_flip_y.unwrap_or(false),
            combined: combined_all,
            interactive_preview,
            quality: effective_quality,
        };
        if hold_flip_y.is_some()
            && failures.is_empty()
            && !geometry_changed
            && !textures_changed
            && let Some(r) = self.renderer.as_ref()
            && let Some(held) = self.held_frame.as_mut()
            && has_separate_backdrop(&held.layers) == separate_backdrop
            && held.try_reuse(request.ticks, tier, &view, &key)
        {
            let layers = held.layers.clone();
            let samples = held.samples;
            let export_path = held.export_path;
            let same_tier = held.tier == tier;
            let preview_camera = held.preview_camera;
            let adapter = r.adapter.clone();
            let hardware_rt = r.uses_hardware_rt();
            if same_tier {
                self.resource_start = resource_start;
                self.previous = Some((request.clone(), key));
                self.previous_tier = Some(tier);
                self.last_preview_camera = preview_camera;
            }
            let elapsed = prepare_start.elapsed().as_secs_f64() * 1000.;
            if std::env::var_os("STUDIO_TIMINGS").is_some() {
                eprintln!(
                    "STUDIO_PREPARE_TIMING ticks={} geometry_ms={geometry_ms:.3} scene_compile_ms={compile_ms:.3} resource_upload_ms=0.000 texture_upload_ms=0.000 positions={} triangles={} geometry_changed=false textures_changed=false held=true",
                    request.ticks, extracted.position_count, extracted.triangle_count
                );
            }
            return Ok(PrepareOutcome::Held(RenderedScene {
                request,
                layers,
                samples,
                adapter,
                hardware_rt,
                timings: FrameTimings {
                    export_path,
                    reused_history: true,
                    prepare_ms: elapsed,
                    total_ms: elapsed,
                    ..Default::default()
                },
                failures,
            }));
        }
        // Release the previous frame before allocating the next output.
        let gathered = self.held_frame.take().map_or(0, |held| held.gathered(tier, &view, &key));
        let mut reset = self
            .previous
            .as_ref()
            .is_none_or(|(r, k)| r != &request || *k != key)
            || !matches!(self.previous_tier, Some(Tier::QualityRefine { .. }))
            || !matches!(tier, Tier::QualityRefine { .. });
        let features = Features::inspect(&input.scene, &extracted.prepared);
        let heavy = features.many_lights || extracted.triangle_count >= DENSE_TRIANGLES;
        #[cfg(feature = "oidn")]
        if instant_cycles && !combined_all && outputs.len() != 1 {
            // A video frame can also hand over its background separately,
            // e.g. when text or an adjustment layer sits between it and the
            // models. How many lights or triangles there are makes no
            // difference: the temporal path is smaller than the frame and drags
            // reflections behind a turning model. An adaptive frame has no void
            // mask to split it by.
            instant_cycles = source.is_video_sequence()
                && !strict_sampling
                && failures.is_empty()
                && owns_only_background(&outputs, extracted.layers.len())
                && (separate_backdrop || outputs.len() == 2);
        }
        if let Some(q) = &mut quality {
            if !strict_sampling && !q.high && q.denoise && q.half_resolution_guides {
                q.min_samples = features.floor(q.min_samples, q.max_samples);
            }
        }
        let path = features.choose(
            instant_cycles,
            instant_export,
            // A still is taken as a video's frames are, unless exact sampling is asked for.
            (source.is_video_sequence() || source.is_glance() || !strict_sampling) && quality.is_some_and(|q| !q.strict_custom()),
        );
        #[cfg(feature = "oidn")]
        {
            instant_cycles &= path == Path::Native;
        }
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        {
            instant_export &= path != Path::Adaptive;
        }
        #[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
        let settled = settled && path != Path::Temporal;
        #[cfg(not(all(feature = "oidn", feature = "metalfx", target_os = "macos")))]
        let settled = false;
        #[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
        if settled {
            instant_export = false;
            instant_cycles &= request.width * request.height <= SETTLED_DENOISED_PIXELS;
        }
        let c = input.scene.camera;
        let (f_cam, right_cam, up_cam) = input
            .view
            .basis
            .map_or_else(|| c.basis(), |b| (b[0], b[1], b[2]));
        let radius = c.aperture_radius(input.scene.meters_per_unit);
        let focus = c.focus.map_or_else(
            || (c.target - c.position).length(),
            |p| (p - c.position).dot(f_cam),
        );
        let tan_half_fov = (0.5 * c.fov.to_radians()).tan();
        let focus_blur_px = if radius > 0. && input.view.orthographic_span.is_none() {
            radius * request.height as f32 * input.view.iris[3].max(1.)
                / (2. * tan_half_fov * focus.max(1e-6))
        } else {
            0.
        };
        // Detect multi-frame video exports explicitly from Frame 0 (via
        // source.is_video_sequence()) so Frame 0 uses the exact same pipeline as
        // Frames 1+, or via consecutive advancing ticks on non-preview sweeps.
        // Paused Full Quality viewer frames (cancellable_preview) and explicit
        // custom high-sample stills never enter video-sequence mode.
        let sequence_export = matches!(tier, Tier::Final { .. })
            && !source.is_cancellable_preview()
            && !strict_sampling
            && (source.is_video_sequence()
                || (self.previous_tier == Some(tier)
                    && self.previous.as_ref().is_some_and(|(prev, _)| next_video_frame(prev, &request))));
        // Native video uses the requested size even when a heavy scene
        // could use MetalFX. A temporary downscale here would discard
        // the denoiser bindings and history just before the native pass.
        let prefer_native_video = sequence_export && std::env::var_os("STUDIO_VIDEO_METALFX").is_none();
        let heavy_temporal_candidate = instant_export
            && heavy
            && focus_blur_px <= SHALLOW_BLUR_PX
            && combined_all
            && outputs.len() > 1
            && quality.is_some_and(|q| !q.unhurried())
            && features.motion_safe()
            && self.last_instant_export.is_some();
        let (mut width, mut height) = match tier {
            Tier::QualityLive | Tier::QualityPlayback if input.view.orthographic_span.is_none() => {
                let dense = extracted.triangle_count >= DENSE_TRIANGLES;
                let reconstruct = !live_guided && SCALER;
                interactive_size(request.width, request.height, dense, reconstruct)
            }
            Tier::Final { .. } if instant_export => final_trace_size(
                &request,
                instant_cycles,
                prefer_native_video,
                heavy_temporal_candidate,
                interactive_preview && extracted.triangle_count >= DENSE_TRIANGLES,
            ),
            _ => (request.width, request.height),
        };
        let renderer = self.ensure_renderer(width, height)?;
        if matches!(tier, Tier::QualityLive | Tier::QualityPlayback) && !live_guided && !renderer.metalfx_enabled {
            (width, height) = interactive_size(request.width, request.height, false, false);
        }
        // Resolve device fallbacks before resizing. Even a temporary size
        // change drops the buffers that carry history between video frames.
        #[cfg(all(feature = "oidn", not(target_os = "macos")))]
        if instant_cycles {
            renderer.ensure_zero_copy_oidn()?;
        }
        #[cfg(all(feature = "oidn", target_os = "macos"))]
        if instant_cycles && !renderer.has_zero_copy_oidn() {
            instant_cycles = false;
            if instant_export && request.width > 960 {
                width = (request.width * 2).div_ceil(3);
                height = (request.height * 2).div_ceil(3);
            }
        }
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if instant_export && !instant_cycles && !renderer.metalfx_enabled {
            instant_export = false;
            width = request.width;
            height = request.height;
        }
        reset |= renderer.resize(width, height)?;
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!(
                "STUDIO_ROUTE path={path:?} instant_cycles={instant_cycles} instant_export={instant_export} \
                 size={width}x{height} features={features:?} quality={quality:?}"
            );
        }
        let r = self.renderer.as_mut().unwrap();
        r.set_timeline_cap_hints(source.timeline_cap_hints(&request));
        // Pictures made for comparing wait for the pipelines that are theirs.
        r.moving = matches!(tier, Tier::QualityLive | Tier::QualityPlayback) && !self.synchronous_metalfx_init;
        // Always sync photon-path replay policy for the current tier; skipping
        // this when geometry/scene is unchanged leaks `true` from Tier::Final
        // into QualityPlayback and triggers a full 16M-photon capture stall.
        r.reuse_photon_paths = matches!(tier, Tier::Final { .. })
            || crate::gpu::photon_replay_in_previews();
        let limit = u64::from(r.device().limits().max_storage_buffer_binding_size);
        for size in [
            extracted.position_count * std::mem::size_of::<[f32; 4]>(),
            extracted.triangle_count * std::mem::size_of::<crate::scene::GpuTri>(),
            (extracted.tlas_capacity + extracted.blas_node_count) * std::mem::size_of::<crate::bvh::WideNode>(),
            extracted.prepared.materials.len() * std::mem::size_of::<crate::scene::GpuMaterial>(),
            extracted.sdata_len * std::mem::size_of::<[f32; 4]>(),
        ] {
            if size as u64 > limit {
                return Err("Studio scene exceeds the device storage-buffer limit".into());
            }
        }
        let changed = self
            .previous
            .as_ref()
            .is_none_or(|(_, old)| old.get(self.resource_start..) != Some(&key[resource_start..]));
        // An editor drag can move an object arbitrarily far at a fixed playhead.
        // The water, shadows and newly exposed surfaces have no motion vectors
        // for the removed reflection. Keep camera-only and animation history.
        let edited_at_playhead = matches!(tier, Tier::QualityLive | Tier::QualityPlayback)
            && (changed || geometry_changed || textures_changed)
            && self.previous.as_ref().is_some_and(|(prev, _)| prev.ticks == request.ticks);
        if edited_at_playhead || screen_changed {
            r.invalidate_history();
        }
        let texture_start = std::time::Instant::now();
        if textures_changed {
            if let Some(maps) = &input.maps {
                if let Some(old) = self.uploaded_maps.as_ref()
                    .filter(|old| self.texture_uploads != 0 && old.same_layout(maps))
                {
                    for (index, layer) in maps.layers.iter().enumerate() {
                        if !old.same_layer(maps, index) {
                            r.update_map(layer, maps.width, maps.height, index as u32);
                        }
                    }
                } else {
                    let layers: Vec<&[u8]> = maps.layers.iter().map(|m| m.as_slice()).collect();
                    r.set_maps_layers(&layers, maps.width, maps.height);
                }
            } else {
                r.set_screen(&[0; 4], 1, 1);
            }
            self.texture_uploads += 1;
            self.uploaded_maps = input.maps.clone();
        }
        let texture_ms = texture_start.elapsed().as_secs_f64() * 1000.;
        let mut streamed_digest: Option<[u64; 4]> = None;
        // Leave acceleration structures and analytic caustics alone when
        // only the map controls change. Camera and view are set below.
        let map_updated = changed && !geometry_changed && !textures_changed && same_meshes
            && extracted.rt_stream.is_some()
            && input.scene.world.hdri.as_ref().zip(self.geometry_identity.as_ref())
                .is_some_and(|(map, old)| {
                    old.only_map_controls_changed(&extracted)
                        && r.refresh_streamed_map_controls(
                            map.packed_controls(),
                            old.extracted.world_generation,
                            extracted.world_generation,
                        )
                });
        if (changed || geometry_changed) && !map_updated {
            // Compare against the previous upload, even across a run of frames
            // in which motion was too small to change a GPU transform.
            let worlds = if hw_rt && crate::gpu::photon_replay_enabled() && r.reuse_photon_paths {
                source.layer_motion_hints(&request, &extracted.layers)
            } else {
                Vec::new()
            };
            let prior = std::mem::replace(&mut self.photon_layer_worlds, worlds);
            let moving: Vec<_> = self.photon_layer_worlds.iter().zip(&prior)
                .map(|(a, b)| matches!((a, b), (Some(x), Some(y)) if x != y))
                .collect();
            if reused && !geometry_changed {
                r.update_placements_with_motion_hints(
                    &input.scene, &extracted.prepared, &extracted.photon_bounds, &moving,
                );
            } else if let Some(stream) = &extracted.rt_stream {
                let instancing = extracted.prepared.instancing.as_ref().unwrap();
                let resident = r.uploaded_world_generation();
                if !geometry_changed
                    && resident != Some(extracted.world_generation)
                    && let Some(old) = self.geometry_identity.as_ref().map(|g| &g.extracted)
                    && old.environment_generation == extracted.environment_generation
                    && old.prepared.instancing.as_ref().is_some_and(|i| {
                        i.placements.len() == instancing.placements.len()
                    })
                {
                    r.refresh_streamed_light_table(
                        &extracted.prepared,
                        extracted.sdata_len,
                        old.world_generation,
                        extracted.world_generation,
                    );
                }
                // Meshes that kept their places are written over the old ones.
                let replaced = geometry_changed && patch.is_none();
                if let Some(dirty) = patch.as_ref().filter(|dirty| !dirty.is_empty()) {
                    // An export's history has always started again here. While
                    // playing, it is what keeps everything else free of grain.
                    let keep_history = matches!(tier, Tier::QualityLive | Tier::QualityPlayback);
                    r.patch_geometry(&instancing.geometries, dirty, keep_history, |tri_start, out_pos, out_tris| {
                        stream.fill_range(tri_start, out_pos, out_tris, None)
                    });
                }
                let need_world = r.uploaded_world_generation() != Some(extracted.world_generation)
                    || (replaced && !r.holds_world(
                        extracted.world_generation, extracted.prepared.lights.len(), instancing.placements.len()));
                let world_upload = if need_world {
                    Some(
                        self.extractor
                            .world_upload(&input.scene.world, &extracted.prepared.lights),
                    )
                } else {
                    None
                };
                let prewarm_metalfx = if r.metalfx_enabled {
                    if instant_export && !instant_cycles {
                        Some((request.width, request.height, 2u32))
                    } else if matches!(tier, Tier::QualityLive | Tier::QualityPlayback) && !live_guided {
                        let live_prod = request.width <= width.saturating_mul(3)
                            && request.height <= height.saturating_mul(3)
                            && live_quality
                                .is_some_and(|q| q.denoise && q.half_resolution_guides);
                        Some((request.width, request.height, if live_prod { 2u32 } else { 1u32 }))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let world_start = extracted.prepared.lights.len() * 4 + instancing.placements.len() * 9;
                // Moving lamps leave the light paths of every other lamp intact.
                // The fog and map header must match too. It follows the light
                // and placement rows, which have already kept their counts.
                if !geometry_changed
                    && !textures_changed
                    && let Some(old) = self.geometry_identity.as_ref().map(|g| &g.extracted)
                    && bytemuck::cast_slice::<_, u8>(&old.prepared.materials)
                        == bytemuck::cast_slice::<_, u8>(&extracted.prepared.materials)
                    && old.environment_generation == extracted.environment_generation
                    && old.prepared.lights.len() == extracted.prepared.lights.len()
                    && old.prepared.sdata.get(world_start..) == extracted.prepared.sdata.get(world_start..)
                {
                    let lights = motion::changed_lights(&old.prepared.lights, &extracted.prepared.lights);
                    r.expect_light_motion(&extracted.photon_bounds, moving, lights);
                }
                // Not all of it passes by here when some is kept.
                let compute_digest = !extracted.digest_ready && kept.is_none();
                if let Some(kept) = kept.take() {
                    r.keep_meshes(kept);
                }
                let whole = r.whole_uploads;
                let mut acc = [0u64; 4];
                let mut streamed_any = false;
                let mat_counts = stream.material_tri_counts(extracted.prepared.materials.len());
                // Select the same caustic variant during upload as the pending trace
                // so warm_grid, paused heavy preview, orbit and playback share one
                // compiled RT pipeline with zero redundant recompile stall on open.
                let skip_caustics = matches!(tier, Tier::QualityLive | Tier::QualityPlayback)
                    || (interactive_preview && heavy);
                r.caustics_enabled = !skip_caustics && effective_quality.is_none_or(|q| q.caustics);
                r.set_instanced_scene_streamed(
                    &input.scene,
                    &extracted.prepared,
                    &instancing.geometries,
                    &instancing.placements,
                    instancing.top_nodes,
                    replaced,
                    extracted.triangle_count,
                    extracted.position_count,
                    world_upload,
                    extracted.world_generation,
                    prewarm_metalfx,
                    Some(mat_counts),
                    |tri_start, out_pos, out_tris| {
                        streamed_any = true;
                        stream.fill_range(
                            tri_start,
                            out_pos,
                            out_tris,
                            compute_digest.then_some(&mut acc),
                        )
                    },
                );
                self.replaced += u64::from(r.whole_uploads != whole);
                if compute_digest && streamed_any {
                    streamed_digest = Some(acc);
                }
                if need_world {
                    self.extractor.release_world_pack();
                }
            } else {
                let instancing = extracted.prepared.instancing.as_ref().unwrap();
                r.set_instanced_scene(
                    &input.scene,
                    &extracted.prepared,
                    &instancing.geometries,
                    &instancing.placements,
                    instancing.top_nodes,
                    geometry_changed,
                );
                self.replaced += u64::from(geometry_changed);
            }
            self.geometry_uploads += u64::from(geometry_changed);
        }
        self.scene_updates += u64::from(changed || geometry_changed);
        if !reused {
            // Release immutable CPU copies of positions, tris, BLAS nodes, and
            // world trailer now that they are resident on the GPU; retain TLAS
            // prefix, materials, dynamic sdata + 6-row world header, counts,
            // and the 256-bit geometry digest.
            if let Some(owned) = std::sync::Arc::get_mut(&mut extracted) {
                if let Some(digest) = streamed_digest {
                    owned.geometry_digest = digest;
                    owned.digest_ready = true;
                }
                owned.release_uploaded_geometry();
            }
            self.geometry_identity = Some(GeometryIdentity {
                extracted: extracted.clone(), instances: input.instances.clone(),
            });
        }
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!("STUDIO_PREPARE_TIMING ticks={} geometry_ms={geometry_ms:.3} scene_compile_ms={compile_ms:.3} resource_upload_ms={:.3} texture_upload_ms={texture_ms:.3} positions={} triangles={} geometry_changed={geometry_changed} textures_changed={textures_changed}", request.ticks, upload_start.elapsed().as_secs_f64()*1000., extracted.position_count, extracted.triangle_count);
        }
        if reset {
            r.set_camera(&input.scene);
            // Ordinary native layers leave uncovered/alpha-tested samples for
            // the compositor. Product sets retain their authored opaque void.
            r.set_void(
                input.view.backdrop_opaque.unwrap_or(input.scene.shadow_catcher)
                    .then(||input.scene.backdrop.to_array()),
            );
            let tan = input.view.orthographic_span.unwrap_or(tan_half_fov);
            let center = (extracted.bounds.0 + extracted.bounds.1) * 0.5;
            let bound = scene_bound;
            let ground = input.view.ground.unwrap_or(input.scene.environment.1);
            r.set_view(
                [
                    c.position.to4(radius),
                    f_cam.to4(focus),
                    right_cam.to4(tan * width as f32 / height as f32),
                    up_cam.to4(tan),
                ],
                ground.to4(input.view.floor_y),
                input.view.shadows,
                center.to4(bound),
            );
            // set_camera already resets ambient and projection. Redundant
            // setters invalidate the indirect-light reservoirs every frame.
            if input.view.ambient != crate::math::Vec3::ZERO {
                r.set_ambient(input.view.ambient.to_array());
            }
            r.set_iris(input.view.iris);
            r.set_apart(apart.unwrap_or_default());
            if input.view.orthographic_span.is_some() {
                r.set_projection(true);
            }
            if let Some([near, far]) = input.view.clip_planes {
                r.set_clip_planes(Some(near), Some(far));
            }
        }
        // Only a moving picture is too coarse for lettering.
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        {
            let moves = matches!(tier, Tier::QualityLive | Tier::QualityPlayback)
                && r.metalfx_enabled
                && !live_guided;
            let wait = self.standing_by || self.synchronous_metalfx_init;
            r.lift_ink(moves.then_some((request.width, request.height)), wait);
            r.sharpen_outlines(moves, wait);
        }
        let camera = ShotCamera {
            illumination: motion::Illumination::from_input(&input, extracted.environment_generation),
            non_camera_start: stable.start,
            eye: c.position,
            forward: f_cam,
            up: up_cam,
            radius: scene_bound,
            tan_half_fov,
            focus_blur_px,
        };
        Ok(PrepareOutcome::Ready(Box::new(PreparedScene {
            view,
            gathered,
            preview_shading_cut: preview_shading_cut || coverage_changed || edited_at_playhead,
            preview_camera: camera,
            quality,
            strict_sampling,
            sequence_export,
            prefer_native_video,
            live_quality,
            denoise,
            settled,
            live_guided,
            instant_export,
            instant_cycles,
            reset,
            width,
            height,
            features,
            heavy,
            export: match (quality, tier) {
                (Some(q), Tier::Final { samples, .. }) if instant_export || instant_cycles => {
                    Some(motion::Export {
                        motion: motion::Motion {
                            stable,
                            camera,
                            lights: extracted.prepared.lights.clone(),
                            materials: extracted.prepared.materials.clone(),
                            exposure: input.scene.exposure,
                            focus: (c.f_stop > 0.).then_some(focus),
                            transforms: extracted
                                .prepared
                                .instancing
                                .as_ref()
                                .unwrap()
                                .placements
                                .iter()
                                .map(|p| p.transform)
                                .collect(),
                        },
                        quality: q,
                        samples,
                        flip: false,
                        temporal: false,
                        animated_lighting: false,
                        step: None,
                        held: None,
                    })
                }
                _ => None,
            },
            outputs,
            combined_all,
            separate_backdrop,
            key,
            resource_start,
            orthographic: input.view.orthographic_span.is_some(),
            adaptive: input.scene.world.adaptive,
            layers: extracted.layers.clone(),
            failures,
        })))
    }

    fn render_oriented(
        &mut self,
        source: &dyn SceneSource,
        request: SceneRequest,
        tier: Tier,
        flip_y: bool,
        combined_layers: Option<&[&str]>,
    ) -> Result<RenderedScene, String> {
        let rendered = self.render_prepared(source, request, tier, flip_y, combined_layers);
        if rendered.is_err() {
            // A frame given up partway may have left its own scene on the
            // GPU. The next one must not take it for the last one finished.
            self.forget_frame();
        }
        rendered
    }

    /// Nothing drawn before is a starting point for the next frame.
    fn forget_frame(&mut self) {
        self.previous = None;
        self.last_instant_export = None;
        self.last_preview_camera = None;
        self.last_trace_size = None;
        self.held_frame = None;
        self.previous_tier = None;
    }

    fn render_prepared(
        &mut self,
        source: &dyn SceneSource,
        request: SceneRequest,
        tier: Tier,
        flip_y: bool,
        combined_layers: Option<&[&str]>,
    ) -> Result<RenderedScene, String> {
        let frame_start = std::time::Instant::now();
        let mut timings = FrameTimings::default();
        if request.width == 0 || request.height == 0 {return Err("Studio output is empty".into())}
        if tier == Tier::Fast {
            self.may_draw(&request, 0)?;
            self.last_instant_export = None;
            self.last_preview_camera = None;
            self.last_trace_size = None;
            self.held_frame = None;
            let input = source.scene(&request)?;
            // Lazily attach on every construction path, keeping Full-only
            // workers free of raster pipelines and Fast-only viewers free of
            // path-tracing shaders and accumulation buffers.
            if self.fast.is_none() {
                let (device, queue) = if let Some((device, queue)) = &self.shared_device {
                    (device.clone(), queue.clone())
                } else {
                    let r = self.ensure_renderer(request.width, request.height)?;
                    (r.device().clone(), r.queue().clone())
                };
                self.fast_renderer(Box::new(crate::fast::Raster::new(device, queue)));
            }
            let fast = self.fast.as_mut().unwrap();
            let mut rendered = fast.render_outputs(&input, &request, flip_y, &source.auxiliary_layers(&request)?)?;
            rendered.failures = source.layer_failures(&request)?;
            return Ok(rendered);
        }
        let prepared = match self.prepare_scene(source, request.clone(), tier, Some(flip_y), combined_layers)? {
            PrepareOutcome::Held(mut rendered) => {
                rendered.timings.prepare_ms = frame_start.elapsed().as_secs_f64() * 1000.;
                rendered.timings.total_ms = rendered.timings.prepare_ms;
                return Ok(rendered);
            }
            PrepareOutcome::Ready(prepared) => *prepared,
        };
        let prior_export = self.last_instant_export.take();
        let prior_preview = self.last_preview_camera.take();
        let prior_trace_size = self.last_trace_size.take();
        let PreparedScene {
            view,
            gathered,
            preview_shading_cut,
            preview_camera,
            quality,
            strict_sampling,
            sequence_export,
            prefer_native_video,
            live_quality,
            denoise,
            settled,
            live_guided,
            instant_export,
            instant_cycles,
            orthographic,
            reset,
            mut width,
            mut height,
            features,
            heavy,
            mut export,
            outputs,
            combined_all,
            separate_backdrop,
            key,
            resource_start,
            adaptive,
            failures,
            ..
        } = prepared;
        let r = self.renderer.as_mut().unwrap();
        let live = matches!(tier, Tier::QualityLive | Tier::QualityPlayback);
        let interactive_preview = source.is_interactive_preview();
        let cancellable_preview = source.is_cancellable_preview();
        let cancel_non_live = cancellable_preview && !live;
        let preview_final = interactive_preview && !live;
        if cancel_non_live && source.preview_cancelled(&request) {
            return Err(pm_studio::SUPERSEDED.into());
        }
        r.lean_paths = false;
        r.whole_paths = false;
        r.keep_first_hits = false;
        r.preserve_highlights = tier != Tier::QualityPlayback;
        r.export_filter = export.is_some() && !interactive_preview;
        r.resolve_emissive_maps = !live;
        r.other_lens_ahead = tier == Tier::QualityPlayback;
        r.resampled_gi = live
            && features.cache_indirect(Path::Temporal);
        let mut reuse = false;
        let mut moving = false;
        let prior_was_temporal = prior_export.as_ref().is_some_and(|old| old.temporal);
        if let Some(next) = export.as_mut() {
            next.flip = flip_y;
            if let (Some(old), Some((prev, old_key))) =
                (prior_export.as_ref(), self.previous.as_ref())
            {
                next.step = old.next_step(prev, &request, next, old_key, &key);
                next.animated_lighting = next.step.is_some()
                    && (old.animated_lighting
                        || bytemuck::cast_slice::<_, u8>(&old.motion.lights)
                            != bytemuck::cast_slice::<_, u8>(&next.motion.lights)
                        || bytemuck::cast_slice::<_, u8>(&old.motion.materials)
                            != bytemuck::cast_slice::<_, u8>(&next.motion.materials)
                        || old.motion.camera.illumination != next.motion.camera.illumination);
                // Freeze the last resolved frame on a hold, including the first
                // frame after motion. Advancing jitter or switching denoisers
                // here would make an otherwise stationary image shimmer.
                if next.step.is_some() && old_key == &key && self.previous_tier == Some(tier)
                    && failures.is_empty()
                    && let Some((layers, samples)) = &old.held
                    && (layers.len() == 1 && layers[0].layer.is_empty()) == combined_all
                    && has_separate_backdrop(layers) == separate_backdrop
                {
                    next.temporal = old.temporal;
                    next.held = old.held.clone();
                    let export_path = Some(if old.temporal { Path::Temporal } else { Path::Native });
                    self.held_frame = Some(HeldFrame {
                        last_served_ticks: request.ticks,
                        view,
                        tier,
                        key: key.clone(),
                        layers: layers.clone(),
                        samples: *samples,
                        gathered: if interactive_preview { 0 } else { STILL_FRAMES },
                        export_path,
                        preview_camera: None,
                    });
                    self.last_instant_export = export;
                    self.previous = Some((request.clone(), key));
                    timings.export_path = export_path;
                    timings.reused_history = true;
                    timings.prepare_ms = frame_start.elapsed().as_secs_f64() * 1000.;
                    timings.total_ms = timings.prepare_ms;
                    return Ok(RenderedScene {
                        request, layers: layers.clone(), samples: *samples, adapter: r.adapter.clone(),
                        hardware_rt: r.uses_hardware_rt(), timings, failures,
                    });
                }
                reuse = next.step.is_some() && old.temporal;
                moving = next.step.is_some() && (old.temporal || old_key != &key);
            }
        }
        drop(prior_export);
        // Lamps or objects that move retrace the caustic map on every frame of an
        // export. History averages an eighth of the photons to the same picture.
        // A map that can be kept is refined to the full count once.
        let lean_map = (moving || sequence_export) && heavy
            && quality.is_some_and(|q| !q.unhurried());
        self.renderer.as_mut().unwrap().set_photon_budget(match tier {
            Tier::QualityPlayback => PhotonBudget::Playback,
            _ if live || lean_map => PhotonBudget::Preview,
            _ => PhotonBudget::Complete,
        });
        // Begin a sequence at full native quality. Only move to temporal
        // reconstruction on verified motion; the first temporal frame warms
        // its own history. Thin detail and refractive single layers stay native.
        // Heavy multi-object moving scenes (e.g. 1M-tri cities without glass,
        // fine textures, or shallow DoF) keep temporal motion; glass, detailed
        // studio scenes, and shallow DoF stay on native Metal GPU OIDN for clean
        // bokeh and zero pinhole-guide artifacts.
        let heavy_temporal = (moving || (sequence_export && prior_was_temporal))
            && heavy
            && preview_camera.focus_blur_px <= SHALLOW_BLUR_PX
            && combined_all
            && outputs.len() > 1
            && quality.is_some_and(|q| !q.unhurried())
            && features.motion_safe();
        // Video exports that can denoise natively keep full resolution and
        // stabilise consecutive frames with reprojected history instead
        // (oidn-temporal.wgsl): sharper than a 2/3-resolution reconstruction
        // and far less noisy. MetalFX remains for previews and scenes
        // without the native denoiser.
        let native_video = prefer_native_video && instant_cycles;
        let temporal_motion = (moving || heavy_temporal)
            && !native_video
            && instant_export
            && (features.temporal_motion(request.width, request.height) || heavy_temporal)
            && self.renderer.as_ref().unwrap().metalfx_enabled;
        if matches!(tier, Tier::Final { .. }) {
            let r = self.renderer.as_mut().unwrap();
            r.resampled_gi = false;
            if !reuse {
                r.invalidate_history();
            }
        }
        if matches!(tier, Tier::Final { .. }) {
            timings.export_path = Some(Path::Adaptive);
        }
        #[cfg_attr(not(feature = "oidn"), allow(unused_mut))]
        let mut oidn_adaptive_fallback = false;
        #[cfg(feature = "oidn")]
        if instant_cycles && !temporal_motion {
            if width != request.width || height != request.height {
                width = request.width;
                height = request.height;
                self.renderer.as_mut().unwrap().resize(width, height)?;
            }
            let q = quality.unwrap();
            // An export keeps them all: a lens is a stack of clear layers, and
            // each takes one from the light behind it.
            let bounces = native_bounces(q, preview_final, heavy, moving && !sequence_export);
            let salt = match tier {
                Tier::Final { salt, .. } => salt,
                _ => 0,
            };
            let salt = salt.wrapping_add(salt_offset());
            let salt = if sequence_export { frame_salt(salt, request.ticks) } else { salt };
            // Use variable stream-compacted adaptive tracing and Quality::High
            // OIDN on stills and Full Quality viewer frames, honoring authored
            // sample bounds and noise thresholds (including custom <32 spp and
            // noiseThreshold == 0). Keep multi-frame video exports (starting at
            // Frame 0 via sequence_export) on consistent single-pass native
            // tracing with Quality::Balanced OIDN (~58 ms) + GPU DoF aux smooth.
            let adaptive_still = !sequence_export && (!moving || strict_sampling || cancellable_preview);
            let oidn_q = if adaptive_still {
                pm_studio::oidn::Quality::High
            } else {
                pm_studio::oidn::Quality::Balanced
            };
            let scale = if preview_final || ((moving || sequence_export) && heavy) {
                1
            } else {
                features.native_scale(q.max_samples)
            };
            let scale = if sequence_export { q.video_scale(scale) * self.frames_worth() } else { scale };
            // To tell what more rays would change.
            let scale = std::env::var("STUDIO_NATIVE_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(scale);
            // Cancellation is independent of convergence. Only presets get a
            // time budget or relaxed thresholds in the Full Quality viewer.
            // Auto's picture at rest always gets both: nobody asked to wait for it.
            let adaptive_cfg = if cancellable_preview && (!strict_sampling || settled) {
                // Interactive Full Quality viewer stays responsive & cancellable
                // while climbing up to the authored sample ceiling (capped at 1024 spp).
                // Its first samples have no time limit: a high authored minimum
                // is for whoever chose to wait.
                let min_spp = q.min_samples.max(8);
                let min_spp = if settled { min_spp.min(32) } else { min_spp };
                let max_spp = q.max_samples.max(min_spp).min(1024);
                pm_studio::gpu::AdaptiveConfig {
                    min_samples: min_spp,
                    max_samples: max_spp,
                    relative_error: if q.noise_threshold <= 0.0 { 0.0 } else { (q.noise_threshold * 2.5).clamp(0.02, 0.10) },
                    absolute_error: if q.noise_threshold <= 0.0 { 0.0 } else { 0.010 },
                    budget_ms: 2600u64 * u64::from(scale.clamp(1, 2)),
                    fast_adaptive: q.noise_threshold > 0.0,
                }
            } else if strict_sampling {
                // Authored custom / zero-threshold stills run deterministically
                // with no wall-clock cutoff and strict authored thresholds
                // (fast_adaptive = false: no 0.28 floor, and noiseThreshold == 0
                // disables early stopping so every pixel traces max_samples).
                let min_spp = q.min_samples.max(1);
                let max_spp = q.max_samples.max(min_spp);
                let (rel_err, abs_err) = if q.noise_threshold <= 0.0 {
                    (0.0, 0.0)
                } else {
                    (q.noise_threshold, (q.noise_threshold * 0.25).clamp(0.001, 0.010))
                };
                pm_studio::gpu::AdaptiveConfig {
                    min_samples: min_spp,
                    max_samples: max_spp,
                    relative_error: rel_err,
                    absolute_error: abs_err,
                    budget_ms: 0,
                    fast_adaptive: false,
                }
            } else {
                // Built-in Production/Preview offline stills run deterministically
                // (budget_ms = 0) with fast_adaptive enabled so smooth interiors
                // finish cleanly in ~5-6s at 1080p and stay watchdog-safe at 4K
                // while specular/edge detail climbs to max_samples.
                // A glance at a heavy scene stops refining after a moment
                // instead: the denoiser hides the difference at its size.
                let glance = source.is_glance();
                let min_spp = q.min_samples.max(1).min(if glance { GLANCE_SAMPLES } else { u32::MAX });
                let max_spp = q.max_samples.max(min_spp);
                pm_studio::gpu::AdaptiveConfig {
                    min_samples: min_spp,
                    max_samples: max_spp,
                    relative_error: q.noise_threshold,
                    absolute_error: (q.noise_threshold * 0.15).clamp(0.004, 0.012),
                    budget_ms: if glance { GLANCE_MS } else { 0 },
                    fast_adaptive: true,
                }
            };
            let r = self.renderer.as_mut().unwrap();
            // A picture at rest is taken the way a video frame is: several times,
            // each cleaned by itself, then averaged. That is much closer to the
            // truth than as many rays at once, above all along outlines.
            // Exact sampling that somebody asked for stays exact.
            let film = adaptive_still && !strict_sampling && std::env::var_os("STUDIO_NO_EXPORT_TEMPORAL").is_none();
            configure_native(r, &q, q.caustics && !(preview_final && heavy), sequence_export || film, salt);
            // Consecutive video frames reuse the previous frame's denoised
            // result where the same surface is visible, within its noise.
            let follows = self.previous.as_ref()
                .is_some_and(|(prev, _)| next_video_frame(prev, &request) && source.same_shot(prev, &request));
            r.export_temporal = sequence_export
                && !adaptive_still
                && std::env::var_os("STUDIO_NO_EXPORT_TEMPORAL").is_none();
            r.centred = self.centred && r.export_temporal;
            if !(r.export_temporal && follows) {
                r.reset_export_temporal();
            }
            let split = !combined_all && outputs.len() > 1;
            r.keep_first_hits = split && q.high;
            if combined_all || split {
                let include_void = outputs.iter().any(|(_, _, v)| *v);
                r.set_output_all_objects(include_void);
            }
            timings.prepare_ms = frame_start.elapsed().as_secs_f64() * 1000.;
            let cancel_check = || source.preview_cancelled(&request);
            let cancel_opt = cancel_non_live.then_some(&cancel_check as &dyn Fn() -> bool);
            let owners = split.then(|| {
                let (background, models) = outputs.split_last().unwrap();
                [models.iter().any(|l| l.2), background.2]
            });
            let layer_name = if combined_all || separate_backdrop { String::new() } else { outputs[0].0.clone() };
            // The picture's layers: all in one, or the models and what is behind them.
            let layers_of = |r: &mut Renderer, texture: &wgpu::Texture| match owners {
                Some(owners) => {
                    let [geometry, behind] = r.split_background(texture, flip_y, owners);
                    vec![
                        LayerTexture { layer: layer_name.clone(), texture: geometry },
                        LayerTexture { layer: outputs.last().unwrap().0.clone(), texture: behind },
                    ]
                }
                None => vec![LayerTexture { layer: layer_name.clone(), texture: own_copy(r, texture) }],
            };
            let ic_result = if film {
                let scale = q.video_scale(features.native_scale(q.max_samples));
                let room = r.lit_by_bounces(scale, bounces.min(8), cancel_opt);
                if q.high && room {
                    r.rays_mean = pm_studio::gpu::HIGH_MEAN;
                    r.rays_free = pm_studio::gpu::HIGH_FREE;
                    r.one_if_held = self.uploaded_maps.is_some();
                }
                take_film(r, if q.high { TAKES } else { 1 }, adaptive_cfg.budget_ms, salt, |r| {
                    if q.high {
                        let (texture, _) = r.render_instant_cycles_adaptive_texture_interruptible(
                            1, bounces, if !r.on_studio_floor() { pm_studio::oidn::Quality::High } else { pm_studio::oidn::Quality::Balanced }, flip_y, high_sampling(&q), cancel_opt,
                        )?;
                        return Ok(layers_of(r, &texture));
                    }
                    if room {
                        r.whole_paths = true;
                        r.rays_mean = FAST_ROOM.1;
                        r.sampling_policy = pm_studio::sampling::SamplingPolicy {
                            diffuse_bounces: FAST_ROOM.2 / 2, glossy_bounces: FAST_ROOM.2, transmission_bounces: FAST_ROOM.2, ..q.sampling
                        };
                        let (texture, _) = r.render_instant_cycles_adaptive_texture_interruptible(
                            1, bounces.max(FAST_ROOM.2), pm_studio::oidn::Quality::High, flip_y,
                            pm_studio::gpu::AdaptiveConfig { min_samples: FAST_ROOM.0, max_samples: 256, ..high_sampling(&q) }, cancel_opt,
                        )?;
                        return Ok(layers_of(r, &texture));
                    }
                    let (texture, _) = r.render_instant_cycles_texture_interruptible(
                        scale, bounces, pm_studio::oidn::Quality::Balanced, flip_y, cancel_opt,
                    )?;
                    Ok(layers_of(r, &texture))
                }, flip_y)
            } else if adaptive_still || q.high {
                let sampling = if q.high { high_sampling(&q) } else { adaptive_cfg };
                r.render_instant_cycles_adaptive_texture_interruptible(scale, bounces, oidn_q, flip_y, sampling, cancel_opt)
                    .map(|(texture, _)| layers_of(r, &texture))
            } else {
                r.render_instant_cycles_texture_interruptible(scale, bounces, oidn_q, flip_y, cancel_opt)
                    .map(|(texture, _)| layers_of(r, &texture))
            };
            match ic_result {
                Ok(layers) => {
                    timings.pipeline = r.timings;
                    if let Some(zc_oidn) = r.last_zc_oidn_timings.take() {
                        timings.oidn = zc_oidn;
                    }
                    timings.total_ms = frame_start.elapsed().as_secs_f64() * 1000.;
                    let samples_done = r.samples;
                    let adapter = r.adapter.clone();
                    let hardware_rt = r.uses_hardware_rt();
                    self.resource_start = resource_start;
                    self.previous = Some((request.clone(), key.clone()));
                    self.previous_tier = Some(tier);
                    timings.export_path = Some(Path::Native);
                    if failures.is_empty() {
                        if let Some(state) = &mut export {
                            state.held = Some((layers.clone(), samples_done));
                        }
                        self.held_frame = Some(HeldFrame {
                            last_served_ticks: request.ticks,
                            view,
                            tier,
                            key,
                            layers: layers.clone(),
                            samples: samples_done,
                            gathered: STILL_FRAMES,
                            export_path: Some(Path::Native),
                            preview_camera: None,
                        });
                    }
                    self.last_instant_export = export;
                    return Ok(RenderedScene {
                        request,
                        layers,
                        samples: samples_done,
                        adapter,
                        hardware_rt,
                        timings,
                        failures,
                    });
                }
                // Elsewhere there is nothing to fall back on that looks the same.
                Err(error) if error == pm_studio::SUPERSEDED || !cfg!(target_os = "macos") => {
                    return Err(error);
                }
                Err(error) => {
                    eprintln!(
                        "Studio zero-copy Metal OIDN failed; falling back: {error}"
                    );
                    // Auto's picture at rest has its scaler to fall back on.
                    if adaptive_still && !settled {
                        oidn_adaptive_fallback = true;
                    }
                }
            }
        }
        // Run the export shader, jitter and denoiser on the viewer's working
        // grid for all interactive perspective scenes so orbit and playback
        // never fall back to the slower legacy live path.
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        let live_production = if live && !live_guided
            && self.renderer.as_ref().is_some_and(|r| r.metalfx_enabled && r.uses_hardware_rt())
            && request.width <= width.saturating_mul(3)
            && request.height <= height.saturating_mul(3)
        {
            live_quality.filter(|q| q.denoise && q.half_resolution_guides)
        } else {
            None
        };
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if let Some(q) = live_production.or(quality.filter(|_| instant_export && !oidn_adaptive_fallback)) {
            let interactive = live_production.is_some();
            let consecutive = if interactive {
                let compatible_tier = self.previous_tier == Some(tier)
                    || (self
                        .previous_tier
                        .is_some_and(|prev| matches!(prev, Tier::QualityLive | Tier::QualityPlayback))
                        && prior_trace_size == Some((width, height)));
                compatible_tier && !preview_shading_cut
                    && prior_trace_size == Some((width, height))
                    && prior_preview.is_some_and(|last| preview_camera.follows(last))
                    && self.previous.as_ref().is_some_and(|(prev, old)| {
                        prev.composition == request.composition
                            // A large scene key includes every material and placement.
                            // Compare it only for same-tick edits or bridging a gap.
                            && (prev.revision == request.revision
                                || (prev.ticks == request.ticks
                                    && prior_preview.is_some_and(|last| {
                                        preview_camera.same_scene(last, old, &key)
                                    })))
                            && prev.width == request.width
                            && prev.height == request.height
                            && (prev.ticks.abs_diff(request.ticks)
                                <= (pm_protocol::common::TICKS_PER_SECOND / 8) as u64
                                || (tier == Tier::QualityPlayback
                                    && prior_preview.is_some_and(|last| preview_camera.can_bridge(
                                        last, request.ticks.saturating_sub(prev.ticks), old, &key,
                                    ))))
                    })
            } else {
                reuse
            };
            self.renderer.as_mut().unwrap().resampled_gi = features.cache_indirect(Path::Temporal);
            let bounces = q.max_bounces.min(8);
            let salt = match tier {
                Tier::Final { salt, .. } => salt,
                Tier::QualityLive | Tier::QualityPlayback => 1,
                _ => 0,
            };
            let salt = salt.wrapping_add(salt_offset());
            let reset_history = !consecutive;
            // Auto changed the size of a playing scene. Its history is for the
            // other size, and one path a pixel without any shows as a flash of
            // grain: this frame gathers its own.
            let resized = tier == Tier::QualityPlayback
                && self.previous_tier == Some(tier)
                && !preview_shading_cut
                && self.previous.as_ref().is_some_and(|(prev, _)| {
                    (prev.width, prev.height) != (request.width, request.height)
                        && prev.composition == request.composition
                        && prev.revision == request.revision
                        && prev.ticks.abs_diff(request.ticks)
                            <= (pm_protocol::common::TICKS_PER_SECOND / 8) as u64
                });
            // So does the first frame after Camera / Viewport is switched in
            // play. A cut inside the composition does not: playback would
            // stall there every time.
            let through_shot = source.through_shot(&request);
            let switched = self.last_through_shot.replace(through_shot).is_some_and(|last| last != through_shot)
                && !consecutive
                && tier == Tier::QualityPlayback
                && matches!(self.previous_tier, Some(Tier::QualityLive | Tier::QualityPlayback))
                && self.previous.as_ref().is_some_and(|(prev, _)| prev.composition == request.composition);
            // A cut opens on a picture that gathers its own too, or playback
            // would show grain where the last shot was clean. One that has no
            // history again right after another keeps to its time.
            let opens = tier == Tier::QualityPlayback && !consecutive && self.next_opening == 0;
            self.next_opening = if opens { OPENING_APART } else { self.next_opening.saturating_sub(1) };
            let (instant_spp, warmup_passes) = if resized || switched {
                (features.temporal_samples(), 4u32)
            } else if opens {
                (features.temporal_samples(), if self.standing_by { 8 } else if heavy { 2 } else { 4 })
            } else if consecutive || live {
                (features.temporal_samples(), 1u32)
            } else if preview_final {
                // Paused viewport previews stay crisp while keeping each GPU
                // pass short and interruptible so orbiting never stalls.
                (1u32, 2u32)
            } else if heavy && !q.unhurried() {
                (2u32, 2u32)
            } else if q.max_samples <= 64 {
                (1u32, 3u32)
            } else {
                (2u32, 4u32)
            };
            // Keep all interactive playback, scrubbing, and 3D orbit lean (1 spp,
            // <= 3 bounces, no clearcoat splitting, no caustic photons) so Auto
            // mode holds >= 30 fps even on closed interiors and dense scenes.
            // Paused viewport previews keep short interruptible passes; exports
            // and captures keep full budgets.
            let lean = live;
            let bounces = if lean {
                bounces.min(3)
            } else if preview_final {
                bounces.min(if heavy { 4 } else { 5 })
            } else if heavy && !q.unhurried() {
                bounces.min(6)
            } else {
                bounces
            };
            let instant_spp = if lean || preview_final {
                1
            } else if let Some(state) = export.as_ref() {
                let ceiling = q.max_samples.min(state.samples).max(1);
                if heavy && !q.unhurried() {
                    // Heavy scenes (e.g. 1M-tri cities) come out clean with 2.
                    2u32.min(ceiling)
                } else {
                    let target = 4u32.min(ceiling);
                    state.lighting_samples(instant_spp).max(target)
                }
                .saturating_mul(q.video_passes())
            } else {
                instant_spp
            };
            let same_shot = !preview_shading_cut
                && prior_preview.is_some_and(|last| preview_camera.follows(last))
                && self.previous.as_ref().is_some_and(|(prev, _)| {
                    prev.composition == request.composition
                        && prev.revision == request.revision
                        && request.ticks >= prev.ticks
                        && request.ticks - prev.ticks <= pm_protocol::common::TICKS_PER_SECOND
                });
            let r = self.renderer.as_mut().unwrap();
            r.live = false;
            r.lean_paths = lean;
            // A reference picture always draws its whole map. Interactive
            // playback/scrubbing and non-unhurried exports probe visibility so
            // scenes without visible caustics avoid wasting millions of photons.
            r.watch_caustics = (interactive || !q.unhurried()).then_some(if interactive {
                pm_studio::gpu::Cadence::Playback
            } else {
                pm_studio::gpu::Cadence::Export
            });
            r.keep_caustic_watch = tier == Tier::QualityPlayback && same_shot;
            // Skip precomputed caustic photon passes during all interactive
            // preview tiers (warm_grid, orbit, scrub, playback) and dense
            // viewport rests so they share one compiled RT pipeline with zero
            // recompile stall. Exports, captures, and light scenes keep full caustics.
            let playback_caustics = q.caustics && !live && !(preview_final && heavy);
            r.sampling_policy = q.sampling;
            r.caustics_enabled = playback_caustics;
            r.set_precomputed_caustics(playback_caustics);
            r.set_time_seed(salt);
            // Use the cold frame's photon pass to initialize the optional
            // playback cache. A future pose supplies only a guard extent.
            // Reversals, edits and seeks still have to pass containment.
            if tier == Tier::QualityPlayback
                && r.needs_photon_forecast()
                && starts_playback(self.previous_tier, self.previous.as_ref().map(|(p, _)| p), &request)
                && let Some(scene) = &self.geometry_identity
                && !scene.extracted.photon_bounds.is_empty()
                && self.photon_layer_worlds.iter().any(Option::is_some)
                && let Some(ticks) = request
                    .ticks
                    .checked_add(2 * pm_protocol::common::TICKS_PER_SECOND)
            {
                let future = SceneRequest {
                    ticks,
                    ..request.clone()
                };
                let forecast = source.layer_motion_hints(&future, &scene.extracted.layers);
                let travel: Vec<_> = self
                    .photon_layer_worlds
                    .iter()
                    .zip(forecast)
                    .map(|(now, next)| match (now, next) {
                        (Some(a), Some(b)) if *a != b => {
                            Some(std::array::from_fn(|i| (b[12 + i] - a[12 + i]) as f32))
                        }
                        _ => None,
                    })
                    .collect();
                r.forecast_photon_paths(
                    &scene.extracted.prepared,
                    &scene.extracted.photon_bounds,
                    &travel,
                );
            }
            timings.prepare_ms = frame_start.elapsed().as_secs_f64() * 1000.;
            let mut layers = Vec::with_capacity(if combined_all { 1 } else { outputs.len() });
            let mut metalfx_ok = true;
            let cancel_check = || source.preview_cancelled(&request);
            let cancel_opt = cancel_non_live.then_some(&cancel_check as &dyn Fn() -> bool);
            if combined_all {
                let include_void = outputs.iter().any(|(_, _, v)| *v);
                r.set_output_all_objects(include_void);
                match r.render_instant_metalfx_texture_interruptible(
                    request.width,
                    request.height,
                    instant_spp,
                    bounces,
                    warmup_passes,
                    reset_history,
                    false,
                    flip_y,
                    cancel_opt,
                ) {
                    Ok((source_tex, _)) => {
                        layers.push(LayerTexture {
                            layer: String::new(),
                            texture: own_copy(r, &source_tex),
                        });
                    }
                    Err(error) if error == pm_studio::SUPERSEDED => {
                        return Err(error);
                    }
                    Err(error) => {
                        eprintln!(
                            "Studio instant MetalFX export unavailable; falling back to portable denoiser: {error}"
                        );
                        metalfx_ok = false;
                    }
                }
            } else {
                let grouped;
                let outputs = if separate_backdrop {
                    let (backdrop, geometry) = outputs.split_last().unwrap();
                    grouped = [(String::new(), 0, geometry.iter().any(|l| l.2)), backdrop.clone()];
                    grouped.as_slice()
                } else {
                    outputs.as_slice()
                };
                for (index, (layer, mask, include_void)) in outputs.iter().enumerate() {
                    if separate_backdrop && index == 0 {
                        r.set_temporal_geometry_mask(*include_void);
                    } else {
                        r.set_temporal_layer_mask(*mask, *include_void, outputs.len());
                    }
                    match r.render_instant_metalfx_texture_interruptible(
                        request.width,
                        request.height,
                        instant_spp,
                        bounces,
                        warmup_passes,
                        reset_history,
                        index > 0,
                        flip_y,
                        cancel_opt,
                    ) {
                        Ok((source_tex, _)) => {
                            let texture = own_copy(r, &source_tex);
                            layers.push(LayerTexture {
                                layer: layer.clone(),
                                texture,
                            });
                        }
                        Err(error) if error == pm_studio::SUPERSEDED => {
                            return Err(error);
                        }
                        Err(error) => {
                            eprintln!(
                                "Studio instant MetalFX export unavailable; falling back to portable denoiser: {error}"
                            );
                            metalfx_ok = false;
                            break;
                        }
                    }
                }
            }
            if metalfx_ok {
                timings.pipeline = r.timings;
                timings.total_ms = frame_start.elapsed().as_secs_f64() * 1000.;
                let samples_done = r.samples;
                let adapter = r.adapter.clone();
                let hardware_rt = r.uses_hardware_rt();
                self.resource_start = resource_start;
                self.previous = Some((request.clone(), key.clone()));
                self.previous_tier = Some(tier);
                timings.export_path = Some(Path::Temporal);
                self.last_preview_camera = interactive.then_some(preview_camera);
                self.last_trace_size = Some((width, height));
                // A texture upload or clip change can invalidate the scaler
                // even during a continuous move. Warmup passes within this
                // frame don't constitute history from the previous frame.
                timings.reused_history = consecutive && timings.pipeline.metalfx_history_available;
                if let Some(state) = &mut export {
                    state.temporal = true;
                    if failures.is_empty() {
                        state.held = Some((layers.clone(), samples_done));
                    }
                }
                if failures.is_empty()
                    && (tier == Tier::QualityPlayback || matches!(tier, Tier::Final { .. }))
                {
                    self.held_frame = Some(HeldFrame {
                        last_served_ticks: request.ticks,
                        view,
                        tier,
                        key,
                        layers: layers.clone(),
                        samples: samples_done,
                        // A viewer's quick picture is as rough as the first
                        // playing frame, and playing goes on from there.
                        gathered: match tier {
                            Tier::QualityPlayback => gathered + 1,
                            _ if interactive_preview => 0,
                            _ => STILL_FRAMES,
                        },
                        export_path: Some(Path::Temporal),
                        preview_camera: interactive.then_some(preview_camera),
                    });
                }
                self.last_instant_export = export;
                return Ok(RenderedScene {
                    request,
                    layers,
                    samples: samples_done,
                    adapter,
                    hardware_rt,
                    timings,
                    failures,
                });
            }
            // MetalFX runtime failure fallback: restore full output size for classic path.
            self.last_instant_export = None;
            if !interactive {
                width = request.width;
                height = request.height;
                self.renderer.as_mut().unwrap().resize(width, height)?;
            }
        } else {
            self.last_instant_export = None;
        }
        #[cfg(not(all(feature = "metalfx", target_os = "macos")))]
        let _ = (instant_export, temporal_motion, instant_cycles, features, heavy, prior_preview, prior_trace_size, preview_camera, live_quality);
        let r = self.renderer.as_mut().unwrap();
        r.live = live;
        r.sampling_policy=quality.map_or(Default::default(),|q|q.sampling);
        let (mut samples, mut bounces, salt) = match tier {
            Tier::QualityLive | Tier::QualityPlayback => (if orthographic {4} else {1}, 3, 0),
            Tier::QualityRefine { samples } => (samples, 6, 0),
            Tier::Final { samples, salt, .. } => (samples, 8, salt),
            Tier::Fast => unreachable!(),
        };
        if let Some(q) = quality {
            samples = samples.min(q.max_samples);
            bounces = q.max_bounces;
            r.caustics_enabled = q.caustics;
            r.set_precomputed_caustics(q.caustics);
            r.set_adaptive_sampling_with_floor(
                crate::environment::AdaptiveSampling {
                    enabled: q.noise_threshold > 0.,
                    min_samples: q.min_samples.min(samples),
                    relative_error: q.noise_threshold,
                    absolute_error: 0.001,
                },
                true,
            );
        } else {
            r.caustics_enabled = true;
            r.set_precomputed_caustics(false);
            r.set_adaptive_sampling(adaptive);
        }
        // The mean of the last frames finds a surface again, not the light on
        // it: a lamp that left would shine on for a second. This frame gathers
        // its own, with more paths unless another one just did.
        // Where the scaler is, this path has the views without it, as they were.
        if !SCALER {
            self.next_opening = self.next_opening.saturating_sub(1);
            if live && preview_shading_cut {
                r.invalidate_history();
                if self.next_opening == 0 {
                    samples *= 4;
                    self.next_opening = OPENING_APART;
                }
            }
        }
        r.set_time_seed(salt);
        // Plain Monte Carlo, to separate transport from reconstruction.
        #[cfg(feature = "yardstick")]
        let denoise = match crate::yardstick::raw_samples() {
            Some(n) => {
                samples = n;
                r.set_adaptive_sampling(Default::default());
                Denoise::None
            }
            None => denoise,
        };
        // Stills/deliveries stop at the error target or the sample ceiling.
        // The saved time limit remains a preview hint, never an export deadline.
        timings.prepare_ms = frame_start.elapsed().as_secs_f64() * 1000.;
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        let mut metalfx = (r.live || settled) && r.metalfx_enabled && !live_guided;
        #[cfg(not(all(feature = "metalfx", target_os = "macos")))]
        let metalfx = false;
        use crate::status::{RefineProgress, RefineStage};
        let refining = matches!(tier, Tier::QualityRefine { .. });
        let cancelled = std::cell::Cell::new(false);
        let completed = std::cell::Cell::new(0);
        let progress = |done, target| {
            completed.set(done);
            let keep = source.refine_progress(&request, RefineProgress {
                samples_done: done, samples_target: target, stage: RefineStage::Sampling,
            });
            if !keep { cancelled.set(true); }
            keep
        };
        // Final exports can bind the full OIDN graphs while tracing.
        // Keep the existing submission boundaries for cancellable previews.
        #[cfg(feature = "oidn")]
        let trace_with_oidn = !refining && !cancel_non_live && !r.live && denoise == Denoise::Oidn;
        #[cfg(not(feature = "oidn"))]
        let trace_with_oidn = false;
        if refining { r.trace_with_progress(samples, bounces, reset, 0, &progress); }
        else if cancel_non_live {
            let stop = || source.preview_cancelled(&request);
            #[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
            if settled {
                r.trace_settled(SETTLED_SAMPLING, bounces, &stop)?;
            } else {
                r.trace_interruptible(samples, bounces, reset, 0, &stop);
            }
            #[cfg(not(all(feature = "oidn", feature = "metalfx", target_os = "macos")))]
            r.trace_interruptible(samples, bounces, reset, 0, &stop);
            if stop() { cancelled.set(true); }
        }
        else if r.live && metalfx { r.queue_live_trace(bounces,6)?; }
        else if !trace_with_oidn { r.trace(samples, bounces, reset, if r.live { 6 } else { 0 }); }
        if cancelled.get() || (cancel_non_live && source.preview_cancelled(&request)) {
            #[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
            r.finish_settled();
            return Err(pm_studio::SUPERSEDED.into());
        }
        if refining && !source.refine_progress(&request, RefineProgress {
            samples_done: completed.get(), samples_target: samples, stage: RefineStage::Denoising,
        }) { return Err(pm_studio::SUPERSEDED.into()); }
        r.set_output_mask(None, false);
        let passes = if settled {
            2
        } else if r.live || denoise == Denoise::Guided {
            4
        } else {
            0
        };
        #[cfg(feature = "oidn")]
        if denoise == Denoise::Oidn || matches!(tier, Tier::QualityRefine { .. }) {
            let half_guides = quality.is_some_and(|q| q.half_resolution_guides)
                || matches!(tier, Tier::QualityRefine { .. });
            let pending = trace_with_oidn.then_some((samples, bounces, reset));
            prepare_oidn(r, width, height, half_guides, pending, &mut timings)?;
            if cancel_non_live && source.preview_cancelled(&request) {
                return Err(pm_studio::SUPERSEDED.into());
            }
        } else if !metalfx {
            r.prepare_frame(passes, None)?;
        }
        #[cfg(not(feature = "oidn"))]
        if !metalfx {
            r.prepare_frame(passes, None)?;
        }
        let mut layers = Vec::new();
        let mut combined_done = false;
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if metalfx && combined_all {
            let include_void = outputs.iter().any(|(_, _, v)| *v);
            r.set_output_all_objects(include_void);
            let out_w = request.width.min(width.saturating_mul(3));
            let out_h = request.height.min(height.saturating_mul(3));
            match r.finish_metalfx_texture(out_w, out_h, false, flip_y) {
                Ok((source, _)) => {
                    layers.push(LayerTexture {
                        layer: String::new(),
                        texture: own_copy(r, &source),
                    });
                    combined_done = true;
                }
                Err(error) => {
                    eprintln!(
                        "Studio MetalFX unavailable; using portable temporal denoising: {error}"
                    );
                    metalfx = false;
                    r.set_output_mask(None, false);
                    r.prepare_frame(4, None)?;
                }
            }
        }
        if !combined_done && !metalfx && combined_all {
            let include_void = outputs.iter().any(|(_, _, v)| *v);
            let texture = r.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("studio compositor combined layer"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            r.present_frame(PresentTarget {
                view: &view,
                format: wgpu::TextureFormat::Rgba8Unorm,
                layer: None,
                include_void,
                flip_y,
            });
            layers.push(LayerTexture {
                layer: String::new(),
                texture,
            });
            combined_done = true;
        }
        if !combined_done {
        for (index, (layer, mask, include_void)) in outputs.iter().enumerate() {
            #[cfg(all(feature = "metalfx", target_os = "macos"))]
            if metalfx {
                r.set_output_mask(Some(*mask), *include_void);
                // MetalFX accepts at most 3x here. The compositor samples
                // the resulting layer at the requested composition size.
                let out_w = request.width.min(width.saturating_mul(3));
                let out_h = request.height.min(height.saturating_mul(3));
                match r.finish_metalfx_texture(out_w, out_h, index > 0, flip_y) {
                    Ok((source, _)) => {
                        let texture = own_copy(r, &source);
                        layers.push(LayerTexture {
                            layer: layer.clone(),
                            texture,
                        });
                        continue;
                    }
                    Err(error) => {
                        eprintln!(
                            "Studio MetalFX unavailable; using portable temporal denoising: {error}"
                        );
                        metalfx = false;
                        r.set_output_mask(None, false);
                        r.prepare_frame(4, None)?;
                    }
                }
            }
            let texture = r.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("studio compositor layer"),
                size: wgpu::Extent3d {
                    width: request.width,
                    height: request.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let target = PresentTarget {
                view: &view,
                format: wgpu::TextureFormat::Rgba8Unorm,
                layer: Some(*mask),
                include_void: *include_void,
                flip_y,
            };
            r.present_frame(target);
            layers.push(LayerTexture {
                layer: layer.clone(),
                texture,
            });
        }
        }
        #[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
        if settled {
            r.finish_settled();
        }
        if refining && !source.refine_progress(&request, RefineProgress {
            samples_done: completed.get(), samples_target: samples, stage: RefineStage::Complete,
        }) { return Err(pm_studio::SUPERSEDED.into()); }
        timings.pipeline = r.timings;
        timings.total_ms = frame_start.elapsed().as_secs_f64() * 1000.;
        self.resource_start = resource_start;
        if failures.is_empty() && matches!(tier, Tier::Final { .. }) {
            self.held_frame = Some(HeldFrame {
                last_served_ticks: request.ticks,
                view,
                tier,
                key: key.clone(),
                layers: layers.clone(),
                samples: r.samples,
                gathered: STILL_FRAMES,
                export_path: timings.export_path,
                preview_camera: None,
            });
        }
        self.previous = Some((request.clone(), key));
        self.previous_tier = Some(tier);
        Ok(RenderedScene {
            request,
            layers,
            samples: r.samples,
            adapter: r.adapter.clone(),
            hardware_rt: r.uses_hardware_rt(),
            timings,
            failures,
        })
    }

    fn will_use_hardware_rt(&mut self) -> bool {
        if let Some(use_rt) = self.rt_extraction {
            return use_rt;
        }
        let use_rt = if std::env::var_os("STUDIO_NO_RT").is_some() {
            false
        } else if let Some(r) = &self.renderer {
            r.has_hardware_rt() && r.hardware_rt
        } else {
            self.shared_device.as_ref().is_some_and(|(device, _)| {
                device
                    .features()
                    .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
            })
        };
        self.rt_extraction = Some(use_rt);
        use_rt
    }

    pub fn allocated_gpu_bytes(&self) -> Option<u64> {
        self.renderer.as_ref().and_then(Renderer::allocated_gpu_bytes)
    }

    pub fn holds_spare_scaler(&self) -> bool {
        self.renderer.as_ref().is_some_and(Renderer::holds_spare_scaler)
    }

    pub fn geometry_uploads(&self) -> u64 {
        self.geometry_uploads
    }
    pub fn scene_updates(&self) -> u64 {
        self.scene_updates
    }
    pub fn texture_uploads(&self) -> u64 {
        self.texture_uploads
    }
    /// How often a scene was sent to the GPU with nothing kept of the last one.
    pub fn whole_uploads(&self) -> u64 {
        self.replaced
    }
    pub fn blas_builds(&self) -> u64 {
        self.extractor.builds
    }
    pub fn device(&self) -> Option<&wgpu::Device> {
        self.renderer
            .as_ref()
            .map(Renderer::device)
            .or_else(|| self.shared_device.as_ref().map(|(device, _)| device))
    }
    pub fn queue(&self) -> Option<&wgpu::Queue> {
        self.renderer
            .as_ref()
            .map(Renderer::queue)
            .or_else(|| self.shared_device.as_ref().map(|(_, queue)| queue))
    }
}

#[cfg(feature = "oidn")]
fn native_bounces(q: crate::extract::FinalQuality, preview: bool, heavy: bool, moving: bool) -> u32 {
    if q.custom || q.high || q.strict_custom() {
        q.max_bounces
    } else if preview {
        q.max_bounces.min(if heavy { 5 } else { 6 })
    } else if moving && heavy && !q.unhurried() {
        q.max_bounces.min(6)
    } else {
        q.max_bounces.min(8)
    }
}

/// The compositor can defer submitting all shutter samples until the last
/// render returns. Queue the copy before a later render reuses this ring slot,
/// even when each sample has only one layer.
#[cfg(any(feature = "oidn", all(feature = "metalfx", target_os = "macos")))]
fn own_copy(r: &Renderer, source: &wgpu::Texture) -> wgpu::Texture {
    let texture = r.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("Studio compositor layer"),
        size: source.size(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: source.format(),
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut encoder = r.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_texture(
        source.as_image_copy(),
        texture.as_image_copy(),
        source.size(),
    );
    r.queue().submit([encoder.finish()]);
    texture
}

fn has_separate_backdrop(layers: &[LayerTexture]) -> bool {
    layers.len() == 2 && layers[0].layer.is_empty()
}

fn can_group_geometry(layers: &[&str], outputs: &[(String, u32, bool)], objects: usize) -> bool {
    outputs.len() == objects + 1
        && covers_all_outputs(layers, &outputs[..objects])
}

/// The last output holds no geometry, only what lies behind it.
#[cfg(feature = "oidn")]
fn owns_only_background(outputs: &[(String, u32, bool)], objects: usize) -> bool {
    outputs.len() == objects + 1
        && outputs.last().is_some_and(|(_, mask, _)| *mask as usize == objects)
}

fn covers_all_outputs(layers: &[&str], outputs: &[(String, u32, bool)]) -> bool {
    layers.len() == outputs.len()
        && outputs.len() >= 2
        && outputs.iter().all(|(id, _, _)| layers.contains(&id.as_str()))
}

fn content(
    input: &SceneInput,
    e: &Extracted,
    geometry_epoch: u64,
    texture_epoch: u64,
    auxiliary: &[crate::extract::AuxiliaryLayer],
    apart: Option<pm_studio::gpu::Apart>,
) -> (Vec<u8>, usize, std::ops::Range<usize>) {
    let p = &e.prepared;
    let c = input.scene.camera;
    let mut key = format!("{c:?}{:?}{:?}", e.bounds, input.view.basis).into_bytes();
    if c.f_stop > 0. {
        let forward = input.view.basis.map_or_else(|| c.basis().0, |b| b[0]);
        let focus = c.focus.map_or_else(
            || (c.target - c.position).length(),
            |p| (p - c.position).dot(forward),
        );
        key.extend_from_slice(&focus.to_le_bytes());
    }
    // Keep f_stop, ambient, ground, environment gradient and exposure in the
    // exact-hold key, but outside `stable` so Motion::continues + Illumination
    // can distinguish smooth rack-focus / sunrise fades from abrupt cuts.
    key.extend_from_slice(&c.f_stop.to_le_bytes());
    key.extend_from_slice(&input.scene.exposure.to_le_bytes());
    key.extend_from_slice(
        format!("{:?}{:?}{:?}", input.view.ambient, input.view.ground, input.scene.environment)
            .as_bytes(),
    );
    let stable_start = key.len();
    let view = crate::extract::View {
        basis: None,
        ambient: crate::math::Vec3::ZERO,
        ground: None,
        ..input.view
    };
    key.extend_from_slice(
        format!(
            "{:?}{:?}{:?}{view:?}{auxiliary:?}{apart:?}",
            e.layers, input.scene.backdrop, input.scene.shadow_catcher
        )
        .as_bytes(),
    );
    key.extend_from_slice(&input.scene.meters_per_unit.to_le_bytes());
    // Texture uploads have their own path. Keep the epoch in the hold and
    // export keys, but don't rebuild the scene when only screen pixels change.
    key.extend_from_slice(&texture_epoch.to_le_bytes());
    let resource_start = key.len();
    // Camera, illumination, material and instance poses are checked separately.
    // Structural transport inputs must match byte-for-byte, including visibility
    // and TLAS slot order.
    key.extend_from_slice(&geometry_epoch.to_le_bytes());
    let light_end = p.lights.len() * 4;
    let world_start = light_end + e.placement_order.len() * 9;
    for data in [
        &e.environment_generation.to_le_bytes()[..],
        bytemuck::cast_slice(&e.placement_order),
    ] {
        key.extend_from_slice(&(data.len() as u64).to_le_bytes());
        key.extend_from_slice(data);
    }
    for rows in p.sdata[light_end..world_start].chunks_exact(9) {
        for i in [3, 4, 5] {
            key.extend_from_slice(&rows[i][3].to_le_bytes());
        }
    }
    // Map edits can now reuse the environment data. Export still needs
    // to reject old lighting even when only rotation or intensity changes.
    if let Some(map) = &input.scene.world.hdri {
        key.extend_from_slice(bytemuck::bytes_of(&map.packed_controls()));
    }
    let stable_end = key.len();
    // Exact holds and GPU uploads must still see every change in light pose or materials.
    key.extend_from_slice(&e.world_generation.to_le_bytes());
    key.extend_from_slice(bytemuck::cast_slice(&p.materials));
    key.extend_from_slice(bytemuck::cast_slice(&p.sdata[..light_end]));
    key.extend_from_slice(bytemuck::cast_slice(&p.nodes[..e.tlas_capacity]));
    key.extend_from_slice(bytemuck::cast_slice(&p.sdata[light_end..world_start]));
    (key, resource_start, stable_start..stable_end)
}

#[cfg(test)]
fn validate(input: &SceneInput, e: &Extracted) -> Result<(), String> {
    validate_frame(input, e, false)
}
fn validate_frame(input: &SceneInput, e: &Extracted, reused: bool) -> Result<(), String> {
    let view = input.view;
    if view.iris.iter().any(|v| !v.is_finite())
        || !(0. ..=16.).contains(&view.iris[0])
        || !(0. ..=1.).contains(&view.iris[2])
        || !(0.1..=10.).contains(&view.iris[3])
        || view
            .orthographic_span
            .is_some_and(|v| !v.is_finite() || v <= 0.)
        || view.clip_planes.is_some_and(|[near, far]| {
            !near.is_finite() || !far.is_finite() || near < 0. || far <= near
        })
        || !input.scene.meters_per_unit.is_finite()
        || input.scene.meters_per_unit <= 0.
    {
        return Err("Invalid Studio projection, iris, clip planes or scene scale".into());
    }
    let c = input.scene.camera;
    if ![
        c.position.x,
        c.position.y,
        c.position.z,
        c.target.x,
        c.target.y,
        c.target.z,
        c.fov,
        c.f_stop,
        c.focal_mm,
        input.scene.exposure,
    ]
    .iter()
    .all(|v| v.is_finite())
        || c.fov <= 0.
        || c.fov >= 180.
        || c.position == c.target
        || c.f_stop < 0.
        || c.focal_mm <= 0.
        || input.scene.exposure < 0.
    {
        return Err("invalid Studio camera/exposure".into());
    }
    for v in [
        input.scene.backdrop,
        input.scene.environment.0,
        input.scene.environment.1,
        input.view.ambient,
    ]
    .into_iter()
    .chain(c.focus)
    {
        if ![v.x, v.y, v.z].iter().all(|x| x.is_finite()) {
            return Err("non-finite Studio environment or focus".into());
        }
    }
    if input.view.basis.is_none()
        && (c.target - c.position).cross(crate::math::Vec3::Y).length() == 0.
    {
        return Err("vertical Studio cameras require their authored basis".into());
    }
    if let Some(maps) = &input.maps {
        let bytes = u64::from(maps.width)
            .checked_mul(u64::from(maps.height))
            .and_then(|n| n.checked_mul(4))
            .ok_or("Studio map size overflow")?;
        if maps.width == 0
            || maps.height == 0
            || maps.layers.is_empty()
            || maps.layers.len() > 256
            || maps.layers.iter().any(|m| m.len() as u64 != bytes)
        {
            return Err("invalid Studio texture array".into());
        }
    }
    // A retained snapshot already passed validation of these exact world
    // bytes. Always validate the camera and potentially replaced texture maps.
    if !reused { input.scene.world.validate()?; }
    for m in &e.prepared.materials {
        m.validate()?;
        if bytemuck::cast_slice::<_, f32>(std::slice::from_ref(m))
            .iter()
            .any(|f| !f.is_finite())
        {
            return Err("non-finite Studio material".into());
        }
        for index in m.maps.iter().chain(m.maps2[..3].iter()).copied().chain(
            m.physical_maps
                .iter()
                .filter(|_| m.imported[5][3] > 0.5)
                .map(|map| map.info[0]),
        ) {
            if index != -1.
                && (index < 0.
                    || index.fract() != 0.
                    || input
                        .maps
                        .as_ref()
                        .is_none_or(|m| index as usize >= m.layers.len()))
            {
                return Err("unresolved Studio material map (including live screens)".into());
            }
        }
    }
    if e.prepared
        .lights
        .iter()
        .flat_map(|l| bytemuck::cast_slice::<_, f32>(std::slice::from_ref(l)))
        .any(|v| !v.is_finite())
    {
        return Err("non-finite Studio light".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        extract::View,
        math::{Vec3, v3},
        scene::Material,
    };
    #[test]
    fn heavy_native_sequence_keeps_the_same_full_size_after_frame_zero() {
        let request = SceneRequest {
            composition: "street".into(), revision: 3, ticks: 0, width: 1921, height: 1081,
            still: None,
        };
        for half in [false, true] {
            for heavy in [false, true] {
                assert_eq!(final_trace_size(&request, true, true, heavy, half), (1921, 1081));
            }
        }
        // An explicit temporal export and a device without native OIDN
        // still use the requested reconstruction scale.
        assert_eq!(final_trace_size(&request, true, false, true, false), (1281, 721));
        assert_eq!(final_trace_size(&request, false, true, true, true), (961, 541));
    }

    #[test]
    fn photon_forecast_is_only_seeded_at_playback_start() {
        let prev = SceneRequest {
            composition: "street".into(), revision: 3, ticks: 0, width: 714, height: 402,
            still: None,
        };
        let next = SceneRequest { ticks: 23_520_000, ..prev.clone() };
        let playing = Some(Tier::QualityPlayback);
        assert!(starts_playback(None, None, &next));
        assert!(starts_playback(Some(Tier::QualityLive), Some(&prev), &next));
        assert!(!starts_playback(playing, Some(&prev), &next));
        assert!(!starts_playback(playing, Some(&next), &prev));
        assert!(starts_playback(playing, Some(&prev), &SceneRequest { revision: 4, ..next.clone() }));
        assert!(starts_playback(playing, Some(&prev), &SceneRequest { composition: "other".into(), ..next }));
    }

    #[test]
    fn preview_camera_detects_cuts_and_lens_jumps() {
        let base = ShotCamera {
            illumination: Default::default(),
            non_camera_start: 0,
            eye: v3(0., 0., 5.),
            forward: v3(0., 0., -1.),
            up: Vec3::Y,
            radius: 2.,
            tan_half_fov: (20f32.to_radians()).tan(),
            focus_blur_px: 0.,
        };
        let smooth = ShotCamera {
            eye: v3(0.2, 0., 5.),
            ..base
        };
        assert!(smooth.follows(base));
        let blurred = ShotCamera { focus_blur_px: 12., ..base };
        let pull = ShotCamera { focus_blur_px: 12.2, ..base };
        assert!(pull.follows(blurred));
        assert!(!blurred.follows(base));
        assert!(!base.follows(blurred));
        let cut = ShotCamera {
            eye: v3(3.0, 0., 5.),
            ..base
        };
        assert!(!cut.follows(base));
        let zoom = ShotCamera {
            tan_half_fov: base.tan_half_fov * 1.4,
            ..base
        };
        assert!(!zoom.follows(base));
        let flip = ShotCamera {
            up: -Vec3::Y,
            ..base
        };
        assert!(!flip.follows(base));
        let slow = pm_protocol::common::TICKS_PER_SECOND / 4;
        let small = ShotCamera { eye: v3(0.01, 0., 5.), non_camera_start: 1, ..base };
        assert!(small.same_scene(base, &[1, 2], &[0, 1, 2]));
        assert!(!small.same_scene(base, &[1, 2], &[0, 1, 3]));
        assert!(!small.same_scene(small, &[], &[]));
        assert!(!small.can_bridge(base, slow, &[], &[]));
        assert!(small.can_bridge(base, slow, &[1, 2], &[0, 1, 2]));
        assert!(!small.can_bridge(base, slow, &[1, 2], &[0, 1, 3]));
        assert!(!small.can_bridge(base, -slow, &[1, 2], &[0, 1, 2]));
        assert!(!small.can_bridge(base, 3 * slow, &[1, 2], &[0, 1, 2]));
        for discontinuity in [cut, zoom, flip, smooth] {
            assert!(!discontinuity.can_bridge(base, slow, &[1], &[1]));
        }
    }

    #[cfg(feature = "oidn")]
    #[test]
    fn native_custom_depth_survives_preview_and_motion_budgets() {
        let mut q = crate::extract::FinalQuality {
            sampling: Default::default(),
            min_samples: 4,
            max_samples: 20,
            noise_threshold: 0.05,
            max_bounces: 16,
            caustics: false,
            denoise: true,
            half_resolution_guides: true,
            custom: true, high: false,
        };
        for depth in [1, 16, 32] {
            q.max_bounces = depth;
            assert_eq!(native_bounces(q, false, false, false), depth);
            assert_eq!(native_bounces(q, true, true, false), depth);
            assert_eq!(native_bounces(q, false, true, true), depth);
        }
        q.custom = false;
        assert_eq!(native_bounces(q, false, false, false), 8);
        assert_eq!(native_bounces(q, false, true, true), 6);
        q.noise_threshold = 0.0;
        assert_eq!(native_bounces(q, false, false, false), 32);
    }

    #[test]
    fn held_frame_matches_static_intervals_and_rejects_changes() {
        let q = crate::extract::FinalQuality {
            sampling: Default::default(),
            min_samples: 8,
            max_samples: 32,
            noise_threshold: 0.12,
            max_bounces: 8,
            caustics: true,
            denoise: true,
            half_resolution_guides: true,
            custom: false, high: false,
        };
        let view = HeldView {
            composition: "office".into(),
            revision: 3,
            width: 714,
            height: 402,
            flip_y: true,
            combined: false,
            interactive_preview: false,
            quality: Some(q),
        };
        let mut held = HeldFrame {
            last_served_ticks: 0,
            view: view.clone(),
            tier: Tier::QualityPlayback,
            key: vec![1, 2, 3, 4],
            layers: vec![],
            samples: 2,
            gathered: STILL_FRAMES,
            export_path: Some(Path::Temporal),
            preview_camera: None,
        };
        let playing = Tier::QualityPlayback;
        let next = 23_520_000;
        let key = &[1, 2, 3, 4];
        assert!(held.try_reuse(next, playing, &view, key));
        // A camera or scene edit changes the key.
        assert!(!held.try_reuse(next, playing, &view, &[1, 2, 3, 5]));
        for other in [
            HeldView { interactive_preview: true, ..view.clone() },
            HeldView { combined: true, ..view.clone() },
            HeldView { quality: Some(crate::extract::FinalQuality { max_bounces: 6, ..q }), ..view.clone() },
            HeldView { flip_y: false, ..view.clone() },
            HeldView { width: 1920, ..view.clone() },
            HeldView { revision: 4, ..view.clone() },
        ] {
            assert!(!held.try_reuse(next, playing, &other, key), "{other:?}");
        }
        // Never downgrade Final or progressive QualityRefine to a QualityPlayback hold.
        let final_tier = Tier::Final { samples: 32, salt: 1, denoise: Denoise::Oidn };
        assert!(!held.try_reuse(next, final_tier, &view, key));
        assert!(!held.try_reuse(next, Tier::QualityRefine { samples: 32 }, &view, key));
        // A scrub to a different tick can reuse the image once. Repeating
        // that tick must resume Live accumulation even after switching tiers.
        assert!(!held.try_reuse(next, Tier::QualityLive, &view, key));
        assert!(held.try_reuse(2 * next, Tier::QualityLive, &view, key));
        assert!(!held.try_reuse(2 * next, Tier::QualityLive, &view, key));
        // A picture still gathering its frames is not held yet.
        held.gathered = STILL_FRAMES - 1;
        assert!(!held.try_reuse(next, playing, &view, key));
        assert!(!held.try_reuse(3 * next, Tier::QualityLive, &view, key));
        assert_eq!(held.gathered(playing, &view, key), STILL_FRAMES - 1);
        assert_eq!(held.gathered(playing, &view, &[1, 2, 3, 5]), 0);
        // A converged Final hold can serve an identical QualityPlayback static interval.
        let mut final_held = HeldFrame { tier: final_tier, gathered: STILL_FRAMES, ..held };
        assert!(final_held.try_reuse(next, playing, &view, key));
        // Playing never holds a viewer's quick picture.
        final_held.gathered = 0;
        assert!(!final_held.try_reuse(next, playing, &view, key));
    }

    #[test]
    fn full_quality_cancellable_preview_aborts_before_scene_extraction() {
        struct CancelledFullQuality;
        impl SceneSource for CancelledFullQuality {
            fn is_interactive_preview(&self) -> bool { false }
            fn is_cancellable_preview(&self) -> bool { true }
            fn preview_cancelled(&self, _request: &SceneRequest) -> bool { true }
            fn scene(&self, _request: &SceneRequest) -> Result<crate::extract::SceneInput, String> {
                panic!("scene() must not be invoked after cancellation")
            }
        }
        let mut service = StudioService::for_image_comparison();
        let req = SceneRequest {
            composition: "main".into(),
            revision: 1,
            ticks: 0,
            width: 320,
            height: 180,
            still: None,
        };
        let err = service
            .prepare_scene(
                &CancelledFullQuality,
                req,
                Tier::Final { samples: 128, salt: 1, denoise: Denoise::Oidn },
                Some(true),
                None,
            )
            .err()
            .expect("cancelled Full Quality preview must abort");
        assert_eq!(err, pm_studio::SUPERSEDED);
    }

    #[test]
    fn live_budget_preserves_small_views_and_portrait_framing() {
        assert_eq!(interactive_size(501, 301, true, false), (251, 151));
        assert_eq!(interactive_size(1920, 1080, false, false), (960, 540));
        let (pw, ph) = interactive_size(1920, 1080, false, true);
        assert_eq!(interactive_size(1080, 1920, false, true), (ph, pw));
        assert!(pw * 3 >= 1920 && ph * 3 >= 1080);
        assert!(pw * ph <= 292_000 && (pw as f32 - ph as f32 * 16. / 9.).abs() < 2.);
        let (w, h) = interactive_size(1280, 720, false, true);
        assert_eq!(interactive_size(720, 1280, false, true), (h, w));
        assert_eq!((w, h), (640, 360));
        let (dw, dh) = interactive_size(1280, 720, true, true);
        assert_eq!(interactive_size(720, 1280, true, true), (dh, dw));
        assert!(dw * 3 >= 1280 && dh * 3 >= 720 && dw * dh <= 190_000);
    }

    #[test]
    fn animated_map_controls_reuse_pixels_but_invalidate_export_history() {
        use crate::extract::MeshInstance;
        let mut scene = crate::swatch::scene(Material::metal(Vec3::splat(0.5), 0.2));
        let mesh = std::sync::Arc::new(scene.objects.remove(0).mesh);
        let map = crate::environment::EnvironmentMap {
            width: 2, height: 1, pixels: vec![Vec3::splat(0.4); 2], ..Default::default()
        };
        scene.world.hdri = Some(map.clone().into_shared().unwrap());
        let instances = vec![MeshInstance {
            layer: "surface".into(), mesh, world: Default::default(),
            attributes: None, material: 0, material_palette: None, primary_visible: true,
        }];
        let mut input = SceneInput { scene, instances, materials: None, maps: None, view: View::default() };
        let mut cache = Extractor::default();
        let mut old = cache.extract_for_rt(&input).unwrap();
        let (key, _, range) = content(&input, &old, 1, 1, &[], None);
        let mut stable = key[range].to_vec();
        cache.release_world_pack();
        for step in 0..3 {
            let hdr = input.scene.world.hdri.as_mut().unwrap();
            match step {
                0 => hdr.rotation = 35.,
                1 => hdr.intensity *= 2.,
                _ => hdr.visible = !hdr.visible,
            }
            assert!(!cache.same_shading(&input, &old));
            let next = cache.extract_for_rt(&input).unwrap();
            assert_ne!(old.world_generation, next.world_generation);
            assert_eq!(old.environment_generation, next.environment_generation);
            let (key, _, range) = content(&input, &next, 1, 1, &[], None);
            assert_ne!(stable, key[range.clone()]);
            stable = key[range].to_vec();
            let fresh = Extractor::default().extract_for_rt(&input).unwrap();
            assert_eq!(next.prepared.sdata, fresh.prepared.sdata);
            assert!(cache.same_shading(&input, &next));
            old = next;
        }
        let mut replacement = map;
        replacement.pixels[0].x += 1.;
        input.scene.world.hdri = Some(replacement.into_shared().unwrap());
        let next = cache.extract_for_rt(&input).unwrap();
        assert_ne!(old.environment_generation, next.environment_generation);
    }

    #[test]
    fn rigid_rt_parts_keep_materials_and_split_on_independent_edits() {
        use crate::extract::{MeshInstance, Transform};
        use crate::mesh::Mesh;
        use std::sync::Arc;

        let mut scene = crate::swatch::scene(Material::dielectric(Vec3::splat(0.5), 0.5));
        scene.objects.clear();
        scene.materials = vec![
            Material::dielectric(Vec3::splat(0.5), 0.5),
            Material::dielectric(Vec3::splat(0.3), 0.2),
        ];
        let part = |x, material| MeshInstance {
            layer: "body".into(),
            mesh: Arc::new(Mesh {
                positions: vec![v3(x, 0., 0.), v3(x + 1., 0., 0.), v3(x, 1., 0.)],
                indices: vec![[0, 1, 2]],
                ..Default::default()
            }),
            world: Transform::default(),
            attributes: None,
            material_palette: None,
            material,
            primary_visible: true,
        };
        let wheel = part(6., 0);
        let mut other = wheel.clone();
        other.world.0[12] = 2.;
        let mut input = SceneInput {
            scene,
            instances: vec![part(0., 0), part(2., 1), part(4., 0), wheel, other],
            materials: None,
            maps: None,
            view: View::default(),
        };
        let mut cache = Extractor::default();
        let mut rt = cache.extract_for_rt(&input).unwrap();
        assert_eq!(rt.rt_joins, [true, true, false, false]);
        let layout = rt.prepared.instancing.as_ref().unwrap();
        assert_eq!(layout.geometries.len(), 2);
        assert_eq!(layout.geometries[0].vertex_count, 9);
        assert_eq!(layout.geometries[1].first_vertex, 9);
        assert_eq!(layout.placements.len(), 3);
        assert_eq!(layout.placements[2].triangle_offset, 3);
        assert_eq!(rt.triangle_count, 4);
        let stream = rt.rt_stream.as_ref().unwrap();
        assert_eq!(stream.material_tri_counts(2), [3, 1]);
        let mut pos = [[0.; 4]; 12];
        let mut tris = [<crate::scene::GpuTri as bytemuck::Zeroable>::zeroed(); 4];
        assert_eq!(stream.fill_range(0, &mut pos, &mut tris, None).0, 4);
        assert_eq!(tris.map(|t| t.uv2m[2]), [0., 1., 0., 0.]);
        assert_eq!([pos[0][0], pos[3][0], pos[6][0], pos[9][0]], [0., 2., 4., 6.]);

        let mut repartitioned = cache.extract_for_rt(&input).unwrap();
        rt.ensure_rt_digest();
        repartitioned.ensure_rt_digest();
        assert!(same_geometry(&rt, &repartitioned));
        let ranges = &mut repartitioned.prepared.instancing.as_mut().unwrap().geometries;
        ranges[0].vertex_count -= 3;
        ranges[1].first_vertex -= 3;
        ranges[1].vertex_count += 3;
        assert!(!same_geometry(&rt, &repartitioned));

        for p in &mut input.instances[..3] {
            p.world.0[12] = 10.;
        }
        cache.refit(&input, &mut rt).unwrap();
        assert_eq!(rt.prepared.nodes[0].lmax[0], 15.);
        assert_eq!(rt.prepared.nodes[0].lmin[0], 6.);
        let identity = GeometryIdentity { extracted: Arc::new(rt), instances: input.instances.clone() };
        assert!(identity.matches(&input));
        let mut changed = input.instances[1].clone();
        changed.primary_visible = false;
        std::mem::swap(&mut changed, &mut input.instances[1]);
        assert!(!identity.matches(&input));
        let split = cache.extract_for_rt(&input).unwrap();
        assert_eq!(split.prepared.instancing.as_ref().unwrap().geometries.len(), 4);
        assert!(!GeometryIdentity::same_layout(&identity.extracted, &split));
        input.instances[1] = changed;
        input.instances[1].layer.push_str(" detail");
        assert!(!identity.matches(&input));
        input.instances[1].layer = "body".into();
        input.instances[1].world.0[13] = 1.;
        assert!(!identity.matches(&input));
    }

    #[test]
    fn hardware_motion_slots_survive_crossing_instances() {
        use crate::extract::MeshInstance;
        use std::sync::Arc;

        let mut scene = crate::swatch::scene(Material::dielectric(Vec3::splat(0.6), 0.5));
        let mesh = Arc::new(scene.objects.remove(0).mesh);
        let mut input = SceneInput {
            scene,
            instances: (0..16).map(|index| {
                let mut p = MeshInstance {
                    layer: format!("moving-{index}"),
                    mesh: mesh.clone(),
                    world: Default::default(),
                    attributes: None,
                    material_palette: None,
                    material: 0,
                    primary_visible: true,
                };
                p.world.0[12] = (index as f32 - 7.5) * 8.;
                p
            }).collect(),
            materials: None,
            maps: None,
            view: View::default(),
        };
        let mut cache = Extractor::default();
        let mut rt = cache.extract_for_rt(&input).unwrap();
        let slots = |e: &Extracted| {
            e.prepared.instancing.as_ref().unwrap().placements.iter()
                .map(|p| p.transform[3]).collect::<Vec<_>>()
        };
        let before = slots(&rt);
        for p in &mut input.instances {
            p.world.0[12] *= -1.;
        }
        cache.refit(&input, &mut rt).unwrap();
        for (old, current) in before.into_iter().zip(slots(&rt)) {
            assert_eq!(-old, current, "motion must use the same object on both frames");
        }
        assert_eq!(rt.placement_order, (0..16).collect::<Vec<_>>());
        assert_eq!(rt.prepared.instancing.as_ref().unwrap().geometries.len(), 1);
    }

    #[test]
    fn retained_placements_match_fresh_extraction_and_detect_shading_edits() {
        use crate::extract::MeshInstance;
        let mut scene = crate::swatch::scene(Material::dielectric(Vec3::splat(0.5), 0.5));
        let mesh = std::sync::Arc::new(scene.objects.remove(0).mesh);
        scene.world.hdri = Some(crate::environment::EnvironmentMap {
            width: 2, height: 1, pixels: vec![Vec3::splat(0.4); 2], ..Default::default()
        });
        let instances = (0..8).map(|i| {
            let mut instance = MeshInstance {
                layer: format!("layer{i}"), mesh: mesh.clone(), world: Default::default(),
                attributes: None, material: 0, material_palette: None, primary_visible: true,
            };
            instance.world.0[12] = i as f32;
            instance
        }).collect();
        let mut input = SceneInput { scene, instances, materials: None, maps: None, view: View::default() };
        let mut cache = Extractor::default();
        let mut old = cache.extract(&input).unwrap();
        let buffers = (old.prepared.tris.as_ptr(), old.prepared.sdata.as_ptr());
        input.scene.camera.position.x += 1.;
        input.instances[0].world.0[12] = 10.;
        input.instances[1].primary_visible = false;
        input.instances[2].layer = "layer3".into();
        assert!(cache.same_shading(&input, &old));
        cache.refit(&input, &mut old).unwrap();
        let fresh = Extractor::default().extract(&input).unwrap();
        assert_eq!(buffers, (old.prepared.tris.as_ptr(), old.prepared.sdata.as_ptr()));
        assert_eq!(old.layers, fresh.layers);
        assert_eq!(old.placement_order, fresh.placement_order);
        assert!(same_geometry(&old, &fresh));
        assert!(bytemuck::cast_slice::<_, u8>(&old.prepared.nodes)
            == bytemuck::cast_slice::<_, u8>(&fresh.prepared.nodes));
        assert!(bytemuck::cast_slice::<_, u8>(&old.prepared.sdata)
            == bytemuck::cast_slice::<_, u8>(&fresh.prepared.sdata));
        input.scene.world.hdri.as_mut().unwrap().pixels[1].x = 2.;
        assert!(!cache.same_shading(&input, &old));
        let updated = cache.extract(&input).unwrap();
        assert_ne!(old.world_generation, updated.world_generation);
        assert_ne!(old.environment_generation, updated.environment_generation);
        input.scene.lights[0].center.y += 0.01;
        assert!(!cache.same_shading(&input, &updated));
        let moved = cache.extract(&input).unwrap();
        assert_ne!(updated.world_generation, moved.world_generation);
        assert_eq!(updated.environment_generation, moved.environment_generation);
        assert!(cache.same_shading(&input, &moved));
        input.scene.lights[0].radiance.x += 1.;
        assert!(!cache.same_shading(&input, &moved));
    }

    #[test]
    fn active_vertex_attributes_survive_large_model_edits() {
        use crate::extract::VertexAttributes;
        use std::sync::Arc;

        let stream = |i: usize| VertexAttributes {
            colors: Arc::new(vec![[i as f32 / 1024., 0.25, 0.75, 1.]; 3]),
            secondary_uvs: Arc::new(vec![[0.5, 0.5]; 3]),
            flat_shading: false,
            ..Default::default()
        };
        let active: Vec<_> = (0..600).map(|i| stream(i).shared().unwrap()).collect();
        for (i, old) in active.iter().enumerate() {
            assert!(Arc::ptr_eq(old, &stream(i).shared().unwrap()));
        }
        let mut edited = stream(0);
        Arc::make_mut(&mut edited.colors)[0][0] = 0.5;
        assert!(!Arc::ptr_eq(&active[0], &edited.shared().unwrap()));
        assert_eq!(active[0].colors[0][0], 0.);
        let mut moved_uv = stream(1);
        Arc::make_mut(&mut moved_uv.secondary_uvs)[1][0] = 0.75;
        assert!(!Arc::ptr_eq(&active[1], &moved_uv.shared().unwrap()));
    }

    #[test]
    fn vertex_attributes_shared_interns_exact_bytes_and_evicts_dropped() {
        use crate::extract::VertexAttributes;
        use std::sync::Arc;
        let a = VertexAttributes {
            colors: Arc::new(vec![[0.25, 0.5, 0.75, 1.0]; 4]),
            secondary_uvs: Arc::new(vec![[0.1, 0.2]; 4]),
            flat_shading: false,
            ..Default::default()
        }
        .shared()
        .unwrap();
        let b = VertexAttributes {
            colors: Arc::new(vec![[0.25, 0.5, 0.75, 1.0]; 4]),
            secondary_uvs: Arc::new(vec![[0.1, 0.2]; 4]),
            flat_shading: false,
            ..Default::default()
        }
        .shared()
        .unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        let c = VertexAttributes {
            colors: Arc::new(vec![[0.25, 0.5, 0.75, 1.0]; 4]),
            secondary_uvs: Arc::new(vec![[0.1, 0.2]; 4]),
            flat_shading: true,
            ..Default::default()
        }
        .shared()
        .unwrap();
        assert!(!Arc::ptr_eq(&a, &c));
        let weak = Arc::downgrade(&a);
        drop(a);
        drop(b);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn invalid_camera_focus_and_environment_are_explicit_failures() {
        let mut input = SceneInput {
            scene: crate::swatch::scene(Material::dielectric(Vec3::splat(0.5), 0.5)),
            instances: vec![],
            materials: None,
            maps: None,
            view: View::default(),
        };
        let extracted = Extractor::default().extract(&input).unwrap();
        assert!(validate(&input, &extracted).is_ok());
        input.scene.camera.fov = 0.;
        assert!(validate(&input, &extracted).is_err());
        input.scene.camera.fov = 28.;
        input.scene.camera.focus = Some(v3(f32::NAN, 0., 0.));
        assert!(validate(&input, &extracted).is_err());
        input.scene.camera.focus = None;
        input.scene.environment.0.x = f32::NAN;
        assert!(validate(&input, &extracted).is_err());
        input.scene.environment.0.x = 0.;
        input.scene.camera.position = v3(0., 5., 0.);
        assert!(validate(&input, &extracted).is_err());
        input.view.basis = Some([v3(0., -1., 0.), v3(1., 0., 0.), v3(0., 0., 1.)]);
        assert!(validate(&input, &extracted).is_ok());
    }
    #[test]
    fn secondary_and_physical_maps_cannot_reference_missing_images() {
        let input = SceneInput {
            scene: crate::swatch::scene(Material::dielectric(Vec3::splat(0.5), 0.5)),
            instances: vec![],
            materials: None,
            maps: None,
            view: View::default(),
        };
        let mut extracted = Extractor::default().extract(&input).unwrap();
        extracted.prepared.materials[0].maps2[2] = 0.;
        assert!(validate(&input, &extracted).is_err());
        extracted.prepared.materials[0].maps2[2] = -1.;
        let m = &mut extracted.prepared.materials[0];
        m.imported[5][3] = 1.;
        m.imported[3][2] = 1.38;
        for map in &mut m.physical_maps {
            map.info[0] = -1.;
        }
        assert!(validate(&input, &extracted).is_ok());
        extracted.prepared.materials[0].physical_maps[17].info[0] = 0.;
        assert!(validate(&input, &extracted).is_err());
    }
}

#[cfg(feature = "oidn")]
fn prepare_oidn(
    renderer: &mut Renderer,
    width: u32,
    height: u32,
    half_guides: bool,
    pending: Option<(u32, u32, bool)>,
    timings: &mut FrameTimings,
) -> Result<(), String> {
    // Handles and RefCells stay on their worker. One cache follows that
    // thread's lifetime, including immutable document/source replacement.
    DENOISER.with(|slot| {
        let mut slot = slot
            .try_borrow_mut()
            .map_err(|_| "Reentrant Studio denoise")?;
        timings.oidn_reused = slot.is_some();
        if slot.is_none() {
            let start = std::time::Instant::now();
            *slot = Some(crate::oidn::Denoiser::new()?);
            timings.oidn_init_ms = start.elapsed().as_secs_f64() * 1000.;
        }
        let denoiser = slot.as_ref().unwrap();
        denoiser.set_half_resolution_guides(half_guides);
        denoiser.set_quality(if half_guides {
            crate::oidn::Quality::Balanced
        } else {
            crate::oidn::Quality::High
        });
        if let Some((samples, bounces, reset)) = pending {
            renderer.trace_for_denoising(samples, bounces, reset, 0, denoiser);
        }
        let catcher=renderer.has_shadow_catcher();
        renderer.prepare_frame(
            0,
            Some(&|color, shade, albedo, normal| {
                let mut layers=vec![color];if catcher{layers.push(shade);}
                denoiser.run_layers_interruptible(
                    &mut layers,
                    albedo,
                    normal,
                    4,
                    width as usize,
                    height as usize,
                    None,
                )
            }),
        )?;
        timings.oidn = denoiser.timings();
        Ok(())
    })
}

/// Diagnostic: shifts every Final render's random sequence, so two exports of
/// the same frames measure the estimator's noise rather than one sample of it.
fn salt_offset() -> u32 {
    std::env::var("STUDIO_SALT_OFFSET")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}
