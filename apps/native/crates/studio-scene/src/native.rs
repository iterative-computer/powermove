//! Immutable kernel → Studio geometry/resource adapter. Geometry is cached by
//! complete immutable source bytes, separately from animated world transforms.
use super::*;
use pm_studio3d_engine::MaterialExt;
use pm_studio3d_engine::{
    math::{Vec3, srgb_hex, v3},
    mesh::Mesh,
    scene::{Camera, GpuLight, GpuMaterial, Material, Scene, Softbox},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

#[path = "code.rs"]
mod code;
#[path = "departed.rs"]
mod departed;
#[path = "environment.rs"]
mod environment;
#[path = "extrusion.rs"]
mod extrusion;
#[path = "geometry.rs"]
mod geometry;
#[path = "imported.rs"]
mod imported;
#[path = "intrinsic.rs"]
mod intrinsic;
#[path = "maps.rs"]
mod maps;
#[path = "material_capture.rs"]
mod material_capture;
#[path = "material_policy.rs"]
mod material_policy;
#[path = "scatter.rs"]
mod scatter;

/// Bounded strong cache for parsed Studio 3D models & converted meshes owned
/// by an active `Engine` session so document edits / camera moves don't re-read
/// and re-parse multi-megabyte `.glb` files from disk, and background prewarm
/// can populate them before the playhead enters a 3D section. The engine starts
/// a new one when it lets a project go.
#[derive(Clone, Default)]
pub struct StudioResourceCache {
    inner: Arc<Mutex<StudioResourceCacheInner>>,
}
/// A file as it was read: path, length and modification time.
type FileStamp = (std::path::PathBuf, u64, Option<std::time::SystemTime>);

#[derive(Default)]
struct StudioResourceCacheInner {
    resources: Vec<(
        FileStamp,
        Arc<pm_scene3d::render::Resource>,
    )>,
    environments: Vec<(
        FileStamp,
        Arc<pm_studio3d_engine::environment::EnvironmentMap>,
    )>,
    meshes: Vec<Arc<Mesh>>,
    images: Vec<Arc<Vec<u8>>>,
    warming: std::collections::HashSet<FileStamp>,
}
impl StudioResourceCache {
    fn file_stamp(path: &std::path::Path) -> Option<FileStamp> {
        let meta = std::fs::metadata(path).ok()?;
        Some((path.to_path_buf(), meta.len(), meta.modified().ok()))
    }
    fn get_environment(
        &self,
        stamp: &FileStamp,
    ) -> Option<Arc<pm_studio3d_engine::environment::EnvironmentMap>> {
        let inner = self.inner.lock().ok()?;
        inner
            .environments
            .iter()
            .find(|(k, _)| k == stamp)
            .map(|(_, m)| m.clone())
    }
    fn put_environment(
        &self,
        stamp: FileStamp,
        map: Arc<pm_studio3d_engine::environment::EnvironmentMap>,
    ) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(pos) = inner.environments.iter().position(|(k, _)| k == &stamp) {
                inner.environments.remove(pos);
            }
            inner.environments.push((stamp, map));
            trim_environments(&mut inner.environments);
        }
    }
    fn get_resource(
        &self,
        stamp: &FileStamp,
    ) -> Option<Arc<pm_scene3d::render::Resource>> {
        let inner = self.inner.lock().ok()?;
        inner
            .resources
            .iter()
            .find(|(k, _)| k == stamp)
            .map(|(_, r)| r.clone())
    }
    fn put_resource(
        &self,
        stamp: FileStamp,
        resource: Arc<pm_scene3d::render::Resource>,
    ) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(pos) = inner.resources.iter().position(|(k, _)| k == &stamp) {
                inner.resources.remove(pos);
            }
            inner.resources.push((stamp, resource));
            trim_oldest(&mut inner.resources, 32, |((_, bytes, _), _)| *bytes as usize);
        }
    }
    fn retain_warmed(&self, meshes: Vec<Arc<Mesh>>, images: Vec<Arc<Vec<u8>>>) {
        if let Ok(mut inner) = self.inner.lock() {
            for mesh in meshes {
                if !inner.meshes.iter().any(|m| Arc::ptr_eq(m, &mesh)) {
                    inner.meshes.push(mesh);
                }
            }
            trim_oldest(&mut inner.meshes, 512, |mesh| mesh_bytes(mesh));
            for img in images {
                if !inner.images.iter().any(|i| Arc::ptr_eq(i, &img)) {
                    inner.images.push(img);
                }
            }
            trim_oldest(&mut inner.images, 256, |image| image.len());
        }
    }
}

/// Most bytes each list of a [`StudioResourceCache`] keeps alive.
const SHARED_CACHE_BYTES: usize = 512 * 1024 * 1024;

/// Drop the oldest entries over `count` or [`SHARED_CACHE_BYTES`]. The newest
/// always stays, so one large model is not read again for every edit.
fn trim_oldest<T>(entries: &mut Vec<T>, count: usize, bytes: impl Fn(&T) -> usize) {
    let mut kept = 0;
    let first = entries
        .iter()
        .rev()
        .take(count)
        .position(|entry| {
            let before = kept;
            kept += bytes(entry);
            before > 0 && kept > SHARED_CACHE_BYTES
        })
        .unwrap_or(entries.len().min(count));
    entries.drain(..entries.len() - first);
}

fn mesh_bytes(mesh: &Mesh) -> usize {
    std::mem::size_of_val(&*mesh.positions)
        + std::mem::size_of_val(&*mesh.normals)
        + std::mem::size_of_val(&*mesh.uvs)
        + std::mem::size_of_val(&*mesh.indices)
        + std::mem::size_of_val(&*mesh.colors)
        + std::mem::size_of_val(&*mesh.triangle_materials)
}

/// Keep the last four environment maps, within 32 MB.
fn trim_environments<K>(maps: &mut Vec<(K, Arc<pm_studio3d_engine::environment::EnvironmentMap>)>) {
    while maps.len() > 4
        || maps
            .iter()
            .map(|(_, m)| m.pixel_slice().len() * std::mem::size_of::<Vec3>())
            .sum::<usize>()
            > 32 * 1024 * 1024
    {
        maps.remove(0);
    }
}

// A weak reference pins the address (including across Arc::make_mut) without
// keeping a retired pose's vertex arrays alive. Sweep on growth, never evict
// the working set just because a model has more than 512 distinct parts.
type IdentityCache<K, V> = HashMap<usize, (Weak<K>, V)>;

fn remember_identity<K, V>(cache: &mut IdentityCache<K, V>, key: &Arc<K>, value: V) {
    if cache.len() >= 512 && cache.len() == cache.capacity() {
        cache.retain(|_, (key, _)| key.strong_count() != 0);
    }
    cache.insert(Arc::as_ptr(key) as usize, (Arc::downgrade(key), value));
}

pub struct DocumentSource {
    refine_observer: Option<super::RefineObserver>,
    viewer_frame: Option<super::ViewerFrameProbe>,
    shared_resources: Option<StudioResourceCache>,
    text: Mutex<pm_render::text::TextContext>,
    capture_id: u64,
    fonts: Option<super::Fonts>,
    capture_definitions: pm_protocol::definitions::DefinitionSetSnapshot,
    capture_bindings: Mutex<Option<material_capture::Bindings>>,
    capture_plans: Mutex<HashMap<(String, String), Arc<material_capture::Plan>>>,
    material_references: Mutex<HashMap<String, Arc<Vec<(String, Value)>>>>,
    extruded: Mutex<Vec<(String, Arc<pm_scene3d::extrusion::Extrusion>)>>,
    /// The vertex colours of each, and which of its surfaces are white in them:
    /// a title that stands still needs them again for every frame.
    extruded_colors: Mutex<Vec<((String, u8), Arc<pm_studio3d_engine::extract::VertexAttributes>)>>,
    snapshot: pm_kernel::Snapshot,
    media: pm_export::render::MediaPaths,
    meshes: Mutex<HashMap<String, Arc<Mesh>>>,
    mesh_bounds: Mutex<IdentityCache<Mesh, (Vec3, Vec3)>>,
    imported_meshes: Mutex<IdentityCache<pm_scene3d::render::Geometry, Arc<Mesh>>>,
    resources: Mutex<HashMap<String, Arc<pm_scene3d::render::Resource>>>,
    resolved: Mutex<SceneCache>,
    quality_override: Option<(String, Value)>,
    glance: bool,
    // Only frozen export sources set this, including full-size (1.0) jobs.
    export_render_scale: Option<f32>,
    video_sequence: bool,
    frames: Option<pm_export::schedule::FrameSchedule>,
    camera: super::ViewCamera,
    view_composition: Option<String>,
    environment_maps: Mutex<Vec<(String, Arc<pm_studio3d_engine::environment::EnvironmentMap>)>>,
    height_maps: Mutex<Vec<((String, u32), Arc<Vec<f32>>)>>,
    material_images: Mutex<HashMap<String, std::sync::Weak<Vec<u8>>>>,
    vertex_attributes:
        Mutex<HashMap<(usize, usize, bool), Arc<pm_studio3d_engine::extract::VertexAttributes>>>,
    scatter_placements: Mutex<Vec<(String, Arc<Vec<pm_studio3d_engine::scatter::Instance>>)>>,
    timeline_cap_hints: Mutex<HashMap<String, u32>>,
    /// What each composition's last moving picture showed.
    shown: Mutex<HashMap<String, departed::Shown>>,
    failures: Mutex<Option<(SceneRequest, Vec<pm_render::LayerFailure>)>>,
    backdrop_owner: Mutex<Option<(SceneRequest, Option<String>)>>,
}
fn val(v: &Value) -> &Value {
    v.get("v").unwrap_or(v)
}
fn n(p: &Value, k: &str, d: f32) -> f32 {
    val(&p[k]).as_f64().map_or(d, |v| v as f32)
}
fn point(p: &Value, prefix: &str) -> Vec3 {
    v3(
        n(p, &format!("{prefix}X"), 0.),
        n(p, &format!("{prefix}Y"), 0.),
        n(p, &format!("{prefix}Z"), 0.),
    )
}
fn xyz(p: &Value) -> Vec3 {
    v3(n(p, "x", 0.), n(p, "y", 0.), n(p, "z", 0.))
}
fn color(p: &Value, key: &str, default: &str) -> Vec3 {
    srgb_hex(val(&p[key]).as_str().unwrap_or(default))
}
fn shared_mesh_cache() -> &'static Mutex<HashMap<String, std::sync::Weak<Mesh>>> {
    static SHARED: std::sync::OnceLock<Mutex<HashMap<String, std::sync::Weak<Mesh>>>> =
        std::sync::OnceLock::new();
    SHARED.get_or_init(Default::default)
}

#[derive(Default)]
struct SceneCache {
    evaluator: Option<pm_eval::Evaluator>,
    /// Newest last. A motion-blur sample is composed from two resolved times,
    /// and a frame alternates between its samples.
    frames: Vec<(SceneRequest, Option<String>, Arc<pm_scene3d::service::ResolvedScene>)>,
}
/// Resolved scenes kept at once: the frame's own time and two samples of it,
/// each composed and as it is.
const RESOLVED_FRAMES: usize = 5;

/// When `layer` is posed: a layer that does not blur in this motion-blur
/// sample stays at the frame's own time.
pub(super) fn pose_time(request: &SceneRequest, layer: &str) -> f64 {
    let ticks = match &request.still {
        Some(still) if !still.moving.iter().any(|id| id == layer) => still.ticks,
        _ => request.ticks,
    };
    ticks as f64 / pm_protocol::common::TICKS_PER_SECOND as f64
}

/// The shot camera's place in the world, with its picture plane one unit away
/// scaled to the frame's height.
fn shot_plane(r: &pm_scene3d::service::ResolvedScene) -> [f64; 16] {
    let wide = |v: Vec3| [v.x, v.y, v.z].map(f64::from);
    let cp = &r.scene["camera"]["p"];
    let eye = r.camera_position.unwrap_or_else(|| wide(xyz(cp)));
    let target = r
        .camera_id
        .as_ref()
        .and_then(|id| r.targets.get(id))
        .copied()
        .unwrap_or_else(|| wide(point(cp, "target")));
    let span = (f64::from(n(cp, "fov", 45.)).to_radians() / 2.).tan() / f64::from(n(cp, "zoom", 1.));
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
    };
    let unit = |a: [f64; 3]| {
        let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
        (l > 1e-9).then(|| a.map(|v| v / l))
    };
    let forward = unit(sub(target, eye)).unwrap_or([0., 0., -1.]);
    let right = unit(cross(forward, r.camera_up.unwrap_or([0., 1., 0.])))
        .or_else(|| unit(cross(forward, [0., 0., 1.])))
        .unwrap_or([1., 0., 0.]);
    let up = cross(right, forward);
    let (x, y) = (right.map(|v| v * span), up.map(|v| v * span));
    [
        x[0], x[1], x[2], 0., y[0], y[1], y[2], 0., forward[0], forward[1], forward[2], 0., eye[0],
        eye[1], eye[2], 1.,
    ]
}

/// Moves what the camera sees at `sample` to where the camera of `frame` sees
/// the same picture. `None` when the shot camera holds between the two.
fn camera_shift(
    sample: &pm_scene3d::service::ResolvedScene,
    frame: &pm_scene3d::service::ResolvedScene,
) -> Option<[f64; 16]> {
    use pm_scene3d::render::gltf::math::{invert, multiply};
    let (from, to) = (shot_plane(sample), shot_plane(frame));
    (from != to).then(|| multiply(&to, &invert(&from)))
}

/// `frame` with the objects of `moving` as they are in `sample`.
fn with_moving(
    frame: &pm_scene3d::service::ResolvedScene,
    sample: &pm_scene3d::service::ResolvedScene,
    moving: &[String],
) -> pm_scene3d::service::ResolvedScene {
    let mut scene = frame.clone();
    let moves = |id: &Value| id.as_str().is_some_and(|id| moving.iter().any(|m| m == id));
    if let (Some(objects), Some(sampled)) =
        (scene.scene["objects"].as_array_mut(), sample.scene["objects"].as_array())
    {
        for object in objects.iter_mut().filter(|o| moves(&o["id"])) {
            if let Some(new) = sampled.iter().find(|o| o["id"] == object["id"]) {
                object.clone_from(new);
            }
        }
    }
    for id in moving {
        macro_rules! take {
            ($($map:ident)*) => {$(
                if let Some(value) = sample.$map.get(id) {
                    scene.$map.insert(id.clone(), value.clone());
                }
            )*};
        }
        take!(model_worlds parent_worlds opacities occludes);
    }
    scene
}

impl SceneCache {
    fn keep(
        &mut self,
        request: &SceneRequest,
        camera: Option<&str>,
        scene: &Arc<pm_scene3d::service::ResolvedScene>,
    ) {
        if self.frames.len() >= RESOLVED_FRAMES {
            self.frames.remove(0);
        }
        self.frames.push((request.clone(), camera.map(str::to_owned), scene.clone()));
    }
}

/// Puts the calling thread behind what a person waits for.
fn behind_everything() {
    #[cfg(target_vendor = "apple")]
    // SAFETY: sets the calling thread's class; no pointers involved.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

pub(super) fn check_export_render_scale(scale: f32) -> Result<(), String> {
    if scale > 0. && scale <= 1. {
        Ok(())
    } else {
        Err("Studio render scale must be greater than zero and at most one".into())
    }
}

impl DocumentSource {
    pub fn revision(&self) -> u64 {
        self.snapshot.revision
    }
    pub fn new(document: Arc<pm_model::Document>, media: pm_export::render::MediaPaths) -> Self {
        static NEXT_CAPTURE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        // This context supplies extrusion geometry. Canvas2D's smoothed
        // bitmap masks cannot provide the glyph contours it needs.
        let mut text = pm_render::text::TextContext::default();
        text.set_weight(pm_render::text::TextWeight::Exact);
        Self {
            refine_observer: None,
            viewer_frame: None,
            shared_resources: None,
            capture_id: NEXT_CAPTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            fonts: None,
            capture_definitions: Default::default(),
            capture_bindings: Mutex::default(),
            capture_plans: Mutex::default(),
            material_references: Mutex::default(),
            text: Mutex::new(text),
            extruded: Mutex::default(),
            extruded_colors: Mutex::default(),
            snapshot: pm_kernel::Snapshot {
                doc_id: 0,
                revision: document.revision(),
                document,
            },
            media,
            meshes: Mutex::default(),
            mesh_bounds: Mutex::default(),
            imported_meshes: Mutex::default(),
            resources: Mutex::default(),
            resolved: Mutex::default(),
            quality_override: None,
            glance: false,
            export_render_scale: None,
            video_sequence: false,
            frames: None,
            camera: super::ViewCamera::Active,
            view_composition: None,
            environment_maps: Mutex::default(),
            height_maps: Mutex::default(),
            material_images: Mutex::default(),
            vertex_attributes: Mutex::default(),
            scatter_placements: Mutex::default(),
            timeline_cap_hints: Mutex::default(),
            shown: Mutex::default(),
            failures: Mutex::default(),
            backdrop_owner: Mutex::default(),
        }
    }
    pub fn with_export_render_scale(mut self, scale:f32)->Result<Self,String> {
        check_export_render_scale(scale)?;
        self.export_render_scale = Some(scale);
        Ok(self)
    }
    pub fn with_refine_observer(mut self, observer: Option<super::RefineObserver>) -> Self {
        self.refine_observer = observer;
        self
    }
    pub fn with_viewer_frame(mut self, probe: Option<super::ViewerFrameProbe>) -> Self {
        self.viewer_frame = probe;
        self
    }
    pub fn with_video_sequence(mut self, video_sequence: bool) -> Self {
        self.video_sequence = video_sequence;
        self
    }
    /// The frames an export draws in turn.
    pub fn with_frames(mut self, frames: Option<pm_export::schedule::FrameSchedule>) -> Self {
        self.frames = frames;
        self
    }
    pub fn with_resource_cache(mut self, cache: StudioResourceCache) -> Self {
        self.shared_resources = Some(cache);
        self
    }
    /// Preloads imported 3D models referenced by `composition` on a background
    /// worker so entering the 3D section during scrub or playback hits warm
    /// parsed geometry, converted meshes, and decoded textures.
    pub fn spawn_prewarm(self: &Arc<Self>, composition: &str) {
        if self.shared_resources.is_none() {
            return;
        }
        let Ok(comp) = pm_eval::Comp::resolve(&self.snapshot.document, composition) else {
            return;
        };
        let ids: Vec<_> = comp.layers().into_iter()
            .filter(|layer| pm_eval::parenting::Role3d::of(layer) == Some(pm_eval::parenting::Role3d::Object))
            .filter_map(|layer| model_asset_id(layer))
            .collect();
        if ids.is_empty() {
            return;
        }
        let source = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("pm-studio-prewarm".into())
            .spawn(move || {
                behind_everything();
                source.warm_models(ids, u64::MAX);
            });
    }

    /// Runs on a utility worker. Even file metadata can block on cloud media.
    pub fn warm_models(
        &self,
        ids: impl IntoIterator<Item = String>,
        mut remaining_bytes: u64,
    ) {
        let Some(cache) = &self.shared_resources else {
            return;
        };
        let mut seen = std::collections::HashSet::new();
        for asset_id in ids {
            if !seen.insert(asset_id.clone()) {
                continue;
            }
            let Some(path) = self.media.paths.get(&asset_id) else {
                continue;
            };
            let Some(stamp) = StudioResourceCache::file_stamp(path) else {
                continue;
            };
            if cache.get_resource(&stamp).is_some() {
                continue;
            }
            // Budget file bytes, not an estimate of decoded memory. A model
            // outside the speculative budget will load normally at its cut.
            if stamp.1 > remaining_bytes {
                continue;
            }
            let should_warm = cache
                .inner
                .lock()
                .ok()
                .is_some_and(|mut inner| inner.warming.insert(stamp.clone()));
            if !should_warm {
                continue;
            }
            remaining_bytes -= stamp.1;
            if let Ok(resource) = self.resource(&asset_id) {
                let mut warmed_meshes = Vec::new();
                let mut warmed_images = Vec::new();
                if let Ok(parts) = resource.parts(0.) {
                    for part in &parts {
                        if let Ok(mesh) = self.imported_mesh(&part.geometry, part.deformed) {
                            warmed_meshes.push(mesh);
                        }
                    }
                }
                if let pm_scene3d::import::Model::Gltf(model) = &resource.model {
                    let mut seen_imgs = std::collections::HashSet::new();
                    for (tex_idx, tex) in model.textures.iter().enumerate() {
                        if seen_imgs.insert(tex.image)
                            && let Ok(pixels) = imported::image(&resource, tex_idx)
                        {
                            warmed_images.push(pixels);
                        }
                    }
                }
                cache.retain_warmed(warmed_meshes, warmed_images);
            }
            if let Ok(mut inner) = cache.inner.lock() {
                inner.warming.remove(&stamp);
            }
        }
    }
    pub fn with_text_fonts(self, fonts: Box<dyn pm_render::text::TextFonts>) -> Self {
        self.text
            .lock()
            .expect("new text context")
            .set_fonts(Some(fonts));
        self
    }
    pub fn with_native_fonts(mut self, fonts: Option<super::Fonts>) -> Self {
        let made = fonts.as_ref().map(super::Fonts::make);
        self.fonts = fonts;
        match made {
            Some(fonts) => self.with_text_fonts(fonts),
            None => self,
        }
    }
    pub fn with_capture_definitions(
        mut self,
        definitions: pm_protocol::definitions::DefinitionSetSnapshot,
    ) -> Self {
        self.capture_definitions = definitions;
        self
    }
    pub fn with_view(mut self, view: Option<super::FreeView>) -> Self {
        self.camera = view.into();
        self
    }
    pub fn with_view_for(self, composition: &str, view: Option<super::FreeView>) -> Self {
        self.with_camera_for(composition, view.into())
    }
    pub fn with_camera_for(mut self, composition: &str, camera: super::ViewCamera) -> Self {
        self.camera = camera;
        self.view_composition = Some(composition.into());
        self
    }
    fn camera_for(&self, request: &SceneRequest) -> &super::ViewCamera {
        if self
            .view_composition
            .as_ref()
            .is_none_or(|id| id == &request.composition)
        {
            &self.camera
        } else {
            &super::ViewCamera::Active
        }
    }
    /// Resolve one export's override without editing the saved composition.
    pub fn with_quality_override(
        mut self,
        composition: &str,
        patch: Value,
    ) -> Result<Self, String> {
        let request = SceneRequest {
            composition: composition.into(),
            revision: self.snapshot.revision,
            ticks: 0,
            width: 1,
            height: 1,
            still: None,
        };
        let scene = self.resolve(&request)?;
        let current = pm_scene3d::quality::get(&scene.scene).map_err(|e| e.to_string())?;
        let quality = pm_scene3d::quality::resolve(&current, &patch).map_err(|e| e.to_string())?;
        self.quality_override = Some((composition.into(), quality));
        self.glance = patch == "look";
        Ok(self)
    }
    fn resolve(
        &self,
        request: &SceneRequest,
    ) -> Result<Arc<pm_scene3d::service::ResolvedScene>, String> {
        self.resolve_frame(request, true)
    }
    fn resolve_frame(
        &self,
        request: &SceneRequest,
        retain: bool,
    ) -> Result<Arc<pm_scene3d::service::ResolvedScene>, String> {
        if request.revision != self.snapshot.revision {
            return Err("Studio snapshot revision changed".into());
        }
        let mut cached = self
            .resolved
            .lock()
            .map_err(|_| "Studio scene cache poisoned")?;
        let camera = match self.camera_for(request) {
            super::ViewCamera::Layer { id } => Some(id.as_str()),
            _ => None,
        };
        // Projection is independent of output size. A tier query and its
        // reduced-size render can share the resolved scene for the same tick.
        if let Some((_, _, scene)) = cached.frames.iter().find(|(key, view, _)| {
            key.composition == request.composition
                && key.revision == request.revision
                && key.ticks == request.ticks
                && key.still == request.still
                && view.as_deref() == camera
        }) {
            return Ok(scene.clone());
        }
        if let Some(still) = &request.still {
            drop(cached);
            let [frame, sample] = self.still_and_sample(request, still)?;
            let scene = Arc::new(with_moving(&frame, &sample, &still.moving));
            if retain {
                let mut cached = self
                    .resolved
                    .lock()
                    .map_err(|_| "Studio scene cache poisoned")?;
                cached.keep(request, camera, &scene);
            }
            return Ok(scene);
        }
        let scene = Arc::new(
            pm_kernel::commands::scene3d::resolve_scene_with_evaluator(
                &self.snapshot,
                Some(&request.composition),
                request.ticks as f64 / pm_protocol::common::TICKS_PER_SECOND as f64,
                camera,
                cached.evaluator.get_or_insert_with(pm_kernel::commands::scene3d::scene_evaluator),
            )
            .map_err(|e| e.to_string())?,
        );
        if retain {
            cached.keep(request, camera, &scene);
        }
        Ok(scene)
    }
    /// The scene at the frame's own time and at this motion-blur sample.
    fn still_and_sample(
        &self,
        request: &SceneRequest,
        still: &pm_render::scene3d::provider::Still,
    ) -> Result<[Arc<pm_scene3d::service::ResolvedScene>; 2], String> {
        let at = |ticks| self.resolve(&SceneRequest { ticks, still: None, ..request.clone() });
        Ok([at(still.ticks)?, at(request.ticks)?])
    }
    fn resource(&self, id: &str) -> Result<Arc<pm_scene3d::render::Resource>, String> {
        {
            let resources = self
                .resources
                .lock()
                .map_err(|_| "Studio resource cache poisoned")?;
            if let Some(resource) = resources.get(id) {
                return Ok(resource.clone());
            }
        }
        let path = self
            .media
            .paths
            .get(id)
            .ok_or_else(|| format!("3D model geometry is not loaded: {id}"))?;
        let stamp = self
            .shared_resources
            .as_ref()
            .and_then(|_| StudioResourceCache::file_stamp(path));
        if let (Some(cache), Some(stamp)) = (&self.shared_resources, &stamp)
            && let Some(resource) = cache.get_resource(stamp)
        {
            self.resources
                .lock()
                .map_err(|_| "Studio resource cache poisoned")?
                .insert(id.into(), resource.clone());
            return Ok(resource);
        }
        let mut file = std::fs::File::open(path).map_err(|e| format!("3D model resource: {e}"))?;
        use std::io::Read;
        let cap = file
            .metadata()
            .ok()
            .map_or(0, |m| (m.len() as usize).min(pm_scene3d::import::MAX_BYTES));
        let mut bytes = Vec::with_capacity(cap);
        file.by_ref()
            .take(pm_scene3d::import::MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        // Owned imports are copied to content-addressed or `.bin` caches.
        // Their saved format/name describes the decoder; it never grants a
        // file read. The approved media path remains the only byte source.
        let asset = self
            .snapshot
            .document
            .root()
            .and_then(|root| root.get("assets"))
            .and_then(|assets| assets.get(id));
        let name = asset
            .and_then(|asset| asset.get("format"))
            .and_then(|format| {
                format
                    .to_value()
                    .as_str()
                    .map(|format| format!("resource.{format}"))
            })
            .or_else(|| {
                asset
                    .and_then(|asset| asset.get("name"))
                    .and_then(|name| name.to_value().as_str().map(str::to_owned))
            });
        let name = name
            .as_deref()
            .or_else(|| path.to_str())
            .ok_or("Invalid model resource path")?;
        let resource =
            pm_scene3d::render::Resource::load(name, &bytes).map_err(|e| e.to_string())?;
        // Only prewarm decoded images when a shared cache can retain strong refs;
        // otherwise Weak entries expire immediately and force a second decode.
        if let (Some(cache), Some(stamp)) = (&self.shared_resources, stamp) {
            let prewarmed_images = imported::prewarm_images(&resource);
            cache.put_resource(stamp, resource.clone());
            if !prewarmed_images.is_empty() {
                cache.retain_warmed(Vec::new(), prewarmed_images);
            }
        }
        self.resources
            .lock()
            .map_err(|_| "Studio resource cache poisoned")?
            .insert(id.into(), resource.clone());
        Ok(resource)
    }
    fn environment_image(
        &self,
        source: &Value,
    ) -> Result<pm_studio3d_engine::environment::EnvironmentMap, String> {
        let id = source
            .as_str()
            .ok_or("Live layer/composition environment capture is not connected yet")?;
        let path = self
            .media
            .paths
            .get(id)
            .ok_or_else(|| format!("World image is not loaded: {id}"))?;
        let mut cache = self
            .environment_maps
            .lock()
            .map_err(|_| "World image cache poisoned")?;
        if let Some(index) = cache.iter().position(|(key, _)| key == id) {
            let entry = cache.remove(index);
            let image = (*entry.1).clone();
            cache.push(entry);
            return Ok(image);
        }
        drop(cache);
        let stamp = self
            .shared_resources
            .as_ref()
            .and_then(|_| StudioResourceCache::file_stamp(path));
        let image = if let (Some(shared), Some(stamp)) = (&self.shared_resources, &stamp)
            && let Some(cached) = shared.get_environment(stamp)
        {
            cached
        } else {
            let loaded = Arc::new(
                pm_studio3d_engine::environment::EnvironmentMap::load(path)?.into_shared()?,
            );
            if let (Some(shared), Some(stamp)) = (&self.shared_resources, stamp) {
                shared.put_environment(stamp, loaded.clone());
            }
            loaded
        };
        let mut cache = self
            .environment_maps
            .lock()
            .map_err(|_| "World image cache poisoned")?;
        if let Some(index) = cache.iter().position(|(key, _)| key == id) {
            cache.remove(index);
        }
        cache.push((id.into(), image.clone()));
        trim_environments(&mut cache);
        Ok((*image).clone())
    }
    fn mesh(&self, source: &Value) -> Result<Arc<Mesh>, String> {
        let key = serde_json::to_string(source).map_err(|e| e.to_string())?;
        self.cached_mesh(key, || source_mesh(pm_scene3d::to_model(source)))
    }
    /// The mesh of a resolved object. An inline mesh is found by the key its
    /// document node already has, without reading its vertices again.
    fn object_mesh(
        &self,
        r: &pm_scene3d::service::ResolvedScene,
        object: &Value,
    ) -> Result<Arc<Mesh>, String> {
        match object["id"].as_str().and_then(|id| r.meshes.get(id)) {
            Some(shared) => {
                self.cached_mesh(shared.key.to_string(), || source_mesh(shared.source.to_value()))
            }
            None => self.mesh(&object["source"]),
        }
    }
    fn prewarm_imported_meshes(&self, parts: &[pm_scene3d::render::Part]) -> Result<(), String> {
        let animated = parts.iter().any(|part| part.deformed);
        if parts.len() <= 1 && !animated {
            return Ok(());
        }
        let missing: Vec<_> = {
            let mut cache = self
                .imported_meshes
                .lock()
                .map_err(|_| "Studio imported mesh cache poisoned")?;
            // Resource::parts has just replaced any superseded poses. Do
            // not wait for hundreds of large deformed meshes to accumulate.
            if animated {
                cache.retain(|_, (source, _)| source.strong_count() != 0);
            }
            let mut seen = std::collections::HashSet::new();
            parts
                .iter()
                .filter_map(|part| {
                    let ptr = Arc::as_ptr(&part.geometry) as usize;
                    if !cache.contains_key(&ptr) && seen.insert(ptr) {
                        Some(part)
                    } else {
                        None
                    }
                })
                .collect()
        };
        if missing.len() <= 1 {
            return Ok(());
        }
        // Reuse meshes already converted and retained in the shared cache
        // before spending CPU converting and validating them again after edits.
        let mut to_build = Vec::with_capacity(missing.len());
        // Hash outside the locks. Use the same local → shared lock order as
        // cached_mesh, and never hold imported_meshes while acquiring either.
        let keys = pm_model::parallel::map(missing.len(), |i| {
            format!("asset:{}", pm_scene3d::render::geometry_key(&missing[i].geometry))
        });
        {
            let mut local_meshes = self
                .meshes
                .lock()
                .map_err(|_| "Studio geometry cache poisoned")?;
            let shared = shared_mesh_cache()
                .lock()
                .map_err(|_| "Studio shared mesh cache poisoned")?;
            let mut imported_cache = self
                .imported_meshes
                .lock()
                .map_err(|_| "Studio imported mesh cache poisoned")?;
            for (part, key) in missing.into_iter().zip(keys) {
                let existing = local_meshes
                    .get(&key)
                    .cloned()
                    .or_else(|| shared.get(&key).and_then(std::sync::Weak::upgrade));
                if let Some(arc) = existing {
                    if !part.deformed {
                        local_meshes.entry(key).or_insert_with(|| arc.clone());
                    }
                    remember_identity(&mut imported_cache, &part.geometry, arc);
                } else {
                    to_build.push((part, key));
                }
            }
        }
        if to_build.is_empty() {
            return Ok(());
        }
        let built = pm_model::parallel::map(to_build.len(), |i| {
            let mesh = convert_mesh(&to_build[i].0.geometry);
            pm_studio3d_engine::extract::validate_mesh(&mesh, None)?;
            let bounds = mesh.bounds();
            Ok::<_, String>((mesh, bounds))
        });
        for ((part, key), item) in to_build.into_iter().zip(built) {
            let (mesh, bounds) = item?;
            let arc = self.cached_mesh_validated(key, part.deformed, || Ok(mesh))?;
            {
                let mut cache = self
                    .imported_meshes
                    .lock()
                    .map_err(|_| "Studio imported mesh cache poisoned")?;
                remember_identity(&mut cache, &part.geometry, arc.clone());
            }
            {
                let mut bcache = self
                    .mesh_bounds
                    .lock()
                    .map_err(|_| "Studio mesh bounds cache poisoned")?;
                remember_identity(&mut bcache, &arc, bounds);
            }
        }
        Ok(())
    }
    fn imported_mesh(
        &self,
        geometry: &Arc<pm_scene3d::render::Geometry>,
        deformed: bool,
    ) -> Result<Arc<Mesh>, String> {
        let key = Arc::as_ptr(geometry) as usize;
        {
            let cache = self.imported_meshes.lock().map_err(|_| "Studio imported mesh cache poisoned")?;
            if let Some((_, mesh)) = cache.get(&key) {
                return Ok(mesh.clone());
            }
        }
        let key = format!("asset:{}", pm_scene3d::render::geometry_key(geometry));
        let mesh = self.cached_mesh_validated(key, deformed, || {
            let mesh = convert_mesh(geometry);
            pm_studio3d_engine::extract::validate_mesh(&mesh, None)?;
            Ok(mesh)
        })?;
        let mut cache = self.imported_meshes.lock().map_err(|_| "Studio imported mesh cache poisoned")?;
        remember_identity(&mut cache, geometry, mesh.clone());
        Ok(mesh)
    }
    fn cached_mesh(
        &self,
        key: String,
        build: impl FnOnce() -> Result<Mesh, String>,
    ) -> Result<Arc<Mesh>, String> {
        self.cached_mesh_validated(key, false, || {
            let mesh = build()?;
            pm_studio3d_engine::extract::validate_mesh(&mesh, None)?;
            Ok(mesh)
        })
    }
    // The bulk import path already validates meshes on worker threads.
    fn cached_mesh_validated(
        &self,
        key: String,
        deformed: bool,
        build: impl FnOnce() -> Result<Mesh, String>,
    ) -> Result<Arc<Mesh>, String> {
        let mut meshes = self
            .meshes
            .lock()
            .map_err(|_| "Studio geometry cache poisoned")?;
        if let Some(mesh) = meshes.get(&key) {
            return Ok(mesh.clone());
        }
        // Share immutable derived geometry across snapshot/provider replacement.
        // Weak entries keep neither old documents nor mesh data alive.
        let shared = shared_mesh_cache();
        if let Some(mesh) = shared
            .lock()
            .map_err(|_| "Studio shared mesh cache poisoned")?
            .get(&key)
            .and_then(std::sync::Weak::upgrade)
        {
            if !deformed { meshes.insert(key, mesh.clone()); }
            return Ok(mesh);
        }
        let mesh = Arc::new(build()?);
        let mut cache = shared
            .lock()
            .map_err(|_| "Studio shared mesh cache poisoned")?;
        // A concurrent snapshot may have completed the same conversion.
        if let Some(existing) = cache.get(&key).and_then(Weak::upgrade) {
            if !deformed { meshes.insert(key, existing.clone()); }
            return Ok(existing);
        }
        if cache.len() >= 512 && cache.len() == cache.capacity() {
            cache.retain(|_, mesh| mesh.strong_count() != 0);
        }
        cache.insert(key.clone(), Arc::downgrade(&mesh));
        drop(cache);
        // The identity cache already owns the active pose. Inserting every
        // time sample here would retain an entire animation in the document.
        if !deformed {
            if let Some(shared_resources) = &self.shared_resources {
                shared_resources.retain_warmed(vec![mesh.clone()], Vec::new());
            }
            meshes.insert(key, mesh.clone());
        }
        Ok(mesh)
    }
}
fn source_mesh(source: pm_model::Value) -> Result<Mesh, String> {
    let pm_model::Value::Object(map) = source else {
        return Err("Invalid Studio source".into());
    };
    let mut mesh = convert_mesh(&pm_render::scene3d::model::source_of(&map)?.geometry());
    // Linear RGB is part of the immutable source and shares its cache lifetime.
    if let Some(pm_model::Value::Object(inline)) = map.get("mesh")
        && let Some(pm_model::Value::Array(rgb)) = inline.get("colors")
    {
        if rgb.len() != mesh.positions.len() * 3 {
            return Err("Expected one RGB triple per Studio vertex".into());
        }
        let component = |v: &pm_model::Value| match v {
            pm_model::Value::Number(c) if (0.0..=1.0).contains(c) => Ok(*c as f32),
            _ => Err("Invalid Studio vertex color"),
        };
        for c in rgb.chunks_exact(3) {
            mesh.colors.push(v3(component(&c[0])?, component(&c[1])?, component(&c[2])?));
        }
    }
    Ok(mesh)
}
/// The widest an agent's look is shown (`AGENT_LOOK_WIDTH` in the app).
const GLANCE_WIDTH: f32 = 720.;
impl pm_studio3d_engine::compositor::Source for DocumentSource {
    fn is_offline_export(&self) -> bool {
        self.export_render_scale.is_some()
    }
    fn final_render_scale(&self, request: &SceneRequest) -> Result<f32, String> {
        let scale = self.export_render_scale.unwrap_or(1.);
        // An effect such as a glow has the whole frame drawn at its full size
        // and then shrunk. The 3D in a glance needs no more than is shown.
        Ok(if self.glance { scale.min(GLANCE_WIDTH / request.width.max(1) as f32) } else { scale })
    }
    fn within_shot(&self, request: &SceneRequest) -> Result<SceneRequest, String> {
        if let Some(still) = &request.still {
            let [frame, sample] = self.still_and_sample(request, still)?;
            if frame.camera_id != sample.camera_id {
                return Ok(SceneRequest { ticks: still.ticks, still: None, ..request.clone() });
            }
        }
        Ok(request.clone())
    }
    fn frames_beside(&self, ticks: i64) -> [Option<i64>; 2] {
        let Some(frames) = self.frames else { return [None; 2] };
        let unit = i128::from(frames.rate.den()) * i128::from(pm_protocol::common::TICKS_PER_SECOND);
        let since = (i128::from(ticks) - i128::from(frames.start)) * i128::from(frames.rate.num());
        let n = (2 * since + unit).div_euclid(2 * unit) as i64;
        let count = frames.frames as i64;
        // Between two frames there is only a sample of one.
        if !(0..count).contains(&n) || (frames.tick_at(n) - ticks).abs() > 2 {
            return [None; 2];
        }
        [n - 1, n + 1].map(|m| (0..count).contains(&m).then(|| frames.tick_at(m) - frames.tick_at(n)))
    }
    fn needs_materials(&self, request: &SceneRequest) -> Result<bool, String> {
        Ok(!self.material_references(request)?.is_empty())
    }
    fn prewarm_materials(
        &self,
        renderer: &mut pm_render::Renderer,
        _request: &SceneRequest,
    ) -> Result<(), String> {
        self.bind_capture_renderer(renderer)
    }
    fn prepare_materials(
        &self,
        renderer: &mut pm_render::Renderer,
        request: &SceneRequest,
        tier: Tier,
    ) -> Result<bool, String> {
        self.capture_materials(renderer, request, tier)
    }
    fn splat_layers(
        &self,
        request: &SceneRequest,
    ) -> Result<Vec<pm_studio3d_engine::splats::Layer>, String> {
        let resolved = self.resolve(request)?;
        let mut layers = vec![];
        for object in resolved.scene["objects"]
            .as_array()
            .ok_or("Studio scene has no objects")?
        {
            if val(&object["p"]["visible"]) == false {
                continue;
            }
            let Some(asset) = object["source"]["assetId"].as_str() else {
                continue;
            };
            // Only point-cloud / Gaussian splat formats can decode as Model::Splats.
            // Skip ordinary mesh formats (.glb/.gltf/.obj/.fbx/.stl/.usdz) so
            // querying splat layers never reads, hashes, or parses mesh files.
            if let Some(asset_node) = self
                .snapshot
                .document
                .root()
                .and_then(|root| root.get("assets"))
                .and_then(|assets| assets.get(asset))
            {
                let ext = asset_node
                    .get("format")
                    .and_then(|v| v.to_value().as_str().map(str::to_ascii_lowercase))
                    .or_else(|| {
                        asset_node
                            .get("name")
                            .and_then(|v| v.to_value().as_str().map(str::to_owned))
                            .and_then(|n| {
                                std::path::Path::new(&n)
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .map(str::to_ascii_lowercase)
                            })
                    });
                if let Some(ext) = ext.as_deref()
                    && !matches!(ext, "ply" | "splat" | "spz" | "ksplat" | "sog")
                {
                    continue;
                }
            }
            let Ok(resource) = self.resource(asset) else {
                continue;
            };
            let pm_scene3d::import::Model::Splats(data) = &resource.model else {
                continue;
            };
            let id = object["id"].as_str().ok_or("Splat layer has no ID")?;
            let Ok((center, radius)) = data.normalization() else {
                continue;
            };
            let math = pm_scene3d::render::gltf::math::compose(
                center.map(|v| -v),
                [0., 0., 0., 1.],
                [1.; 3],
            );
            let scale = pm_scene3d::render::gltf::math::compose(
                [0.; 3],
                [0., 0., 0., 1.],
                [1. / radius, -1. / radius, -1. / radius],
            );
            let world = pm_scene3d::render::gltf::math::multiply(
                resolved
                    .model_worlds
                    .get(id)
                    .ok_or("Splat transform unavailable")?,
                &pm_scene3d::render::gltf::math::multiply(&scale, &math),
            );
            let scene = self.scene(request)?;
            layers.push(pm_studio3d_engine::splats::Layer {
                id: id.into(),
                data: Arc::new(
                    data.splats
                        .iter()
                        .map(|g| pm_studio3d_engine::splats::Gaussian {
                            center: g.center,
                            covariance: g.covariance,
                            rgba: g.rgba,
                        })
                        .collect(),
                ),
                world: Transform(world.map(|v| v as f32)),
                camera: scene.scene.camera,
                basis: scene.view.basis,
                near: n(&resolved.scene["camera"]["p"], "near", 0.01),
                far: n(&resolved.scene["camera"]["p"], "far", 10000.),
            });
        }
        Ok(layers)
    }
    fn final_samples(&self, request: &SceneRequest) -> Result<u32, String> {
        if let Some(quality) = self.final_quality(request)? {
            return Ok(quality.max_samples);
        }
        Ok(self.resolve(request)?.scene["environment"]["samples"]
            .as_u64()
            .unwrap_or(64) as u32)
    }
}
impl SceneSource for DocumentSource {
    fn timeline_cap_hints(&self, request: &SceneRequest) -> u32 {
        if let Ok(cached) = self.timeline_cap_hints.lock()
            && let Some(&hints) = cached.get(&request.composition)
        {
            return hints;
        }
        let mut hints = 0u32;
        if let Ok(comp) = pm_eval::Comp::resolve(&self.snapshot.document, &request.composition) {
            let mut has_imported = false;
            let mut has_legacy_maps = self
                .material_references(request)
                .is_ok_and(|refs| !refs.is_empty());
            let mut has_clearcoat = false;
            for layer in comp.layers() {
                if pm_eval::parenting::Role3d::of(layer) != Some(pm_eval::parenting::Role3d::Object)
                {
                    continue;
                }
                let Some(obj) = layer
                    .get("d")
                    .and_then(|d| d.get("data"))
                    .and_then(|d| d.get("object"))
                else {
                    continue;
                };
                if pm_eval::node::string(obj.get("source").and_then(|s| s.get("assetId")))
                    .is_some_and(|s| !s.to_string_lossy().is_empty())
                {
                    has_imported = true;
                }
                if let Some(mat) = obj.get("material") {
                    if mat.get("maps").is_some() {
                        has_legacy_maps = true;
                    }
                    if pm_eval::node::number(mat.get("clearcoat")).is_some_and(|v| v > 0.0) {
                        has_clearcoat = true;
                    }
                }
            }
            if has_imported {
                hints |= pm_studio3d_engine::gpu::TIMELINE_CAP_IMPORTED_EXT_MAPS
                    | pm_studio3d_engine::gpu::TIMELINE_CAP_IMPORTED_NORMALS
                    | pm_studio3d_engine::gpu::TIMELINE_CAP_CLEARCOAT;
                if self
                    .final_quality(request)
                    .ok()
                    .flatten()
                    .is_none_or(|q| q.caustics)
                {
                    hints |= pm_studio3d_engine::gpu::TIMELINE_CAP_CAUSTICS;
                }
            }
            if has_clearcoat {
                hints |= pm_studio3d_engine::gpu::TIMELINE_CAP_CLEARCOAT;
            }
            if has_legacy_maps {
                hints |= pm_studio3d_engine::gpu::TIMELINE_CAP_LEGACY_MAPS;
            }
        }
        if let Ok(mut cached) = self.timeline_cap_hints.lock() {
            cached.insert(request.composition.clone(), hints);
        }
        hints
    }
    fn layer_motion_hints(&self, request: &SceneRequest, layers: &[String]) -> Vec<Option<[f64; 16]>> {
        // Lookahead can reuse tracks and the current pose. A speculative
        // pose must not evict the scene still needed by the compositor.
        let Ok(scene) = self.resolve_frame(request, false) else { return Vec::new() };
        layers.iter().map(|id| scene.model_worlds.get(id).copied()).collect()
    }

    fn refine_progress(&self, request: &SceneRequest, progress: super::RefineProgress) -> bool {
        self.refine_observer.as_ref().is_none_or(|f| f(request,progress))
    }
    fn through_shot(&self, request: &SceneRequest) -> bool {
        matches!(self.camera_for(request), super::ViewCamera::Active | super::ViewCamera::Layer { .. })
    }
    fn is_interactive_preview(&self) -> bool {
        self.viewer_frame.as_ref().and_then(|f| f()).is_some_and(|v| v.fast)
    }
    fn is_cancellable_preview(&self) -> bool {
        self.viewer_frame.as_ref().and_then(|f| f()).is_some()
    }
    fn preview_cancelled(&self, _request: &SceneRequest) -> bool {
        self.viewer_frame.as_ref().and_then(|f| f()).is_some_and(|v| v.superseded)
    }
    fn is_video_sequence(&self) -> bool {
        self.video_sequence
    }
    fn same_shot(&self, one: &SceneRequest, other: &SceneRequest) -> bool {
        match (self.resolve(one), self.resolve(other)) {
            (Ok(one), Ok(other)) => one.camera_id == other.camera_id,
            // What failed is reported where the scene is drawn.
            _ => true,
        }
    }
    fn layers_on(&self, request: &SceneRequest) -> Vec<String> {
        let Ok(resolved) = self.resolve(request) else { return vec![] };
        let list = |key: &str| resolved.scene[key].as_array().into_iter().flatten();
        let on = |o: &&serde_json::Value| val(&o["p"]["visible"]) != false;
        let mut layers: Vec<_> = list("objects").filter(on).filter_map(|o| o["id"].as_str().map(str::to_owned)).collect();
        layers.extend(self.shown_surfaces(request).unwrap_or_default());
        let Ok(comp) = pm_eval::Comp::resolve(&self.snapshot.document, &request.composition) else { return layers };
        let order: Vec<_> = comp.layers().iter()
            .filter_map(|layer| pm_eval::node::string(pm_eval::node::member(Some(layer), "id"))?.as_str())
            .collect();
        layers.sort_by_key(|id| order.iter().position(|&other| other == id));
        layers
    }
    fn layer_failures(
        &self,
        request: &SceneRequest,
    ) -> Result<Vec<pm_render::LayerFailure>, String> {
        Ok(self
            .failures
            .lock()
            .map_err(|_| "Studio failure cache poisoned")?
            .as_ref()
            .filter(|(key, _)| key == request)
            .map_or_else(Vec::new, |(_, f)| f.clone()))
    }
    fn auxiliary_layers(
        &self,
        request: &SceneRequest,
    ) -> Result<Vec<pm_studio3d_engine::extract::AuxiliaryLayer>, String> {
        let failures = self.layer_failures(request)?;
        let resolved = self.resolve(request)?;
        // One layer fills the picture behind everything: a painted sky, or
        // else the World.
        let painted = resolved.scene["objects"].as_array().into_iter().flatten().rfind(|o| {
            val(&o["p"]["visible"]) != false
                && code::paints_sky(o)
                && !failures.iter().any(|f| o["id"] == f.layer)
        });
        let mut layers: Vec<_> = resolved.scene["objects"]
            .as_array()
            .ok_or("Missing Studio objects")?
            .iter()
            .filter(|o| {
                !failures.iter().any(|f| o["id"] == f.layer)
                    && (o.get("world").is_some()
                        || o.get("fog").is_some()
                        || o.get("scatter").is_some()
                        || code::is(o))
            })
            .map(|o| pm_studio3d_engine::extract::AuxiliaryLayer {
                id: o["id"].as_str().unwrap().into(),
                include_void: val(&o["p"]["visible"]) != false
                    && match painted {
                        Some(sky) => o["id"] == sky["id"],
                        None => {
                            o.get("world").is_some()
                                && val(&o["world"]["p"]["visible"]) != false
                                && o["world"]["mode"] != "none"
                        }
                    },
            })
            .collect();
        // A layer with no letters at this tick still gets its transparent output.
        layers.extend(
            self.shown_surfaces(request)?
                .into_iter()
                .filter(|id| !failures.iter().any(|f| f.layer == *id))
                .map(|id| pm_studio3d_engine::extract::AuxiliaryLayer { id, include_void: false }),
        );
        if !layers.iter().any(|l| l.include_void) {
            let owner = self
                .backdrop_owner
                .lock()
                .map_err(|_| "Studio backdrop state poisoned")?;
            if let Some((_, Some(id))) = owner.as_ref().filter(|(key, _)| key == request) {
                if let Some(layer) = layers.iter_mut().find(|l| l.id == *id) {
                    layer.include_void = true;
                } else {
                    layers.push(pm_studio3d_engine::extract::AuxiliaryLayer {
                        id: id.clone(),
                        include_void: true,
                    });
                }
            }
        }
        // Uncovered volumetric radiance still needs a compositor output when
        // the sky and studio backdrop are transparent, including fog-only sets.
        if !layers.iter().any(|layer| layer.include_void) {
            for layer in layers.iter_mut().rev() {
                let owner = resolved.scene["objects"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|o| o["id"] == layer.id);
                if owner.is_some_and(|o| {
                    val(&o["p"]["visible"]) != false
                        && (n(&o["fog"]["p"], "density", 0.) > 0.
                            || n(&o["world"]["p"], "fogDensity", 0.) > 0.)
                }) {
                    layer.include_void = true;
                    break;
                }
            }
        }
        Ok(layers)
    }
    fn is_glance(&self) -> bool { self.glance }
    fn final_quality(
        &self,
        request: &SceneRequest,
    ) -> Result<Option<pm_studio3d_engine::extract::FinalQuality>, String> {
        let resolved = self.resolve(request)?;
        let value = self
            .quality_override
            .as_ref()
            .filter(|(id, _)| id == &request.composition)
            .map(|(_, q)| q)
            .or_else(|| resolved.scene.get("studioQuality"));
        let q = pm_scene3d::quality::saved(value).map_err(|e| e.to_string())?;
        let min_samples = q["minSamples"].as_u64().unwrap() as u32;
        let max_samples = q["maxSamples"].as_u64().unwrap() as u32;
        let noise_threshold = q["noiseThreshold"].as_f64().unwrap() as f32;
        let custom = q["preset"] == "custom";
        Ok(Some(
            pm_studio3d_engine::extract::FinalQuality {
                sampling: pm_studio3d_engine::sampling::SamplingPolicy {
                    perceptual_noise:q["perceptualNoise"].as_bool().unwrap_or(false),
                    edge_multiplier:q["edgeSamplesMultiplier"].as_u64().unwrap_or(4) as u32,
                    diffuse_bounces:q["diffuseBounces"].as_u64().unwrap_or(0) as u32,
                    glossy_bounces:q["glossyBounces"].as_u64().unwrap_or(0) as u32,
                    transmission_bounces:q["transmissionBounces"].as_u64().unwrap_or(0) as u32,
                },
                min_samples,
                max_samples,
                noise_threshold,
                max_bounces: q["maxBounces"].as_u64().unwrap() as u32,
                caustics: q["caustics"].as_bool().unwrap(),
                denoise: q["denoise"].as_bool().unwrap(),
                half_resolution_guides: true,
                custom,
                high: q["preset"] == "high",
            }
            .validate()?,
        ))
    }
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        self.scene_for(request, None)
    }
    fn moving_scene(&self, request: &SceneRequest, held: &[MeshInstance]) -> Result<SceneInput, String> {
        self.scene_for(request, Some(held))
    }
}
impl DocumentSource {
    /// `held` is for a picture that will not stay, see `moving_scene`.
    fn scene_for(&self, request: &SceneRequest, held: Option<&[MeshInstance]>) -> Result<SceneInput, String> {
        let r = self.resolve(request)?;
        let c = &r.scene["camera"];
        let cp = &c["p"];
        let eye = r
            .camera_position
            .map_or_else(|| xyz(cp), |p| v3(p[0] as f32, p[1] as f32, p[2] as f32));
        let target = r
            .camera_id
            .as_ref()
            .and_then(|id| r.targets.get(id))
            .map_or_else(
                || point(cp, "target"),
                |p| v3(p[0] as f32, p[1] as f32, p[2] as f32),
            );
        let choice = self.camera_for(request);
        choice.validate()?;
        let view = choice.pose();
        let (eye, target, zoom) = if let Some(view) = view {
            let f = |p: [f64; 3]| v3(p[0] as f32, p[1] as f32, p[2] as f32);
            (f(view.eye), f(view.target), view.zoom as f32)
        } else {
            (eye, target, n(cp, "zoom", 1.))
        };
        let lens_degrees = if view.is_some() {
            pm_eval::space3d::EDITOR_FOV as f32
        } else {
            n(cp, "fov", 45.)
        };
        let half_tan = (lens_degrees.to_radians() / 2.).tan();
        let fov = 2. * (half_tan / zoom).atan();
        let e = &r.scene["environment"];
        let ep = &e["p"];
        let env = color(ep, "ambientColor", "#FFFFFF") * n(ep, "ambient", 0.5);
        let mut scene = Scene {
            meters_per_unit: 0.1,
            world: Default::default(),
            instances: vec![],
            scatters: vec![],
            terrains: vec![],
            displacements: vec![],
            objects: vec![],
            materials: vec![],
            lights: vec![],
            camera: Camera {
                position: eye,
                target,
                fov: fov.to_degrees(),
                // Free View and orthographic editor views never inherit shot-camera DoF.
                f_stop: if view.is_some() {
                    0.
                } else {
                    let blur = n(cp, "blur", 0.);
                    if blur > 0. {
                        (90.0 / blur).clamp(0.7, 32.0)
                    } else {
                        n(cp, "fStop", 0.)
                    }
                },
                focus: (view.is_none() && n(cp, "focusDistance", 0.) > 0.)
                    .then(|| eye + (target - eye).normalize() * n(cp, "focusDistance", 0.)),
                focal_mm: 12. / (n(cp, "fov", 45.).to_radians() / 2.).tan(),
            },
            backdrop: Vec3::ZERO,
            environment: (env, env * 0.675),
            exposure: n(ep, "exposure", 1.),
            shadow_catcher: e["shadowCatcher"] == true,
            extra_lights: vec![],
            layers: None,
        };
        let mut failures = vec![];
        let mut instances = vec![];
        // Preload uncached imported 3D models (e.g. GLB) in parallel with HDRI
        // decoding in `environment::apply`. Any error is surfaced cleanly by
        // the per-object `self.resource(asset)?` path below.
        let preload_assets: Vec<&str> = r.scene["objects"]
            .as_array()
            .map(|objs| {
                let cached = self.resources.lock().ok();
                let mut seen = std::collections::HashSet::new();
                objs.iter()
                    .filter(|o| o.get("world").is_none() && o.get("fog").is_none() && o.get("scatter").is_none())
                    .filter_map(|o| o["source"]["assetId"].as_str())
                    .filter(|&a| {
                        seen.insert(a)
                            && cached
                                .as_ref()
                                .is_none_or(|c| !c.contains_key(a))
                    })
                    .collect()
            })
            .unwrap_or_default();
        std::thread::scope(|scope| {
            for slice in preload_assets.chunks(preload_assets.len().div_ceil(4).max(1)) {
                scope.spawn(move || {
                    for &asset in slice {
                        let _ = self.resource(asset);
                    }
                });
            }
            environment::apply(
                &r,
                &mut scene,
                &request.composition,
                &mut failures,
                &|source| self.environment_image(source),
            )
        })?;
        let mut materials: Vec<GpuMaterial> = vec![];
        let mut map_layers = vec![];
        let mut map_indices = HashMap::new();
        let objects = r.scene["objects"].as_array().ok_or("Studio scene has no objects")?;
        let entries: Vec<_> = match held {
            Some(held) => {
                let shown = self.shown.lock().map_err(|_| "Studio object list poisoned")?;
                shown.get(&request.composition).map(|shown| shown.with_departed(&r, held))
            }
            None => None,
        }
        .unwrap_or_else(|| (0..objects.len()).map(Ok).collect());
        let mut shown = departed::Shown::default();
        let mut gone: Vec<&departed::ShownObject> = vec![];
        for entry in &entries {
            let (object, owner) = match entry {
                Ok(index) => (&objects[*index], &*r),
                Err(left) => (left.object(), left.scene()),
            };
            let id = object["id"].as_str().ok_or("Studio object has no ID")?;
            let seconds = entry.as_ref().map_or_else(|left| left.seconds, |_| pose_time(request, id));
            let checkpoint = (
                instances.len(),
                materials.len(),
                scene.materials.len(),
                map_layers.len(),
            );
            let contribution = (|| -> Result<(), String> {
                if object.get("world").is_some() || object.get("fog").is_some() {
                    return Ok(());
                }
                if object.get("scatter").is_some() {
                    return Ok(());
                }
                if !object["slots"].as_array().is_none_or(Vec::is_empty) {
                    return Err("Studio material slots require their native slot adapter".into());
                }
                let p = &object["material"]["p"];
                let m = Material {
                    metallic: n(p, "metalness", 0.1),
                    coat: n(p, "clearcoat", 0.),
                    coat_roughness: n(p, "clearcoatRoughness", 0.03),
                    transmission: n(p, "transmission", 0.),
                    ior: n(p, "ior", 1.5),
                    specular: n(p, "specular", 1.),
                    emission: color(p, "emissive", "#000000") * n(p, "emissiveIntensity", 1.),
                    sheen: n(p, "sheen", 0.),
                    film_nm: n(p, "iridescence", 0.),
                    dispersion: n(p, "dispersion", 0.),
                    droplets: n(p, "droplets", 0.),
                    anisotropy: n(p, "anisotropy", 0.),
                    subsurface: n(p, "subsurface", 0.),
                    ..Material::dielectric(color(p, "color", "#C7C4FF"), n(p, "roughness", 0.4))
                };
                let world = *owner
                    .model_worlds
                    .get(id)
                    .ok_or("Studio object has no evaluated world transform")?;
                if object.get("terrain").is_some() || object["source"].get("nature").is_some() {
                    let (mesh, palette) = if object.get("terrain").is_some() {
                        self.terrain_mesh(object, m, &scene.camera)?
                    } else {
                        self.nature_mesh(&object["source"], 0)?
                    };
                    let first = materials.len();
                    let indices = Arc::new((first..first + palette.len()).collect());
                    for (slot, mut material) in palette.into_iter().enumerate() {
                        let mut gpu = material.gpu();
                        gpu.extra[2] = n(p, "opacity", 1.);
                        let bound = self.bind_material_maps(
                            request,
                            id,
                            &maps::overrides(object, Some(0), false),
                            &mut gpu,
                            &mut map_layers,
                            &mut map_indices,
                        )?;
                        if object.get("terrain").is_none() || slot == 0 {
                            let emission = material.emission;
                            intrinsic::apply(
                                object,
                                None,
                                &mut material,
                                &mut gpu,
                                emission,
                                1.,
                                false,
                                &bound,
                            );
                        }
                        if bound.emissive {
                            maps::screen(object, Some(0), &mut material, &mut gpu, false);
                        }
                        materials.push(gpu);
                        scene.materials.push(material);
                    }
                    instances.push(MeshInstance {
                        layer: id.into(),
                        mesh,
                        material: first,
                        material_palette: Some(indices),
                        attributes: None,
                        primary_visible: true,
                        world: Transform(world.map(|v| v as f32)),
                    });
                } else if let Some(asset) = object["source"]["assetId"].as_str() {
                    let resource = self.resource(asset)?;
                    if let pm_scene3d::import::Model::Splats(data) = &resource.model {
                        data.normalization().map_err(|e| e.to_string())?;
                        return Ok(());
                    }
                    let parts = resource
                        .parts_with_overrides(
                            seconds,
                            &object["parts"],
                        )
                        .map_err(|e| e.to_string())?;
                    self.prewarm_imported_meshes(&parts)?;
                    for part in parts {
                        let source_material = (object["useSourceMaterials"] == true)
                            .then_some(part.material.as_ref())
                            .flatten();
                        let mut selected = source_material.map_or(m, imported_material);
                        let mut gpu = selected.gpu();
                        gpu.extra[2] =
                            source_material.map_or(n(p, "opacity", 1.), |m| m.opacity as f32);
                        if let Some(material) = source_material {
                            imported::pack(material, &mut gpu, |texture_index| {
                                let pm_scene3d::import::Model::Gltf(model) = &resource.model else {
                                    return Err("Imported maps require a glTF resource".into());
                                };
                                let texture = model
                                    .textures
                                    .get(texture_index)
                                    .ok_or("Imported map texture is missing")?;
                                // One image layer; each physical slot keeps its own sampler.
                                let key = (resource.key.clone(), texture.image);
                                let index = if let Some(index) = map_indices.get(&key) {
                                    *index
                                } else {
                                    let pixels = imported::image(&resource, texture_index)?;
                                    let index = if let Some(existing) = map_layers
                                        .iter()
                                        .position(|layer| Arc::ptr_eq(layer, &pixels))
                                    {
                                        existing
                                    } else {
                                        if map_layers.len() >= 256 {
                                            return Err("Studio map array exceeds 256 layers".into());
                                        }
                                        let index = map_layers.len();
                                        map_layers.push(pixels);
                                        index
                                    };
                                    map_indices.insert(key, index);
                                    index
                                };
                                Ok((index, texture.sampler.wrap_s, texture.sampler.wrap_t))
                            })?;
                        } else {
                            // Three/OBJ geometry uses bottom-origin V, while
                            // native image and live captures have top-down rows.
                            // Keep authored UVs/tangents intact and flip only
                            // the legacy map lookup; imported physical slots
                            // retain their own glTF coordinates and transforms.
                            gpu.policy[1] = (gpu.policy[1] as u32 | 128) as f32;
                            if object["material"]["doubleSided"] == false {
                                gpu.policy[1] = (gpu.policy[1] as u32 & !4) as f32;
                            }
                        }
                        let basic = source_material.is_some_and(|m| {
                            m.kind == pm_scene3d::render::gltf::MaterialType::Basic
                        });
                        let index = part.source_material.or((source_material.is_none()).then_some(0));
                        let overrides = maps::overrides(object, index, basic);
                        let bound = self.bind_material_maps(
                            request,
                            id,
                            &overrides,
                            &mut gpu,
                            &mut map_layers,
                            &mut map_indices,
                        )?;
                        let mut emission_color = source_material.map_or_else(
                            || color(p, "emissive", "#000000"),
                            |m| {
                                v3(
                                    m.emissive[0] as f32,
                                    m.emissive[1] as f32,
                                    m.emissive[2] as f32,
                                )
                            },
                        );
                        let mut emission_intensity = source_material
                            .map_or(n(p, "emissiveIntensity", 1.), |m| {
                                m.emissive_intensity as f32
                            });
                        if source_material.is_some() {
                            if bound.color {
                                selected.base = Vec3::splat(1.);
                                gpu.base[..3].fill(1.);
                            }
                            if bound.emissive {
                                emission_color = Vec3::splat(1.);
                                emission_intensity = emission_intensity.max(1.);
                                selected.emission = emission_color * emission_intensity;
                                gpu.emit[..3].fill(emission_intensity);
                            }
                        }
                        intrinsic::apply(
                            object,
                            index,
                            &mut selected,
                            &mut gpu,
                            emission_color,
                            emission_intensity,
                            basic,
                            &bound,
                        );
                        if bound.emissive {
                            maps::screen(object, index, &mut selected, &mut gpu, basic);
                        }
                        scene.materials.push(selected);
                        materials.push(gpu);
                        let mesh = self.imported_mesh(&part.geometry, part.deformed)?;
                        instances.push(MeshInstance {
                            layer: id.into(),
                            mesh,
                            material: materials.len() - 1,
                            material_palette: None,
                            attributes: {
                                let flat_shading = source_material.is_some_and(|m| m.flat_shading);
                                let attrs = &part.attributes;
                                if attrs.colors.is_empty()
                                    && attrs.secondary_uvs.is_empty()
                                    && !flat_shading
                                {
                                    None
                                } else {
                                    let key = (
                                        Arc::as_ptr(&attrs.colors) as usize,
                                        Arc::as_ptr(&attrs.secondary_uvs) as usize,
                                        flat_shading,
                                    );
                                    let mut cache = self
                                        .vertex_attributes
                                        .lock()
                                        .map_err(|_| "Studio vertex cache poisoned")?;
                                    Some(if let Some(attrs) = cache.get(&key) {
                                        attrs.clone()
                                    } else {
                                        let attrs = pm_studio3d_engine::extract::VertexAttributes {
                                            colors: attrs.colors.clone(),
                                            secondary_uvs: attrs.secondary_uvs.clone(),
                                            flat_shading,
                                            ..Default::default()
                                        }
                                        .shared()?;
                                        cache.insert(key, attrs.clone());
                                        attrs
                                    })
                                }
                            },
                            primary_visible: true,
                            world: Transform(
                                pm_scene3d::render::gltf::math::multiply(&world, &part.world)
                                    .map(|v| v as f32),
                            ),
                        });
                    }
                } else {
                    let mut material = m;
                    let mut gpu = material.gpu();
                    gpu.policy[1] = (gpu.policy[1] as u32 | 128) as f32;
                    gpu.extra[2] = n(p, "opacity", 1.);
                    if object["material"]["doubleSided"] == false {
                        gpu.policy[1] = (gpu.policy[1] as u32 & !4) as f32;
                    }
                    let bound = self.bind_material_maps(
                        request,
                        id,
                        &maps::overrides(object, Some(0), false),
                        &mut gpu,
                        &mut map_layers,
                        &mut map_indices,
                    )?;
                    intrinsic::apply(
                        object,
                        Some(0),
                        &mut material,
                        &mut gpu,
                        color(p, "emissive", "#000000"),
                        n(p, "emissiveIntensity", 1.),
                        false,
                        &bound,
                    );
                    if bound.emissive {
                        maps::screen(object, Some(0), &mut material, &mut gpu, false);
                    }
                    scene.materials.push(material);
                    materials.push(gpu);
                    instances.push(MeshInstance {
                        layer: id.into(),
                        mesh: if code::is(object) { code::empty() } else { self.object_mesh(owner, object)? },
                        material: materials.len() - 1,
                        material_palette: None,
                        attributes: None,
                        primary_visible: true,
                        world: Transform(world.map(|v| v as f32)),
                    });
                }

                for material in &materials[checkpoint.1..] {
                    material.validate()?;
                }
                for instance in &instances[checkpoint.0..] {
                    instance.world.validate()?;
                    if instance.attributes.as_ref().is_some_and(|a| {
                        (!a.colors.is_empty() && a.colors.len() != instance.mesh.positions.len())
                            || (!a.secondary_uvs.is_empty()
                                && a.secondary_uvs.len() != instance.mesh.positions.len())
                    }) {
                        return Err("Invalid Studio imported vertex attributes".into());
                    }
                }
                Ok(())
            })();
            if let Err(message) = contribution {
                instances.truncate(checkpoint.0);
                materials.truncate(checkpoint.1);
                scene.materials.truncate(checkpoint.2);
                map_layers.truncate(checkpoint.3);
                map_indices.retain(|_, index| *index < checkpoint.3);
                if entry.is_err() {
                    continue;
                }
                failures.push(pm_render::LayerFailure {
                    composition: request.composition.clone(),
                    layer: id.into(),
                    message,
                });
            }
            match entry {
                Ok(index) if held.is_some() => {
                    shown.note(id, &r, *index, seconds, &instances[checkpoint.0..]);
                }
                Ok(_) => {}
                Err(left) => {
                    shown.keep(left.clone());
                    gone.push(left);
                }
            }
        }
        if held.is_some() {
            self.shown
                .lock()
                .map_err(|_| "Studio object list poisoned")?
                .insert(request.composition.clone(), shown);
        }
        let fill = code::apply(
            &r,
            &mut scene,
            &mut instances,
            &mut materials,
            &request.composition,
            &mut failures,
            held.is_some(),
            self.fonts.as_ref(),
        )?;
        let left: Vec<_> = gone.iter().map(|left| left.object()).collect();
        scatter::apply(
            self,
            &r,
            &scene,
            &left,
            &mut instances,
            &request.composition,
            &mut failures,
        )?;
        material_policy::apply(&r, &left, &mut instances, &mut scene, &mut materials)?;
        self.add_extrusions(
            request,
            &mut scene,
            &mut instances,
            &mut materials,
            &mut map_layers,
            &mut map_indices,
            &mut failures,
        )?;
        let hidden = departed::hide(&left, &mut instances, &mut scene.materials, &mut materials);
        let (mut low, mut high) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        {
            let mut bounds_cache = self
                .mesh_bounds
                .lock()
                .map_err(|_| "Studio mesh bounds cache poisoned")?;
            for (_, instance) in instances.iter().enumerate().filter(|(i, _)| !hidden.contains(i)) {
                let ptr = Arc::as_ptr(&instance.mesh) as usize;
                let (a, z) = if let Some((_, bounds)) = bounds_cache.get(&ptr) {
                    *bounds
                } else {
                    let bounds = instance.mesh.bounds();
                    remember_identity(&mut bounds_cache, &instance.mesh, bounds);
                    bounds
                };
                for x in [a.x, z.x] {
                    for y in [a.y, z.y] {
                        for z in [a.z, z.z] {
                            let p = instance.world.point(v3(x, y, z));
                            low = low.min(p);
                            high = high.max(p);
                        }
                    }
                }
            }
        }
        let size = if instances.is_empty() {
            1.
        } else {
            (high - low).length()
        };
        let radius = (size * 0.004).max(0.001);
        let mut ambient = Vec3::ZERO;
        let mut shadowless_panels = Vec::new();
        for light in r.scene["lights"]
            .as_array()
            .ok_or("Studio scene has no lights")?
        {
            let p = &light["p"];
            if val(&p["visible"]) == false {
                continue;
            }
            let id = light["id"].as_str().ok_or("Light has no ID")?;
            let checkpoint = (scene.lights.len(), scene.extra_lights.len(), ambient);
            let result = (|| -> Result<(), String> {
                let id = light["id"].as_str().ok_or("Light has no ID")?;
                let at = r
                    .light_worlds
                    .get(id)
                    .map_or_else(|| xyz(p), |m| v3(m[12] as f32, m[13] as f32, m[14] as f32));
                let aim = r.targets.get(id).map_or_else(
                    || point(p, "target"),
                    |p| v3(p[0] as f32, p[1] as f32, p[2] as f32),
                );
                let radiance = color(p, "color", "#FFFFFF") * n(p, "intensity", 3.);
                let direction = (aim - at).normalize();
                match light["type"].as_str().unwrap_or("sun") {
                    "area" => {
                        let side = if direction.cross(Vec3::Y).length() < 0.001 {
                            v3(1., 0., 0.)
                        } else {
                            direction.cross(Vec3::Y).normalize()
                        };
                        scene.lights.push(Softbox {
                            center: at,
                            u: side * (n(p, "width", 2.) / 2.),
                            v: direction.cross(side) * (n(p, "height", 1.2) / 2.),
                            radiance,
                        });
                    }
                    "sun" | "parallel" => scene.extra_lights.push(GpuLight::sun(
                        -direction,
                        1.5_f32.to_radians(),
                        radiance
                            * (1.
                                / (2. * std::f32::consts::PI * (1. - 1.5_f32.to_radians().cos()))),
                    )),
                    kind @ ("point" | "spot") => {
                        let emission = radiance * (1. / (std::f32::consts::PI * radius * radius));
                        let mut bulb = if kind == "spot" {
                            let angle = n(p, "angle", 45.);
                            let inner = angle * (1. - n(p, "penumbra", 0.4));
                            GpuLight::spot(
                                at, radius, direction, angle.to_radians().cos(),
                                inner.to_radians().cos(), emission,
                            )
                        } else {
                            GpuLight::sphere(at, radius, emission)
                        };
                        // Both preview and path tracing use zero range for an unlimited light.
                        bulb.u[1] = n(p, "distance", 0.);
                        bulb.u[2] = n(p, "decay", 2.);
                        scene.extra_lights.push(bulb);
                    }
                    "ambient" => {
                        ambient = ambient + radiance;
                    }
                    "environment" => {}
                    _ => return Err("Unsupported Studio light".into()),
                }
                for light in &scene.lights[checkpoint.0..] {
                    light.validate()?;
                }
                for light in &scene.extra_lights[checkpoint.1..] {
                    light.validate()?;
                }
                if ambient.to_array().iter().any(|v| !v.is_finite() || *v < 0.) {
                    return Err("Invalid ambient light".into());
                }
                Ok(())
            })();
            if let Err(message) = result {
                scene.lights.truncate(checkpoint.0);
                scene.extra_lights.truncate(checkpoint.1);
                ambient = checkpoint.2;
                failures.push(pm_render::LayerFailure {
                    composition: request.composition.clone(),
                    layer: id.into(),
                    message,
                });
            } else if light["castShadow"] == false {
                if scene.lights.len() > checkpoint.0 {
                    shadowless_panels.push(checkpoint.0);
                }
                for lamp in &mut scene.extra_lights[checkpoint.1..] {
                    *lamp = lamp.without_shadows();
                }
            }
        }
        if let Some(fill) = fill.filter(|_| scene.lights.is_empty() && scene.extra_lights.is_empty()) {
            ambient = ambient + fill.ambient;
            scene.extra_lights.push(fill.lamp);
        }
        // Softbox has no shadow flag. Only prepack panels when necessary,
        // retaining the same panel-first sampling order as Scene::gpu_lights.
        if !shadowless_panels.is_empty() {
            let mut packed: Vec<_> = scene.lights.iter().map(GpuLight::from).collect();
            for i in shadowless_panels {
                packed[i] = packed[i].without_shadows();
            }
            scene.lights.clear();
            packed.append(&mut scene.extra_lights);
            scene.extra_lights = packed;
        }
        // The sample's camera stays at the frame's time with the layers that
        // do not blur, so the others move by what the camera would have.
        if let Some(still) = &request.still
            && view.is_none()
        {
            let [frame, sample] = self.still_and_sample(request, still)?;
            if let Some(shift) = camera_shift(&sample, &frame) {
                for instance in &mut instances {
                    if still.moving.contains(&instance.layer) {
                        let moved = pm_scene3d::render::gltf::math::multiply(
                            &shift,
                            &instance.world.0.map(f64::from),
                        );
                        let mut world = moved.map(|v| v as f32);
                        (world[3], world[7], world[11], world[15]) = (0., 0., 0., 1.);
                        instance.world = Transform(world);
                    }
                }
            }
        }
        let basis = if view.is_some() {
            let (forward, right, up) = scene.camera.basis();
            let (s, c) = (view.unwrap().roll as f32).to_radians().sin_cos();
            Some([forward, right * c + up * s, up * c - right * s])
        } else {
            r.camera_up.map(|up| {
                let f = (target - eye).normalize();
                let side = f.cross(v3(up[0] as f32, up[1] as f32, up[2] as f32));
                let right = if side.length() < 1e-6 {
                    scene.camera.basis().1
                } else {
                    side.normalize()
                };
                [f, right, right.cross(f)]
            })
        };
        let floor_y = if e["shadowCatcher"] == true && !instances.is_empty() {
            low.y
        } else {
            0.
        };
        // Port the source runtime's display-referred studio backdrop. It is
        // independent of the lighting environment and is composited only once.
        scene.shadow_catcher &= !instances.is_empty();
        let background = e["background"]
            .as_str()
            .or_else(|| scene.shadow_catcher.then_some("#F6F5F8"));
        scene.backdrop = background.map_or(Vec3::ZERO, |hex| {
            let rgb = u32::from_str_radix(hex.strip_prefix('#').unwrap_or(hex), 16).unwrap_or(0);
            v3(
                ((rgb >> 16) & 255) as f32 / 255.,
                ((rgb >> 8) & 255) as f32 / 255.,
                (rgb & 255) as f32 / 255.,
            )
        });
        let backdrop_owner = if background.is_some()
            || scene.world.atmosphere.density > 0.
            || !scene.world.volumes.is_empty()
        {
            let visible: std::collections::HashSet<_> = instances
                .iter()
                .filter(|i| i.primary_visible)
                .map(|i| i.layer.as_str())
                .collect();
            let comp = pm_eval::Comp::resolve(&self.snapshot.document, &request.composition)
                .map_err(|e| e.to_string())?;
            comp.layers()
                .iter()
                .rev()
                .filter_map(|l| pm_eval::node::string(l.get("id")).map(|id| id.to_string_lossy()))
                .find(|id| visible.contains(id.as_str()))
        } else {
            None
        };
        *self
            .backdrop_owner
            .lock()
            .map_err(|_| "Studio backdrop state poisoned")? =
            Some((request.clone(), backdrop_owner));
        *self
            .failures
            .lock()
            .map_err(|_| "Studio failure cache poisoned")? = Some((request.clone(), failures));
        Ok(SceneInput {
            scene,
            instances,
            materials: Some(materials),
            maps: (!map_layers.is_empty()).then_some(TextureMaps {
                width: 1024,
                height: 1024,
                layers: map_layers,
            }),
            view: View {
                basis,
                ground: Some(env * 0.35),
                floor_y,
                backdrop_opaque: Some(background.is_some()),
                shadows: e["shadows"] != false,
                ambient,
                orthographic_span: match choice {
                    super::ViewCamera::Orthographic { span, .. } => Some(*span as f32 * 0.5),
                    super::ViewCamera::Custom { view } if view.ortho => Some(
                        (target - eye).length() * half_tan / zoom,
                    ),
                    super::ViewCamera::Custom { .. } => None,
                    _ => (c["projection"] == "orthographic").then(|| 3. / zoom),
                },
                clip_planes: Some(match choice {
                    super::ViewCamera::Orthographic { span, .. } => {
                        [0.01, (*span as f32 * 4. + 100.).max(1000.)]
                    }
                    _ => [n(cp, "near", 0.01), n(cp, "far", 1000.)],
                }),
                iris: [
                    n(cp, "irisShape", 0.),
                    n(cp, "irisRotation", 0.).to_radians(),
                    n(cp, "irisRoundness", 0.),
                    n(cp, "irisAspect", 1.),
                ],
            },
        })
    }
}

fn convert_mesh(g: &pm_scene3d::render::Geometry) -> Mesh {
    Mesh {
        positions: g
            .positions
            .chunks_exact(3)
            .map(|p| v3(p[0], p[1], p[2]))
            .collect(),
        normals: g
            .normals
            .chunks_exact(3)
            .map(|p| v3(p[0], p[1], p[2]))
            .collect(),
        uvs: g.uvs.chunks_exact(2).map(|p| [p[0], p[1]]).collect(),
        indices: if g.indices.is_empty() {
            let n = g.positions.len() as u32 / 3;
            (0..n / 3).map(|t| [t * 3, t * 3 + 1, t * 3 + 2]).collect()
        } else {
            g.indices
                .chunks_exact(3)
                .map(|t| [t[0], t[1], t[2]])
                .collect()
        },
        ..Default::default()
    }
}
fn imported_material(m: &pm_scene3d::render::gltf::Material) -> Material {
    let color = v3(m.color[0] as f32, m.color[1] as f32, m.color[2] as f32);
    let basic = m.kind == pm_scene3d::render::gltf::MaterialType::Basic;
    Material {
        metallic: if basic { 0. } else { m.metalness as f32 },
        coat: m.clearcoat as f32,
        coat_roughness: m.clearcoat_roughness as f32,
        transmission: m.transmission as f32,
        ior: m.ior as f32,
        specular: m.specular_intensity as f32,
        emission: if basic {
            color
        } else {
            v3(
                m.emissive[0] as f32,
                m.emissive[1] as f32,
                m.emissive[2] as f32,
            ) * m.emissive_intensity as f32
        },
        sheen: m.sheen as f32,
        dispersion: m.dispersion as f32,
        anisotropy: m.anisotropy as f32,
        film_nm: if m.iridescence > 0. {
            m.iridescence_thickness_range[1] as f32
        } else {
            0.
        },
        ..Material::dielectric(color, if basic { 1. } else { m.roughness as f32 })
    }
}

#[cfg(test)]
mod immutable_mesh_cache_tests {
    use super::*;

    #[test]
    fn disabling_light_shadows_preserves_panel_area_and_light_order() {
        use pm_scene3d::{schema::Role, service::new_layer};
        use pm_studio3d_engine::SceneExt;
        use serde_json::json;

        let lights = |shadows| {
            let mut comp = json!({"id":"test","w":64,"h":64,"fps":30,"dur":1,"layers":[]});
            let mut layers = vec![new_layer(
                &comp, "box", "Box", Role::Object,
                json!({"object":{"source":{"primitive":"box"}}}), json!({}), true, None, 0.,
            ).unwrap()];
            for (i, kind) in ["point", "area", "sun", "spot", "area"].iter().enumerate() {
                let id = format!("lamp{i}");
                layers.push(new_layer(
                    &comp, &id, &id, Role::Light,
                    json!({"light":{"type":kind,"castShadow":shadows || i == 4,
                        "p":{"width":3,"height":2,"intensity":i + 1}}}),
                    json!({}), true, None, 0.,
                ).unwrap());
            }
            comp["layers"] = json!(layers);
            let doc = pm_kernel::DocumentStore::new_untitled(pm_scene3d::to_model(&json!({
                "id":"project","compId":"test","comps":{"test":comp},"assets":{}
            }))).snapshot().document;
            let request = SceneRequest {
                composition: "test".into(), revision: doc.revision(), ticks: 0, width: 64, height: 64,
                still: None,
            };
            DocumentSource::new(doc, Default::default()).scene(&request).unwrap().scene.gpu_lights()
        };
        let (on, off) = (lights(true), lights(false));
        assert_eq!((on.len(), off.len()), (5, 5));
        for (a, b) in on.iter().zip(&off) {
            assert_eq!((a.pos, a.v, a.radiance), (b.pos, b.v, b.radiance));
            assert_eq!(a.u[..3], b.u[..3]);
            assert!(a.u[3] >= 0.);
            if a.pos[3] == 0. {
                assert!((b.u[3].abs() - 6.).abs() < 1e-5);
            }
            let kept = a.pos[3] == 0. && a.radiance[0] == 5.;
            assert_eq!(b.u[3] >= 0., kept);
        }
    }

    #[test]
    fn document_light_range_and_decay_reach_native_point_and_spot() {
        use pm_scene3d::{schema::Role, service::new_layer};
        use serde_json::json;

        for kind in ["point", "spot"] {
            let mut comp = json!({"id":"test","w":640,"h":360,"fps":30,"dur":3,"layers":[]});
            let object = new_layer(
                &comp, "box", "Box", Role::Object,
                json!({"object":{"source":{"primitive":"box"}}}), json!({}), true, None, 0.,
            ).unwrap();
            let mut lamp = new_layer(
                &comp, "lamp", "Lamp", Role::Light,
                json!({"light":{"type":kind}}), json!({}), true, None, 0.,
            ).unwrap();
            let p = &mut lamp["d"]["data"]["light"]["p"];
            p["distance"] = json!({"v":4,"kf":[{"t":0,"v":4},{"t":1,"v":9},{"t":2,"v":0}]});
            p["decay"] = json!({"v":1,"kf":[{"t":0,"v":1},{"t":1,"v":0},{"t":2,"v":2}]});
            comp["layers"] = json!([lamp, object]);
            let doc = pm_kernel::DocumentStore::new_untitled(pm_scene3d::to_model(&json!({
                "id":"project","compId":"test","comps":{"test":comp},"assets":{}
            }))).snapshot().document;
            let mut request = SceneRequest {
                composition: "test".into(), revision: doc.revision(), ticks: 0, width: 640, height: 360,
                still: None,
            };
            let source = DocumentSource::new(doc, Default::default());
            for (second, expected) in [(0, [4., 1.]), (1, [9., 0.]), (2, [0., 2.]), (0, [4., 1.])] {
                request.ticks = second * pm_protocol::common::TICKS_PER_SECOND;
                let scene = source.scene(&request).unwrap();
                assert_eq!(scene.scene.extra_lights.len(), 1);
                assert_eq!(scene.scene.extra_lights[0].u[1..3], expected, "{kind} at {second}s");
            }
        }
    }

    /// The models around one that leaves stay loaded while the scene plays, and
    /// only then. It shows, lights and measures nothing meanwhile.
    #[test]
    fn a_departed_object_keeps_its_place_in_a_moving_scene() {
        use pm_scene3d::{schema::Role, service::new_layer};
        use serde_json::json;
        let mut comp = json!({"id":"test","w":640,"h":360,"fps":30,"dur":3,"layers":[]});
        for (id, primitive, dur) in [("first", "box", 3), ("lamp", "sphere", 1), ("last", "torus", 2), ("late", "box", 1)] {
            let mut layer = new_layer(
                &comp, id, id, Role::Object,
                json!({"object":{"source":{"primitive":primitive},"material":{"p":{"emissive":"#FFFFFF"}}}}),
                json!({}), true, None, 0.,
            ).unwrap();
            // Below the others: it would lower the floor.
            layer["p"]["position.y"] = json!({"v": if id == "lamp" { -500 } else { 0 }});
            (layer["from"], layer["dur"]) = (json!(if id == "late" { 2 } else { 0 }), json!(dur));
            comp["layers"].as_array_mut().unwrap().push(layer);
        }
        let doc = pm_kernel::DocumentStore::new_untitled(pm_scene3d::to_model(&json!({
            "id":"project", "compId":"test", "comps":{"test":comp}
        }))).snapshot().document;
        let at = |seconds: f64| SceneRequest {
            composition: "test".into(), revision: doc.revision(),
            ticks: (seconds * pm_protocol::common::TICKS_PER_SECOND as f64) as i64,
            width: 640, height: 360, still: None,
        };
        let source = DocumentSource::new(doc.clone(), Default::default());
        let layers = |scene: &SceneInput| -> Vec<String> {
            let mut layers: Vec<_> = scene.instances.iter().map(|i| i.layer.clone()).collect();
            layers.dedup();
            layers
        };
        let size = |i: &MeshInstance| i.world.0[..3].iter().map(|v| v.abs()).sum::<f32>();
        let all = source.moving_scene(&at(0.5), &[]).unwrap();
        assert_eq!(all.instances.len(), 3);
        let order = layers(&all);
        let lamp = order.iter().position(|id| id == "lamp").unwrap();

        let without = source.scene(&at(1.5)).unwrap();
        assert_eq!(without.instances.len(), 2);
        let kept = source.moving_scene(&at(1.5), &all.instances).unwrap();
        assert_eq!(kept.instances.len(), 3);
        for (now, before) in kept.instances.iter().zip(&all.instances) {
            assert!(Arc::ptr_eq(&now.mesh, &before.mesh));
            assert_eq!(now.material, before.material);
        }
        assert_eq!(layers(&kept), layers(&without));
        assert!(size(&kept.instances[lamp]) < 1e-3 * size(&all.instances[lamp]));
        kept.instances[lamp].world.validate().unwrap();
        assert_eq!(kept.materials.as_ref().unwrap()[kept.instances[lamp].material].emit[..3], [0.; 3]);
        assert_eq!(kept.view.floor_y, without.view.floor_y);

        // It is back, as when a loop starts over.
        let again = source.moving_scene(&at(0.5), &kept.instances).unwrap();
        assert_eq!(layers(&again), order);
        assert!(again.instances.iter().zip(&all.instances).all(|(a, b)| a.world.0 == b.world.0));

        // A service that loaded the scene without it does not load it now.
        let other = source.moving_scene(&at(1.5), &without.instances).unwrap();
        assert_eq!(other.instances.len(), 2);

        // Something new comes: everything is loaded anyway.
        source.moving_scene(&at(0.5), &[]).unwrap();
        let new = source.moving_scene(&at(2.5), &all.instances).unwrap();
        assert_eq!(new.instances.len(), 2);
        assert_eq!(layers(&new).len(), 2);
    }

    /// Motion blur on one layer under a moving camera: the rest of the picture
    /// is the frame's, and the blurred layer is where its sample would show it.
    #[test]
    fn a_blurred_layer_moves_alone_and_with_the_camera() {
        use pm_render::scene3d::provider::Still;
        use pm_scene3d::{schema::Role, service::new_layer};
        use serde_json::json;
        let mut comp = json!({"id":"test","w":640,"h":360,"fps":30,"dur":3,"layers":[]});
        let slide = |to: i32| json!({"v":0,"kf":[{"t":0,"v":0},{"t":2,"v":to}]});
        let mut layer = |id: &str, role, data, path: Option<(&str, i32)>| {
            let mut layer = new_layer(&comp, id, id, role, data, json!({}), true, None, 0.).unwrap();
            if let Some((path, to)) = path {
                layer["p"][path] = slide(to);
            }
            comp["layers"].as_array_mut().unwrap().push(layer);
        };
        let cube = || json!({"object":{"source":{"primitive":"box"}}});
        layer("camera", Role::Camera, json!({}), Some(("position.y", 90)));
        layer("ball", Role::Object, cube(), Some(("position.x", 200)));
        layer("floor", Role::Object, cube(), Some(("position.x", 60)));
        let doc = pm_kernel::DocumentStore::new_untitled(pm_scene3d::to_model(&json!({
            "id":"project", "compId":"test", "comps":{"test":comp}
        }))).snapshot().document;
        let second = pm_protocol::common::TICKS_PER_SECOND;
        let at = |ticks, still| SceneRequest {
            composition: "test".into(), revision: doc.revision(), ticks, width: 640, height: 360, still,
        };
        let source = DocumentSource::new(doc.clone(), Default::default());
        let still = Arc::new(Still { ticks: second, moving: vec!["ball".into()] });
        let [frame, sample, mixed] = [
            at(second, None),
            at(second * 5 / 4, None),
            at(second * 5 / 4, Some(still)),
        ]
        .map(|request| source.scene(&request).unwrap());
        let world = |scene: &SceneInput, id: &str| {
            scene.instances.iter().find(|i| i.layer == id).unwrap().world.0
        };
        // Where the middle of a layer lands in the picture.
        let seen = |scene: &SceneInput, id: &str| {
            let w = world(scene, id);
            let c = &scene.scene.camera;
            let (forward, right, up) = c.basis();
            let v = v3(w[12], w[13], w[14]) - c.position;
            [v.dot(right) / v.dot(forward), v.dot(up) / v.dot(forward)]
        };
        assert_ne!(sample.scene.camera.position, frame.scene.camera.position);
        assert_eq!(mixed.scene.camera.position, frame.scene.camera.position);
        assert_eq!(world(&mixed, "floor"), world(&frame, "floor"));
        assert_ne!(world(&sample, "floor"), world(&frame, "floor"));
        let (is, expected) = (seen(&mixed, "ball"), seen(&sample, "ball"));
        assert!((0..2).all(|i| (is[i] - expected[i]).abs() < 1e-4), "{is:?} {expected:?}");
        assert_ne!(seen(&frame, "ball"), expected);
    }

    /// A shutter that opens before a cut to another camera shows only the shot
    /// its frame belongs to.
    #[test]
    fn motion_blur_does_not_reach_across_a_camera_cut() {
        use pm_render::scene3d::provider::Still;
        use pm_scene3d::{schema::Role, service::new_layer};
        use pm_studio3d_engine::compositor::Source;
        use serde_json::json;
        let mut comp = json!({"id":"test","w":640,"h":360,"fps":30,"dur":3,"layers":[]});
        for (id, from) in [("first", 0), ("second", 1)] {
            let mut layer = new_layer(&comp, id, id, Role::Camera, json!({}), json!({}), true, None, 0.).unwrap();
            (layer["from"], layer["dur"]) = (json!(from), json!(1));
            comp["layers"].as_array_mut().unwrap().push(layer);
        }
        let doc = pm_kernel::DocumentStore::new_untitled(pm_scene3d::to_model(&json!({
            "id":"project", "compId":"test", "comps":{"test":comp}
        }))).snapshot().document;
        let second = pm_protocol::common::TICKS_PER_SECOND;
        let sample = |ticks| SceneRequest {
            composition: "test".into(), revision: doc.revision(), ticks, width: 640, height: 360,
            still: Some(Arc::new(Still { ticks: second, moving: vec!["ball".into()] })),
        };
        let source = DocumentSource::new(doc.clone(), Default::default());
        let (before, after) = (sample(second - 1000), sample(second + 1000));
        assert_eq!(source.within_shot(&after).unwrap(), after);
        let whole = |ticks| SceneRequest { still: None, ..sample(ticks) };
        assert!(source.same_shot(&whole(second), &whole(second + 1000)));
        assert!(!source.same_shot(&whole(second - 1000), &whole(second)));
        let at = source.within_shot(&before).unwrap();
        assert_eq!((at.ticks, at.still), (second, None));
    }

    #[test]
    fn animated_scene_reuses_tracks_across_seeks_and_sizes_but_respects_view() {
        use serde_json::json;
        let mut comp = json!({"id":"test","w":640,"h":360,"fps":30,"dur":3,"layers":[]});
        let mut object = pm_scene3d::service::new_layer(
            &comp, "object", "Object", pm_scene3d::schema::Role::Object,
            json!({"object":{"source":{"primitive":"box"}}}), json!({}), true, None, 0.,
        ).unwrap();
        object["p"]["position.x"] = json!({"v":0,"kf":[
            {"t":0,"v":0},{"t":1,"v":144,"ease":"ease-in-out"},{"t":2,"v":-72}
        ]});
        comp["layers"] = json!([object]);
        let doc = pm_kernel::DocumentStore::new_untitled(pm_scene3d::to_model(&json!({
            "id":"project", "compId":"test", "comps":{"test":comp}
        }))).snapshot().document;
        let mut request = SceneRequest {
            composition: "test".into(), revision: doc.revision(), ticks: 0, width: 640, height: 360,
            still: None,
        };
        let source = DocumentSource::new(doc, Default::default());
        let first = source.resolve(&request).unwrap();
        request.width = 320;
        request.height = 180;
        assert!(Arc::ptr_eq(&first, &source.resolve(&request).unwrap()));
        let layers = ["missing".to_string(), "object".to_string()];
        assert_eq!(source.layer_motion_hints(&request, &layers), [None, Some(first.model_worlds["object"])]);
        let future = SceneRequest {
            ticks: 2 * pm_protocol::common::TICKS_PER_SECOND,
            ..request.clone()
        };
        let later = source.layer_motion_hints(&future, &layers);
        assert_ne!(later[1].unwrap(), first.model_worlds["object"]);
        assert!(Arc::ptr_eq(&first, &source.resolve(&request).unwrap()),
            "predicting motion evicted the displayed frame");
        for quarter in [1, 4, 7, 8, 5, 3, 1, 0] {
            request.ticks = pm_protocol::common::TICKS_PER_SECOND * quarter / 4;
            let scene = source.resolve(&request).unwrap();
            let fresh = pm_kernel::commands::scene3d::resolve_scene(
                &source.snapshot, Some("test"), quarter as f64 / 4.,
            ).unwrap();
            assert_eq!(scene.model_worlds, fresh.model_worlds);
            assert_eq!(source.layer_motion_hints(&request, &layers), [None, Some(fresh.model_worlds["object"])]);
            assert_eq!(scene.scene, fresh.scene);
            if quarter == 4 {
                assert_ne!(scene.model_worlds["object"], first.model_worlds["object"]);
            }
        }
        let switched = source.with_camera_for("test", super::super::ViewCamera::Layer {
            id: "missing".into(),
        });
        assert!(switched.resolve(&request).is_err());
    }

    #[test]
    fn full_size_exports_are_distinct_from_full_size_previews() {
        use pm_studio3d_engine::compositor::Source;
        let request = SceneRequest {
            composition: "test".into(), revision: 0, ticks: 0, width: 1920, height: 1080,
            still: None,
        };
        let source = || DocumentSource::new(Arc::new(pm_model::Document::new(None, 0)), Default::default());
        let preview = source();
        assert!(!preview.is_offline_export());
        assert_eq!(preview.final_render_scale(&request).unwrap(), 1.);
        for scale in [1., 0.5] {
            let export = source().with_export_render_scale(scale).unwrap();
            assert!(export.is_offline_export());
            assert_eq!(export.final_render_scale(&request).unwrap(), scale);
        }
        // Only what an agent looks at is traced at the size it is shown.
        let mut look = source().with_export_render_scale(1.).unwrap();
        look.glance = true;
        assert_eq!(look.final_render_scale(&request).unwrap(), 0.375);
        assert_eq!(look.final_render_scale(&SceneRequest { width: 640, height: 360, ..request }).unwrap(), 1.);
    }

    #[test]
    fn inline_meshes_keep_their_geometry_when_shared_by_the_frame() {
        use serde_json::json;

        let mut comp = json!({"id":"test","w":640,"h":360,"fps":30,"dur":3,"layers":[]});
        let source = json!({"mesh":{
            "positions":[0,0,0,1,0,0,0,1,0], "indices":[0,1,2],
            "colors":[1,0,0,0,0.5,0,0,0,1]
        }});
        let mut layers = vec![];
        for id in ["leaf", "twin"] {
            layers.push(pm_scene3d::service::new_layer(
                &comp, id, id, pm_scene3d::schema::Role::Object,
                json!({"object":{"source":source}}), json!({}), true, None, 0.,
            ).unwrap());
        }
        comp["layers"] = json!(layers);
        let doc = pm_kernel::DocumentStore::new_untitled(pm_scene3d::to_model(&json!({
            "id":"project", "compId":"test", "comps":{"test":comp}
        }))).snapshot().document;
        let request = SceneRequest {
            composition: "test".into(), revision: doc.revision(), ticks: 0, width: 640, height: 360,
            still: None,
        };
        let document = DocumentSource::new(doc, Default::default());
        let input = document.scene(&request).unwrap();
        let meshes: Vec<_> = input.instances.iter().map(|i| &i.mesh).collect();
        assert_eq!(meshes.len(), 2);
        assert!(Arc::ptr_eq(meshes[0], meshes[1]), "equal meshes are built once");
        // Exactly what the whole JSON source builds.
        let direct = document.mesh(&source).unwrap();
        assert_eq!(meshes[0].positions, direct.positions);
        assert_eq!(meshes[0].normals, direct.normals);
        assert_eq!(meshes[0].colors, vec![v3(1., 0., 0.), v3(0., 0.5, 0.), v3(0., 0., 1.)]);
        assert_eq!(meshes[0].colors, direct.colors);
    }

    #[test]
    fn unavailable_live_video_keeps_the_receiving_model() {
        use pm_studio3d_engine::compositor::Source;
        use serde_json::json;

        let mut comp = json!({"id":"test","w":64,"h":64,"fps":30,"dur":1,"layers":[]});
        let object = pm_scene3d::service::new_layer(
            &comp, "object", "Object", pm_scene3d::schema::Role::Object,
            json!({"object":{"source":{"primitive":"box"},"material":{"maps":{
                "color":{"layerId":"video"}, "emissive":{"layerId":"video"}
            }}}}), json!({}), true, None, 0.,
        ).unwrap();
        let video = json!({
            "id":"video","name":"Hidden video","type":"video","on":false,"from":0,"dur":1,
            "d":{"asset":"clip","w":6048,"h":3928,"trim":0,"speed":1}
        });
        comp["layers"] = json!([object, video]);
        let project = json!({
            "id":"project","compId":"test","comps":{"test":comp},
            "assets":{"clip":{"id":"clip","kind":"video","w":6048,"h":3928,"fps":60,"dur":1}}
        });
        let doc = pm_kernel::DocumentStore::new_untitled(pm_scene3d::to_model(&project))
            .snapshot().document;
        let request = SceneRequest {
            composition: "test".into(), revision: doc.revision(), ticks: 0, width: 64, height: 64,
            still: None,
        };

        let mut pending = pm_export::render::MediaPaths::default();
        pending.resolving.insert("clip".into());
        let mut broken = pm_export::render::MediaPaths::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.mp4");
        std::fs::write(&path, b"unreadable video").unwrap();
        broken.insert("clip", path);

        let mut renderer = pm_render::Renderer::headless().unwrap();
        for media in [pending, broken] {
            let source = DocumentSource::new(doc.clone(), media);
            source.prepare_materials(&mut renderer, &request, Tier::Fast).unwrap();
            assert!(source.captured_material(&request, "object", &json!({"layerId":"video"})).unwrap().is_none());
            let scene = source.scene(&request).unwrap();
            assert_eq!(scene.instances.len(), 1);
            assert!(scene.maps.is_none());
        }
    }

    #[test]
    fn studio_lookahead_reuses_models_and_respects_budget_and_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("triangle.obj");
        let obj = "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
        std::fs::write(&path, obj).unwrap();
        let cache = StudioResourceCache::default();
        let mut media = pm_export::render::MediaPaths::default();
        media.insert("a", path.clone());
        media.insert("alias", path.clone());
        let source = || DocumentSource::new(
            Arc::new(pm_model::Document::new(None, 0)), media.clone()
        ).with_resource_cache(cache.clone());
        let ids = || vec!["offline".into(), "a".into(), "a".into(), "alias".into()];
        source().warm_models(ids(), obj.len() as u64 - 1);
        assert!(cache.inner.lock().unwrap().resources.is_empty());
        source().warm_models(ids(), obj.len() as u64);
        let (first, mesh) = {
            let inner = cache.inner.lock().unwrap();
            assert!(inner.warming.is_empty());
            assert_eq!(inner.resources.len(), 1);
            assert_eq!(inner.meshes.len(), 1);
            (inner.resources[0].1.clone(), inner.meshes[0].clone())
        };
        let viewer = source();
        let from_cache = viewer.resource("alias").unwrap();
        assert!(Arc::ptr_eq(&first, &from_cache));
        let geometry = &from_cache.parts(0.).unwrap()[0].geometry;
        assert!(Arc::ptr_eq(&mesh, &viewer.imported_mesh(geometry, false).unwrap()));
        std::fs::write(&path, obj.replace("v 1", "v 22")).unwrap();
        let updated = source().resource("a").unwrap();
        assert!(!Arc::ptr_eq(&first, &updated));
    }

    #[test]
    fn sampled_skin_releases_old_positions_and_rebuilds_seeks() {
        use pm_scene3d::{import, render::Resource};
        let resource = Resource::new(import::load(
            "skin.fbx",
            include_bytes!("../../../../../engine/crates/pm-import-fbx/fixtures/tiny-animated.fbx"),
        ).unwrap());
        let source = DocumentSource::new(Arc::new(pm_model::Document::new(None, 0)), Default::default())
            .with_resource_cache(StudioResourceCache::default());
        let sample = |t| {
            let parts = resource.parts(t).unwrap();
            assert!(parts[0].deformed);
            source.prewarm_imported_meshes(&parts).unwrap();
            let mesh = source.imported_mesh(&parts[0].geometry, parts[0].deformed).unwrap();
            (parts[0].geometry.clone(), mesh)
        };
        let (initial, first) = sample(0.);
        let (same, again) = sample(0.);
        assert!(Arc::ptr_eq(&initial, &same));
        assert!(Arc::ptr_eq(&first, &again));
        let positions = first.positions.clone();
        let old_source = Arc::downgrade(&initial);
        let old_mesh = Arc::downgrade(&first);
        drop((initial, first, same, again));
        let (_, halfway) = sample(0.5);
        assert!(old_source.upgrade().is_none());
        assert!(old_mesh.upgrade().is_none());
        let (_, back) = sample(0.);
        assert_eq!(back.positions, positions);
        assert_ne!(halfway.positions, back.positions);
    }

    #[test]
    fn large_import_preserves_active_meshes_across_snapshot_replacement() {
        use pm_scene3d::render::{Geometry, Part};
        let source = || DocumentSource::new(Arc::new(pm_model::Document::new(None, 0)), Default::default());
        let parts: Vec<_> = (0..1040)
            .map(|i| Part {
                deformed: false,
                geometry: Arc::new(Geometry {
                    positions: vec![0., 0., 0., 1., 0., 0., 0., 1., i as f32],
                    normals: vec![0., 0., 1., 0., 0., 1., 0., 0., 1.],
                    uvs: vec![],
                    indices: vec![0, 1, 2],
                    indexed: true,
                    groups: vec![],
                }),
                world: pm_scene3d::render::gltf::math::IDENTITY,
                material: None,
                source_material: None,
                attributes: Arc::default(),
            })
            .collect();
        let first = source();
        first.prewarm_imported_meshes(&parts).unwrap();
        assert_eq!(first.imported_meshes.lock().unwrap().len(), parts.len());
        assert_eq!(first.mesh_bounds.lock().unwrap().len(), parts.len());
        let active: Vec<_> = parts.iter().map(|p| first.imported_mesh(&p.geometry, p.deformed).unwrap()).collect();
        drop(first);

        let edited = source();
        edited.prewarm_imported_meshes(&parts).unwrap();
        assert_eq!(edited.imported_meshes.lock().unwrap().len(), parts.len());
        for (part, old) in parts.iter().zip(&active) {
            assert!(Arc::ptr_eq(old, &edited.imported_mesh(&part.geometry, part.deformed).unwrap()));
        }
        let retired = Arc::downgrade(&parts[0].geometry);
        drop(parts);
        assert!(retired.upgrade().is_none(), "aliases must release retired source data");
    }

    #[test]
    fn shared_models_are_held_within_a_byte_budget() {
        let cache = StudioResourceCache::default();
        let model = Arc::new(pm_scene3d::render::Resource::new(
            pm_scene3d::import::load("a.obj", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3").unwrap(),
        ));
        let stamp = |i: u32, bytes| (std::path::PathBuf::from(format!("{i}.glb")), bytes, None);
        const LARGE: u64 = 200 * 1024 * 1024;
        for i in 0..32 {
            cache.put_resource(stamp(i, LARGE), model.clone());
        }
        let held = |cache: &StudioResourceCache| -> u64 {
            cache.inner.lock().unwrap().resources.iter().map(|((_, bytes, _), _)| bytes).sum()
        };
        assert!(held(&cache) <= SHARED_CACHE_BYTES as u64, "{} bytes held", held(&cache));
        assert!(cache.get_resource(&stamp(31, LARGE)).is_some());
        assert!(cache.get_resource(&stamp(30, LARGE)).is_some());
        // A model over the budget on its own is still kept while it is in use.
        let huge = stamp(99, SHARED_CACHE_BYTES as u64 + 1);
        cache.put_resource(huge.clone(), model);
        assert!(cache.get_resource(&huge).is_some());
        assert_eq!(cache.inner.lock().unwrap().resources.len(), 1);
    }

    #[test]
    fn retained_mesh_reuses_storage_and_detects_copy_on_write_edits() {
        let source = DocumentSource::new(Arc::new(pm_model::Document::new(None, 0)), Default::default());
        let mut geometry = Arc::new(pm_scene3d::render::Geometry {
            positions: vec![0., 0., 0., 1., 0., 0., 0., 1., 0.],
            normals: vec![0., 0., 1., 0., 0., 1., 0., 0., 1.],
            uvs: vec![0., 0., 1., 0., 0., 1.],
            indices: vec![0, 1, 2], indexed: true, groups: vec![],
        });
        let first = source.imported_mesh(&geometry, false).unwrap();
        let again = source.imported_mesh(&geometry, false).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        Arc::make_mut(&mut geometry).positions[0] = -1.;
        let edited = source.imported_mesh(&geometry, false).unwrap();
        assert!(!Arc::ptr_eq(&first, &edited));
        assert_eq!(first.positions[0].x, 0.);
        assert_eq!(edited.positions[0].x, -1.);
    }
}
