//! Typed Studio seam. Full-scene transport is shared by all layer outputs;
//! masking, effects, opacity and blending remain ordinary compositor passes.
use crate::{
    extract::{SceneInput, SceneRequest, SceneSource},
    service::{LayersApart, RenderedScene, StudioService, Tier},
};
use pm_render::scene3d::provider::{Backend, Picture, Source as RenderSource};
pub use pm_render::scene3d::provider::{Counters, Settings};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub trait Source: SceneSource {
    /// An offline job can finish initializing the denoiser before its first frame.
    /// Paused previews may also request final quality and must stay interactive.
    fn is_offline_export(&self) -> bool { false }

    /// Explicit per-export transport scale; preview and the 2D compositor stay full size.
    fn final_render_scale(&self, _request: &SceneRequest) -> Result<f32,String> {Ok(1.)}

    /// `request`, or the frame it is a motion-blur sample of when a camera cut
    /// lies between the two: the shot before must not show through.
    fn within_shot(&self, request: &SceneRequest) -> Result<SceneRequest, String> {
        Ok(request.clone())
    }

    /// How far the delivered frames on either side of the one at `ticks` lie
    /// from it, or `None` where the export starts or ends, and for whatever is
    /// not delivered frame after frame.
    fn frames_beside(&self, _ticks: i64) -> [Option<i64>; 2] { [None; 2] }

    fn needs_materials(&self, _request: &SceneRequest) -> Result<bool, String> {
        Ok(false)
    }
    fn prewarm_materials(
        &self,
        _renderer: &mut pm_render::Renderer,
        _request: &SceneRequest,
    ) -> Result<(), String> {
        Ok(())
    }
    fn prepare_materials(
        &self,
        _renderer: &mut pm_render::Renderer,
        _request: &SceneRequest,
        _tier: Tier,
    ) -> Result<bool, String> {
        Ok(false)
    }
    /// Authored camera/environment quality; immutable for this request.
    fn final_samples(&self, request: &SceneRequest) -> Result<u32, String>;
    fn splat_layers(&self, _request: &SceneRequest) -> Result<Vec<crate::splats::Layer>, String> {
        Ok(vec![])
    }
}
/// The most texture memory the scenes of one frame may keep.
const MAX_SCENE_BYTES: u64 = 256 << 20;

/// A rendered scene and what it was rendered for.
struct KeptScene {
    tier: Tier,
    interactive: bool,
    /// The layers joined in its one picture, or none when each has its own.
    group: Vec<String>,
    /// Others of the frame's layers have a picture of their own.
    apart: bool,
    /// See [`Backend::show_whole_sky`].
    whole_sky: bool,
    scene: RenderedScene,
}
impl KeptScene {
    fn shows(&self, layer: &str) -> bool {
        self.scene.layers.iter().any(|l| l.layer == layer)
            || self.scene.failures.iter().any(|f| f.layer == layer)
    }
}

/// A delivered video frame as it was traced, before its neighbours are laid
/// over it. See `Pass::centred`.
#[cfg(feature = "oidn")]
struct Shot {
    /// One, or every moment of a motion-blurred frame.
    requests: Vec<SceneRequest>,
    tier: Tier,
    group: Vec<String>,
    whole_sky: bool,
    scene: RenderedScene,
    guide: Option<pm_studio::gpu::FilmGuide>,
    /// The frame that last showed this composition, see `Pass::frames`.
    seen: u64,
}

#[cfg(feature = "oidn")]
impl Shot {
    /// Whether it is a frame of the same film: a composition may have one for
    /// each of its layers.
    fn of(&self, composition: &str, group: &[&str], whole_sky: bool) -> bool {
        self.requests[0].composition == composition && self.whole_sky == whole_sky && self.group.iter().map(String::as_str).eq(group.iter().copied())
    }
}

/// A cut that playback will reach, made ready on another thread by a service
/// of its own.
struct Coming {
    /// The first frames of the next cuts, in the order playback gets to them.
    /// Each has the time of its own composition.
    requests: Arc<Vec<SceneRequest>>,
    /// Which of them is being looked at.
    at: Arc<AtomicUsize>,
    /// How many of them playback got to: those need not be made any more.
    reached: Arc<AtomicUsize>,
    worker: std::thread::JoinHandle<Looked>,
}
#[derive(Default)]
struct Looked {
    /// Cuts to little: now that it is loaded, the frame itself does the rest.
    light: Vec<(SceneRequest, Option<SceneInput>)>,
    shot: Option<(SceneRequest, StudioService, Option<pm_render::Renderer>)>,
    /// What stood by until now, if nothing took its place.
    spare: Option<Spare>,
}
/// The service of the shot on the other side of a cut: one made ready before
/// playback gets there, or the one that was playing. Going over the cut, either
/// way, goes on with it, where one service would load each shot over the other.
/// What it draws is compared with the scene as ever: after an edit it may have
/// more to do, never the wrong picture.
struct Spare {
    shows: Frames,
    service: StudioService,
    /// What draws its live surfaces, if not the one that draws those on screen:
    /// it has their pictures, text and programs.
    capture: Option<pm_render::Renderer>,
    /// It was on screen until now, and still holds what only its next frame
    /// needed. That goes after a frame or two: the GPU may be drawing with it.
    tired: Option<u8>,
}
impl Spare {
    /// See [`StudioService::rest`].
    fn rest(&mut self) {
        self.service.rest();
        if let Some(capture) = &mut self.capture {
            capture.release_idle_targets();
        }
    }
}
/// The frames that show the shot a service holds, as far as is known.
struct Frames {
    composition: String,
    ticks: std::ops::Range<i64>,
}
impl Frames {
    fn any(composition: String) -> Self {
        Self { composition, ticks: i64::MIN..i64::MAX }
    }
    fn has(&self, request: &SceneRequest) -> bool {
        self.composition == request.composition && self.ticks.contains(&request.ticks)
    }
    /// Around `ticks`, those that `other` has are not here.
    fn without(&mut self, other: &Self, ticks: i64) {
        if self.composition != other.composition {
            return;
        }
        if other.ticks.start > ticks {
            self.ticks.end = self.ticks.end.min(other.ticks.start);
        } else if other.ticks.end <= ticks {
            self.ticks.start = self.ticks.start.max(other.ticks.end);
        }
    }
}
/// What a larger scene takes to upload is seen as a pause.
const LIGHT_TRIANGLES: usize = 150_000;
const LIGHT_MAP_BYTES: usize = 32 << 20;
/// A larger scene than this is not held on the GPU next to the one playing.
const COMING_TRIANGLES: usize = 3_000_000;
/// A shot is still worth taking over this long after its first frame.
const COMING_LATE: i64 = pm_protocol::common::TICKS_PER_SECOND as i64;
/// After memory ran short, compositions seen together share one service this
/// long, rather than making a second one for every frame to let go of.
const SHARED_FOR: std::time::Duration = std::time::Duration::from_secs(10);
/// One that stands by for a cut this near is not given up for a later one.
const ABOUT_TO: i64 = pm_protocol::common::TICKS_PER_SECOND as i64 / 2;
/// What is known of the shots of compositions other than the one drawn: the
/// newest this many.
const LIGHT_ELSEWHERE: usize = 8;
/// A nested composition's time is worked out from the one it is in: it may
/// come to its first frame this much sooner.
const NESTED_EARLY: i64 = pm_protocol::common::TICKS_PER_SECOND as i64 / 1000;
/// Frames drawn since the last one that the GPU may still be working on.
const FRAMES_IN_FLIGHT: u8 = 3;
const GIVEN_UP: usize = usize::MAX;

impl Coming {
    /// `requests` are the first frames of the next cuts, in order. `first`:
    /// nothing in 3D was drawn yet, so even a small scene has much to set up.
    fn new(
        gpu: (wgpu::Device, wgpu::Queue),
        source: Arc<dyn Source>,
        requests: Vec<SceneRequest>,
        tier: Tier,
        first: bool,
        playing_in: String,
        spare: Option<Spare>,
    ) -> Option<Self> {
        if requests.is_empty() {
            return None;
        }
        let requests = Arc::new(requests);
        let at = Arc::new(AtomicUsize::new(0));
        let reached = Arc::new(AtomicUsize::new(0));
        let (looking, playing, looked_at) = (at.clone(), reached.clone(), requests.clone());
        let worker = std::thread::Builder::new()
            .name("pm-studio-shot".into())
            .spawn(move || {
                let mut looked = Looked { spare, ..Default::default() };
                for (index, request) in looked_at.iter().cloned().enumerate() {
                    if playing.load(Ordering::Acquire) > looking.load(Ordering::Acquire) {
                        break;
                    }
                    looking.store(index, Ordering::Release);
                    let given_up = || playing.load(Ordering::Acquire) == GIVEN_UP;
                    // Two shots are held at a time, not three.
                    let spare = &mut looked.spare;
                    // Nested in the one playing, say: it needs a service of its own.
                    let first = first || request.composition != playing_in;
                    match Self::look(&gpu, &source, &request, tier, first, &given_up, &mut || *spare = None) {
                        Ok(Ok((service, capture))) => {
                            looked.shot = Some((request, service, capture));
                            break;
                        }
                        Ok(Err(input)) => looked.light.push((request, Some(input))),
                        // Its own frame reports what is wrong with it.
                        Err(_) => looked.light.push((request, None)),
                    }
                }
                looked
            })
            .ok()?;
        Some(Self { requests, at, reached, worker })
    }
    /// Loads the scene of `request`. Unless it is light, draws it too, which
    /// leaves everything the frames after it need: models, pictures and
    /// structures on the GPU, pipelines and scaler.
    fn look(
        (device, queue): &(wgpu::Device, wgpu::Queue),
        source: &Arc<dyn Source>,
        request: &SceneRequest,
        tier: Tier,
        first: bool,
        given_up: &dyn Fn() -> bool,
        make_room: &mut dyn FnMut(),
    ) -> Result<Result<(StudioService, Option<pm_render::Renderer>), SceneInput>, String> {
        let start = std::time::Instant::now();
        // What its surfaces show is part of the scene, and the first picture of
        // that takes the longest: it is drawn here, by a renderer that goes
        // with the shot.
        let mut capture = None;
        if source.needs_materials(request)? {
            let mut renderer = capture_renderer(device, queue);
            capture_materials(&mut renderer, source, request, tier)?;
            capture = (renderer.material_capture_stats().captures > 0).then_some(renderer);
        }
        if given_up() {
            return Err("given up".into());
        }
        let captured = start.elapsed();
        let source = source.as_ref();
        let input = source.moving_scene(request, &[])?;
        let triangles: usize = input.instances.iter().map(|i| i.mesh.indices.len()).sum();
        let maps: usize = input.maps.iter().flat_map(|m| m.layers.iter()).map(|l| l.len()).sum();
        let first = first || capture.is_some();
        if triangles > COMING_TRIANGLES || (!first && triangles <= LIGHT_TRIANGLES && maps <= LIGHT_MAP_BYTES) {
            return Ok(Err(input));
        }
        let mut layers: Vec<String> = Vec::new();
        let beside = source.auxiliary_layers(request)?.into_iter().map(|l| l.id);
        for id in input.instances.iter().map(|i| i.layer.clone()).chain(beside) {
            if !layers.contains(&id) {
                layers.push(id);
            }
        }
        if given_up() {
            return Err("given up".into());
        }
        make_room();
        let loaded = start.elapsed();
        let mut service = StudioService::with_device(device.clone(), queue.clone(), request.width, request.height)?;
        service.synchronous_metalfx_init = true;
        let group: Vec<&str> = layers.iter().map(String::as_str).collect();
        service.standing_by = true;
        service.render_bottom_up_combined(source, request.clone(), tier, &group)?;
        // The first frame with a history has a pipeline of its own.
        if !given_up() {
            service.render_bottom_up_combined(source, request.clone(), tier, &group)?;
        }
        service.standing_by = false;
        service.initialize_in_background();
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!("STUDIO_SHOT_AHEAD ticks={} triangles={triangles} surfaces_ms={:.1} load_ms={:.1} total_ms={:.1}",
                request.ticks, captured.as_secs_f64() * 1000., loaded.as_secs_f64() * 1000., start.elapsed().as_secs_f64() * 1000.);
        }
        Ok(Ok((service, capture)))
    }
    /// What it found, waiting for it.
    fn finish(self) -> Looked {
        self.worker.join().unwrap_or_default()
    }
    fn give_up(self) {
        self.reached.store(GIVEN_UP, Ordering::Release);
    }
}

/// Draws what surfaces show live.
fn capture_renderer(device: &wgpu::Device, queue: &wgpu::Queue) -> pm_render::Renderer {
    let mut renderer = pm_render::Renderer::new(device.clone(), queue.clone());
    // Live screen precomps (e.g. UI mockups with dozens of image layers)
    // easily exceed the 48 MiB default; keep enough still cache to avoid
    // re-decoding from disk across cuts and scrubs.
    renderer.set_image_cache_budget(256 << 20);
    renderer
}
/// The pictures of `request`'s live surfaces, for `source` to answer with.
/// Whether they changed.
fn capture_materials(
    renderer: &mut pm_render::Renderer,
    source: &Arc<dyn Source>,
    request: &SceneRequest,
    tier: Tier,
) -> Result<bool, String> {
    renderer.set_studio_source(
        Some(Arc::new(Adapter(source.clone()))),
        Settings {
            revision: request.revision,
            preview: tier,
            ..Default::default()
        },
    );
    renderer.begin_material_capture_batch();
    let changed = source.prepare_materials(renderer, request, tier);
    renderer.end_material_capture_batch();
    changed
}

struct Pass {
    /// Up to [`reach`] frames before this one, it, and as many after, of every
    /// picture in view: a cut or a nested composition may show two at once, and
    /// layers may be drawn apart.
    #[cfg(feature = "oidn")]
    film: std::collections::VecDeque<Shot>,
    /// The last frame that showed any of them, and the one begun last, counted.
    #[cfg(feature = "oidn")]
    frames: [u64; 2],
    coming: Option<Coming>,
    /// Cuts that were looked at and need nothing more.
    light: Vec<(SceneRequest, Option<SceneInput>)>,
    spare: Option<Spare>,
    /// What `service` holds.
    shows: Frames,
    /// The frame it drew last, how much was in it and how often that changed.
    drawn: Option<(i64, usize, u64)>,
    /// See [`Backend::show_whole_sky`].
    whole_sky: bool,
    /// The compositions traced in this frame and in the one before it.
    traced_in: [Vec<String>; 2],
    /// `spare` holds a composition seen together with the one in `service`:
    /// both are drawn in every frame.
    paired: bool,
    /// When memory last ran short for two.
    short: Option<std::time::Instant>,
    source: Arc<dyn Source>,
    service: Option<StudioService>,
    /// The scenes this frame rendered, one per motion-blur sample, so that
    /// every blurred layer reads its samples from one render of each. The
    /// newest is last and outlives the frame.
    scenes: Vec<KeptScene>,
    /// `scenes` holds only an earlier frame's scene, whose materials this
    /// frame has not checked.
    carried: bool,
    traces: u64,
    splats: Option<crate::splats::Rasterizer>,
    splat_cache: Option<(SceneRequest, Vec<crate::splats::Layer>)>,
    failures: Vec<pm_render::LayerFailure>,
    capture: Option<pm_render::Renderer>,
    /// The request whose materials the source holds, and whether they are
    /// captured for a fast preview and for final output.
    prepared_materials: Option<(SceneRequest, bool, bool)>,
    /// The request [`Self::take_over`] was called for, ahead of its trace.
    arrived: Option<SceneRequest>,
}
impl Pass {
    pub fn new(source: Arc<dyn Source>) -> Self {
        Self {
            #[cfg(feature = "oidn")]
            film: Default::default(),
            #[cfg(feature = "oidn")]
            frames: [0; 2],
            coming: None,
            light: vec![],
            spare: None,
            shows: Frames::any(String::new()),
            drawn: None,
            whole_sky: false,
            traced_in: Default::default(),
            paired: false,
            short: None,
            source,
            service: None,
            scenes: vec![],
            carried: false,
            traces: 0,
            splats: None,
            splat_cache: None,
            failures: vec![],
            capture: None,
            prepared_materials: None,
            arrived: None,
        }
    }
    pub fn replace_source(&mut self, source: Arc<dyn Source>) {
        self.source = source;
        #[cfg(feature = "oidn")]
        self.film.clear();
        self.prepared_materials = None;
        self.scenes.clear();
        self.splat_cache = None;
        self.failures.clear();
    }
    pub fn begin_frame(&mut self) {
        #[cfg(feature = "oidn")]
        {
            self.frames[1] += 1;
        }
        self.prepared_materials = None;
        self.arrived = None;
        self.failures.clear();
        self.scenes.drain(..self.scenes.len().saturating_sub(1));
        self.scenes
            .retain(|kept| !matches!(kept.tier, Tier::QualityRefine { .. }));
        self.carried = !self.scenes.is_empty();
        // A frame that repeats a kept picture traces nothing and tells nothing.
        if !self.traced_in[0].is_empty() {
            self.traced_in.swap(0, 1);
            self.traced_in[0].clear();
            if self.paired && self.traced_in[1].len() < 2 {
                self.paired = false;
                if let Some(spare) = &mut self.spare {
                    spare.rest();
                }
            }
        }
    }
    /// Whether `composition` was traced in this frame or the one before it.
    fn in_view(&self, composition: &str) -> bool {
        self.traced_in.iter().flatten().any(|c| c == composition)
    }
    pub fn counters(&self) -> Counters {
        Counters {
            samples: self.scenes.last().map_or(0, |kept| kept.scene.samples),
            traces: self.traces,
            geometry_uploads: self
                .service
                .as_ref()
                .map_or(0, StudioService::geometry_uploads),
            scene_updates: self
                .service
                .as_ref()
                .map_or(0, StudioService::scene_updates),
            blas_builds: self.service.as_ref().map_or(0, StudioService::blas_builds),
        }
    }
    fn prepare_materials(&mut self, request: &SceneRequest, tier: Tier) -> Result<(), String> {
        // The shot that begins here may have come with what draws them.
        if !matches!(tier, Tier::Final { .. })
            && self.prepared_materials.as_ref().is_none_or(|(prepared, ..)| prepared != request)
            && self.arrived.as_ref() != Some(request)
            && self.source.needs_materials(request)?
        {
            self.take_over(request, tier);
            self.arrived = Some(request.clone());
        }
        let service = self.service.as_ref();
        let gpu = service.and_then(|s| s.device().cloned().zip(s.queue().cloned()));
        let (device, queue) = gpu.ok_or("Studio service is not attached")?;
        self.prepare_materials_on(&device, &queue, request, tier)
    }
    fn prepare_materials_on(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        request: &SceneRequest,
        tier: Tier,
    ) -> Result<(), String> {
        let prepared = Some((
            request.clone(),
            tier == Tier::Fast,
            matches!(tier, Tier::Final { .. }),
        ));
        if self.prepared_materials == prepared { return Ok(()); }
        if !self.source.needs_materials(request)? {
            self.capture = None;
            self.prepared_materials = prepared;
            return Ok(());
        }
        // The shot after this one has a renderer of its own for that, or will.
        let ahead = self.coming.is_some()
            || self.spare.as_ref().is_some_and(|s| {
                s.capture.is_some() && s.shows.composition == request.composition && s.shows.ticks.start > request.ticks
            });
        let capture = self.capture.get_or_insert_with(|| capture_renderer(device, queue));
        capture.set_next_shot_captured(ahead);
        let material_start = std::time::Instant::now();
        let changed = capture_materials(capture, &self.source, request, tier)?;
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!("STUDIO_MATERIAL_TIMING ticks={} screen_precomp_ms={:.3}", request.ticks, material_start.elapsed().as_secs_f64()*1000.);
        }
        if changed {
            // The frame's other samples were rendered with their own captures.
            if std::mem::take(&mut self.carried) {
                self.scenes.clear();
            }
            self.scenes.retain(|kept| kept.scene.request != *request);
            self.splat_cache = None;
        }
        self.prepared_materials = prepared;
        Ok(())
    }
    /// The request the 3D scene is traced at.
    fn traced(&self, request: &SceneRequest, tier: Tier) -> Result<SceneRequest, String> {
        let request = self.source.within_shot(request)?;
        if matches!(tier, Tier::Final { .. }) {
            scaled_export_request(&request, self.source.final_render_scale(&request)?)
        } else {
            Ok(request)
        }
    }
    /// Get the materials and splats of `request` ready.
    fn prepare(&mut self, request: &SceneRequest, tier: Tier) -> Result<(), String> {
        // A frame traced ahead has had its materials.
        #[cfg(feature = "oidn")]
        let ahead = self.film.iter().any(|shot| shot.tier == tier && shot.requests == [request.clone()]);
        #[cfg(not(feature = "oidn"))]
        let ahead = false;
        if !ahead {
            self.prepare_materials(request, tier)?;
        }
        if self
            .splat_cache
            .as_ref()
            .is_none_or(|(key, _)| key != request)
        {
            self.splat_cache = Some((request.clone(), self.source.splat_layers(request)?));
        }
        Ok(())
    }
    /// The first kept scene of this request that `fits`.
    fn kept(
        &self,
        request: &SceneRequest,
        tier: Tier,
        fits: impl Fn(&KeptScene) -> bool,
    ) -> Option<usize> {
        let interactive = self.source.is_interactive_preview();
        self.scenes.iter().position(|kept| {
            kept.tier == tier
                && kept.interactive == interactive
                && kept.scene.request == *request
                && kept.whole_sky == self.whole_sky
                && fits(kept)
        })
    }
    /// Those of the first frames of the next cuts, in order, that nothing is
    /// known of, up to the one that stands by.
    fn unknown<'a>(&self, requests: &'a [SceneRequest]) -> impl Iterator<Item = &'a SceneRequest> {
        // Not after the last frame drawn: a loop will go back there, or frames
        // drawn ahead of the playhead have gone over the cut already.
        let drawn = self.drawn.map(|(ticks, ..)| ticks);
        let behind = move |r: &SceneRequest| r.composition == self.shows.composition && drawn.is_some_and(|at| r.ticks <= at);
        requests
            .iter()
            .filter(move |r| !(behind(r) && self.shows.has(r)))
            .take_while(move |r| !self.spare.as_ref().is_some_and(|s| {
                (behind(r) && s.shows.has(r)) ||
                s.shows.composition == r.composition
                    && (s.shows.ticks.start == r.ticks
                        || (r.composition != self.shows.composition && s.shows.has(r)))
            }))
            // Playback may have changed the size of its pictures since.
            .filter(move |&r| !self.light.iter().any(|(l, _)| {
                l.composition == r.composition && l.revision == r.revision && l.ticks == r.ticks
            }))
    }
    /// The shot that stands by is drawn at the size playback has by then.
    fn resize_standby(&mut self, requests: &[SceneRequest]) {
        if let Some(spare) = &mut self.spare
            && let Some(first) = requests.iter().find(|r| {
                r.composition == spare.shows.composition && spare.shows.ticks.start <= r.ticks && spare.shows.has(r)
            })
        {
            spare.service.expect_size(first.width, first.height);
        }
    }
    /// Whether the next frames are those of the shot that stands by.
    fn about_to_cut(&self) -> bool {
        self.spare.as_ref().zip(self.drawn).is_some_and(|(spare, (ticks, ..))| {
            spare.shows.composition == self.shows.composition
                && (ticks + 1..=ticks + ABOUT_TO).contains(&spare.shows.ticks.start)
        })
    }
    /// Let go of the shots that are not on screen.
    fn forget_shots(&mut self) {
        if let Some(coming) = self.coming.take() {
            coming.give_up();
        }
        self.light.clear();
        if let Some(spare) = self.spare.take() {
            Self::retire(spare);
        }
        if std::mem::take(&mut self.paired) {
            self.short = Some(std::time::Instant::now());
        }
        self.shows = Frames::any(String::new());
    }
    /// Hundreds of megabytes: not in a frame's time.
    fn retire(spare: Spare) {
        let _ = std::thread::Builder::new().name("pm-studio-retire".into()).spawn(move || drop(spare));
    }
    /// When the shot that opens on `first` may be drawn first.
    fn first_ticks(&self, first: &SceneRequest) -> i64 {
        let nested = first.composition != self.shows.composition;
        first.ticks - if nested { NESTED_EARLY } else { 0 }
    }
    /// Take what the worker found, if it is done or `wait` says to wait for it.
    fn collect_coming(&mut self, wait: bool) {
        let Some(coming) = self.coming.take_if(|c| wait || c.worker.is_finished()) else { return };
        let found = coming.finish();
        self.light.extend(found.light);
        let spare = found.shot.map(|(first, service, capture)| Spare {
            shows: Frames { ticks: self.first_ticks(&first)..i64::MAX, composition: first.composition },
            service,
            capture,
            tired: None,
        });
        // Both services are needed in every frame: the cut can wait.
        if self.paired {
            spare.into_iter().chain(found.spare).for_each(Self::retire);
            return;
        }
        // One that came to stand by meanwhile is of a shot just left.
        let Some(spare) = spare.or(found.spare.filter(|_| self.spare.is_none())) else { return };
        if self.shows.composition == spare.shows.composition && self.shows.ticks.contains(&spare.shows.ticks.start) {
            self.shows.ticks.end = spare.shows.ticks.start;
        }
        if let Some(before) = self.spare.replace(spare) {
            Self::retire(before);
        }
    }
    /// Go on with the service that has this frame's shot, if one stands by.
    /// While it is still being made, that does just what this frame would have
    /// to: wait for it.
    fn take_over(&mut self, request: &SceneRequest, tier: Tier) {
        let start = std::time::Instant::now();
        let mut wait = false;
        if let Some(coming) = &self.coming {
            let past = |first: &SceneRequest| {
                (first.composition == request.composition).then(|| request.ticks - self.first_ticks(first))
            };
            if let Some(last) = coming.requests.iter().rposition(|first| past(first).is_some_and(|by| by >= 0)) {
                coming.reached.fetch_max(last + 1, Ordering::AcqRel);
            }
            let first = &coming.requests[coming.at.load(Ordering::Acquire)];
            wait = first.revision == request.revision
                && past(first).is_some_and(|by| (0..=COMING_LATE).contains(&by));
        }
        self.collect_coming(wait);
        if let Some(spare) = self.spare.as_mut().filter(|_| !self.paired)
            && let Some(frames) = &mut spare.tired
        {
            *frames = frames.saturating_sub(1);
            if *frames == 0 {
                spare.tired = None;
                spare.rest();
            }
        }
        if !self.traced_in[0].contains(&request.composition) {
            self.traced_in[0].push(request.composition.clone());
        }
        let mut light = std::mem::take(&mut self.light);
        let mut elsewhere = light.iter().filter(|(r, _)| r.composition != request.composition).count();
        light.retain(|(r, _)| {
            if r.composition == request.composition {
                return r.ticks > request.ticks;
            }
            elsewhere -= 1;
            elsewhere < LIGHT_ELSEWHERE
        });
        self.light = light;
        if self.shows.has(request) {
            return;
        }
        let together = self.shows.composition != request.composition && self.in_view(&self.shows.composition);
        if together && !self.spare.as_ref().is_some_and(|s| s.shows.has(request)) && self.pair(request, tier) {
            return;
        }
        let (Some(spare), Some(service)) = (self.spare.as_mut().filter(|s| s.shows.has(request)), self.service.as_mut()) else {
            if self.shows.composition != request.composition {
                self.shows = Frames::any(request.composition.clone());
                self.drawn = None;
            } else {
                self.go_back(request, tier);
            }
            return;
        };
        std::mem::swap(&mut spare.service, service);
        // Without one of its own it goes on with the one there is.
        if spare.capture.is_some() {
            std::mem::swap(&mut spare.capture, &mut self.capture);
        }
        std::mem::swap(&mut spare.shows, &mut self.shows);
        if together {
            self.paired = true;
            spare.tired = None;
        } else {
            spare.tired = Some(FRAMES_IN_FLIGHT);
        }
        self.drawn = None;
        if !together && std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!("STUDIO_SHOT_TAKEN ticks={} waited_ms={:.1}", request.ticks, start.elapsed().as_secs_f64() * 1000.);
        }
    }
    /// A composition beside another, each with 3D of its own (one nested in the
    /// other, say): one service would load each scene over the other twice in
    /// every frame. The one held now stands by with its scene, and a new one
    /// goes on with `request`. False when they have to share.
    fn pair(&mut self, request: &SceneRequest, tier: Tier) -> bool {
        // A third one in view shares; a still is drawn once.
        // The one before this may also just have been closed.
        if !matches!(tier, Tier::QualityLive | Tier::QualityPlayback)
            || !self.traced_in[0].contains(&self.shows.composition)
            || self.spare.as_ref().is_some_and(|s| {
                s.shows.composition != self.shows.composition && self.in_view(&s.shows.composition)
            })
            || self.short.is_some_and(|at| at.elapsed() < SHARED_FOR)
        {
            return false;
        }
        if !self.set_aside(request) {
            return false;
        }
        self.paired = true;
        self.short = None;
        self.drawn = None;
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!("STUDIO_PAIRED ticks={} composition={}", request.ticks, request.composition);
        }
        true
    }
    /// The service held now stands by with its scene, and a new one goes on with
    /// `request`. False when that is not to be had.
    fn set_aside(&mut self, request: &SceneRequest) -> bool {
        let Some(service) = self.service.as_mut().filter(|s| (1..=COMING_TRIANGLES).contains(&s.holds().0)) else {
            return false;
        };
        let Some(Ok(new)) = service.gpu().map(|(device, queue)| {
            StudioService::with_device(device, queue, request.width, request.height)
        }) else {
            return false;
        };
        let before = Spare {
            service: std::mem::replace(service, new),
            shows: std::mem::replace(&mut self.shows, Frames::any(request.composition.clone())),
            // Both show the same composition's surfaces, or it makes one.
            capture: None,
            tired: None,
        };
        if let Some(before) = self.spare.replace(before) {
            Self::retire(before);
        }
        true
    }
    /// Over a cut that was come across before, to a shot that nothing holds.
    /// Someone goes back and forth over it: rather than each being loaded over
    /// the other every time, the one held now stays.
    fn go_back(&mut self, request: &SceneRequest, tier: Tier) {
        // Between the two frames that a cut was found between, either may show.
        let another = self.drawn.is_some_and(|(ticks, ..)| {
            let last = SceneRequest { ticks, ..request.clone() };
            !self.source.same_shot(&last, request) || self.source.layers_on(&last) != self.source.layers_on(request)
        });
        if !another
            || !matches!(tier, Tier::QualityLive | Tier::QualityPlayback)
            || self.paired
            || self.about_to_cut()
            || self.short.is_some_and(|at| at.elapsed() < SHARED_FOR)
        {
            return;
        }
        let left = self.shows.ticks.clone();
        if !self.set_aside(request) {
            return;
        }
        // It has the frames on the other side of the one that was left.
        self.shows.ticks = if request.ticks < left.start { i64::MIN..left.start } else { left.end..i64::MAX };
        if let Some(spare) = &mut self.spare {
            spare.tired = Some(FRAMES_IN_FLIGHT);
        }
        self.drawn = None;
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!("STUDIO_SHOT_KEPT ticks={}", request.ticks);
        }
    }
    /// Learn from a frame just drawn which frames show the shot held now.
    fn note_drawn(&mut self, request: &SceneRequest) {
        let Some((triangles, replaced)) = self.service.as_ref().map(StudioService::holds) else { return };
        let before = self.drawn.replace((request.ticks, triangles, replaced));
        let Some((ticks, had, count)) = before else { return };
        if count == replaced || ticks == request.ticks || had.max(triangles) <= LIGHT_TRIANGLES {
            let known = &mut self.shows.ticks;
            *known = known.start.min(request.ticks)..known.end.max(request.ticks + 1);
            return;
        }
        // Another shot was loaded over the last one, somewhere between them.
        self.shows.ticks = if ticks < request.ticks { request.ticks..i64::MAX } else { i64::MIN..ticks };
        if let Some(spare) = &self.spare {
            self.shows.without(&spare.shows, request.ticks);
        }
    }
    /// `group`'s picture, where an export takes one for it alone: other 3D
    /// layers of the frame are not in it.
    fn apart(&self, request: &SceneRequest, tier: Tier, group: &[&str]) -> Option<LayersApart> {
        if !matches!(tier, Tier::Final { .. })
            || !self.source.final_quality(request).ok().flatten()
                .is_some_and(|q| q.high || self.source.is_video_sequence())
        {
            return None;
        }
        let order = self.source.layers_on(request);
        let first = order.iter().position(|id| group.contains(&id.as_str()))?;
        if order.iter().all(|id| group.contains(&id.as_str())) {
            return None;
        }
        Some(LayersApart {
            shown: group.iter().map(|id| (*id).to_owned()).collect(),
            above: order[..first].to_vec(),
            whole_sky: self.whole_sky,
        })
    }
    /// See [`Backend::pictures`]: what the service makes of [`Self::apart`].
    fn kinds(&mut self, pictures: &[Vec<&str>], request: &SceneRequest, tier: Tier, moves: bool) -> Result<Vec<Picture>, String> {
        let request = &self.traced(request, tier)?;
        let apart: Vec<_> = pictures.iter().map(|layers| self.apart(request, tier, layers)).collect();
        let divided = vec![Picture::Divided; pictures.len()];
        let strict = self.source.final_quality(request)?
            .is_some_and(|q| q.strict_custom() || (q.custom && !self.source.is_video_sequence()));
        if strict || apart.iter().all(Option::is_none) {
            return Ok(divided);
        }
        let auxiliary = self.source.auxiliary_layers(request)?;
        let sky = auxiliary.iter().find(|layer| layer.include_void);
        if !moves && sky.is_none_or(|sky| pictures[0].contains(&sky.id.as_str())) {
            return Ok(vec![Picture::Whole; pictures.len()]);
        }
        self.prepare(request, tier)?;
        if !self.source.layer_failures(request)?.is_empty() {
            return Ok(divided);
        }
        let input = self.source.scene(request)?;
        let mut objects: Vec<String> = Vec::new();
        for instance in &input.instances {
            if !objects.contains(&instance.layer) {
                objects.push(instance.layer.clone());
            }
        }
        let outputs = crate::service::outputs(&objects, &auxiliary)?;
        Ok(apart
            .iter()
            .map(|apart| {
                let whole = |apart: &LayersApart| apart.of(&outputs, objects.len(), &input.scene).is_some();
                match apart {
                    Some(apart) if whole(apart) => Picture::Whole,
                    Some(apart) if whole(&LayersApart { whole_sky: true, ..apart.clone() }) => Picture::Sky,
                    _ => Picture::Divided,
                }
            })
            .collect())
    }
    /// Trace the scene once for every layer, or with `group` joined in one picture.
    fn trace(&mut self, request: &SceneRequest, tier: Tier, group: &[&str]) -> Result<usize, String> {
        // Another request's scene from an earlier frame was not checked.
        if std::mem::take(&mut self.carried) {
            self.scenes.clear();
        }
        if self.arrived.take().as_ref() != Some(request) {
            self.take_over(request, tier);
        }
        let rendered = match self.centred(std::slice::from_ref(request), tier, group)? {
            Some(rendered) => rendered,
            None => {
                self.prepare_materials(request, tier)?;
                self.render_shot(std::slice::from_ref(request), tier, group)?.ok_or("Studio rendered no frame")?
            }
        };
        self.note_drawn(request);
        let joined = rendered.layers.first().is_some_and(|l| l.layer.is_empty());
        self.keep(KeptScene {
            tier,
            interactive: self.source.is_interactive_preview(),
            group: group.iter().filter(|_| joined).map(|id| (*id).to_owned()).collect(),
            apart: rendered.layers.len() == 1 && self.apart(request, tier, group).is_some(),
            whole_sky: self.whole_sky,
            scene: rendered,
        });
        self.traces += 1;
        Ok(self.scenes.len() - 1)
    }
    /// Trace one frame: one moment of it, or `None` if it cannot be exposed
    /// over several.
    fn render_shot(&mut self, requests: &[SceneRequest], tier: Tier, group: &[&str]) -> Result<Option<RenderedScene>, String> {
        let source = self.source.clone();
        let apart = requests.last().and_then(|request| self.apart(request, tier, group));
        self.service.as_mut().ok_or("Studio service is not attached")?.apart = apart;
        let rendered = match requests {
            [request] => {
                let service = self.service.as_mut().ok_or("Studio service is not attached")?;
                Some(if group.is_empty() {
                    service.render_bottom_up(source.as_ref(), request.clone(), tier)?
                } else {
                    service.render_bottom_up_combined(source.as_ref(), request.clone(), tier, group)?
                })
            }
            #[cfg(feature = "oidn")]
            _ => {
                let mut service = self.service.take().ok_or("Studio service is not attached")?;
                let gpu = service.device().cloned().zip(service.queue().cloned());
                let rendered = service.render_exposure(source.as_ref(), requests, tier, group, &mut |request| {
                    let (device, queue) = gpu.as_ref().ok_or("Studio service is not attached")?;
                    self.prepare_materials_on(device, queue, request, tier)
                });
                self.service = Some(service);
                rendered?
            }
            #[cfg(not(feature = "oidn"))]
            _ => None,
        };
        if let Some(rendered) = &rendered {
            self.report(rendered, tier);
        }
        Ok(rendered)
    }
    #[cfg(not(feature = "oidn"))]
    fn centred(&mut self, _: &[SceneRequest], _: Tier, _: &[&str]) -> Result<Option<RenderedScene>, String> {
        Ok(None)
    }
    /// A delivered video frame averaged with the two before and the two after it,
    /// which takes tracing two frames ahead. `None` for anything else.
    ///
    /// Every frame is traced once: the ones after this are asked for next.
    #[cfg(feature = "oidn")]
    fn centred(&mut self, requests: &[SceneRequest], tier: Tier, group: &[&str]) -> Result<Option<RenderedScene>, String> {
        if !matches!(tier, Tier::Final { .. })
            || !self.source.is_video_sequence()
            || std::env::var_os("STUDIO_NO_EXPORT_TEMPORAL").is_some()
        {
            return Ok(None);
        }
        let Some(shifted) = self.beside(requests) else {
            return Ok(None);
        };
        if self.frames[0] != self.frames[1] {
            // What the last one did not show is over.
            self.film.retain(|shot| shot.seen == self.frames[0]);
            self.frames[0] = self.frames[1];
        }
        let (composition, whole_sky) = (&requests[0].composition, self.whole_sky);
        if self.filmed(requests, tier, group).is_none() {
            // Another picture in the same frame still needs its own.
            self.film.retain(|shot| !shot.of(composition, group, whole_sky));
            if !self.shoot(requests, tier, group)? {
                return Ok(None);
            }
        }
        let request = &requests[0];
        let reach = pm_studio::memory::reach(request.width, request.height);
        // The frames before this one, from near to far, and those after it.
        let shifted = [0, 1].map(|side| {
            let first = shifted[side].clone();
            std::iter::successors(first, |last| self.beside(last)?[side].take()).take(reach).collect::<Vec<_>>()
        });
        // What the frames after cannot show is told when they are asked for.
        for after in &shifted[1] {
            if self.filmed(after, tier, group).is_none() && !matches!(self.shoot(after, tier, group), Ok(true)) {
                break;
            }
        }
        let now = self.filmed(requests, tier, group).ok_or("Studio lost a frame of the export")?;
        let around: Vec<[Option<usize>; 2]> =
            (0..reach).map(|k| [0, 1].map(|side| self.filmed(shifted[side].get(k)?, tier, group))).collect();
        let shot = &self.film[now];
        let mut scene = RenderedScene {
            request: requests[requests.len() - 1].clone(),
            layers: shot.scene.layers.iter().map(|l| crate::service::LayerTexture { layer: l.layer.clone(), texture: l.texture.clone() }).collect(),
            samples: shot.scene.samples,
            adapter: shot.scene.adapter.clone(),
            hardware_rt: shot.scene.hardware_rt,
            timings: shot.scene.timings.clone(),
            failures: shot.scene.failures.clone(),
        };
        if let Some(own) = &shot.guide {
            let service = self.service.as_mut().ok_or("Studio service is not attached")?;
            for layer in &mut scene.layers {
                let around: Vec<_> = around.iter().map(|sides| sides.map(|side| {
                    let shot = &self.film[side?];
                    let picture = shot.scene.layers.iter().find(|l| l.layer == layer.layer)?;
                    Some((&picture.texture, shot.guide.as_ref()?))
                })).collect();
                if let Some(laid) = service.lay_over((&layer.texture, own), around[0], &around[1..], true) {
                    layer.texture = laid;
                }
            }
        }
        for shot in self.film.iter_mut().filter(|shot| shot.of(composition, group, whole_sky)) {
            shot.seen = self.frames[1];
        }
        // The next frame still needs this one, and some before it.
        let mut before = self.film.iter().take(now + 1).filter(|shot| shot.of(composition, group, whole_sky)).count();
        self.film.retain(|shot| {
            let own = before > reach && shot.of(composition, group, whole_sky);
            before -= usize::from(own);
            !own
        });
        Ok(Some(scene))
    }
    /// The delivered frames on either side of this one that show the same
    /// shot, or `None` if this is not a delivered frame.
    #[cfg(feature = "oidn")]
    fn beside(&self, requests: &[SceneRequest]) -> Option<[Option<Vec<SceneRequest>>; 2]> {
        // The frame's own time. A sample of a frame that is blurred some other
        // way is not a frame.
        let own = match requests {
            [request] if request.still.is_none() => request.ticks,
            [_] | [] => return None,
            [first, .., last] => first.ticks + (last.ticks - first.ticks) / 2,
        };
        let steps = self.source.frames_beside(own);
        if steps == [None; 2] {
            return None;
        }
        Some(steps.map(|step| {
            let moved = requests.iter().map(|request| {
                let mut moved = request.clone();
                moved.ticks += step?;
                if let Some(still) = &mut moved.still {
                    Arc::make_mut(still).ticks += step?;
                }
                Some(moved)
            });
            let moved = moved.collect::<Option<Vec<_>>>()?;
            let (there, here) = (&moved[moved.len() / 2], &requests[requests.len() / 2]);
            (self.source.same_shot(there, here) && self.source.layers_on(there) == self.source.layers_on(here)).then_some(moved)
        }))
    }
    /// Trace a frame ahead of its picture, if it can be.
    #[cfg(feature = "oidn")]
    fn shoot(&mut self, requests: &[SceneRequest], tier: Tier, group: &[&str]) -> Result<bool, String> {
        if let [request] = requests {
            self.prepare_materials(request, tier)?;
        }
        let alone = self.beside(requests).is_none_or(|sides| sides.iter().any(Option::is_none));
        let service = self.service.as_mut().ok_or("Studio service is not attached")?;
        service.centred = true;
        service.alone = alone;
        let rendered = self.render_shot(requests, tier, group);
        let service = self.service.as_mut().unwrap();
        service.centred = false;
        let guide = service.take_film_guide();
        let Some(scene) = rendered? else { return Ok(false) };
        self.film.push_back(Shot {
            requests: requests.to_vec(),
            tier,
            group: group.iter().map(|id| (*id).to_owned()).collect(),
            whole_sky: self.whole_sky,
            scene,
            guide,
            seen: self.frames[1],
        });
        Ok(true)
    }
    /// Where the film holds this frame. Frame times are rounded, so those of
    /// one worked out from another's may be a tick off.
    #[cfg(feature = "oidn")]
    fn filmed(&self, requests: &[SceneRequest], tier: Tier, group: &[&str]) -> Option<usize> {
        let near = |a: &SceneRequest, b: &SceneRequest| {
            let still = |r: &SceneRequest| r.still.as_ref().map(|s| (s.ticks, s.moving.clone()));
            let alike = SceneRequest { ticks: b.ticks, still: b.still.clone(), ..a.clone() } == *b;
            alike && (a.ticks - b.ticks).abs() <= 2 && match (still(a), still(b)) {
                (None, None) => true,
                (Some(a), Some(b)) => a.1 == b.1 && (a.0 - b.0).abs() <= 2,
                _ => false,
            }
        };
        self.film.iter().position(|shot| {
            shot.tier == tier
                && shot.of(&requests[0].composition, group, self.whole_sky)
                && shot.requests.len() == requests.len()
                && shot.requests.iter().zip(requests).all(|(a, b)| near(a, b))
        })
    }
    fn report(&self, rendered: &RenderedScene, tier: Tier) {
        let request = &rendered.request;
        if std::env::var_os("STUDIO_TIMINGS").is_some()
            && let Some(service) = &self.service
        {
            let gpu_mb = service
                .allocated_gpu_bytes()
                .map_or(-1.0, |b| b as f64 / (1024.0 * 1024.0));
            eprintln!(
                "STUDIO_FRAME_TIMING ticks={} size={}x{} tier={tier:?} path={:?} samples={} hardware_rt={} prepare_ms={:.3} total_ms={:.3} gpu_alloc_mb={gpu_mb:.1} geometry_uploads={} texture_uploads={} scene_updates={} blas_builds={} pipeline={:?}",
                request.ticks,
                request.width,
                request.height,
                rendered.timings.export_path,
                rendered.samples,
                rendered.hardware_rt,
                rendered.timings.prepare_ms,
                rendered.timings.total_ms,
                service.geometry_uploads(),
                service.texture_uploads(),
                service.scene_updates(),
                service.blas_builds(),
                rendered.timings.pipeline,
            );
            #[cfg(feature = "oidn")]
            eprintln!(
                "STUDIO_OIDN_TIMING ticks={} filter={:?} init_ms={:.3} reused={}",
                request.ticks,
                rendered.timings.oidn,
                rendered.timings.oidn_init_ms,
                rendered.timings.oidn_reused
            );
        }
    }
    fn render_texture(
        &mut self,
        layer: &str,
        request: &SceneRequest,
        tier: Tier,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<wgpu::Texture, String> {
        let request = &self.traced(request, tier)?;
        if !self.carried
            && let Some(at) = self.kept(request, tier, |kept| kept.shows(layer))
        {
            return self.answer(at, layer);
        }
        self.prepare(request, tier)?;
        let service = self.service.as_ref().unwrap();
        let device = service.device().unwrap();
        let queue = service.queue().unwrap();
        let (_, splats) = self.splat_cache.as_ref().unwrap();
        if let Some(splat) = splats.iter().find(|s| s.id == layer) {
            note_failures(&mut self.failures, &self.source.layer_failures(request)?);
            let color = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Studio splat compositor layer"),
                size: wgpu::Extent3d {
                    width: request.width,
                    height: request.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.splats
                .get_or_insert_with(|| crate::splats::Rasterizer::new(device))
                .record(device, queue, encoder, splat, &color)?;
            return Ok(color);
        }
        // A picture of a whole group has no layers of its own to hand out.
        let at = match self.kept(request, tier, |kept| (kept.group.is_empty() && !kept.apart) || kept.shows(layer)) {
            Some(at) => at,
            None if self.apart(request, tier, &[layer]).is_some() => self.trace(request, tier, &[layer])?,
            None => self.trace(request, tier, &[])?,
        };
        self.carried = false;
        self.answer(at, layer)
    }

    /// Adds a scene this frame rendered, giving up the oldest past the budget
    /// and those no other layer can ask for.
    fn keep(&mut self, scene: KeptScene) {
        let bytes = |kept: &KeptScene| -> u64 {
            kept.scene
                .layers
                .iter()
                .map(|l| {
                    let texel = l.texture.format().block_copy_size(None).unwrap_or(8);
                    u64::from(l.texture.width()) * u64::from(l.texture.height()) * u64::from(texel)
                })
                .sum()
        };
        self.scenes.retain(|kept| kept.scene.layers.len() > 1);
        self.scenes.push(scene);
        let mut total: u64 = self.scenes.iter().map(bytes).sum();
        while total > MAX_SCENE_BYTES && self.scenes.len() > 1 {
            total -= bytes(&self.scenes.remove(0));
        }
    }

    /// `layer`'s picture in a kept scene, reporting what the scene left out.
    fn answer(&mut self, at: usize, layer: &str) -> Result<wgpu::Texture, String> {
        let scene = &self.scenes[at].scene;
        note_failures(&mut self.failures, &scene.failures);
        if let Some(failure) = scene.failures.iter().find(|f| f.layer == layer) {
            return Err(failure.message.clone());
        }
        scene
            .layers
            .iter()
            .find(|l| l.layer == layer)
            .map(|l| l.texture.clone())
            .ok_or_else(|| format!("Studio did not produce layer {layer}"))
    }
    #[cfg(not(feature = "oidn"))]
    fn render_exposed_texture(&mut self, _: &[&str], _: &[SceneRequest], _: Tier) -> Result<Option<wgpu::Texture>, String> {
        Ok(None)
    }
    /// Every moment of a motion-blurred frame in one picture.
    #[cfg(feature = "oidn")]
    fn render_exposed_texture(
        &mut self,
        layers: &[&str],
        requests: &[SceneRequest],
        tier: Tier,
    ) -> Result<Option<wgpu::Texture>, String> {
        let requests = requests.iter().map(|r| self.traced(r, tier)).collect::<Result<Vec<_>, _>>()?;
        let rendered = match self.centred(&requests, tier, layers)? {
            Some(rendered) => Some(rendered),
            None => self.render_shot(&requests, tier, layers)?,
        };
        let Some(rendered) = rendered else {
            return Ok(None);
        };
        // Nothing else in the frame asks for this picture.
        self.scenes.clear();
        self.carried = false;
        self.traces += 1;
        Ok(rendered.layers.first().map(|l| l.texture.clone()))
    }
    fn render_layers_texture(
        &mut self,
        layers: &[&str],
        request: &SceneRequest,
        tier: Tier,
    ) -> Result<Option<wgpu::Texture>, String> {
        if tier == Tier::Fast || layers.len() < 2 {
            return Ok(None);
        }
        let request = &self.traced(request, tier)?;
        self.prepare(request, tier)?;
        let (_, splats) = self.splat_cache.as_ref().unwrap();
        if splats.iter().any(|s| layers.contains(&s.id.as_str())) {
            return Ok(None);
        }
        let joined = |kept: &KeptScene| kept.group.iter().map(String::as_str).eq(layers.iter().copied());
        let at = match self
            .kept(request, tier, joined)
            .or_else(|| self.kept(request, tier, |kept| !kept.apart))
        {
            Some(at) => at,
            None => self.trace(request, tier, layers)?,
        };
        self.carried = false;
        let kept = &self.scenes[at];
        note_failures(&mut self.failures, &kept.scene.failures);
        if !kept.scene.failures.is_empty() || !joined(kept) {
            return Ok(None);
        }
        Ok(Some(kept.scene.layers[0].texture.clone()))
    }
}
/// Keep the first failure of each layer.
fn note_failures(known: &mut Vec<pm_render::LayerFailure>, failures: &[pm_render::LayerFailure]) {
    for failure in failures {
        if !known
            .iter()
            .any(|f| f.composition == failure.composition && f.layer == failure.layer)
        {
            known.push(failure.clone());
        }
    }
}
impl Drop for Pass {
    fn drop(&mut self) {
        if let Some(coming) = self.coming.take() {
            coming.give_up();
        }
    }
}
impl Backend for Pass {
    fn focus_grid(&mut self, request: &SceneRequest) -> Option<pm_render::scene3d::provider::FocusGrid> {
        self.service.as_mut()?.focus_grid(request)
    }
    fn expect_motion(&mut self, width: u32, height: u32, moving: bool) -> bool {
        let Some(service) = &mut self.service else { return true };
        let ready = service.expect_motion(width, height, moving);
        // The one drawn beside it changes with it.
        match self.spare.as_mut().filter(|s| {
            self.paired && s.service.last_size().is_some_and(|size| service.last_size() == Some(size))
        }) {
            Some(spare) => spare.service.expect_motion(width, height, moving) && ready,
            None => ready,
        }
    }
    fn expect_shots(&mut self, source: &dyn std::any::Any, requests: &[SceneRequest], tier: Tier) {
        let Some(gpu) = self.service.as_ref().and_then(StudioService::gpu) else { return };
        if tier == Tier::QualityPlayback
            && self.needs_shots(requests)
            && let Some(source) = source.downcast_ref::<Adapter>()
        {
            let new = self.unknown(requests).cloned().collect();
            let first = self.service.as_ref().is_none_or(|s| s.geometry_uploads() == 0);
            let playing_in = self.shows.composition.clone();
            self.coming = Coming::new(gpu, source.0.clone(), new, tier, first, playing_in, self.spare.take());
        }
    }
    fn needs_shots(&mut self, requests: &[SceneRequest]) -> bool {
        self.collect_coming(false);
        if !self.paired {
            self.resize_standby(requests);
        }
        !self.paired && self.coming.is_none() && !self.about_to_cut() && self.unknown(requests).next().is_some()
    }
    fn release_shots(&mut self) {
        self.forget_shots();
    }
    fn holds_shots(&self) -> bool {
        self.coming.is_some() || self.spare.is_some()
    }
    fn release_at_rest(&mut self) {
        #[cfg(feature = "oidn")]
        self.film.clear();
        self.collect_coming(false);
        if let Some(spare) = &mut self.spare {
            spare.rest();
        }
        self.scenes.drain(..self.scenes.len().saturating_sub(1));
        if let Some(service) = &mut self.service {
            service.release_at_rest();
        }
    }
    fn layer_failures(&self) -> &[pm_render::LayerFailure] {
        &self.failures
    }
    fn pick_surface(
        &mut self,
        request: &SceneRequest,
        tier: Tier,
        x: f32,
        y: f32,
    ) -> Result<Option<pm_render::scene3d::provider::SurfaceHit>, String> {
        let _drawing = crate::drawing::begins();
        self.prepared_materials = None;
        self.prepare_materials(request, tier)?;
        self.service
            .as_mut()
            .ok_or("Studio service is not attached")?
            .pick_surface(self.source.as_ref(), request.clone(), tier, x, y)
    }
    fn update_source(&mut self, source: &dyn std::any::Any) -> bool {
        let Some(source) = source.downcast_ref::<Adapter>() else {
            return false;
        };
        self.replace_source(source.0.clone());
        true
    }
    fn begin_frame(&mut self) {
        Pass::begin_frame(self);
    }
    fn prewarm(
        &mut self,
        document: &pm_render::scene3d::provider::Document,
        request: &SceneRequest,
        tier: Tier,
    ) {
        if tier == Tier::Fast
            && let Some(service) = self.service.as_mut()
        {
            let _ = service.prewarm_fast();
        }
        if self.source.needs_materials(request).unwrap_or(false)
            && let Some(service) = self.service.as_ref()
            && let (Some(device), Some(queue)) = (service.device(), service.queue())
        {
            let capture = self
                .capture
                .get_or_insert_with(|| capture_renderer(device, queue));
            capture.prewarm(document);
            let _ = self.source.prewarm_materials(capture, request);
            capture.prewarm_programs(document);
        }
    }
    fn counters(&self) -> Counters {
        Pass::counters(self)
    }
    fn lay_out(&mut self, request: &SceneRequest, tier: Tier) -> Result<Vec<pm_render::LayerFailure>, String> {
        let _drawing = crate::drawing::begins();
        let request = &self.traced(request, tier)?;
        self.prepare(request, tier)?;
        self.source.scene(request)?;
        self.source.layer_failures(request)
    }
    fn render(
        &mut self,
        layer: &str,
        request: &SceneRequest,
        tier: Tier,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<wgpu::Texture, String> {
        let _drawing = crate::drawing::begins();
        self.render_texture(layer, request, tier, encoder)
    }
    fn render_layers(
        &mut self,
        layers: &[&str],
        request: &SceneRequest,
        tier: Tier,
        _encoder: &mut wgpu::CommandEncoder,
    ) -> Result<Option<wgpu::Texture>, String> {
        let _drawing = crate::drawing::begins();
        self.render_layers_texture(layers, request, tier)
    }
    fn render_exposure(
        &mut self,
        layers: &[&str],
        requests: &[SceneRequest],
        tier: Tier,
    ) -> Result<Option<wgpu::Texture>, String> {
        let _drawing = crate::drawing::begins();
        self.render_exposed_texture(layers, requests, tier)
    }
    fn joins(&mut self, layers: &[&str], request: &SceneRequest, tier: Tier) -> bool {
        // Splats are drawn on their own, over the traced scene.
        tier != Tier::Fast
            && self
                .source
                .splat_layers(request)
                .is_ok_and(|splats| !splats.iter().any(|s| layers.contains(&s.id.as_str())))
    }
    fn pictures(&mut self, pictures: &[Vec<&str>], request: &SceneRequest, tier: Tier, moves: bool) -> Vec<Picture> {
        // What fails here is reported where the scene is drawn.
        self.kinds(pictures, request, tier, moves).unwrap_or_else(|_| vec![Picture::Whole; pictures.len()])
    }
    fn show_whole_sky(&mut self, whole: bool) {
        self.whole_sky = whole;
    }
}
/// Freeze a document source onto the generic compositor seam.
pub struct Adapter(pub Arc<dyn Source>);
impl RenderSource for Adapter {
    fn final_samples(&self, request: &SceneRequest) -> Result<u32, String> {
        // Use the same cache key as transport, rather than alternating full
        // and reduced scene evaluation once for every compositor layer.
        let scaled=scaled_export_request(request,self.0.final_render_scale(request)?)?;
        self.0.final_samples(&scaled)
    }
    fn create(
        &self,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
    ) -> Result<Box<dyn Backend>, String> {
        let mut pass = Pass::new(self.0.clone());
        let mut service = StudioService::with_device(device, queue, width, height)?;
        service.synchronous_metalfx_init = self.0.is_offline_export();
        pass.service = Some(service);
        Ok(Box::new(pass))
    }
}

/// Scale only the 3D transport request. The compositor's output dimensions
/// and its 2D layer plans remain unchanged.
pub fn scaled_export_request(request: &SceneRequest, scale: f32) -> Result<SceneRequest, String> {
    if !scale.is_finite() || scale <= 0. || scale > 1. {
        return Err("Studio render scale must be greater than zero and at most one".into());
    }
    if request.width == 0 || request.height == 0 {
        return Err("Studio output is empty".into());
    }
    let mut scaled = request.clone();
    scaled.width = (request.width as f64 * scale as f64).round().max(1.) as u32;
    scaled.height = (request.height as f64 * scale as f64).round().max(1.) as u32;
    Ok(scaled)
}
#[cfg(test)]
mod scale_tests {
    use super::*;
    #[test]
    fn export_scale_preserves_request_identity_and_defaults_to_full_size() {
        let r=SceneRequest{composition:"C".into(),revision:7,ticks:123,width:1920,height:1080, still: None};
        assert_eq!(scaled_export_request(&r,1.).unwrap(),r);
        let small=scaled_export_request(&r,0.75).unwrap();
        assert_eq!((small.width,small.height),(1440,810));
        assert_eq!((&small.composition,small.revision,small.ticks),(&r.composition,r.revision,r.ticks));
        for invalid in [0.,-0.5,1.01,f32::NAN,f32::INFINITY] {
            assert!(scaled_export_request(&r,invalid).is_err());
        }
        let mut tiny=r;tiny.width=1;tiny.height=1;
        assert_eq!(scaled_export_request(&tiny,0.75).unwrap(),tiny);
    }
}
