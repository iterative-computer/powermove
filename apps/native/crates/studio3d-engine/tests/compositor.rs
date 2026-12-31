//! Native GPU backend cache and shared-layer regression.
#[path = "../../../../../engine/crates/pm-render/tests/support/doc.rs"]
mod doc;
use doc::*;
use pm_protocol::{
    color::Precision,
    common::{Size, Ticks},
};
use pm_render::{OutputKind, RenderRequest, Renderer};
use pm_studio3d_engine::{
    extract::{MeshInstance, SceneInput, SceneRequest, SceneSource, Transform},
    math::{Vec3, v3},
    mesh,
    scene::{Camera, Material},
    service::Denoise,
};
use serde_json::json;
use std::sync::Arc;
struct Source(Arc<mesh::Mesh>,Arc<std::sync::atomic::AtomicUsize>);
impl SceneSource for Source {
    fn scene(&self, _: &SceneRequest) -> Result<SceneInput, String> {
        let mut scene = pm_studio3d_engine::swatch::scene(Material::metal(Vec3::splat(0.8), 0.1));
        scene.objects.clear();
        scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 32., 0.);
        let instances = [("left", -0.9), ("right", 0.9)]
            .into_iter()
            .map(|(layer, x)| {
                let mut world = Transform::default();
                world.0[12] = x;
                MeshInstance {
                    layer: layer.into(),
                    mesh: self.0.clone(),
                    material: 0,
                    material_palette: None,
                    attributes: None,
                    primary_visible: true,
                    world,
                }
            })
            .collect();
        Ok(SceneInput {
            scene,
            instances,
            materials: None,
            maps: None,
            view: Default::default(),
        })
    }
}
impl pm_studio3d_engine::compositor::Source for Source {
    fn needs_materials(&self,_:&SceneRequest)->Result<bool,String>{Ok(true)}
    fn prepare_materials(&self,_:&mut Renderer,_:&SceneRequest,_:pm_studio3d_engine::service::Tier)->Result<bool,String>{
        self.1.fetch_add(1,std::sync::atomic::Ordering::Relaxed);Ok(false)
    }
    fn final_samples(&self, _: &SceneRequest) -> Result<u32, String> {
        Ok(4)
    }
}
#[test]
fn shared_scene_trace_is_cached_and_final_does_not_retrace() {
    let mut renderer = Renderer::headless().unwrap();
    let document = load(&project(
        64,
        64,
        1.,
        no_fill(),
        vec![
            camera("camera", [0., 0., 5.], false, 1.),
            object3d("left", "sphere", json!({}), "#FFFFFF", 64, 64, 1.),
            object3d("right", "sphere", json!({}), "#FFFFFF", 64, 64, 1.),
        ],
    ));
    let preparations=Arc::new(std::sync::atomic::AtomicUsize::new(0));
    renderer.set_studio_source(
        Some(Arc::new(pm_studio3d_engine::compositor::Adapter(Arc::new(
            Source(Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 12, 24)),preparations.clone()),
        )))),
        pm_render::scene3d::provider::Settings {
            revision: document.revision(),
            denoise: Denoise::None,
            ..Default::default()
        },
    );
    let mut request = RenderRequest::sized(Size::new(64, 64), Precision::Float16);
    request.output_kind = OutputKind::Final;

    let frame = renderer
        .render(
            &document,
            "Ptest-root",
            Ticks::ZERO,
            &request,
            &pm_render::MapResolver::default(),
        )
        .unwrap();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    let pixels = renderer.read_rgba(&frame).unwrap();
    assert!(pixels.chunks_exact(4).any(|p| p[3] > 0.));

    assert_eq!(preparations.load(std::sync::atomic::Ordering::Relaxed),1,"prepare captures once across both outputs");
    assert_eq!(renderer.studio_counters().traces, 1);
    assert_eq!(renderer.studio_counters().geometry_uploads, 1);
    assert_eq!(renderer.studio_counters().blas_builds, 1);

    let frame = renderer
        .render(
            &document,
            "Ptest-root",
            Ticks::ZERO,
            &request,
            &pm_render::MapResolver::default(),
        )
        .unwrap();
    assert!(frame.failures.is_empty());
    assert_eq!(pixels, renderer.read_rgba(&frame).unwrap());
    assert_eq!(preparations.load(std::sync::atomic::Ordering::Relaxed),2,"a new frame observes files and fonts again");

    assert_eq!(renderer.studio_counters().traces, 1);
    let mesh = Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 12, 24));
    renderer.set_studio_source(
        Some(Arc::new(pm_studio3d_engine::compositor::Adapter(Arc::new(
            Source(mesh,Arc::default()),
        )))),
        pm_render::scene3d::provider::Settings {
            revision: document.revision(),
            preview: pm_studio3d_engine::service::Tier::QualityRefine { samples: 2 },
            ..Default::default()
        },
    );
    request.output_kind = OutputKind::Preview;
    let traces = renderer.studio_counters().traces;
    for samples in [2, 4] {
        let frame = renderer
            .render(
                &document,
                "Ptest-root",
                Ticks::ZERO,
                &request,
                &pm_render::MapResolver::default(),
            )
            .unwrap();
        assert!(frame.failures.is_empty());
        assert_eq!(
            renderer.studio_counters().samples,
            samples,
            "Refine accumulates once per frame across both layers"
        );
    }
    assert_eq!(renderer.studio_counters().traces, traces + 2);
}

/// Two layers sharing one scene while they blur: "right", drawn first, is a
/// mesh, "left" a mesh or a splat cloud. The document starts at tick 0.
struct Blurred {
    meshes: Source,
    materials_change: bool,
    splat: bool,
}
impl SceneSource for Blurred {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.meshes.scene(request)?;
        input.instances.retain(|i| request.ticks >= 0 && !(self.splat && i.layer == "left"));
        Ok(input)
    }
}
impl pm_studio3d_engine::compositor::Source for Blurred {
    fn needs_materials(&self, _: &SceneRequest) -> Result<bool, String> {
        Ok(true)
    }
    fn prepare_materials(
        &self,
        _: &mut Renderer,
        _: &SceneRequest,
        _: pm_studio3d_engine::service::Tier,
    ) -> Result<bool, String> {
        Ok(self.materials_change)
    }
    fn final_samples(&self, _: &SceneRequest) -> Result<u32, String> {
        Ok(4)
    }
    fn splat_layers(
        &self,
        request: &SceneRequest,
    ) -> Result<Vec<pm_studio3d_engine::splats::Layer>, String> {
        use pm_studio3d_engine::splats::{Gaussian, Layer};
        if !self.splat {
            return Ok(vec![]);
        }
        let cloud = Gaussian {
            center: [0.; 3],
            covariance: [0.05, 0., 0., 0.05, 0., 0.05],
            rgba: [255, 80, 40, 255],
        };
        Ok(vec![Layer {
            id: "left".into(),
            data: Arc::new(vec![cloud]),
            world: Transform::default(),
            camera: self.meshes.scene(request)?.scene.camera,
            basis: None,
            near: 0.1,
            far: 100.,
        }])
    }
}
impl Blurred {
    /// Failures and Studio renders of one final frame at `ticks`.
    fn frame(materials_change: bool, splat: bool, ticks: i64) -> (Vec<String>, u64) {
        let meshes = Source(Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 12, 24)), Arc::default());
        let source = Blurred { meshes, materials_change, splat };
        let blurred = |id| {
            let mut l = object3d(id, "sphere", json!({}), "#FFFFFF", 64, 64, 1.);
            l["mblur"] = json!(true);
            l
        };
        let layers = vec![
            camera("camera", [0., 0., 5.], false, 1.),
            blurred("left"),
            blurred("right"),
        ];
        let document = load(&project(64, 64, 1., no_fill(), layers));
        let mut renderer = Renderer::headless().unwrap();
        renderer.set_studio_source(
            Some(Arc::new(pm_studio3d_engine::compositor::Adapter(Arc::new(source)))),
            pm_render::scene3d::provider::Settings {
                revision: document.revision(),
                denoise: Denoise::None,
                ..Default::default()
            },
        );
        let mut request = RenderRequest::sized(Size::new(64, 64), Precision::Float16);
        request.output_kind = OutputKind::Final;
        request.motion_blur = pm_render::motion::MotionBlur::Samples(2);
        let frame = renderer
            .render(
                &document,
                "Ptest-root",
                Ticks::new(ticks).unwrap(),
                &request,
                &pm_render::MapResolver::default(),
            )
            .unwrap();
        let failures = frame.failures.iter().map(|f| f.message.clone()).collect();
        (failures, renderer.studio_counters().traces)
    }
}
const HALF: i64 = pm_protocol::common::TICKS_PER_SECOND / 2;

#[test]
fn blurred_layers_share_one_scene_per_shutter_sample() {
    assert_eq!(Blurred::frame(false, false, HALF), (vec![], 2));
    // Screens in the scene show another picture at each sample.
    assert_eq!(Blurred::frame(true, false, HALF), (vec![], 2));
}

#[test]
fn a_splat_layer_blurs_beside_a_mesh() {
    assert_eq!(Blurred::frame(false, true, HALF), (vec![], 2));
}

/// Half the shutter of the first frame is before the layers start.
#[test]
fn the_first_frame_blurs_within_the_layers_span() {
    assert_eq!(Blurred::frame(false, false, 0), (vec![], 2));
}

/// A video of `frames` frames, with a cut at the frame `cut`.
#[cfg(all(feature = "oidn", target_os = "macos"))]
struct Video {
    meshes: Source,
    frames: i64,
    cut: i64,
    /// Every frame whose materials were got ready.
    prepared: Arc<std::sync::Mutex<Vec<i64>>>,
}
#[cfg(all(feature = "oidn", target_os = "macos"))]
impl Video {
    const FRAME: i64 = pm_protocol::common::TICKS_PER_SECOND / 30;
    /// Its pictures, and the frames in the order they were got ready.
    fn pictures(frames: i64, cut: i64) -> (Vec<Vec<[f32; 4]>>, Vec<i64>) {
        Self::pictures_of(frames, cut, false)
    }
    /// `nested`: the same scene shows once more, in a composition over it.
    fn pictures_of(frames: i64, cut: i64, nested: bool) -> (Vec<Vec<[f32; 4]>>, Vec<i64>) {
        let prepared = Arc::<std::sync::Mutex<Vec<i64>>>::default();
        let meshes = Source(Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 12, 24)), Arc::default());
        let source = Video { meshes, frames, cut, prepared: prepared.clone() };
        let ball = |id| object3d(id, "sphere", json!({}), "#FFFFFF", 160, 90, 1.);
        let layers = vec![camera("camera", [0., 0., 5.], false, 1.), ball("left"), ball("right")];
        let mut document = project(160, 90, 1., no_fill(), layers.clone());
        if nested {
            composition(&mut document, "inner", 160, 90, 1., layers);
            let mut inner = layer("nested", "precomp", json!({"w": 160, "h": 90}), 0., 0., 1.);
            inner["d"]["comp"] = json!("inner");
            document["layers"].as_array_mut().unwrap().insert(0, inner);
        }
        let document = load(&document);
        let mut renderer = Renderer::headless().unwrap();
        renderer.set_studio_source(
            Some(Arc::new(pm_studio3d_engine::compositor::Adapter(Arc::new(source)))),
            pm_render::scene3d::provider::Settings {
                revision: document.revision(),
                denoise: Denoise::Oidn,
                ..Default::default()
            },
        );
        let mut request = RenderRequest::sized(Size::new(160, 90), Precision::Float16);
        request.output_kind = OutputKind::Final;
        let pictures = (0..frames.max(1)).map(|i| {
            let ticks = Ticks::new(i * Self::FRAME).unwrap();
            let frame = renderer.render(&document, "Ptest-root", ticks, &request, &pm_render::MapResolver::default()).unwrap();
            assert!(frame.failures.is_empty(), "{:?}", frame.failures);
            renderer.read_rgba(&frame).unwrap().chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect()
        });
        let pictures = pictures.collect();
        let prepared = prepared.lock().unwrap().clone();
        (pictures, prepared)
    }
}
#[cfg(all(feature = "oidn", target_os = "macos"))]
impl SceneSource for Video {
    fn is_video_sequence(&self) -> bool { true }
    fn same_shot(&self, one: &SceneRequest, other: &SceneRequest) -> bool {
        (one.ticks < self.cut * Self::FRAME) == (other.ticks < self.cut * Self::FRAME)
    }
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.meshes.scene(request)?;
        input.instances[0].world.0[13] = request.ticks as f32 / (16 * Self::FRAME) as f32;
        Ok(input)
    }
    fn final_quality(&self, _: &SceneRequest) -> Result<Option<pm_studio3d_engine::extract::FinalQuality>, String> {
        Ok(Some(pm_studio3d_engine::extract::FinalQuality {
            sampling: Default::default(),
            min_samples: 4, max_samples: 32, noise_threshold: 0.1, max_bounces: 4,
            caustics: false, denoise: true, half_resolution_guides: true,
            custom: false, high: false,
        }))
    }
}
#[cfg(all(feature = "oidn", target_os = "macos"))]
impl pm_studio3d_engine::compositor::Source for Video {
    fn frames_beside(&self, ticks: i64) -> [Option<i64>; 2] {
        [-1, 1].map(|step| (0..self.frames).contains(&(ticks / Self::FRAME + step)).then_some(step * Self::FRAME))
    }
    fn needs_materials(&self, _: &SceneRequest) -> Result<bool, String> { Ok(true) }
    fn prepare_materials(
        &self,
        _: &mut Renderer,
        request: &SceneRequest,
        _: pm_studio3d_engine::service::Tier,
    ) -> Result<bool, String> {
        self.prepared.lock().unwrap().push(request.ticks / Self::FRAME);
        Ok(false)
    }
    fn final_samples(&self, _: &SceneRequest) -> Result<u32, String> { Ok(16) }
}

/// A delivered frame is averaged with the ones beside it, each of which is
/// traced only once, and with nothing from beyond a cut.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn video_frames_are_averaged_with_their_neighbours_within_a_shot() {
    let (whole, prepared) = Video::pictures(4, 100);
    assert_eq!(prepared, [0, 1, 2, 3], "every frame is traced once, in order");
    let (cut, prepared) = Video::pictures(4, 2);
    assert_eq!(prepared, [0, 1, 2, 3]);
    let (before_the_cut, _) = Video::pictures(2, 100);
    assert!(cut[..2] == before_the_cut[..], "the next shot shows in the one before");
    // The two exports trace frame 1 with different numbers of rays, but show
    // the same scene.
    assert!(whole[1] != cut[1], "frame 1 has neighbours on both sides in one of them only");
    let apart = whole[1].iter().zip(&cut[1]).map(|(a, b)| (a[1] - b[1]).abs()).sum::<f32>() / whole[1].len() as f32;
    assert!(apart < 0.01, "{apart}");
}

/// Two balls, one before the other, in an export.
#[cfg(all(feature = "oidn", target_os = "macos"))]
struct Overlap {
    video: Video,
    /// Whether the layer on top is also the nearer ball.
    top_is_near: bool,
    high: bool,
}
#[cfg(all(feature = "oidn", target_os = "macos"))]
impl SceneSource for Overlap {
    fn is_video_sequence(&self) -> bool { true }
    fn layers_on(&self, _: &SceneRequest) -> Vec<String> { vec!["left".into(), "right".into()] }
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.video.meshes.scene(request)?;
        // Nothing glares: an outline is mixed before its light is toned down in
        // one picture, and after in two.
        input.scene.materials = vec![Material::dielectric(v3(0.2, 0.3, 0.2), 0.8), Material::dielectric(v3(0.6, 0.1, 0.05), 0.8)];
        let near = usize::from(!self.top_is_near);
        for (i, ball) in input.instances.iter_mut().enumerate() {
            ball.material = i;
            ball.world.0[12] = if i == 0 { -0.35 } else { 0.35 };
            ball.world.0[14] = if i == near { 1.2 } else { -0.4 };
        }
        Ok(input)
    }
    fn final_quality(&self, request: &SceneRequest) -> Result<Option<pm_studio3d_engine::extract::FinalQuality>, String> {
        let quality = self.video.final_quality(request)?.unwrap();
        Ok(Some(if self.high {
            pm_studio3d_engine::extract::FinalQuality { min_samples: 32, max_samples: 256, noise_threshold: 0.02, high: true, ..quality }
        } else {
            quality
        }))
    }
}
#[cfg(all(feature = "oidn", target_os = "macos"))]
impl pm_studio3d_engine::compositor::Source for Overlap {
    fn frames_beside(&self, ticks: i64) -> [Option<i64>; 2] { self.video.frames_beside(ticks) }
    fn needs_materials(&self, _: &SceneRequest) -> Result<bool, String> { Ok(true) }
    fn prepare_materials(&self, renderer: &mut Renderer, request: &SceneRequest, tier: pm_studio3d_engine::service::Tier) -> Result<bool, String> {
        self.video.prepare_materials(renderer, request, tier)
    }
    fn final_samples(&self, _: &SceneRequest) -> Result<u32, String> { Ok(16) }
}

/// With a 2D layer between them, the 3D layers of an export are each a
/// whole picture. Laid over each other they are what one picture of both is.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn layers_drawn_apart_look_as_they_do_together() {
    const W: u32 = 320;
    const H: u32 = 180;
    let picture = |high: bool, top_is_near: bool, between: bool, frames: i64| {
        let prepared = Arc::<std::sync::Mutex<Vec<i64>>>::default();
        let meshes = Source(Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 48, 96)), Arc::default());
        let video = Video { meshes, frames, cut: 100, prepared: prepared.clone() };
        let ball = |id| object3d(id, "sphere", json!({}), "#FFFFFF", W, H, 1.);
        let mut layers = vec![camera("camera", [0., 0., 5.], false, 1.), ball("left"), ball("right")];
        if between {
            // Far from both.
            layers.insert(2, layer("between", "solid", json!({"w": 4, "h": 4, "color": "#00FF00"}), 2., 2., 1.));
        }
        let document = load(&project(W, H, 1., solid_fill("#204080"), layers));
        let mut renderer = Renderer::headless().unwrap();
        renderer.set_studio_source(
            Some(Arc::new(pm_studio3d_engine::compositor::Adapter(Arc::new(Overlap { video, top_is_near, high })))),
            pm_render::scene3d::provider::Settings { revision: document.revision(), denoise: Denoise::Oidn, ..Default::default() },
        );
        let mut request = RenderRequest::sized(Size::new(W, H), Precision::Float16);
        request.output_kind = OutputKind::Final;
        let mut first = None;
        for i in 0..frames {
            let ticks = Ticks::new(i * Video::FRAME).unwrap();
            let frame = renderer.render(&document, "Ptest-root", ticks, &request, &pm_render::MapResolver::default()).unwrap();
            assert!(frame.failures.is_empty(), "{:?}", frame.failures);
            first.get_or_insert_with(|| renderer.read_rgba(&frame).unwrap());
        }
        let prepared = prepared.lock().unwrap().clone();
        (first.unwrap(), renderer.studio_counters().traces, prepared)
    };
    for (high, top_is_near) in [(true, true), (true, false), (false, true), (false, false)] {
        let (together, traces, _) = picture(high, top_is_near, false, 1);
        assert_eq!(traces, 1);
        let (apart, traces, _) = picture(high, top_is_near, true, 1);
        assert_eq!(traces, 2, "each layer has a picture");
        let mut worst = (0f32, 0, 0);
        let mut sum = 0.;
        for (i, (a, b)) in together.chunks_exact(4).zip(apart.chunks_exact(4)).enumerate() {
            let (x, y) = (i as u32 % W, i as u32 / W);
            if x < 8 && y < 8 { continue; }
            let off = (0..3).map(|c| (a[c] - b[c]).abs()).fold(0f32, f32::max);
            sum += off;
            if off > worst.0 { worst = (off, x, y); }
        }
        let mean = sum / (W * H) as f32;
        eprintln!("high={high} top_is_near={top_is_near} mean={mean} worst={worst:?}");
        // A layer in front of the one drawn over it shares its outline with that:
        // a little of the background comes through there. Fast has more noise
        // in one pixel.
        let most = if !top_is_near { 0.25 } else if high { 0.1 } else { 0.2 };
        assert!(mean < 0.002 && worst.0 < most, "high={high} top_is_near={top_is_near} mean={mean} worst={worst:?}");
    }
    for high in [true, false] {
        let (_, traces, prepared) = picture(high, true, true, 3);
        assert_eq!(traces, 6);
        assert_eq!(prepared, [0, 1, 2, 0, 1, 2], "each frame of each layer is traced once");
    }
}

/// Two compositions in one frame each keep the frames beside it. One used to
/// push out the other's, and every frame was traced up to five times.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn compositions_seen_together_are_each_traced_once_a_frame() {
    let (_, prepared) = Video::pictures_of(6, 100, true);
    for frame in 0..6 {
        assert_eq!(prepared.iter().filter(|&&f| f == frame).count(), 2, "frame {frame}: {prepared:?}");
    }
}

/// One ball, and from the cut on others: which thread first read each frame.
struct Cut {
    before: Arc<mesh::Mesh>,
    after: Arc<mesh::Mesh>,
    read: std::sync::Mutex<Vec<(i64, Option<String>)>>,
}
const CUT: i64 = pm_protocol::common::TICKS_PER_SECOND;
impl SceneSource for Cut {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        self.read.lock().unwrap().push((request.ticks, std::thread::current().name().map(str::to_owned)));
        let mesh = if request.ticks < CUT { &self.before } else { &self.after };
        Source(mesh.clone(), Arc::default()).scene(request)
    }
}
impl pm_studio3d_engine::compositor::Source for Cut {
    fn final_samples(&self, _: &SceneRequest) -> Result<u32, String> { Ok(4) }
}
/// The same with a surface that shows a composition live.
struct LiveCut {
    cut: Cut,
    shown: pm_model::Document,
    /// Every time its picture was asked for: when, on which thread, and how
    /// many the renderer asked had drawn before.
    asked: std::sync::Mutex<Vec<(i64, Option<String>, u64)>>,
}
impl SceneSource for LiveCut {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> { self.cut.scene(request) }
    fn layers_on(&self, request: &SceneRequest) -> Vec<String> {
        vec![if request.ticks < CUT { "left" } else { "right" }.into()]
    }
}
impl pm_studio3d_engine::compositor::Source for LiveCut {
    fn final_samples(&self, _: &SceneRequest) -> Result<u32, String> { Ok(4) }
    fn needs_materials(&self, _: &SceneRequest) -> Result<bool, String> { Ok(true) }
    fn prepare_materials(&self, renderer: &mut Renderer, request: &SceneRequest, _: pm_studio3d_engine::service::Tier) -> Result<bool, String> {
        let before = renderer.material_capture_stats().captures;
        self.asked.lock().unwrap().push((request.ticks, std::thread::current().name().map(str::to_owned), before));
        let picture = pm_render::MaterialCaptureRequest {
            composition: "Ptest-root".into(),
            layer: None,
            time: Ticks::new(request.ticks).unwrap(),
            width: 64,
            height: 64,
            source_key: "shown".into(),
            frame_key: request.ticks.to_string(),
            cache_bytes: 1 << 20,
            final_output: false,
        };
        renderer.capture_material(&self.shown, &picture, &pm_render::MapResolver::default()).map_err(|e| e.to_string())?;
        Ok(true)
    }
}
/// A shot whose surface shows a composition live is made ready ahead as well,
/// and its first frame goes on with the renderer that drew that picture. Going
/// back and forth over the cut loads each shot once.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_shot_with_a_live_surface_is_ready_when_playback_reaches_it() {
    use pm_studio3d_engine::compositor::Adapter;
    let document = load(&project(320, 240, 2., no_fill(), vec![
        camera("camera", [0., 0., 5.], false, 1.),
        object3d("left", "sphere", json!({}), "#FFFFFF", 64, 64, 2.),
        object3d("right", "sphere", json!({}), "#FFFFFF", 64, 64, 2.),
    ]));
    for ahead in [true, false] {
        let mut renderer = Renderer::headless().unwrap();
        // As many triangles in the same order would be one ball that changes.
        let ball = |radius, around| Arc::new(mesh::sphere(Vec3::ZERO, radius, 300, around));
        let source = Arc::new(LiveCut {
            cut: Cut { before: ball(0.7, 400), after: ball(0.8, 420), read: Default::default() },
            shown: load(&project(64, 64, 2., no_fill(), vec![])),
            asked: Default::default(),
        });
        renderer.set_studio_source(Some(Arc::new(Adapter(source.clone()))), pm_render::scene3d::provider::Settings {
            revision: document.revision(),
            preview: pm_studio3d_engine::service::Tier::QualityPlayback,
            ..Default::default()
        });
        let mut request = RenderRequest::sized(Size::new(320, 240), Precision::Float16);
        request.output_kind = OutputKind::Preview;
        let draw = |renderer: &mut Renderer, ticks: i64| {
            let frame = renderer
                .render(&document, "Ptest-root", Ticks::new(ticks).unwrap(), &request, &pm_render::MapResolver::default())
                .unwrap();
            assert!(frame.failures.is_empty(), "{:?}", frame.failures);
        };
        draw(&mut renderer, 0);
        let shot = [SceneRequest {
            composition: "Ptest-root".into(),
            revision: document.revision(),
            ticks: CUT,
            width: 320,
            height: 240,
            still: None,
        }];
        if ahead {
            renderer
                .expect_studio_shots(&Adapter(source.clone()), &shot, pm_studio3d_engine::service::Tier::QualityPlayback)
                .unwrap();
            draw(&mut renderer, CUT - CUT / 30);
            draw(&mut renderer, CUT);
            let asked = std::mem::take(&mut *source.asked.lock().unwrap());
            let mut first = asked.iter().filter(|(ticks, ..)| *ticks == CUT);
            assert_eq!(first.next().unwrap().1.as_deref(), Some("pm-studio-shot"), "{asked:?}");
            assert_eq!(first.next().unwrap().2, 1, "not by the renderer of the shot before: {asked:?}");
            assert_eq!(renderer.studio_counters().geometry_uploads, 1, "loaded before its frame");
        }
        // Nothing stood by at first: the cut is come across, then known.
        for ticks in [CUT, CUT / 2, CUT] {
            draw(&mut renderer, ticks);
        }
        assert!(renderer.holds_studio_shots());
        let uploads = renderer.studio_counters().geometry_uploads;
        for _ in 0..2 {
            draw(&mut renderer, 0);
            let back = renderer.studio_counters().geometry_uploads;
            draw(&mut renderer, CUT);
            assert_eq!(renderer.studio_counters().geometry_uploads, uploads, "ahead {ahead}");
            draw(&mut renderer, CUT / 2);
            assert_eq!(renderer.studio_counters().geometry_uploads, back, "ahead {ahead}");
            draw(&mut renderer, CUT * 3 / 2);
        }
    }
}
/// A heavy shot is made while the one before it plays, and its first frame
/// uploads nothing. A light one leaves the service in place.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_heavy_shot_is_ready_when_playback_reaches_it() {
    use pm_studio3d_engine::compositor::Adapter;
    let document = load(&project(320, 240, 2., no_fill(), vec![
        camera("camera", [0., 0., 5.], false, 1.),
        object3d("left", "sphere", json!({}), "#FFFFFF", 64, 64, 2.),
        object3d("right", "sphere", json!({}), "#FFFFFF", 64, 64, 2.),
    ]));
    for (heavy, edited) in [(true, false), (false, false), (true, true)] {
        let mut renderer = Renderer::headless().unwrap();
        let source = Arc::new(Cut {
            before: Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 12, 24)),
            after: Arc::new(if heavy { mesh::sphere(Vec3::ZERO, 0.8, 300, 400) } else { mesh::sphere(Vec3::ZERO, 0.8, 12, 24) }),
            read: Default::default(),
        });
        let settings = pm_render::scene3d::provider::Settings {
            revision: document.revision(),
            preview: pm_studio3d_engine::service::Tier::QualityPlayback,
            ..Default::default()
        };
        renderer.set_studio_source(Some(Arc::new(Adapter(source.clone()))), settings);
        let mut request = RenderRequest::sized(Size::new(320, 240), Precision::Float16);
        request.output_kind = OutputKind::Preview;
        let draw = |renderer: &mut Renderer, ticks: i64| {
            let frame = renderer
                .render(&document, "Ptest-root", Ticks::new(ticks).unwrap(), &request, &pm_render::MapResolver::default())
                .unwrap();
            assert!(frame.failures.is_empty(), "{:?}", frame.failures);
            assert!(renderer.read_rgba(&frame).unwrap().chunks_exact(4).any(|p| p[3] > 0.));
        };
        draw(&mut renderer, 0);
        let shot = [SceneRequest {
            composition: "Ptest-root".into(),
            revision: document.revision(),
            ticks: CUT,
            width: 320,
            height: 240,
            still: None,
        }];
        assert!(renderer.needs_studio_shots(&shot));
        renderer.expect_studio_shots(&Adapter(source.clone()), &shot, settings.preview).unwrap();
        assert!(!renderer.needs_studio_shots(&shot), "it is under way");
        if edited {
            // As pressing Play does, too.
            renderer.set_studio_source(Some(Arc::new(Adapter(source.clone()))), settings);
            assert!(!renderer.needs_studio_shots(&shot), "it goes on");
        }
        draw(&mut renderer, CUT - CUT / 30);
        // One frame before the cut, the next one after it is asked for.
        let later = [SceneRequest { ticks: CUT * 3 / 2, ..shot[0].clone() }];
        // Playback went down in size, and up again.
        let smaller = [SceneRequest { width: 160, height: 120, ..shot[0].clone() }];
        for _ in 0..200 {
            assert!(!heavy || !renderer.needs_studio_shots(&later), "the shot of this cut stays");
            assert!(!renderer.needs_studio_shots(&smaller), "it is the same shot");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!renderer.needs_studio_shots(&shot));
        draw(&mut renderer, CUT);
        let read = source.read.lock().unwrap();
        let first = read.iter().find(|(ticks, _)| *ticks == CUT).unwrap();
        assert_eq!(first.1.as_deref(), Some("pm-studio-shot"));
        drop(read);
        let uploads = if heavy { 1 } else { 2 };
        assert_eq!(renderer.studio_counters().geometry_uploads, uploads, "heavy {heavy} edited {edited}");
        draw(&mut renderer, CUT + CUT / 30);
        assert_eq!(renderer.studio_counters().geometry_uploads, uploads);
        assert_eq!(renderer.holds_studio_shots(), heavy, "the shot before stands by");
        assert!(!renderer.needs_studio_shots(&shot), "it is on screen");
        if !heavy {
            continue;
        }
        // Back over the cut, again and again, also after a rest: neither shot
        // is loaded a second time.
        for _ in 0..2 {
            draw(&mut renderer, 0);
            assert_eq!(renderer.studio_counters().geometry_uploads, 1);
            renderer.release_idle_targets();
            assert!(!renderer.needs_studio_shots(&shot), "it is still there");
            draw(&mut renderer, CUT);
            assert_eq!(renderer.studio_counters().geometry_uploads, 1);
        }
        renderer.release_studio_shots();
        assert!(!renderer.holds_studio_shots());
        draw(&mut renderer, 0);
        assert_eq!(renderer.studio_counters().geometry_uploads, 2, "nothing stands by any more");
        assert!(renderer.needs_studio_shots(&shot));
    }
}

/// Each composition shows a model of its own.
struct Nested {
    root: Arc<mesh::Mesh>,
    child: Arc<mesh::Mesh>,
    /// Which threads read the nested one.
    read: std::sync::Mutex<Vec<Option<String>>>,
}
impl SceneSource for Nested {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let root = request.composition == "Ptest-root";
        if !root {
            self.read.lock().unwrap().push(std::thread::current().name().map(str::to_owned));
        }
        let mesh = if root { &self.root } else { &self.child };
        let mut input = Source(mesh.clone(), Arc::default()).scene(request)?;
        input.instances.truncate(1);
        input.instances[0].layer = if root { "left" } else { "inner" }.into();
        Ok(input)
    }
}
impl pm_studio3d_engine::compositor::Source for Nested {
    fn final_samples(&self, _: &SceneRequest) -> Result<u32, String> { Ok(4) }
}
/// A 3D composition, and one nested in it from half a second to one and a half.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
struct Beside {
    renderer: Renderer,
    document: pm_model::Document,
    source: Arc<Nested>,
}
#[cfg(all(feature = "metalfx", target_os = "macos"))]
impl Beside {
    fn new() -> Self {
        use pm_studio3d_engine::{compositor::Adapter, service::Tier};
        let mut nested = layer("nested", "precomp", json!({ "comp": "child", "w": 320, "h": 240 }), 160., 120., 1.);
        nested["from"] = json!(0.5);
        let mut doc = project(320, 240, 2., no_fill(), vec![
            nested,
            camera("camera", [0., 0., 5.], false, 2.),
            object3d("left", "sphere", json!({}), "#FFFFFF", 64, 64, 2.),
        ]);
        composition(&mut doc, "child", 320, 240, 2., vec![
            camera("camera-inner", [0., 0., 5.], false, 2.),
            object3d("inner", "sphere", json!({}), "#FFFFFF", 64, 64, 2.),
        ]);
        doc["comps"]["child"]["backgroundFill"] = no_fill();
        let document = load(&doc);
        let mut renderer = Renderer::headless().unwrap();
        let source = Arc::new(Nested {
            root: Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 12, 24)),
            child: Arc::new(mesh::sphere(Vec3::ZERO, 0.8, 16, 32)),
            read: Default::default(),
        });
        renderer.set_studio_source(Some(Arc::new(Adapter(source.clone()))), pm_render::scene3d::provider::Settings {
            revision: document.revision(),
            preview: Tier::QualityPlayback,
            ..Default::default()
        });
        Self { renderer, document, source }
    }
    /// The scenes traced for frame `n`, and the geometry the last of them has loaded so far.
    fn draw(&mut self, n: i64) -> (u64, u64) {
        let mut request = RenderRequest::sized(Size::new(320, 240), Precision::Float16);
        request.output_kind = OutputKind::Preview;
        let time = Ticks::new(n * pm_protocol::common::TICKS_PER_SECOND / 30).unwrap();
        let traces = self.renderer.studio_counters().traces;
        let picture = self.renderer
            .render(&self.document, "Ptest-root", time, &request, &pm_render::MapResolver::default())
            .unwrap();
        assert!(picture.failures.is_empty(), "{:?}", picture.failures);
        assert!(self.renderer.read_rgba(&picture).unwrap().chunks_exact(4).any(|p| p[3] > 0.));
        let counters = self.renderer.studio_counters();
        (counters.traces - traces, counters.geometry_uploads)
    }
}
/// A 3D composition nested in another with 3D of its own: playing through both
/// loads each model once, not both again in every frame.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_nested_3d_composition_plays_beside_the_one_it_is_in() {
    let mut beside = Beside::new();
    // The outer one alone, both, and the outer one alone again.
    for n in 10..15 {
        assert_eq!(beside.draw(n), (1, 1), "frame {n}");
        assert!(!beside.renderer.holds_studio_shots());
    }
    for n in 15..24 {
        assert_eq!(beside.draw(n), (2, 1), "frame {n}");
        assert!(beside.renderer.holds_studio_shots(), "both stay, frame {n}");
    }
    for n in 45..48 {
        assert_eq!(beside.draw(n), (1, 1), "frame {n}");
    }
    // Short of memory, they share one again and do not ask for more each time.
    beside.draw(20);
    beside.renderer.release_studio_shots();
    for n in 21..24 {
        assert_eq!(beside.draw(n).0, 2);
        assert!(!beside.renderer.holds_studio_shots(), "frame {n}");
    }
}

/// The nested one is made ready before playback gets to it, and still is when a
/// loop comes round.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_nested_3d_composition_is_ready_when_playback_reaches_it() {
    use pm_studio3d_engine::{compositor::Adapter, service::Tier};
    let mut beside = Beside::new();
    beside.draw(10);
    let shot = [SceneRequest {
        composition: "child".into(),
        revision: beside.document.revision(),
        ticks: 0,
        width: 320,
        height: 240,
        still: None,
    }];
    assert!(beside.renderer.needs_studio_shots(&shot));
    let source = Adapter(beside.source.clone());
    beside.renderer.expect_studio_shots(&source, &shot, Tier::QualityPlayback).unwrap();
    for n in 11..20 {
        assert_eq!(beside.draw(n), (if n < 15 { 1 } else { 2 }, 1), "frame {n}");
        assert!(!beside.renderer.needs_studio_shots(&shot), "frame {n}");
    }
    assert_eq!(beside.source.read.lock().unwrap()[0].as_deref(), Some("pm-studio-shot"));
    for n in [45, 46, 47, 10, 11, 15, 16] {
        assert_eq!(beside.draw(n).1, 1, "frame {n}");
        assert!(!beside.renderer.needs_studio_shots(&shot), "it is still there, frame {n}");
    }
}
