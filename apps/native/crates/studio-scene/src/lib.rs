//! Native 3D service boundary. Core supplies immutable evaluated scenes through
//! SceneSource; render/export workers own StudioService and share their wgpu
//! device. These APIs never call JS or mutate the kernel's document.
//!
//! `attach` freezes a native kernel scene/resources source onto pm-render's
//! typed Studio hook. Both the viewer worker and windowless export child use it.
//! Unresolved imported/maps/screen resources fail explicitly; see studio.md.
pub use pm_studio3d_engine::OIDN;
pub use pm_studio3d_engine::extract::{
    MeshInstance, SceneInput, SceneRequest, SceneSource, TextureMaps, Transform, View,
};
pub use pm_studio3d_engine::service::{
    Denoise, FastRenderer, FrameTimings, LayerTexture, RenderedScene, StudioService, Tier,
};
pub use pm_studio3d_engine::status::{Failure, LightKind, Progress, RefineProgress, RefineStage};
/// Called on the engine worker; must not perform UI work or wait for the worker.
pub type RefineObserver = std::sync::Arc<dyn Fn(&SceneRequest, RefineProgress) -> bool + Send + Sync>;
/// What a Studio render needs to know about the viewer frame it draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewerFrame {
    /// An Auto or reduced preview. False for Full Quality.
    pub fast: bool,
    /// Newer viewer input has replaced this frame.
    pub superseded: bool,
}
/// The viewer frame being drawn now, or `None` for captures and exports.
pub type ViewerFrameProbe = std::sync::Arc<dyn Fn() -> Option<ViewerFrame> + Send + Sync>;

thread_local! {
    /// Set while a playing viewer draws: its materials may stop decoding.
    /// Captures use a renderer of their own, reached through the compositor on
    /// this same worker. Exact reads and offscreen jobs keep their own policy.
    pub static MATERIAL_PLAYBACK: std::cell::RefCell<Option<pm_render::media::Interrupt>> =
        const { std::cell::RefCell::new(None) };
}

/// The model an object layer shows, when that is a file.
pub fn model_asset_id(layer: &pm_model::Node) -> Option<String> {
    let source = layer.get("d")?.get("data")?.get("object")?.get("source")?;
    let id = pm_eval::node::string(source.get("assetId"))?.to_string_lossy();
    Some(id).filter(|id| !id.is_empty())
}

mod views;
pub use views::{Axis, Pane, ViewCamera, ViewCommand, Views};

/// A viewer's transient Free View (3d-studio.md §4): where the editor camera
/// stands and looks. It never edits the document; captures and exports use
/// the composition's camera. `zoom` scales the lens as the camera's zoom does.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreeView {
    pub eye: [f64; 3],
    pub target: [f64; 3],
    pub zoom: f64,
    #[serde(default)]
    pub ortho: bool,
    #[serde(default)]
    pub roll: f64,
}
impl FreeView {
    pub fn validate(&self) -> Result<(), String> {
        if self
            .eye
            .iter()
            .chain(self.target.iter())
            .any(|v| !v.is_finite() || v.abs() > 1e6)
            || !self.roll.is_finite()
            || !self.zoom.is_finite()
            || self.zoom <= 0.
            || self.zoom > 1e6
            || self
                .eye
                .iter()
                .zip(self.target)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f64>()
                < 1e-12
        {
            return Err(
                "Free View needs finite distinct eye/target points and a positive zoom".into(),
            );
        }
        Ok(())
    }

    /// Exact bits, for cache identities.
    pub fn key(view: Option<Self>) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(v) = view {
            for x in v
                .eye
                .iter()
                .chain(v.target.iter())
                .chain([v.zoom, v.roll, if v.ortho { 1. } else { 0. }].iter())
            {
                x.to_bits().hash(&mut h);
            }
            1u8.hash(&mut h);
        }
        h.finish()
    }
}
/// The editor's Studio camera, converted to the flat-layer projector's lens.
pub fn plane_camera(
    view: &ViewCamera,
    doc: &pm_model::Document,
    composition: &str,
    ticks: i64,
) -> Option<pm_eval::space3d::Camera3d> {
    use pm_eval::space3d::{Camera3d, default_camera_25d, uses_default_25d_camera};
    if *view == ViewCamera::Active {
        return None;
    }
    let comp = pm_eval::Comp::resolve(doc, composition).ok()?;
    let mut ev = pm_eval::Evaluator::new()
        .with_expressions(std::sync::Arc::new(pm_render::expr::PmExprEngine));
    let mut scope = pm_eval::Scope::open(&mut ev, &comp);
    let time = comp.seconds_at(ticks);
    if let ViewCamera::Layer { id } = view {
        let layer = scope.layers().iter().find(|layer| {
            pm_eval::parenting::Role3d::of(layer) == Some(pm_eval::parenting::Role3d::Camera)
                && matches!(layer.get("id").map(pm_model::Node::kind),
                    Some(pm_model::NodeKind::String(value)) if value.as_str() == Some(id.as_str()))
        })?;
        return scope.camera_3d(layer, time).ok();
    }
    let pose = view.pose()?;
    let (width, height) = scope.comp_size();
    // Match the gizmos and the traced viewport. A plane-only composition
    // without a shot still needs its legacy pixel-for-pixel framing.
    let fov = if uses_default_25d_camera(scope.layers())
        && scope.active_camera_3d(time).ok().flatten().is_none()
    {
        default_camera_25d(width, height).fov
    } else {
        pm_eval::space3d::EDITOR_FOV
    };
    let distance = (0..3)
        .map(|i| (pose.eye[i] - pose.target[i]).powi(2))
        .sum::<f64>()
        .sqrt();
    let ortho_height = match view {
        ViewCamera::Orthographic { span, .. } => *span,
        _ => 2. * distance * (fov.to_radians() / 2.).tan(),
    };
    Some(Camera3d {
        position: pose.eye,
        target: pose.target,
        roll: pose.roll,
        fov,
        zoom: pose.zoom,
        ortho: pose.ortho || matches!(view, ViewCamera::Orthographic { .. }),
        ortho_height,
    })
}

/// Transient viewer state. Final uses the composition's saved noise/sample
/// policy; selecting a tier never edits the composition or export override.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Preview {
    Fast,
    #[default]
    Live,
    /// Internal transport state, never stored as a user preference.
    Playback,
    Refine,
    /// Internal: a paused viewer in Auto, once it rests. It looks finished, but
    /// never holds up input: see `settled` in the Studio service.
    Settled,
    Final,
}
impl Preview {
    /// Development-only worker hook until the designer binds the command.
    pub fn debug_default() -> Result<Self, String> {
        #[cfg(debug_assertions)]
        if let Ok(value) = std::env::var("PM_NATIVE_STUDIO_TIER") {
            return Self::parse(&value);
        }
        // Quality follows camera motion and playback automatically. Explicit
        // view overrides and export settings remain independent.
        Ok(Self::Refine)
    }
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "fast" => Ok(Self::Fast),
            "live" => Ok(Self::Live),
            "refine" => Ok(Self::Refine),
            "final" => Ok(Self::Final),
            _ => Err("Studio tier must be fast, live, refine or final".into()),
        }
    }
}

/// Worker-only HDR/RGBE/EXR admission probe; preserve the original dimensions.
pub fn probe_environment(path: &std::path::Path) -> Result<[u32; 2], String> {
    pm_studio3d_engine::environment::EnvironmentMap::load_with_dimensions(path)
        .map(|(_, dimensions)| dimensions)
}

#[cfg(feature = "kernel")]
mod fonts;
#[cfg(feature = "kernel")]
mod native;
#[cfg(feature = "kernel")]
pub use fonts::Fonts;
#[cfg(feature = "kernel")]
pub use native::{DocumentSource, StudioResourceCache};

/// Freeze scene/resources onto the renderer on its worker, for both the viewer
/// and same-executable export child. No document mutation or platform UI work.
#[cfg(feature = "kernel")]
fn keep_electron_renderer(renderer: &mut pm_render::Renderer, doc: &pm_model::Document) -> bool {
    let legacy = is_electron(doc);
    if legacy {
        renderer.set_studio_source(None, Default::default());
    }
    legacy
}
/// Legacy scenes retain their authored Three.js lighting and ACES tone curve.
fn is_electron(doc: &pm_model::Document) -> bool {
    pm_eval::node::is_str(pm_eval::node::member(doc.root(), "render3d"), "electron")
}

#[cfg(feature = "kernel")]
pub fn attach(
    renderer: &mut pm_render::Renderer,
    doc: std::sync::Arc<pm_model::Document>,
    media: &pm_export::render::MediaPaths,
) {
    if keep_electron_renderer(renderer, &doc) {
        return;
    }
    attach_source(
        renderer,
        DocumentSource::new(doc, media.clone()),
        Tier::QualityLive,
    );
}

#[cfg(feature = "kernel")]
pub fn attach_with_preview(
    renderer: &mut pm_render::Renderer,
    doc: std::sync::Arc<pm_model::Document>,
    media: &pm_export::render::MediaPaths,
    request: &SceneRequest,
    preview: Preview,
) -> Result<(), String> {
    attach_with_camera_fonts(
        renderer,
        doc,
        media,
        request,
        preview,
        None::<FreeView>.into(),
        None,
    )
}
#[cfg(feature = "kernel")]
pub fn attach_with_camera_fonts(
    renderer: &mut pm_render::Renderer,
    doc: std::sync::Arc<pm_model::Document>,
    media: &pm_export::render::MediaPaths,
    request: &SceneRequest,
    preview: Preview,
    camera: ViewCamera,
    fonts: Option<Fonts>,
) -> Result<(), String> {
    attach_with_camera_fonts_progress(
        renderer, doc, media, request, preview, camera, fonts, None, None,
    )
}
#[cfg(feature = "kernel")]
pub fn attach_with_camera_fonts_progress(
    renderer: &mut pm_render::Renderer,
    doc: std::sync::Arc<pm_model::Document>,
    media: &pm_export::render::MediaPaths,
    request: &SceneRequest,
    preview: Preview,
    camera: ViewCamera,
    fonts: Option<Fonts>,
    observer: Option<RefineObserver>,
    resource_cache: Option<StudioResourceCache>,
) -> Result<(), String> {
    if keep_electron_renderer(renderer, &doc) {
        return Ok(());
    }
    camera.validate()?;
    let mut source = DocumentSource::new(doc, media.clone())
        .with_native_fonts(fonts)
        .with_camera_for(&request.composition, camera)
        .with_refine_observer(observer);
    if let Some(cache) = resource_cache {
        source = source.with_resource_cache(cache);
    }
    let tier = preview_tier(&source, request, preview)?;
    let source = std::sync::Arc::new(source.with_capture_definitions(renderer.definitions()));
    source.spawn_prewarm(&request.composition);
    attach_arc_source(renderer, source, tier);
    Ok(())
}

#[cfg(feature = "kernel")]
fn preview_tier(
    source: &DocumentSource,
    request: &SceneRequest,
    preview: Preview,
) -> Result<Tier, String> {
    use pm_studio3d_engine::compositor::Source;
    // At rest, use the composition's accelerated production renderer. Keep
    // progressive, interruptible refinement for manual offline settings and
    // small views that cannot use the Metal reconstruction path.
    #[cfg(target_os = "macos")]
    let preview = if preview == Preview::Refine
        && request.width >= 128
        && request.height >= 72
        && source.final_quality(request)?.is_some_and(|q| q.denoise && q.half_resolution_guides)
    {
        Preview::Final
    } else {
        preview
    };
    Ok(match preview {
        Preview::Fast => Tier::Fast,
        Preview::Live => Tier::QualityLive,
        Preview::Playback => Tier::QualityPlayback,
        Preview::Refine => Tier::QualityRefine { samples: 32 },
        Preview::Final => Tier::Final {
            samples: source.final_samples(request)?,
            salt: 1,
            denoise: Denoise::Oidn,
        },
        Preview::Settled => Tier::Final {
            samples: source.final_samples(request)?,
            salt: 1,
            denoise: Denoise::Guided,
        },
    })
}

/// Viewer pose can change while the document, its resolved scene, and
/// resource and material caches stay valid. Selecting a different authored
/// camera still creates a new source because it changes scene resolution.
#[cfg(feature = "kernel")]
pub struct ViewerSource {
    document: std::sync::RwLock<Option<DocumentSource>>,
    revision: u64,
    tier: std::sync::RwLock<Tier>,
}

#[cfg(feature = "kernel")]
impl ViewerSource {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        renderer: &pm_render::Renderer,
        doc: std::sync::Arc<pm_model::Document>,
        media: &pm_export::render::MediaPaths,
        request: &SceneRequest,
        preview: Preview,
        camera: ViewCamera,
        fonts: Option<Fonts>,
        observer: Option<RefineObserver>,
        viewer_frame: Option<ViewerFrameProbe>,
        cache: StudioResourceCache,
        before: Option<&Self>,
    ) -> Result<Option<std::sync::Arc<Self>>, String> {
        if is_electron(&doc) {
            return Ok(None);
        }
        camera.validate()?;
        let mut document = DocumentSource::new(doc, media.clone())
            .with_native_fonts(fonts)
            .with_camera_for(&request.composition, camera)
            .with_refine_observer(observer)
            .with_viewer_frame(viewer_frame)
            .with_resource_cache(cache)
            .with_capture_definitions(renderer.definitions());
        if let Some(before) = before {
            before.read(|before| {
                document.share_captures(before);
                Ok(())
            })?;
        }
        let tier = preview_tier(&document, request, preview)?;
        Ok(Some(std::sync::Arc::new(Self {
            revision: document.revision(),
            document: std::sync::RwLock::new(Some(document)),
            tier: std::sync::RwLock::new(tier),
        })))
    }

    pub fn set_camera(&self, comp: &str, camera: ViewCamera) -> Result<(), String> {
        camera.validate()?;
        let mut document = self
            .document
            .write()
            .map_err(|_| "Studio source lock poisoned")?;
        *document = document
            .take()
            .map(|source| source.with_camera_for(comp, camera));
        Ok(())
    }

    pub fn set_preview(
        &self,
        request: &SceneRequest,
        preview: Preview,
    ) -> Result<bool, String> {
        let next = self.read(|source| preview_tier(source, request, preview))?;
        let mut tier = self
            .tier
            .write()
            .map_err(|_| "Studio tier lock poisoned")?;
        let changed = *tier != next;
        *tier = next;
        Ok(changed)
    }

    /// See [`pm_render::Renderer::expect_studio_shots`].
    pub fn expect_shots(
        self: std::sync::Arc<Self>,
        renderer: &mut pm_render::Renderer,
        requests: &[SceneRequest],
    ) -> Result<(), String> {
        renderer.expect_studio_shots(&pm_studio3d_engine::compositor::Adapter(self), requests, Tier::QualityPlayback)
    }

    pub fn attach(self: &std::sync::Arc<Self>, renderer: &mut pm_render::Renderer) {
        let tier = *self
            .tier
            .read()
            .expect("Studio tier lock poisoned");
        attach_provider(renderer, self.clone(), self.revision, tier);
    }

    fn read<T>(&self, f: impl FnOnce(&DocumentSource) -> Result<T, String>) -> Result<T, String> {
        let document = self
            .document
            .read()
            .map_err(|_| "Studio source lock poisoned")?;
        f(document
            .as_ref()
            .expect("source is restored under the write lock"))
    }
}

#[cfg(feature = "kernel")]
impl SceneSource for ViewerSource {
    fn layer_motion_hints(&self, request: &SceneRequest, layers: &[String]) -> Vec<Option<[f64; 16]>> {
        self.read(|s| Ok(s.layer_motion_hints(request, layers))).unwrap_or_default()
    }

    fn timeline_cap_hints(&self, request: &SceneRequest) -> u32 {
        self.read(|s| Ok(s.timeline_cap_hints(request)))
            .unwrap_or(0)
    }

    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        self.read(|s| s.scene(request))
    }

    fn moving_scene(
        &self,
        request: &SceneRequest,
        held: &[pm_studio3d_engine::extract::MeshInstance],
    ) -> Result<SceneInput, String> {
        self.read(|s| s.moving_scene(request, held))
    }

    fn refine_progress(&self, request: &SceneRequest, progress: RefineProgress) -> bool {
        self.read(|s| Ok(s.refine_progress(request, progress)))
            .unwrap_or(false)
    }

    fn through_shot(&self, request: &SceneRequest) -> bool {
        self.read(|s| Ok(s.through_shot(request))).unwrap_or(true)
    }

    fn is_interactive_preview(&self) -> bool {
        self.read(|s| Ok(s.is_interactive_preview())).unwrap_or(false)
    }

    fn is_cancellable_preview(&self) -> bool {
        self.read(|s| Ok(s.is_cancellable_preview())).unwrap_or(false)
    }

    fn preview_cancelled(&self, request: &SceneRequest) -> bool {
        self.read(|s| Ok(s.preview_cancelled(request))).unwrap_or(true)
    }

    fn is_video_sequence(&self) -> bool {
        self.read(|s| Ok(s.is_video_sequence())).unwrap_or(false)
    }

    fn same_shot(&self, one: &SceneRequest, other: &SceneRequest) -> bool {
        self.read(|s| Ok(s.same_shot(one, other))).unwrap_or(true)
    }

    fn layers_on(&self, request: &SceneRequest) -> Vec<String> {
        self.read(|s| Ok(s.layers_on(request))).unwrap_or_default()
    }

    fn layer_failures(
        &self,
        request: &SceneRequest,
    ) -> Result<Vec<pm_render::LayerFailure>, String> {
        self.read(|s| s.layer_failures(request))
    }

    fn auxiliary_layers(
        &self,
        request: &SceneRequest,
    ) -> Result<Vec<pm_studio3d_engine::extract::AuxiliaryLayer>, String> {
        self.read(|s| s.auxiliary_layers(request))
    }

    fn final_quality(
        &self,
        request: &SceneRequest,
    ) -> Result<Option<pm_studio3d_engine::extract::FinalQuality>, String> {
        self.read(|s| s.final_quality(request))
    }
}

#[cfg(feature = "kernel")]
impl pm_studio3d_engine::compositor::Source for ViewerSource {
    fn within_shot(&self, request: &SceneRequest) -> Result<SceneRequest, String> {
        self.read(|s| s.within_shot(request))
    }

    fn final_samples(&self, request: &SceneRequest) -> Result<u32, String> {
        self.read(|s| s.final_samples(request))
    }

    fn splat_layers(
        &self,
        request: &SceneRequest,
    ) -> Result<Vec<pm_studio3d_engine::splats::Layer>, String> {
        self.read(|s| s.splat_layers(request))
    }

    fn needs_materials(&self, request: &SceneRequest) -> Result<bool, String> {
        self.read(|s| s.needs_materials(request))
    }

    fn prewarm_materials(
        &self,
        renderer: &mut pm_render::Renderer,
        request: &SceneRequest,
    ) -> Result<(), String> {
        self.read(|s| s.prewarm_materials(renderer, request))
    }

    fn prepare_materials(
        &self,
        renderer: &mut pm_render::Renderer,
        request: &SceneRequest,
        tier: Tier,
    ) -> Result<bool, String> {
        self.read(|s| s.prepare_materials(renderer, request, tier))
    }
}

/// Native export command hook. Overrides affect this frozen job only.
#[cfg(feature = "kernel")]
pub fn attach_with_quality(
    renderer: &mut pm_render::Renderer,
    doc: std::sync::Arc<pm_model::Document>,
    media: &pm_export::render::MediaPaths,
    composition: &str,
    quality: serde_json::Value,
) -> Result<(), String> {
    attach_with_export_options(renderer, doc, media, composition, Some(quality), 1., None, false)
}
/// Whether the 3D of `doc` can be drawn at this size, and `renderer`'s card has
/// room for it. A legacy scene keeps to a size of its own and takes little.
pub fn fits(
    renderer: &pm_render::Renderer,
    doc: &pm_model::Document,
    width: u32,
    height: u32,
) -> Result<(), String> {
    if is_electron(doc) {
        return Ok(());
    }
    pm_studio3d_engine::memory::fits(renderer.device(), width, height)
}
/// Whether an export draws one frame after another, each from the last.
pub fn is_sequence(settings: &pm_protocol::priority::ExportSettings) -> bool {
    let (rate, range) = (settings.frame_rate, settings.range);
    let frame = i128::from(pm_protocol::common::TICKS_PER_SECOND) * i128::from(rate.den)
        / i128::from(rate.num.max(1));
    i128::from(range.end.get().saturating_sub(range.start.get())) > frame
        && !matches!(settings.format, pm_protocol::priority::ExportFormat::PngStill { .. })
}
/// The frames of a [sequence](is_sequence), as [`attach_frames`] takes them.
pub fn frames(settings: &pm_protocol::priority::ExportSettings) -> Option<pm_export::schedule::FrameSchedule> {
    let (rate, range) = (settings.frame_rate, settings.range);
    let rate = pm_time::Rate::new(i64::from(rate.num), i64::from(rate.den)).ok()?;
    is_sequence(settings)
        .then(|| pm_export::schedule::FrameSchedule::new(range.start.get(), range.end.get(), rate).ok())
        .flatten()
}
/// Whether [`attach_with_export_options`] can take these for any project.
#[cfg(feature = "kernel")]
pub fn check_export_options(quality: Option<&serde_json::Value>, scale: f32) -> Result<(), String> {
    native::check_export_render_scale(scale)?;
    let project = pm_scene3d::quality::saved(None).map_err(|e| e.to_string())?;
    quality.map_or(Ok(()), |q| {
        pm_scene3d::quality::resolve(&project, q).map(drop).map_err(|e| e.to_string())
    })
}
/// Frozen export options; neither quality nor scale writes the document.
/// `video_sequence` draws the first frame with the same pipeline as the rest.
#[cfg(feature="kernel")]
#[allow(clippy::too_many_arguments)]
pub fn attach_with_export_options(
    renderer:&mut pm_render::Renderer, doc:std::sync::Arc<pm_model::Document>,
    media:&pm_export::render::MediaPaths, composition:&str,
    quality:Option<serde_json::Value>, scale:f32,
    fonts:Option<Fonts>,
    video_sequence: bool,
)->Result<(),String>{
    attach_frames(renderer, doc, media, composition, quality, scale, fonts, video_sequence, None)
}
/// As above, for a delivery that draws every frame of `frames` in turn. Its 3D
/// frames are each averaged with the ones on either side.
#[cfg(feature="kernel")]
#[allow(clippy::too_many_arguments)]
pub fn attach_frames(
    renderer:&mut pm_render::Renderer, doc:std::sync::Arc<pm_model::Document>,
    media:&pm_export::render::MediaPaths, composition:&str,
    quality:Option<serde_json::Value>, scale:f32,
    fonts:Option<Fonts>,
    video_sequence: bool,
    frames: Option<pm_export::schedule::FrameSchedule>,
)->Result<(),String>{
    if keep_electron_renderer(renderer, &doc) { return Ok(()); }
    let mut source=DocumentSource::new(doc,media.clone())
        .with_native_fonts(fonts)
        .with_export_render_scale(scale)?
        .with_video_sequence(video_sequence)
        .with_frames(frames);
    if let Some(quality)=quality {source=source.with_quality_override(composition,quality)?;}
    attach_source(renderer,source,Tier::QualityLive);Ok(())
}
#[cfg(feature = "kernel")]
fn attach_source(renderer: &mut pm_render::Renderer, source: DocumentSource, preview: Tier) {
    let source = std::sync::Arc::new(source.with_capture_definitions(renderer.definitions()));
    attach_arc_source(renderer, source, preview);
}
#[cfg(feature = "kernel")]
fn attach_arc_source(
    renderer: &mut pm_render::Renderer,
    source: std::sync::Arc<DocumentSource>,
    preview: Tier,
) {
    let revision = source.revision();
    attach_provider(renderer, source, revision, preview);
}

#[cfg(feature = "kernel")]
fn attach_provider(
    renderer: &mut pm_render::Renderer,
    source: std::sync::Arc<dyn pm_studio3d_engine::compositor::Source>,
    revision: u64,
    preview: Tier,
) {
    renderer.set_studio_source(
        Some(std::sync::Arc::new(
            pm_studio3d_engine::compositor::Adapter(source),
        )),
        pm_render::scene3d::provider::Settings {
            revision,
            preview,
            denoise: Denoise::Oidn,
            ..Default::default()
        },
    );
}

#[cfg(test)]
mod plane_camera_tests {
    use super::*;

    #[test]
    fn free_view_reprojects_grouped_25d_layers_without_a_camera_layer() {
        let project = r#"{
            "id":"c","w":640,"h":360,"fps":30,"dur":5,
            "layers":[
                {"id":"card","type":"group","threeD":true,"on":true,"from":0,"dur":2,"p":{}},
                {"id":"child","type":"shape","group":"card","on":true,"from":0,"dur":2,
                 "p":{"position.x":{"v":320},"position.y":{"v":180}}},
                {"id":"control","type":"null","threeD":true,"on":true,"from":0,"dur":2,"p":{}},
                {"id":"background","type":"solid","on":true,"from":0,"dur":5,"p":{}}
            ]
        }"#;
        let doc = pm_model::Document::new(Some(pm_model::json::parse(project).unwrap()), 1);
        let default = pm_eval::space3d::default_camera_25d(640., 360.);
        let view = FreeView {
            eye: [1., 0., default.position[2] - 1.],
            target: [1., 0., -1.],
            zoom: 1.,
            ortho: false,
            roll: 0.,
        };
        let camera = plane_camera(&Some(view).into(), &doc, "c", 0).unwrap();
        assert_eq!(camera.position, view.eye);
        assert_eq!(camera.target, view.target);
        assert_eq!(camera.fov, default.fov);

        let comp = pm_eval::Comp::resolve(&doc, "c").unwrap();
        let layers = comp.layers();
        let mut ev = pm_eval::Evaluator::new();
        let mut scope = pm_eval::Scope::open(&mut ev, &comp);
        let shot = scope.plane_matrix(&layers[1], 0., false).unwrap();
        let background = scope.plane_matrix(&layers[3], 0., false).unwrap();
        scope.view_camera = Some(camera);
        assert_ne!(scope.plane_matrix(&layers[1], 0., false).unwrap(), shot);
        assert_eq!(scope.plane_matrix(&layers[3], 0., false).unwrap(), background);
    }
}

#[cfg(test)]
mod preview_tests {
    use super::Preview;
    #[test]
    fn fast_is_a_transient_preview_choice() {
        assert_eq!(Preview::parse("fast").unwrap(),Preview::Fast);
        assert_eq!(Preview::parse("live").unwrap(),Preview::Live);
        assert_eq!(Preview::parse("refine").unwrap(),Preview::Refine);
        assert_eq!(Preview::parse("final").unwrap(),Preview::Final);
    }
}
