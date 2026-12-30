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
