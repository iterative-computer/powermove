use pm_studio3d_engine::{MaterialExt, SceneExt};
mod common;
use pm_studio3d_engine::extract::{MeshInstance, SceneInput, SceneRequest, SceneSource, Transform};
use pm_studio3d_engine::{
    math::{Vec3, v3},
    mesh,
    scene::{Camera, Material, Softbox, preset},
    service::{Denoise, StudioService, Tier},
};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

const FRAME_30: i64 = pm_protocol::common::TICKS_PER_SECOND / 30;

struct Source {
    mesh: Arc<mesh::Mesh>,
    changed: AtomicU32,
}
impl Source {
    fn new() -> Self {
        Self {
            mesh: Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 12, 24)),
            changed: AtomicU32::new(0),
        }
    }
}
impl SceneSource for Source {
    fn scene(&self, _request: &SceneRequest) -> Result<SceneInput, String> {
        let mut scene = preset("hero", "space-gray", 0.).unwrap();
        scene.objects.clear();
        scene.materials = vec![Material::metal(
            if self.changed.load(Ordering::SeqCst) == 0 {
                v3(0.8, 0.2, 0.1)
            } else {
                v3(0.1, 0.2, 0.8)
            },
            0.3,
        )];
        scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 32., 0.);
        scene.environment = (Vec3::splat(0.3), Vec3::splat(0.1));
        scene.shadow_catcher = false;
        scene.lights = vec![Softbox::aimed(
            Vec3::ZERO,
            -30.,
            40.,
            8.,
            4.,
            4.,
            Vec3::splat(4.),
        )];
        let instances = ["left", "right"]
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let mut world = Transform::default();
                world.0[12] = if i == 0 { -0.8 } else { 0.8 };
                MeshInstance {
                    layer: (*id).into(),
                    mesh: self.mesh.clone(),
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
fn request() -> SceneRequest {
    SceneRequest {
        composition: "comp".into(),
        revision: 1,
        ticks: 0,
        width: 64,
        height: 48,
        still: None,
    }
}
fn pixels(
    service: &StudioService,
    rendered: &pm_studio3d_engine::service::RenderedScene,
) -> Vec<Vec<u8>> {
    rendered
        .layers
        .iter()
        .map(|l| {
            common::read(
                service.device().unwrap(),
                service.queue().unwrap(),
                &l.texture,
            )
        })
        .collect()
}
#[test]
fn provider_ids_layers_progress_and_resource_invalidation() {
    let source = Source::new();
    let mut service = StudioService::default();
    let final_tier = Tier::Final {
        samples: 4,
        salt: 1,
        denoise: Denoise::Guided,
    };
    let frame = service.render(&source, request(), final_tier).unwrap();
    assert_eq!(
        frame
            .layers
            .iter()
            .map(|l| l.layer.as_str())
            .collect::<Vec<_>>(),
        ["left", "right"]
    );
    assert!(
        frame.hardware_rt
            == (service
                .device()
                .unwrap()
                .features()
                .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
                && std::env::var_os("STUDIO_NO_RT").is_none()),
        "instances use hardware traversal when the device supports it"
    );
    assert_eq!(service.blas_builds(), 1);
    let first = pixels(&service, &frame);
    for layer in &first {
        assert!(layer.chunks_exact(4).filter(|p| p[3] > 0).count() > 20);
    }
    assert!(
        first[0]
            .chunks_exact(4)
            .zip(first[1].chunks_exact(4))
            .all(|(a, b)| a[3] == 0 || b[3] == 0)
    );
    let frame = service.render(&source, request(), final_tier).unwrap();
    assert_eq!(first, pixels(&service, &frame));
    assert_eq!(service.geometry_uploads(), 1);
    assert_eq!(service.scene_updates(), 1);
    source.changed.store(1, Ordering::SeqCst); // Same revision: resources still invalidate.
    let frame = service.render(&source, request(), final_tier).unwrap();
    assert_ne!(first, pixels(&service, &frame));
    assert_eq!(service.blas_builds(), 1);
    let refine = Tier::QualityRefine { samples: 2 };
    assert_eq!(
        service.render(&source, request(), refine).unwrap().samples,
        2
    );
    assert_eq!(
        service.render(&source, request(), refine).unwrap().samples,
        4
    );
    let mut moved = request();
    moved.ticks = pm_protocol::common::TICKS_PER_SECOND / 24;
    assert_eq!(service.render(&source, moved, refine).unwrap().samples, 2);
    assert_eq!(
        service.render(&source, request(), refine).unwrap().samples,
        2
    );
    let live = service
        .render(&source, request(), Tier::QualityLive)
        .unwrap();
    assert_eq!(
        (
            live.layers[0].texture.width(),
            live.layers[0].texture.height()
        ),
        // MetalFX draws it at full size again; without one it stays at half.
        if cfg!(all(feature = "metalfx", target_os = "macos")) { (64, 48) } else { (32, 24) }
    );
    assert_eq!(live.samples, 1);
    assert_eq!(
        service.render(&source, request(), refine).unwrap().samples,
        2
    );
    let builds = service.blas_builds();
    for _ in 0..2 {
        let fast = service.render(&source, request(), Tier::Fast).unwrap();
        assert_eq!(fast.samples, 1, "paused Fast must not accumulate or refine");
        assert_eq!(fast.layers.len(), 2);
        assert!(pixels(&service, &fast).iter().flatten().any(|p| *p > 0));
    }
    assert_eq!(service.blas_builds(), builds, "Fast must not build a tracing BVH");
}

#[test]
fn unsupported_or_zero_sample_final_never_claims_success() {
    let mut service = StudioService::default();
    let source = Source::new();
    assert!(
        service
            .render(
                &source,
                request(),
                Tier::Final {
                    samples: 0,
                    salt: 0,
                    denoise: Denoise::None
                }
            )
            .is_err()
    );
    assert!(service.device().is_none());
}

/// A build without Open Image Denoise cleans what would have gone to it with
/// the engine's own guided filter, rather than refusing the frame.
#[cfg(not(feature = "oidn"))]
#[test]
fn without_the_denoiser_its_frames_use_the_guided_filter() {
    assert!(!pm_studio3d_engine::OIDN);
    let mut service = StudioService::default();
    let source = Source::new();
    let tier = |denoise| Tier::Final { samples: 4, salt: 1, denoise };
    let frame = service.render(&source, request(), tier(Denoise::Guided)).unwrap();
    let guided = pixels(&service, &frame);
    let frame = service.render(&source, request(), tier(Denoise::Oidn)).unwrap();
    assert_eq!(guided, pixels(&service, &frame));
    let frame = service.render(&source, request(), tier(Denoise::None)).unwrap();
    assert_ne!(guided, pixels(&service, &frame), "the guided filter ran");
    let frame = service
        .render(&source, request(), Tier::QualityRefine { samples: 2 })
        .unwrap();
    assert!(pixels(&service, &frame).iter().all(|image| image.chunks_exact(4).any(|p| p[3] > 0)));
}

struct Screens {
    source: Source,
    swapped: std::sync::atomic::AtomicBool,
}
impl SceneSource for Screens {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.source.scene(request)?;
        input.scene.lights.clear();
        input.scene.extra_lights.clear();
        input.scene.environment = (Vec3::ZERO, Vec3::ZERO);
        let mut display = Material::dielectric(Vec3::ZERO, 1.);
        display.emission = Vec3::splat(0.5);
        display.specular = 0.;
        input.scene.materials = vec![display, display];
        let mut materials = input.scene.gpu_materials();
        materials[0].maps[1] = 0.;
        materials[1].maps[1] = 1.;
        input.materials = Some(materials);
        input.instances[1].material = 1;
        let mut layers = vec![Arc::new(vec![255, 0, 0, 255]), Arc::new(vec![0, 0, 255, 255])];
        if self.swapped.load(Ordering::SeqCst) {
            layers.swap(0, 1);
        }
        input.maps = Some(pm_studio3d_engine::extract::TextureMaps {
            width: 1,
            height: 1,
            layers,
        });
        Ok(input)
    }
}
#[test]
fn multiple_live_screens_update_at_the_same_document_revision() {
    let source = Screens {
        source: Source::new(),
        swapped: std::sync::atomic::AtomicBool::new(false),
    };
    let mut service = StudioService::default();
    let tier = Tier::Final {
        samples: 4,
        salt: 19,
        denoise: Denoise::None,
    };
    let frame = service.render(&source, request(), tier).unwrap();
    let before = pixels(&service, &frame);
    assert!(before[0].chunks_exact(4).filter(|p| p[0] > p[2]).count() > 20);
    assert!(before[1].chunks_exact(4).filter(|p| p[2] > p[0]).count() > 20);
    source.swapped.store(true, Ordering::SeqCst);
    let frame = service.render(&source, request(), tier).unwrap();
    let after = pixels(&service, &frame);
    assert!(after[0].chunks_exact(4).filter(|p| p[2] > p[0]).count() > 20);
    assert!(after[1].chunks_exact(4).filter(|p| p[0] > p[2]).count() > 20);
    assert_eq!(service.geometry_uploads(), 1);
    assert_eq!(service.texture_uploads(), 2);
    assert_eq!(service.scene_updates(), 1, "screen pixels need no placement update");
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn preview_reports_scaler_resets_during_continuous_camera_motion() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Slide(Screens);
    impl SceneSource for Slide {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 32,
                noise_threshold: 0.1,
                max_bounces: 4,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }

        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let frame = request.ticks / FRAME_30;
            self.0.swapped.store(frame >= 2, Ordering::SeqCst);
            let mut input = self.0.scene(request)?;
            input.scene.camera.position.x += frame as f32 * 0.01;
            // Change the selected image without uploading any new pixels.
            if frame >= 4 {
                let materials = input.materials.as_mut().unwrap();
                materials[0].maps[1] = 1.;
                materials[1].maps[1] = 0.;
            }
            Ok(input)
        }
    }

    let source = Slide(Screens {
        source: Source::new(),
        swapped: std::sync::atomic::AtomicBool::new(false),
    });
    let mut service = StudioService::default();
    for i in 0..6 {
        let req = SceneRequest { width: 256, height: 144, ticks: i * FRAME_30, ..request() };
        let frame = service.render(&source, req, Tier::QualityPlayback).unwrap();
        if i == 0 && (!frame.hardware_rt || frame.timings.export_path.is_none()) { return; }
        assert_eq!(frame.timings.reused_history, matches!(i, 1 | 3 | 5), "frame {i}");
        assert_eq!(service.texture_uploads(), if i < 2 { 1 } else { 2 });
        assert_eq!(service.scene_updates(), if i < 4 { 1 } else { 2 });
    }
}

#[cfg(feature = "oidn")]
#[test]
fn final_can_use_the_optional_oidn_device() {
    let mut service = StudioService::default();
    let source = Source::new();
    let frame = service
        .render(
            &source,
            request(),
            Tier::Final {
                samples: 4,
                salt: 1,
                denoise: Denoise::Oidn,
            },
        )
        .unwrap();
    let images = pixels(&service, &frame);
    assert_eq!(images.len(), 2);
    assert!(
        images
            .iter()
            .all(|image| image.chunks_exact(4).any(|p| p[3] > 0 && p[0] > 0))
    );
    let tier = Tier::Final {
        samples: 4,
        salt: 1,
        denoise: Denoise::Oidn,
    };
    let repeated = service.render(&source, request(), tier).unwrap();
    assert!(repeated.timings.oidn_reused);
    assert_eq!(images, pixels(&service, &repeated));
    let mut resized = request();
    resized.width = 80;
    service
        .render(&source, resized, Tier::QualityRefine { samples: 2 })
        .unwrap();
    let restored = service.render(&source, request(), tier).unwrap();
    assert!(restored.timings.oidn_reused);
    assert_eq!(
        images,
        pixels(&service, &restored),
        "cached filters survive size and guide-quality changes"
    );
}

struct GreyScreen {
    source: Source,
    textured: bool,
}
impl SceneSource for GreyScreen {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.source.scene(request)?;
        input.scene.lights.clear();
        input.scene.extra_lights.clear();
        input.scene.environment = (Vec3::ZERO, Vec3::ZERO);
        // Independent sRGB EOTF for the authored 8-bit mid-grey source.
        let linear = ((128f32 / 255. + 0.055) / 1.055).powf(2.4);
        let mut display = Material::dielectric(Vec3::ZERO, 1.);
        display.specular = 0.;
        display.emission = Vec3::splat(if self.textured { 0.5 } else { 0.5 * linear });
        input.scene.materials = vec![display];
        if self.textured {
            let mut materials = input.scene.gpu_materials();
            materials[0].maps[1] = 0.;
            input.materials = Some(materials);
            input.maps = Some(pm_studio3d_engine::extract::TextureMaps {
                width: 1,
                height: 1,
                layers: vec![Arc::new(vec![128, 128, 128, 255])],
            });
        }
        Ok(input)
    }
}
#[test]
fn srgb_screens_are_decoded_exactly_once() {
    let mut service = StudioService::default();
    for tier in [Tier::Final {
        samples: 4,
        salt: 29,
        denoise: Denoise::None,
    }, Tier::Fast] {
    let encoded = GreyScreen {
        source: Source::new(),
        textured: true,
    };
    let linear = GreyScreen {
        source: Source::new(),
        textured: false,
    };
    let frame = service.render(&encoded, request(), tier).unwrap();
    let textured = pixels(&service, &frame);
    let frame = service.render(&linear, request(), tier).unwrap();
    let explicit = pixels(&service, &frame);
    assert!(
        explicit
            .iter()
            .all(|p| p.chunks_exact(4).any(|p| p[0] > 20 && p[3] > 0))
    );
    for (layer, (actual, expected)) in textured.iter().zip(&explicit).enumerate() {
        for (pixel, (actual, expected)) in actual
            .chunks_exact(4)
            .zip(expected.chunks_exact(4))
            .enumerate()
        {
            assert_eq!(
                actual, expected,
                "mapped sRGB must match explicitly decoded emission: layer {layer}, pixel {pixel}"
            );
        }
    }
    }
}

#[test]
fn first_frame_contains_the_last_compacted_mesh() {
    // Distinct meshes force separate BLAS builds. Check the actual coverage
    // before a placement update can rebuild the top-level tree and hide a miss.
    struct Pair(Source, Arc<mesh::Mesh>);
    impl SceneSource for Pair {
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(request)?;
            input.instances[1].mesh = self.1.clone();
            Ok(input)
        }
    }
    let mut service = StudioService::default();
    for slices in [128, 129, 130, 131] {
        let source = Pair(
            Source::new(),
            Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 128, slices)),
        );
        let frame = service
            .render(
                &source,
                request(),
                Tier::Final {
                    samples: 1,
                    salt: 0,
                    denoise: Denoise::None,
                },
            )
            .unwrap();
        assert_eq!(frame.layers.len(), 2);
        for (layer, rgba) in frame.layers.iter().zip(pixels(&service, &frame)) {
            let solid = rgba.chunks_exact(4).filter(|p| p[3] == 255).count();
            assert!(solid > 100, "{} has only {solid} solid pixels", layer.layer);
        }
    }
}

#[test]
fn changing_instance_capacity_reallocates_gpu_buffers_safely() {
    struct Growing {
        source: Source,
        count: AtomicU32,
    }
    impl SceneSource for Growing {
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.source.scene(request)?;
            for i in 2..self.count.load(Ordering::SeqCst) {
                input.instances.push(MeshInstance {
                    layer: format!("copy-{i}"),
                    mesh: self.source.mesh.clone(),
                    material: 0,
                    material_palette: None,
                    attributes: None,
                    primary_visible: true,
                    world: Transform::default(),
                });
            }
            Ok(input)
        }
    }
    let source = Growing {
        source: Source::new(),
        count: AtomicU32::new(2),
    };
    let mut service = StudioService::default();
    for count in [2, 12, 3, 2] {
        source.count.store(count, Ordering::SeqCst);
        let frame = service
            .render(
                &source,
                request(),
                Tier::Final {
                    samples: 4,
                    salt: 0,
                    denoise: Denoise::None,
                },
            )
            .unwrap();
        assert_eq!(frame.layers.len(), count as usize);
        assert!(pixels(&service, &frame).iter().flatten().any(|p| *p > 0));
    }
}

struct MovingCamera {
    source: Source,
    mode: AtomicU32,
}
impl SceneSource for MovingCamera {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.source.scene(request)?;
        match self.mode.load(Ordering::SeqCst) {
            1 => input.scene.camera.position.x = 2.,
            2 => input.scene.meters_per_unit = 1.,
            _ => {}
        }
        Ok(input)
    }
}
#[test]
fn camera_motion_changes_pixels_without_scene_or_geometry_uploads() {
    let source = MovingCamera {
        source: Source::new(),
        mode: AtomicU32::new(0),
    };
    let mut service = StudioService::default();
    let tier = Tier::Final {
        samples: 4,
        salt: 7,
        denoise: Denoise::None,
    };
    let first = service.render(&source, request(), tier).unwrap();
    let before = pixels(&service, &first);
    source.mode.store(1, Ordering::SeqCst);
    let moved = service.render(&source, request(), tier).unwrap();
    assert_ne!(before, pixels(&service, &moved));
    assert_eq!(service.geometry_uploads(), 1);
    assert_eq!(
        service.scene_updates(),
        1,
        "camera motion must not rebuild the RT scene"
    );
}
struct MappedMotion {
    source: Source,
    image: AtomicU32,
}
impl SceneSource for MappedMotion {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.source.scene(request)?;
        input.scene.materials = vec![Material::dielectric(Vec3::splat(0.8),0.7)];
        let mut materials = input.scene.gpu_materials();
        let image = self.image.load(Ordering::SeqCst);
        if image < 2 {
            materials[0].maps[0] = 0.;
            input.maps = Some(pm_studio3d_engine::extract::TextureMaps {
                width: 1, height: 1,
                layers: vec![Arc::new(if image == 0 {vec![255,0,0,255]} else {vec![0,0,255,255]})],
            });
        }
        input.materials = Some(materials);
        for instance in &mut input.instances {
            instance.world.0[13] += request.ticks as f32 * 0.25;
        }
        Ok(input)
    }
}
#[test]
fn moving_instances_retain_images_and_same_revision_image_edits_still_land() {
    let source = MappedMotion { source: Source::new(), image: AtomicU32::new(0) };
    let mut service = StudioService::default();
    let tier = Tier::Final { samples: 8, salt: 0, denoise: Denoise::None };
    let mut request = request();
    let first = service.render(&source, request.clone(), tier).unwrap();
    let before = pixels(&service, &first);
    request.ticks = 1;
    let moved = service.render(&source, request.clone(), tier).unwrap();
    let red = pixels(&service, &moved);
    assert_ne!(before, red, "motion must still update the scene");
    assert_eq!(service.geometry_uploads(), 1);
    assert_eq!(service.texture_uploads(), 1, "moving an instance must retain its image allocation");
    source.image.store(1, Ordering::SeqCst);
    let edited = service.render(&source, request.clone(), tier).unwrap();
    assert_ne!(red, pixels(&service, &edited), "same-size pixel changes must replace the image");
    assert_eq!(service.texture_uploads(), 2);
    assert_eq!(service.scene_updates(), 2, "only initial placement and motion require updates");
    source.image.store(2, Ordering::SeqCst);
    let removed = service.render(&source, request.clone(), tier).unwrap();
    assert_ne!(red, pixels(&service, &removed));
    assert_eq!(service.texture_uploads(), 3);
    source.image.store(0, Ordering::SeqCst);
    let restored = service.render(&source, request.clone(), tier).unwrap();
    assert_eq!(red, pixels(&service, &restored));
    assert_eq!(service.texture_uploads(), 4);
    request.width *= 2;request.height *= 2;
    let resized = service.render(&source, request, tier).unwrap();
    assert!(pixels(&service, &resized)[0].chunks_exact(4).any(|p|p[3]>0));
    assert_eq!(service.texture_uploads(), 4, "resolution changes retain source images");
}
#[test]
fn aperture_units_reset_refine_accumulation_at_the_same_revision() {
    let source = MovingCamera {
        source: Source::new(),
        mode: AtomicU32::new(0),
    };
    let mut service = StudioService::default();
    let tier = Tier::QualityRefine { samples: 2 };
    assert_eq!(service.render(&source, request(), tier).unwrap().samples, 2);
    assert_eq!(service.render(&source, request(), tier).unwrap().samples, 4);
    source.mode.store(2, Ordering::SeqCst);
    assert_eq!(service.render(&source, request(), tier).unwrap().samples, 2);
    assert_eq!(service.scene_updates(), 1);
}
#[test]
fn surface_queries_share_rendered_layers_world_geometry_and_refine_accumulation() {
    let source=Source::new();
    let mut service=StudioService::default();
    let req=request();
    let tier=Tier::QualityRefine {samples:4};
    // A query is useful before the first frame and does not trace samples.
    let left=service.pick_surface(&source,req.clone(),tier,0.29,0.5).unwrap().unwrap();
    assert_eq!(left.layer,"left");
    assert!((left.point[0]+0.8).abs()<0.2 && left.point[2]>0.5);
    assert!((left.normal.iter().map(|n|n*n).sum::<f32>()-1.).abs()<0.001);
    assert!(left.normal[2]>0.8);
    assert!(service.pick_surface(&source,req.clone(),tier,0.5,0.02).unwrap().is_none());
    assert!(service.pick_surface(&source,req.clone(),tier,f32::NAN,0.5).is_err());
    assert!(service.pick_surface(&source,req.clone(),tier,1.1,0.5).is_err());
    assert_eq!(service.render(&source,req.clone(),tier).unwrap().samples,4);
    let right=service.pick_surface(&source,req.clone(),tier,0.71,0.5).unwrap().unwrap();
    assert_eq!(right.layer,"right");
    assert!(right.point[0]>0.6);
    assert_eq!(service.render(&source,req,tier).unwrap().samples,8,"hover must retain refinement");
    assert_eq!(service.geometry_uploads(),1);
    assert_eq!(service.texture_uploads(),1);
}

struct BackdropSource {
    source: Source,
    owners: Vec<String>,
}
impl SceneSource for BackdropSource {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.source.scene(request)?;
        input.scene.backdrop = v3(0.25, 0.5, 0.75);
        input.view.backdrop_opaque = Some(true);
        Ok(input)
    }
    fn auxiliary_layers(
        &self,
        _request: &SceneRequest,
    ) -> Result<Vec<pm_studio3d_engine::extract::AuxiliaryLayer>, String> {
        Ok(self
            .owners
            .iter()
            .map(|id| pm_studio3d_engine::extract::AuxiliaryLayer {
                id: id.clone(),
                include_void: true,
            })
            .collect())
    }
}
#[test]
fn one_surface_output_can_own_the_backdrop_and_duplicate_owners_are_rejected() {
    let mut source = BackdropSource {
        source: Source::new(),
        owners: vec!["right".into()],
    };
    let mut service = StudioService::default();
    let frame = service
        .render(
            &source,
            request(),
            Tier::Final {
                samples: 4,
                salt: 1,
                denoise: Denoise::None,
            },
        )
        .unwrap();
    let output = pixels(&service, &frame);
    for (layer, pixels) in frame.layers.iter().zip(output) {
        let corner = &pixels[..4];
        if layer.layer == "right" {
            assert!(corner[3] > 250);
            for (actual, expected) in corner[..3].iter().zip([64, 128, 191]) {
                assert!((*actual as i32 - expected).abs() <= 2, "{corner:?}");
            }
        } else {
            assert_eq!(corner[3], 0);
        }
    }
    source.owners.push("left".into());
    assert!(
        service
            .render(&source, request(), Tier::QualityLive)
            .err()
            .unwrap()
            .contains("multiple output owners")
    );
}
#[test]
fn immutable_geometry_reuses_identical_replacement_but_never_hides_copy_on_write_edits() {
    let mut source=Source::new();
    let mut service=StudioService::default();
    let tier=Tier::Final{samples:8,salt:0,denoise:Denoise::None};
    let first=service.render(&source,request(),tier).unwrap();let before=pixels(&service,&first);
    assert_eq!(service.geometry_uploads(),1);
    source.mesh=Arc::new((*source.mesh).clone());
    let same=service.render(&source,request(),tier).unwrap();
    assert_eq!(service.geometry_uploads(),1,"byte-identical replacement rebuilt geometry");
    assert_eq!(pixels(&service,&same),before);
    // The service retains a strong identity; make_mut must separate the edited
    // allocation even when the client still holds the same Arc variable.
    for position in &mut Arc::make_mut(&mut source.mesh).positions{*position = *position * 0.5;}
    let edited=service.render(&source,request(),tier).unwrap();
    assert_eq!(service.geometry_uploads(),2,"copy-on-write edit reused stale geometry");
    assert_ne!(pixels(&service,&edited),before);
    let edited_pixels=pixels(&service,&edited);
    source.changed.store(1,Ordering::SeqCst);
    let material=service.render(&source,request(),tier).unwrap();
    assert_eq!(service.geometry_uploads(),2,"material-only edit rebuilt geometry");
    assert_ne!(pixels(&service,&material),edited_pixels,"material edit reused stale output");
}

/// The preview uses exactly the frozen scene consumed by final rendering.
/// Compare per-layer masks: this catches both camera errors and depth ownership.
#[test]
fn fast_preserves_framing_depth_and_final_bytes() {
    struct Overlap(Source, bool);
    impl SceneSource for Overlap {
        fn scene(&self, r: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(r)?;
            input.instances[0].world.0[12] = -0.25;
            input.instances[1].world.0[12] = 0.25;
            input.instances[1].world.0[14] = -0.5;
            input.scene.camera.position.y = 0.35;
            input.view.clip_planes = Some([0.1, 100.]);
            if self.1 {
                input.view.orthographic_span = Some(1.8);
            }
            Ok(input)
        }
    }
    for orthographic in [false, true] {
        let source = Overlap(Source::new(), orthographic);
        let mut r = request();
        r.width = 512;
        r.height = 384;
        let mut service = StudioService::default();
        let final_tier = Tier::Final {
            samples: 4,
            salt: 11,
            denoise: Denoise::None,
        };
        let before = service.render(&source, r.clone(), final_tier).unwrap();
        let full = pixels(&service, &before);
        let fast = service.render(&source, r.clone(), Tier::Fast).unwrap();
        assert_eq!(fast.samples, 1);
        assert!(!fast.hardware_rt);
        let preview = pixels(&service, &fast);
        assert_eq!(full.len(), preview.len());
        // Opt-in synthetic evidence, kept outside the repository by the runner.
        if let Some(dir) = std::env::var_os("PM_FAST_PROOF_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (index, (a, b)) in full.iter().zip(&preview).enumerate() {
                for (mode, pixels) in [("full", a), ("fast", b)] {
                    pm_studio3d_engine::gpu::write_png(
                        &dir.join(format!("{mode}-ortho-{orthographic}-layer-{index}.png")),
                        r.width,
                        r.height,
                        pixels,
                    )
                    .unwrap();
                }
            }
        }
        // Full's display mask uses the nearest hit across its jittered film
        // footprint (Blackman-Harris support +/-1.5 pixels), not the centre
        // ray's ID. At an overlap that can assign an entire pixel to a front
        // object although its centre sees the rear. Do not make Fast imitate
        // that reconstruction bias. Exclude ONLY those internal overlap pixels
        // for which Full's own deterministic centre-ray query agrees with Fast,
        // and the other object's raster coverage is within that footprint.
        // Outer silhouette differences and unconfirmed ownership differences
        // remain in the >=0.98 IoU gate; neither its size nor threshold changes.
        let pixel_count = (r.width * r.height) as usize;
        let owners = |layers: &[Vec<u8>]| -> Vec<Option<usize>> {
            (0..pixel_count)
                .map(|pixel| layers.iter().position(|p| p[pixel * 4 + 3] >= 128))
                .collect()
        };
        let full_owner = owners(&full);
        let fast_owner = owners(&preview);
        let mut overlap = vec![false; pixel_count];
        let mut candidates = 0;
        for pixel in 0..pixel_count {
            let (Some(a), Some(b)) = (full_owner[pixel], fast_owner[pixel]) else {
                continue;
            };
            if a == b {
                continue;
            }
            let x = (pixel as u32 % r.width) as i32;
            let y = (pixel as u32 / r.width) as i32;
            let neighboring_front = (-2..=2).any(|dy| {
                (-2..=2).any(|dx| {
                    let (nx, ny) = (x + dx, y + dy);
                    nx >= 0
                        && ny >= 0
                        && nx < r.width as i32
                        && ny < r.height as i32
                        && fast_owner[ny as usize * r.width as usize + nx as usize] == Some(a)
                })
            });
            if !neighboring_front {
                continue;
            }
            candidates += 1;
            let hit = service
                .pick_surface(
                    &source,
                    r.clone(),
                    Tier::QualityLive,
                    (x as f32 + 0.5) / r.width as f32,
                    (y as f32 + 0.5) / r.height as f32,
                )
                .unwrap();
            overlap[pixel] = hit
                .as_ref()
                .is_some_and(|h| h.layer == before.layers[b].layer);
            if std::env::var_os("PM_FAST_PROOF_DIR").is_some() && candidates <= 12 {
                eprintln!(
                    "overlap diagnostic pixel=({x},{y}) FullMask={} FastCentre={} FullCentre={hit:?} confirmed={}",
                    before.layers[a].layer, before.layers[b].layer, overlap[pixel]
                );
            }
        }
        let confirmed = overlap.iter().filter(|&&v| v).count();
        eprintln!(
            "orthographic={orthographic} overlap candidates={candidates}, centre-ray confirmed exclusions={confirmed}"
        );
        for (full, fast) in full.iter().zip(&preview) {
            let (mut intersection, mut union, mut raw_intersection, mut raw_union) = (0, 0, 0, 0);
            for (pixel, (a, b)) in full.chunks_exact(4).zip(fast.chunks_exact(4)).enumerate() {
                let (a, b) = (a[3] >= 128, b[3] >= 128);
                raw_intersection += usize::from(a && b);
                raw_union += usize::from(a || b);
                if overlap[pixel] {
                    continue;
                }
                intersection += usize::from(a && b);
                union += usize::from(a || b);
            }
            let iou = intersection as f64 / union as f64;
            eprintln!(
                "Fast/Full orthographic={orthographic} raw IoU={:.6}, confirmed-centre silhouette+occlusion IoU={iou:.6}",
                raw_intersection as f64 / raw_union as f64
            );
            assert!(
                iou >= 0.98,
                "Fast/Full silhouette and depth ownership IoU {iou}"
            );
        }
        let bottom_up = service
            .render_bottom_up(&source, r.clone(), Tier::Fast)
            .unwrap();
        for (top, bottom) in preview.iter().zip(pixels(&service, &bottom_up)) {
            let expected: Vec<_> = top
                .chunks_exact(r.width as usize * 4)
                .rev()
                .flatten()
                .copied()
                .collect();
            assert!(
                expected
                    .iter()
                    .zip(&bottom)
                    .all(|(a, b)| a.abs_diff(*b) <= 1),
                "compositor row orientation must not change framing or light direction"
            );
        }
        let after = service.render(&source, r, final_tier).unwrap();
        assert_eq!(
            full,
            pixels(&service, &after),
            "viewer tier must not affect final frame bytes"
        );
        assert_eq!(source.0.changed.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn fast_matches_full_sun_exposure() {
    struct Sun(Source);
    impl SceneSource for Sun {
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(request)?;
            input.instances.truncate(1);
            input.instances[0].world = Transform::default();
            input.scene.world = Default::default();
            input.scene.materials = vec![Material::dielectric(Vec3::splat(0.32), 0.8)];
            input.scene.lights.clear();
            input.scene.environment = (Vec3::ZERO, Vec3::ZERO);
            let solar_radius = 1.5_f32.to_radians();
            let solid_angle = std::f32::consts::TAU * (1. - solar_radius.cos());
            input.scene.extra_lights = vec![pm_studio3d_engine::scene::GpuLight::sun(
                v3(0., 0., 1.),
                solar_radius,
                Vec3::splat(2. / solid_angle),
            )];
            Ok(input)
        }
    }
    let source = Sun(Source::new());
    let mut service = StudioService::default();
    let render = |service: &mut StudioService, tier| {
        let frame = service.render(&source, request(), tier).unwrap();
        let layer = &frame.layers[0];
        let width = layer.texture.width() as usize;
        let height = layer.texture.height() as usize;
        let image = pixels(service, &frame);
        let center = &image[0][((height / 2) * width + width / 2) * 4..][..4];
        assert_eq!(center[3], 255, "the center of the lit sphere is opaque");
        center[0]
    };
    let full = render(
        &mut service,
        Tier::Final {
            samples: 16,
            salt: 17,
            denoise: Denoise::None,
        },
    );
    let fast = render(&mut service, Tier::Fast);
    assert!(
        (40..220).contains(&full),
        "full reference has midtones: {full}"
    );
    assert!(
        fast.abs_diff(full) < 26,
        "sunlit display codes: Fast={fast}, Full={full}"
    );
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn instant_metalfx_export_is_deterministic_and_fast_across_animated_1080p_frames() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct AnimatedProduction {
        mesh: Arc<mesh::Mesh>,
    }
    impl SceneSource for AnimatedProduction {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 8,
                max_samples: 128,
                noise_threshold: 0.12,
                max_bounces: 8,
                caustics: true,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut scene = preset("hero", "starlight", 0.).unwrap();
            scene.objects.clear();
            scene.materials = vec![
                Material::metal(v3(0.88, 0.72, 0.42), 0.12),
                Material {
                    transmission: 0.95,
                    ior: 1.5,
                    ..Material::dielectric(v3(0.95, 0.98, 1.0), 0.02)
                },
            ];
            let secs = request.ticks as f32 / pm_protocol::common::TICKS_PER_SECOND as f32;
            let angle = secs * 1.2;
            let eye = v3(angle.sin() * 5.0, 1.2, angle.cos() * 5.0);
            scene.camera = Camera::lens(eye, Vec3::ZERO, 35., 0.);
            scene.environment = (Vec3::splat(0.35), Vec3::splat(0.15));
            scene.shadow_catcher = true;
            scene.lights = vec![Softbox::aimed(
                Vec3::ZERO,
                -35.,
                42.,
                8.,
                4.,
                4.,
                Vec3::splat(6.),
            )];
            let mut left = Transform::default();
            left.0[12] = -0.9;
            let mut right = Transform::default();
            right.0[12] = 0.9;
            Ok(SceneInput {
                scene,
                instances: vec![
                    MeshInstance {
                        layer: "metal".into(),
                        mesh: self.mesh.clone(),
                        material: 0,
                        material_palette: None,
                        attributes: None,
                        primary_visible: true,
                        world: left,
                    },
                    MeshInstance {
                        layer: "glass".into(),
                        mesh: self.mesh.clone(),
                        material: 1,
                        material_palette: None,
                        attributes: None,
                        primary_visible: true,
                        world: right,
                    },
                ],
                materials: None,
                maps: None,
                view: Default::default(),
            })
        }
    }
    let source = AnimatedProduction {
        mesh: Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 24, 48)),
    };
    let mut service = StudioService::for_image_comparison();
    let req0 = SceneRequest {
        composition: "export".into(),
        revision: 1,
        ticks: 0,
        width: 1920,
        height: 1080,
        still: None,
    };
    let tier = Tier::Final {
        samples: 128,
        salt: 1,
        denoise: Denoise::Oidn,
    };
    // Deterministic repeat on identical frame 0 still.
    let a = service.render(&source, req0.clone(), tier).unwrap();
    let pixels_a = pixels(&service, &a);
    let b = service.render(&source, req0.clone(), tier).unwrap();
    let pixels_b = pixels(&service, &b);
    for (a, b) in pixels_a.iter().zip(&pixels_b) {
        let changes = a.iter().zip(b).filter(|(x,y)| x != y).count();
        let peak = a.iter().zip(b).map(|(x,y)| x.abs_diff(*y)).max().unwrap();
        assert_eq!(changes, 0, "identical still frame must be deterministic, peak difference {peak}");
    }
    assert_eq!(a.layers.len(), 2);
    for layer in &pixels_a {
        assert!(layer.chunks_exact(4).filter(|p| p[3] > 0).count() > 10_000);
    }

    // Sequential 30fps animated export frames reuse MetalFX temporal history & BLAS.
    let step_ticks = FRAME_30;
    let seq_start = std::time::Instant::now();
    for frame_idx in 1..=12i64 {
        let mut req = req0.clone();
        req.ticks = frame_idx * step_ticks;
        let frame_tier = Tier::Final {
            samples: 128,
            salt: 1 + frame_idx as u32,
            denoise: Denoise::Oidn,
        };
        let rendered = service.render(&source, req, frame_tier).unwrap();
        assert_eq!(rendered.layers.len(), 2);
        assert!(rendered.timings.reused_history, "lost motion history at frame {frame_idx}");
    }
    let _ = service
        .device()
        .unwrap()
        .poll(wgpu::PollType::wait_indefinitely());
    let avg_ms = seq_start.elapsed().as_secs_f64() * 1000.0 / 12.0;
    eprintln!("INSTANT_1080P_SERVICE_EXPORT avg_ms={avg_ms:.2} fps={:.1}", 1000.0 / avg_ms);
    assert_eq!(service.geometry_uploads(), 1, "animated orbit must never re-upload geometry");
    assert_eq!(service.blas_builds(), 1, "animated orbit must reuse BLAS");
    assert!(
        avg_ms < 250.0,
        "1080p instant MetalFX export should run at interactive speed, got {avg_ms:.1} ms/frame"
    );
}

#[cfg(all(feature = "metalfx", feature = "oidn", target_os = "macos"))]
#[test]
fn production_transitions_and_same_revision_edits_reset_motion() {
    use pm_studio::strategy::Path;
    use pm_studio3d_engine::extract::FinalQuality;
    struct Shot(Source, Option<i64>, u32);
    impl SceneSource for Shot {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 16,
                noise_threshold: 0.12,
                max_bounces: 4,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(request)?;
            input.instances.truncate(1);
            let pose = self.1.unwrap_or(request.ticks) as f32 / FRAME_30 as f32 * 0.01;
            input.instances[0].world.0[12] = pose;
            // Keep the number of light records constant across the whole
            // sequence, so changing illumination needs no geometry reallocation.
            let lamp = input.scene.lights[0];
            input.scene.lights = (0..self.2).map(|i| Softbox {
                center: lamp.center + v3(i as f32, 0., 0.),
                radiance: lamp.radiance / self.2 as f32,
                ..lamp
            }).collect();
            input.scene.shadow_catcher = true;
            match self.0.changed.load(Ordering::SeqCst) {
                2 => input.scene.lights[0].radiance = Vec3::splat(7.),
                3 => input.scene.world.atmosphere.density = 0.04,
                edit @ (4 | 5) => {
                    input.instances[0].world.0[12] = 0.;
                    input.scene.camera.position.x = pose;
                    input.scene.shadow_catcher = false;
                    input.scene.materials[0] = Material::dielectric(Vec3::splat(0.75), 0.75);
                    if edit == 5 {
                        input.scene.lights[0].radiance = Vec3::splat(2.);
                    }
                }
                _ => (),
            }
            Ok(input)
        }
    }
    // Few lamps or many: the rays of an export gather light on their own.
    // At a stopped playhead an instance drag must discard the previous pose,
    // including its reflection. The moved frame must match a cold render.
    {
        let mut source = Shot(Source::new(), Some(0), 4);
        let req = SceneRequest { width: 640, height: 360, ticks: 0, ..request() };
        let mut service = StudioService::for_image_comparison();
        let start = service.render(&source, req.clone(), Tier::QualityLive).unwrap();
        if start.hardware_rt {
            let before = pixels(&service, &start);
            source.1 = Some(40 * FRAME_30);
            let moved = service.render(&source, req.clone(), Tier::QualityLive).unwrap();
            assert_eq!(moved.timings.export_path, Some(Path::Temporal));
            assert!(!moved.timings.reused_history);
            let after = pixels(&service, &moved);
            assert!(before != after);
            let mut fresh = StudioService::for_image_comparison();
            let clean = fresh.render(&source, req, Tier::QualityLive).unwrap();
            assert!(after == pixels(&fresh, &clean), "old pose leaked into the new frame");
        }
    }
    for lamps in [4, 9] {
        check_sequence(Shot(Source::new(), None, lamps));
    }
    fn check_sequence(mut source: Shot) {
        let mut service = StudioService::default();
        for (frame, edit, path, reuse) in [
            (0, 0, Path::Native, false),
            // Frames that can denoise natively stay native in motion
            // and lean on reprojected history instead (oidn-temporal.wgsl).
            (1, 0, Path::Native, false),
            (2, 0, Path::Native, false),
            (3, 1, Path::Native, false),
            (4, 2, Path::Native, false),
            (5, 2, Path::Native, false),
            (8, 2, Path::Native, false),
            // Haze: a still is taken as a video's frames are.
            (9, 3, Path::Native, false),
            // Same geometry, diffuse surface and a camera pan.
            (10, 4, Path::Native, false),
            (11, 4, Path::Native, false),
            (12, 4, Path::Native, false),
            (13, 5, Path::Native, false),
            (14, 5, Path::Native, false),
            (15, 5, Path::Native, false),
            (20, 5, Path::Native, false),
        ] {
            source.0.changed.store(edit, Ordering::SeqCst);
            let req = SceneRequest {
                width: 640,
                height: 360,
                ticks: frame * FRAME_30,
                ..request()
            };
            let tier = Tier::Final {
                samples: 16,
                salt: 1,
                denoise: Denoise::Oidn,
            };
            let result = service.render(&source, req, tier).unwrap();
            assert_eq!(result.timings.export_path, Some(path), "frame {frame}");
            assert_eq!(result.timings.reused_history, reuse, "frame {frame}");
            assert!(!result.timings.pipeline.gi_history_available,
                "frame {frame} of an export shares light with the ones beside it");
            assert!(
                pixels(&service, &result)[0]
                    .chunks_exact(4)
                    .any(|p| p[3] > 0)
            );
        }
        // Start a new shot, move, hold, then change the material on the same
        // revision.
        for (start, edit, changed) in [(30, 0, 1), (40, 4, 5)] {
            let mut stopped = None;
            for i in 0..6 {
                source.0.changed.store(if i == 5 { changed } else { edit }, Ordering::SeqCst);
                source.1 = Some(i.min(2) * FRAME_30);
                let req = SceneRequest {
                    width: 640, height: 360, ticks: (start + i) * FRAME_30, ..request()
                };
                let tier = Tier::Final { samples: 16, salt: 1, denoise: Denoise::Oidn };
                let result = service.render(&source, req, tier).unwrap();
                let frame = pixels(&service, &result);
                match i {
                    2 => stopped = Some(frame),
                    3 | 4 => {
                        assert!(result.timings.reused_history);
                        assert!(Some(&frame) == stopped.as_ref(), "hold changed at frame {i}");
                    }
                    5 => {
                        assert!(!result.timings.reused_history);
                        assert!(Some(&frame) != stopped.as_ref(), "edit was hidden by hold");
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(service.geometry_uploads(), 1);
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn quality_playback_restarts_after_camera_cuts_and_lens_jumps() {
    use pm_studio3d_engine::extract::FinalQuality;

    struct Shots(Source);
    impl SceneSource for Shots {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 8,
                max_samples: 128,
                noise_threshold: 0.12,
                max_bounces: 6,
                caustics: true,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }

        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(request)?;
            input.instances[1].layer = input.instances[0].layer.clone();
            let frame = request.ticks / FRAME_30;
            let eye = if frame < 4 {
                v3(0.01 * frame as f32, 0., 5.)
            } else {
                v3(4.8, 0., 1.4 + (frame - 8).max(0) as f32 * 0.001)
            };
            let mm = if frame < 7 { 32. } else { 78. };
            input.scene.camera = Camera::lens(eye, Vec3::ZERO, mm, 0.);
            Ok(input)
        }
    }

    let source = Shots(Source::new());
    let mut service = StudioService::default();
    for frame in 0..=8 {
        let request = SceneRequest {
            width: 256,
            height: 144,
            ticks: frame * FRAME_30,
            ..request()
        };
        let rendered = service.render(&source, request.clone(), Tier::QualityPlayback).unwrap();
        if frame == 0 && (!rendered.hardware_rt || rendered.timings.export_path.is_none()) {
            return;
        }
        assert_eq!(rendered.timings.reused_history, !matches!(frame, 0 | 4 | 7), "frame {frame}");
        if frame == 8 {
            source.0.changed.store(1, Ordering::SeqCst);
            let edit = service.render(&source, request, Tier::QualityPlayback).unwrap();
            assert!(!edit.timings.reused_history, "same-tick material replacement");
        }
    }
    // Long frames should not start a cycle of repeated warmups during
    // gentle playback. A reverse seek or a longer jump must still reset.
    for (frame, reuse) in [(14, true), (20, true), (14, false), (32, false)] {
        let req = SceneRequest {
            width: 256,
            height: 144,
            ticks: frame * FRAME_30,
            ..request()
        };
        let rendered = service.render(&source, req, Tier::QualityPlayback).unwrap();
        assert_eq!(rendered.timings.reused_history, reuse, "playback gap to {frame}");
        assert!(rendered.timings.pipeline.trace_ms > 0., "moving frame must trace");
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn quality_playback_reuses_static_intervals_and_invalidates_on_motion_or_edits() {
    use pm_studio3d_engine::extract::FinalQuality;

    struct StaticThenMove(Source);
    impl SceneSource for StaticThenMove {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 8,
                max_samples: 64,
                noise_threshold: 0.12,
                max_bounces: 6,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }

        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(request)?;
            input.instances[1].layer = input.instances[0].layer.clone();
            let frame = request.ticks / FRAME_30;
            // Still, two moving frames, and still again.
            let x = match frame {
                0..=17 => 0.0,
                18 => 0.05,
                _ => 0.10,
            };
            input.scene.camera = Camera::lens(v3(x, 0., 5.), Vec3::ZERO, 35., 0.);
            Ok(input)
        }
    }

    let source = StaticThenMove(Source::new());
    let mut service = StudioService::default();
    let req = |frame: i64| SceneRequest {
        width: 256,
        height: 144,
        ticks: frame * FRAME_30,
        ..request()
    };

    let f0 = service.render(&source, req(0), Tier::QualityPlayback).unwrap();
    if !f0.hardware_rt || f0.timings.export_path.is_none() {
        return;
    }
    let p0 = pixels(&service, &f0);

    // One path a pixel is a blotchy picture with stepped edges: the first
    // frames clean it up before one is held.
    let mut last = p0.clone();
    for frame in 1..16 {
        let still = service.render(&source, req(frame), Tier::QualityPlayback).unwrap();
        assert!(still.timings.reused_history, "still frame {frame}");
        assert!(still.timings.pipeline.trace_ms > 0., "frame {frame} was held too early");
        last = pixels(&service, &still);
    }
    assert_ne!(last, p0);

    // Then the hold reuses exact pixels with zero trace/metalfx dispatch.
    for frame in [16, 17] {
        let held = service.render(&source, req(frame), Tier::QualityPlayback).unwrap();
        assert!(held.timings.reused_history, "static hold frame {frame}");
        assert_eq!(held.timings.pipeline.trace_ms, 0.0, "static hold must not trace");
        assert_eq!(pixels(&service, &held), last, "static hold must stay bit-exact");
    }

    // Motion after hold invalidates hold and smoothly resumes temporal history.
    let moving = service.render(&source, req(18), Tier::QualityPlayback).unwrap();
    assert!(moving.timings.reused_history, "smooth motion after hold resumes temporal history");
    assert!(moving.timings.pipeline.trace_ms > 0.0, "moving frame must trace");
    assert_ne!(pixels(&service, &moving), last, "moving frame must differ from hold");

    // The frame that comes to rest is the first of the next picture.
    for frame in 19..35 {
        let still = service.render(&source, req(frame), Tier::QualityPlayback).unwrap();
        assert!(still.timings.pipeline.trace_ms > 0., "frame {frame} was held too early");
        last = pixels(&service, &still);
    }
    let held = service.render(&source, req(35), Tier::QualityPlayback).unwrap();
    assert!(held.timings.reused_history, "second hold reuses frame 34");
    assert_eq!(held.timings.pipeline.trace_ms, 0.0);
    assert_eq!(pixels(&service, &held), last);

    // Material edit during hold invalidates immediately.
    source.0.changed.store(1, Ordering::SeqCst);
    let edited = service.render(&source, req(36), Tier::QualityPlayback).unwrap();
    assert!(edited.timings.pipeline.trace_ms > 0.0, "edit during hold must re-trace");
    assert_ne!(pixels(&service, &edited), last, "edit during hold must reflect new material");
}

/// Glass raises the authored minimum sample count for the trace. That must not
/// make the finished still look like a picture of some other quality.
#[test]
fn playback_holds_a_finished_still_of_a_glass_scene() {
    use pm_studio3d_engine::extract::FinalQuality;

    struct Glass(Source);
    impl SceneSource for Glass {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 16,
                noise_threshold: 0.12,
                max_bounces: 6,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(request)?;
            input.scene.materials[0] = Material::glass(Vec3::splat(1.), 0.);
            Ok(input)
        }
    }

    let source = Glass(Source::new());
    let mut service = StudioService::default();
    let still = Tier::Final { samples: 16, salt: 0, denoise: Denoise::Guided };
    let paused = service.render(&source, request(), still).unwrap();
    // Only a viewer at rest may trade the scene's own denoiser for a lighter one.
    let export = Tier::Final { samples: 16, salt: 0, denoise: Denoise::Oidn };
    let mut other = StudioService::default();
    let exported = other.render(&source, request(), export).unwrap();
    assert!(pixels(&other, &exported) == pixels(&service, &paused), "a caller's default weakened an export");
    let next = SceneRequest { ticks: FRAME_30, ..request() };
    let playing = service.render(&source, next, Tier::QualityPlayback).unwrap();
    assert!(playing.timings.reused_history, "an unchanged scene must keep the finished still");
    assert_eq!(pixels(&service, &playing), pixels(&service, &paused));
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn quality_live_aligns_subpixel_jitter_and_denoises_oblique_reflective_screen() {
    use pm_studio3d_engine::extract::FinalQuality;

    fn quad(x0: f32, x1: f32, y0: f32, y1: f32, z: f32) -> mesh::Mesh {
        mesh::Mesh {
            positions: vec![
                v3(x0, y0, z),
                v3(x1, y0, z),
                v3(x1, y1, z),
                v3(x0, y1, z),
            ],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        }
    }

    // Part A: Thin vertical and horizontal strips against a bright backdrop
    // verify that MetalFX unjitter cancels trace/guide jitter to 0 instead of doubling it.
    struct Crosshair {
        wall: Arc<mesh::Mesh>,
        vert: Arc<mesh::Mesh>,
        horiz: Arc<mesh::Mesh>,
    }
    impl SceneSource for Crosshair {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 32,
                noise_threshold: 0.1,
                max_bounces: 4,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
        fn scene(&self, _: &SceneRequest) -> Result<SceneInput, String> {
            let mut scene = preset("hero", "space-gray", 0.).unwrap();
            scene.objects.clear();
            scene.lights.clear();
            scene.extra_lights.clear();
            scene.shadow_catcher = false;
            scene.environment = (Vec3::ZERO, Vec3::ZERO);
            // At z=10 with fov=53.1301 deg (tan=0.5), height at z=0 is 10 units.
            // At 256x144, 1 output pixel = 10/144 units; a 3px strip is 1.5 input pixels wide.
            let mut camera = Camera::lens(v3(0., 0., 10.), Vec3::ZERO, 24., 0.);
            camera.fov = 2.0 * (0.5f32).atan().to_degrees();
            scene.camera = camera;
            let mut bright = Material::dielectric(Vec3::ZERO, 0.9);
            bright.emission = Vec3::splat(0.8);
            bright.specular = 0.;
            let dark = Material::dielectric(Vec3::splat(0.02), 0.9);
            scene.materials = vec![bright, dark];
            Ok(SceneInput {
                scene,
                instances: vec![
                    MeshInstance {
                        layer: "scene".into(),
                        mesh: self.wall.clone(),
                        material: 0,
                        material_palette: None,
                        attributes: None,
                        primary_visible: true,
                        world: Transform::default(),
                    },
                    MeshInstance {
                        layer: "scene".into(),
                        mesh: self.vert.clone(),
                        material: 1,
                        material_palette: None,
                        attributes: None,
                        primary_visible: true,
                        world: Transform::default(),
                    },
                    MeshInstance {
                        layer: "scene".into(),
                        mesh: self.horiz.clone(),
                        material: 1,
                        material_palette: None,
                        attributes: None,
                        primary_visible: true,
                        world: Transform::default(),
                    },
                ],
                materials: None,
                maps: None,
                view: Default::default(),
            })
        }
    }

    let (w, h) = (256usize, 144usize);
    let px = 10.0 / h as f32;
    // Place strip edges at fractional input-pixel coordinates (e.g. .35 / .85)
    // so sub-pixel Halton jitter actually samples the sub-pixel edge positions
    // and tests exact cancellation with MetalFX jitterOffset on every frame.
    let cross = Crosshair {
        wall: Arc::new(quad(-12., 12., -7., 7., -0.05)),
        vert: Arc::new(quad(-9.35 * px, 10.65 * px, -6., 6., 0.0)),
        horiz: Arc::new(quad(-10., 10., -9.35 * px, 10.65 * px, 0.01)),
    };
    let req = SceneRequest {
        width: w as u32,
        height: h as u32,
        ..request()
    };
    let luma = |img: &[u8], x: usize, y: usize| -> f64 {
        let i = (y * w + x) * 4;
        0.2126 * img[i] as f64 + 0.7152 * img[i + 1] as f64 + 0.0722 * img[i + 2] as f64
    };
    let vert_centroid = |img: &[u8]| -> f64 {
        let (mut num, mut den) = (0.0, 0.0);
        for y in 16..48 {
            for x in (w / 2 - 20)..=(w / 2 + 20) {
                let d = (220.0 - luma(img, x, y)).max(0.0);
                num += x as f64 * d;
                den += d;
            }
        }
        assert!(den > 500.0, "vertical strip disappeared (den={den})");
        num / den
    };
    let horiz_centroid = |img: &[u8]| -> f64 {
        let (mut num, mut den) = (0.0, 0.0);
        for x in 32..80 {
            for y in (h / 2 - 20)..=(h / 2 + 20) {
                let d = (220.0 - luma(img, x, y)).max(0.0);
                num += y as f64 * d;
                den += d;
            }
        }
        assert!(den > 500.0, "horizontal strip disappeared (den={den})");
        num / den
    };

    // Where the strips' middles lie: 0.65 pixels from the view's, whose first
    // pixel has its centre at a half. A still of a few samples is no measure:
    // its own strip lay up to 0.3 pixels off.
    let (true_cx, true_cy) = (w as f64 / 2. + 0.65 - 0.5, h as f64 / 2. - 0.65 - 0.5);

    let mut live_service = StudioService::default();
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for frame in 0..=11i64 {
        let r = SceneRequest {
            ticks: frame * FRAME_30,
            ..req.clone()
        };
        let rendered = live_service.render(&cross, r, Tier::QualityLive).unwrap();
        if frame == 0 && (!rendered.hardware_rt || rendered.timings.export_path.is_none()) {
            return;
        }
        let img = pixels(&live_service, &rendered).remove(0);
        let cx = vert_centroid(&img);
        let cy = horiz_centroid(&img);
        xs.push(cx - true_cx);
        ys.push(cy - true_cy);
    }
    let settled_dx = xs[6..].iter().map(|v| v.abs()).fold(0.0f64, f64::max);
    let settled_dy = ys[6..].iter().map(|v| v.abs()).fold(0.0f64, f64::max);
    let spread_x = xs[6..].iter().copied().fold(f64::NEG_INFINITY, f64::max)
        - xs[6..].iter().copied().fold(f64::INFINITY, f64::min);
    let spread_y = ys[6..].iter().copied().fold(f64::NEG_INFINITY, f64::max)
        - ys[6..].iter().copied().fold(f64::INFINITY, f64::min);
    eprintln!(
        "CROSSHAIR_LIVE settled_dx={settled_dx:.3} settled_dy={settled_dy:.3} spread_x={spread_x:.3} spread_y={spread_y:.3}"
    );
    assert!(
        settled_dx < 0.35 && settled_dy < 0.35 && spread_x < 0.35 && spread_y < 0.35,
        "temporal alignment off: settled_dx={settled_dx:.3} settled_dy={settled_dy:.3} spread_x={spread_x:.3} spread_y={spread_y:.3} xs={xs:?} ys={ys:?}"
    );

    // Part B: Oblique glossy clearcoated emissive monitor screen reflecting bright lights.
    // Must denoise the oblique reflection (low high-frequency speckle) while preserving
    // the sharp emissive transition across the screen.
    struct ObliqueMonitor {
        left_screen: Arc<mesh::Mesh>,
        right_screen: Arc<mesh::Mesh>,
    }
    impl SceneSource for ObliqueMonitor {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 32,
                noise_threshold: 0.1,
                max_bounces: 4,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut scene = preset("hero", "space-gray", 0.).unwrap();
            scene.objects.clear();
            scene.shadow_catcher = false;
            scene.environment = (Vec3::splat(0.15), Vec3::splat(0.05));
            scene.lights = vec![
                Softbox::aimed(Vec3::ZERO, -55., 25., 6., 3., 3., Vec3::splat(12.)),
                Softbox::aimed(Vec3::ZERO, -35., 10., 7., 2., 4., Vec3::splat(10.)),
            ];
            let step = (request.ticks / FRAME_30) as f32 * 0.03;
            // Oblique 55-degree view of the monitor screen so clearcoat Fresnel is strong.
            scene.camera = Camera::lens(v3(4.2 + step, 0.3, 3.0), Vec3::ZERO, 35., 0.);
            let mut warm = Material::dielectric(Vec3::ZERO, 0.6);
            warm.emission = v3(0.65, 0.35, 0.20);
            warm.specular = 0.0;
            warm.coat = 1.0;
            warm.coat_roughness = 0.08;
            let mut cool = warm;
            cool.emission = v3(0.06, 0.12, 0.28);
            scene.materials = vec![warm, cool];
            Ok(SceneInput {
                scene,
                instances: vec![
                    MeshInstance {
                        layer: "monitor".into(),
                        mesh: self.left_screen.clone(),
                        material: 0,
                        material_palette: None,
                        attributes: None,
                        primary_visible: true,
                        world: Transform::default(),
                    },
                    MeshInstance {
                        layer: "monitor".into(),
                        mesh: self.right_screen.clone(),
                        material: 1,
                        material_palette: None,
                        attributes: None,
                        primary_visible: true,
                        world: Transform::default(),
                    },
                ],
                materials: None,
                maps: None,
                view: Default::default(),
            })
        }
    }
    let monitor = ObliqueMonitor {
        left_screen: Arc::new(quad(-3.0, 0.0, -2.0, 2.0, 0.0)),
        right_screen: Arc::new(quad(0.0, 3.0, -2.0, 2.0, 0.0)),
    };
    let mut mon_service = StudioService::default();
    // Preserve every frame before the renderer reuses its texture. Waiting
    // for a CPU readback between frames would serialize the queue under test.
    const FRAMES: usize = 7;
    let mut strip = None;
    for frame in 0..FRAMES {
        let r = SceneRequest {
            ticks: frame as i64 * FRAME_30,
            ..req.clone()
        };
        let rendered = mon_service.render(&monitor, r, Tier::QualityLive).unwrap();
        assert!(rendered.failures.is_empty());
        let src = &rendered.layers[0].texture;
        let device = mon_service.device().unwrap();
        let dst = strip.get_or_insert_with(|| device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oblique monitor motion sequence"),
            size: wgpu::Extent3d { height: (h * FRAMES) as u32, ..src.size() },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: src.format(),
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        }));
        let mut to = dst.as_image_copy();
        to.origin.y = (frame * h) as u32;
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_texture(src.as_image_copy(), to, src.size());
        mon_service.queue().unwrap().submit([enc.finish()]);
    }
    let sequence = common::read(
        mon_service.device().unwrap(), mon_service.queue().unwrap(), strip.as_ref().unwrap(),
    );
    let frames = sequence.chunks_exact(w * h * 4);
    assert_eq!(frames.len(), FRAMES);
    for (i, image) in frames.clone().enumerate() {
        let sample = |x: usize| &image[(h / 2 * w + x) * 4..][..4];
        let warm = sample(w / 2 - 24);
        let cool = sample(w / 2 + 24);
        assert!(
            warm[3] == 255 && cool[3] == 255 && warm[0] > cool[0].saturating_add(60),
            "missing screen contrast at frame {i}: warm={warm:?} cool={cool:?}",
        );
    }
    let last_img = frames.last().unwrap();
    // Check high-frequency horizontal neighbor differences inside the warm oblique half
    // and confirm the warm/cool screen halves remain cleanly separated.
    let mut speckle_sum = 0.0;
    let mut speckle_n = 0usize;
    let mut warm_r = 0.0;
    let mut cool_r = 0.0;
    let mut half_n = 0usize;
    for y in (h / 2 - 16)..(h / 2 + 16) {
        for x in (w / 2 - 40)..(w / 2 - 10) {
            let l0 = luma(last_img, x, y);
            let l1 = luma(last_img, x + 1, y);
            speckle_sum += (l0 - l1).abs();
            speckle_n += 1;
            warm_r += last_img[(y * w + x) * 4] as f64;
            half_n += 1;
        }
        for x in (w / 2 + 10)..(w / 2 + 40) {
            cool_r += last_img[(y * w + x) * 4] as f64;
        }
    }
    let speckle = speckle_sum / speckle_n as f64;
    let warm_mean = warm_r / half_n as f64;
    let cool_mean = cool_r / half_n as f64;
    eprintln!("OBLIQUE_MONITOR speckle={speckle:.2} warm_r={warm_mean:.1} cool_r={cool_mean:.1}");
    assert!(speckle < 6.0, "oblique clearcoat reflection too speckled: {speckle:.2}");
    assert!(
        warm_mean - cool_mean > 60.0,
        "emissive screen halves lost contrast: warm={warm_mean:.1} cool={cool_mean:.1}"
    );
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn interactive_focus_cuts_reset_history_but_smooth_pulls_keep_it() {
    use pm_studio3d_engine::extract::FinalQuality;

    struct FocusScene {
        source: Source,
        distance: f32,
    }
    impl SceneSource for FocusScene {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 32,
                noise_threshold: 0.1,
                max_bounces: 4,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.source.scene(request)?;
            input.instances[1].layer = input.instances[0].layer.clone();
            input.scene.meters_per_unit = 0.1;
            input.scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 35., 2.);
            input.scene.camera.focus = Some(v3(0., 0., 5. - self.distance));
            Ok(input)
        }
    }
    let mut source = FocusScene {
        source: Source::new(),
        distance: 5.,
    };
    let mut live = StudioService::for_image_comparison();
    // Only change the focal plane at this tick. Test both entering and leaving strong defocus.
    let distances = [5., 5.005, 5.01, 5.015, 1., 1.001, 4.95, 4.951];
    for (idx, distance) in distances.into_iter().enumerate() {
        source.distance = distance;
        let req = SceneRequest {
            ticks: 0,
            revision: idx as u64 + 1,
            width: 640,
            height: 360,
            ..request()
        };
        let frame = live.render(&source, req.clone(), Tier::QualityLive).unwrap();
        assert!(frame.failures.is_empty());
        if idx == 0 && (!frame.hardware_rt || frame.timings.export_path.is_none()) {
            return;
        }
        let cut = matches!(idx, 4 | 6);
        assert_eq!(frame.timings.reused_history, idx != 0 && !cut, "frame {idx}");
        if cut {
            let actual = pixels(&live, &frame);
            let mut fresh = StudioService::for_image_comparison();
            let reference = fresh.render(&source, req, Tier::QualityLive).unwrap();
            let expected = pixels(&fresh, &reference);
            assert_eq!(actual.len(), 1);
            assert_eq!(actual[0].len(), expected[0].len());
            let error: u64 = actual[0].iter().zip(&expected[0])
                .map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
            // Allow for small run-to-run MetalFX rounding differences.
            assert!(error < actual[0].len() as u64, "stale blur at frame {idx}");
        }
    }
}

#[test]
fn quality_live_keeps_history_across_camera_revisions_and_resets_on_edits() {
    use pm_studio3d_engine::extract::FinalQuality;

    struct OrbitScene {
        source: Source,
    }
    impl SceneSource for OrbitScene {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 32,
                noise_threshold: 0.1,
                max_bounces: 4,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.source.scene(request)?;
            input.instances[1].layer = input.instances[0].layer.clone();
            let step = request.revision as f32 * 0.02;
            input.scene.camera = Camera::lens(v3(step, 0.2, 5.0), Vec3::ZERO, 35., 0.);
            Ok(input)
        }
    }

    let source = OrbitScene {
        source: Source::new(),
    };
    let mut service = StudioService::default();
    let (w_match, h_match) = (1600u32, 900u32);
    for rev in 1..=4u64 {
        let req = SceneRequest {
            revision: rev,
            ticks: 0,
            width: w_match,
            height: h_match,
            ..request()
        };
        let rendered = service.render(&source, req, Tier::QualityLive).unwrap();
        if rev == 1 && (!rendered.hardware_rt || rendered.timings.export_path.is_none()) {
            return;
        }
        assert_eq!(
            rendered.timings.reused_history,
            rev > 1,
            "camera-only revision {rev} should keep temporal history"
        );
    }

    // Switching QualityLive -> QualityPlayback at a matching trace grid keeps history.
    let playback = service
        .render(
            &source,
            SceneRequest {
                revision: 5,
                ticks: 0,
                width: w_match,
                height: h_match,
                ..request()
            },
            Tier::QualityPlayback,
        )
        .unwrap();
    assert!(
        playback.timings.reused_history,
        "matching interactive trace grid should keep history across Live -> Playback"
    );

    // Switching back to a viewport where Live and Playback trace grids differ resets history.
    let diff_grid = service
        .render(
            &source,
            SceneRequest {
                revision: 5,
                ticks: 0,
                width: 714,
                height: 402,
                ..request()
            },
            Tier::QualityPlayback,
        )
        .unwrap();
    assert!(!diff_grid.timings.reused_history);
    let live_half = service
        .render(
            &source,
            SceneRequest {
                revision: 5,
                ticks: 0,
                width: 714,
                height: 402,
                ..request()
            },
            Tier::QualityLive,
        )
        .unwrap();
    assert!(
        live_half.timings.reused_history,
        "unified interactive trace grid should reuse history across Playback -> Live"
    );

    // Material edit at the same tick with a bumped revision must reset history.
    source.source.changed.store(1, Ordering::SeqCst);
    let edited = service
        .render(
            &source,
            SceneRequest {
                revision: 6,
                ticks: 0,
                width: 714,
                height: 402,
                ..request()
            },
            Tier::QualityLive,
        )
        .unwrap();
    assert!(
        !edited.timings.reused_history,
        "material edit must reset temporal history even when revision increments"
    );
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn export_reprojects_smooth_softbox_motion_but_relights_every_frame() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Sweep(Source);
    impl SceneSource for Sweep {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 32,
                noise_threshold: 0.12,
                max_bounces: 4,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }

        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(req)?;
            let frame = req.ticks / FRAME_30;
            let lamp = &mut input.scene.lights[0];
            lamp.center.x += 0.1 * frame as f32;
            if frame >= 3 {
                lamp.center.x += 5.;
            }
            if frame >= 5 {
                lamp.radiance = lamp.radiance * 0.25;
            }
            if frame >= 6 {
                input.scene.environment.0 = Vec3::splat(0.02);
            }
            Ok(input)
        }
    }

    let mut service = StudioService::default();
    let source = Sweep(Source::new());
    let tier = Tier::Final { samples: 32, salt: 1, denoise: Denoise::Oidn };
    let mut last = None;
    for (frame, reuse) in [false, true, true, false, true, false, false].into_iter().enumerate() {
        // Multi-layer render exercises the MetalFX temporal motion export
        // path even when Metal zero-copy OIDN is enabled for combined scenes.
        let req = SceneRequest {
            width: 648, height: 360, ticks: frame as i64 * FRAME_30, ..request()
        };
        let result = service.render(&source, req, tier).unwrap();
        assert_eq!(result.timings.reused_history, reuse, "frame {frame}");
        if reuse {
            assert_eq!(result.samples, 6, "moving lights need fresh shadow samples");
        }
        assert!(!result.timings.pipeline.gi_history_available);
        let current = pixels(&service, &result);
        if let Some(before) = last {
            assert!(before != current, "light animation held stale pixels at {frame}");
        }
        last = Some(current);
    }
    assert_eq!(service.geometry_uploads(), 1);
}

#[test]
fn rotating_environment_reuses_only_unchanged_analytic_caustics() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Glass(Source);
    impl SceneSource for Glass {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 4, noise_threshold: 0.01, max_bounces: 6,
                caustics: true, denoise: true, half_resolution_guides: false,
                custom: false, high: false,
            }))
        }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let frame = req.ticks / FRAME_30;
            let mut input = self.0.scene(req)?;
            input.scene.world.hdri = Some(pm_studio3d_engine::environment::EnvironmentMap {
                width: 8, height: 4, rotation: frame as f32 * 17.,
                pixels: (0..32).map(|i| Vec3::splat(0.05 + i as f32 * 0.015)).collect(),
                ..Default::default()
            });
            input.scene.shadow_catcher = true;
            input.view.floor_y = if frame >= 8 { -0.85 } else { -0.75 };
            let tint = if frame >= 6 { v3(0.6, 1., 0.5) } else { Vec3::splat(0.97) };
            input.scene.materials[0] = Material::glass(tint, 0.03);
            if frame >= 2 { input.scene.lights[0].center.x += 0.7; }
            if frame >= 4 { input.instances[0].world.0[12] += 0.3; }
            Ok(input)
        }
    }
    let Ok(r) = pm_studio3d_engine::gpu::Renderer::new(64, 48) else { return };
    if !r.has_hardware_rt() { return; }
    let mut live = StudioService::with_device(r.device().clone(), r.queue().clone(), 64, 48).unwrap();
    let source = Glass(Source::new());
    let tier = Tier::Final { samples: 4, salt: 1, denoise: Denoise::Guided };
    let mut prior = Vec::new();
    for frame in 0..10 {
        let req = SceneRequest { ticks: frame * FRAME_30, ..request() };
        let f = live.render(&source, req, tier).unwrap();
        assert!(f.failures.is_empty());
        // Even frames edit an emitter, transform, material or receiver.
        // Odd frames change only the environment map orientation.
        assert_eq!(f.timings.pipeline.photon_setup_ms > 0., frame % 2 == 0, "frame {frame}");
        let current = pixels(&live, &f);
        assert!(current != prior, "stale sky at frame {frame}");
        prior = current;
    }
    assert_eq!(live.geometry_uploads(), 1);
}

struct MovingPanels {
    source: Source,
    sky: pm_studio3d_engine::environment::EnvironmentMap,
    count: usize,
}
impl SceneSource for MovingPanels {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.source.scene(request)?;
        let frame = (request.ticks / FRAME_30) as f32;
        input.scene.world.hdri = Some(self.sky.clone());
        input.scene.lights = (0..self.count)
            .map(|i| {
                Softbox::aimed(
                    Vec3::ZERO,
                    -60. + 10. * i as f32 + frame * 3.,
                    30.,
                    8.,
                    2.,
                    2.,
                    Vec3::splat(if i == 0 {
                        8. + frame
                    } else {
                        0.1 + i as f32 * 0.05
                    }),
                )
            })
            .collect();
        Ok(input)
    }
}

#[test]
fn animated_lights_with_resident_sky_match_fresh_uploads() {
    let w = 32;
    let mut source = MovingPanels {
        source: Source::new(),
        sky: pm_studio3d_engine::environment::EnvironmentMap {
            width: w,
            height: w / 2,
            pixels: (0..w * w / 2)
                .map(|i| Vec3::splat(0.01 + (i % 127) as f32 / 400.))
                .collect(),
            ..Default::default()
        }
        .into_shared()
        .unwrap(),
        count: 7,
    };
    let Ok(r) = pm_studio3d_engine::gpu::Renderer::new(64, 48) else {
        return;
    };
    if !r.has_hardware_rt() {
        return;
    }
    let service =
        || StudioService::with_device(r.device().clone(), r.queue().clone(), 64, 48).unwrap();
    let mut live = service();
    let tier = Tier::Final {
        samples: 4,
        salt: 1,
        denoise: Denoise::Guided,
    };
    let mut prior = Vec::new();
    for (frame, count) in [7, 7, 9, 8, 0, 1, 8, 9, 7, 33, 9, 0, 7].into_iter().enumerate() {
        let frame = frame as i64;
        source.count = count;
        if frame == 1 {
            source.sky.intensity *= 1.7;
        }
        if frame == 4 {
            source.sky.rotation += 120.;
        }
        if frame == 5 {
            source.sky.visible = !source.sky.visible;
        }
        if frame == 6 {
            source.sky = pm_studio3d_engine::environment::EnvironmentMap {
                width: w,
                height: w / 2,
                pixels: vec![v3(1., 0.05, 0.1); (w * w / 2) as usize],
                rotation: source.sky.rotation,
                ..Default::default()
            }
            .into_shared()
            .unwrap();
        }
        if frame == 8 {
            source.source.mesh = Arc::new(mesh::sphere(Vec3::ZERO, 0.55, 8, 12));
        }
        let mut req = request();
        req.ticks = frame * FRAME_30;
        let f = live.render(&source, req.clone(), tier).unwrap();
        assert!(f.failures.is_empty());
        assert_eq!(live.geometry_uploads(), if frame < 8 { 1 } else { 2 },
            "only the frame 8 mesh edit should rebuild geometry (frame {frame})");
        let data = pixels(&live, &f);
        assert!(data != prior);
        prior = data;
        if frame > 0 {
            let mut fresh = service();
            let reference = fresh.render(&source, req, tier).unwrap();
            assert!(
                prior == pixels(&fresh, &reference),
                "stale data at frame {frame}"
            );
        }
    }
}

/// A frame that remembers none before it: as the first of a shot, and as one
/// that comes too soon after another to gather more paths.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
fn clean_starts(source: &dyn SceneSource, at: &SceneRequest, tier: Tier) -> [Vec<Vec<u8>>; 2] {
    [false, true].map(|soon| {
        let mut service = StudioService::for_image_comparison();
        if soon {
            let elsewhere = SceneRequest { composition: "elsewhere".into(), ..at.clone() };
            service.render(source, elsewhere, tier).unwrap();
        }
        let frame = service.render(source, at.clone(), tier).unwrap();
        assert!(!frame.timings.reused_history);
        pixels(&service, &frame)
    })
}
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn preview_discards_stale_illumination_on_color_and_position_cuts() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Flash(Source);
    impl SceneSource for Flash {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 32,
                noise_threshold: 0.1,
                max_bounces: 4,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(request)?;
            input.instances[1].layer = input.instances[0].layer.clone();
            let frame = (request.ticks / FRAME_30) as usize;
            let red = [0.02, 0.03, 0.04, 0.05, 19.98, 19.95][frame.min(5)];
            let azimuth = [-60., -59., -58., -57., -57., -56., 58., 59.][frame.min(7)];
            // Shrink only the emitter at frame 12, then resize it gradually.
            let size = match frame {
                12 => 0.5,
                13.. => 0.51,
                _ => 4.,
            };
            input.scene.lights[0] = Softbox::aimed(
                Vec3::ZERO, azimuth, 25., 8., size, size, v3(red, 0.02, 20. - red),
            );
            // Frames 8–11 only change camera uniforms and reuse the scene upload.
            if frame >= 8 {
                let sky = v3(0.04, 0.12, 0.8 + (frame.min(9) - 8) as f32 * 0.01);
                input.scene.environment = (sky, sky);
            }
            if frame >= 10 {
                input.scene.exposure *= if frame == 10 { 4. } else { 3.9 };
            }
            // Change one reflection property at a time, then ramp it smoothly.
            if frame >= 14 {
                input.scene.materials[0].roughness = if frame == 14 { 0.9 } else { 0.89 };
            }
            if frame >= 16 {
                input.scene.materials[0].metallic = if frame == 16 { 0.1 } else { 0.12 };
            }
            // Only the left sphere changes emission. The right sphere's
            // reflection also needs to lose the prior color on each flash.
            input.scene.materials.push(Material::metal(Vec3::splat(0.96), 0.06));
            input.instances[1].material = 1;
            input.scene.materials[0].emission = match frame {
                18 => v3(4., 0., 0.),
                19 => v3(3.9, 0., 0.),
                20 => v3(0., 0., 4.),
                21 => v3(0., 0., 3.9),
                _ => Vec3::ZERO,
            };
            Ok(input)
        }
    }

    let source = Flash(Source::new());
    for tier in [Tier::QualityLive, Tier::QualityPlayback] {
        let mut live = StudioService::for_image_comparison();
        for i in 0..24 {
            let req = SceneRequest {
                ticks: i * FRAME_30,
                width: 640,
                height: 360,
                ..request()
            };
            let frame = live.render(&source, req.clone(), tier).unwrap();
            assert!(frame.failures.is_empty());
            if i == 0 && (!frame.hardware_rt || frame.timings.export_path.is_none()) { return; }
            let cut = matches!(i, 4 | 6 | 8 | 10 | 12 | 14 | 16 | 18 | 20 | 22);
            assert_eq!(frame.timings.reused_history, i != 0 && !cut, "frame {i}");
            if cut {
                let actual = pixels(&live, &frame);
                assert_eq!(actual.len(), 1);
                let errors = clean_starts(&source, &req, tier).iter().map(|expected| {
                    assert_eq!(actual[0].len(), expected[0].len());
                    actual[0].iter().zip(&expected[0]).filter(|(a, b)| a.abs_diff(**b) > 16).count()
                }).min().unwrap();
                assert!(errors < actual[0].len() / 1000, "stale shading in {errors} channels");
            }
        }
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn preview_forgets_shadows_when_visibility_changes_on_the_timeline() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Shadow(Source);
    impl SceneSource for Shadow {
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 32, noise_threshold: 0.1, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
        fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(request)?;
            let i = request.ticks / FRAME_30;
            // The occluder never covers the receiver in camera space. Only the
            // shadow changes, so reprojection cannot tell that history is stale.
            input.instances[0].world = Transform::default();
            input.instances[1].layer = input.instances[0].layer.clone();
            input.instances[1].material = 1;
            input.instances[1].primary_visible = false;
            input.instances[1].world.0[12] = 0.75;
            input.instances[1].world.0[14] = 1.6;
            input.scene.lights[0] = Softbox::aimed(
                Vec3::ZERO, 24., 0., 5., 1.8, 1.8, Vec3::splat(35.),
            );
            input.scene.environment = (Vec3::splat(0.02), Vec3::splat(0.02));
            input.scene.camera.position.x += i as f32 * 0.0001;
            input.scene.materials = vec![Material::dielectric(Vec3::splat(0.75), 0.8); 2];
            let mut mats = input.scene.gpu_materials();
            input.view.shadows = !(4..6).contains(&i);
            if (8..10).contains(&i) { mats[1].policy[1] = 6.; }
            if (12..14).contains(&i) { mats[0].policy[1] = 5.; }
            if (16..18).contains(&i) { mats[1].extra[2] = 0.; }
            mats[1].maps[0] = match i {
                20 | 21 => 1., // resident transparent map
                26..=31 => 3., // same resident alpha mask throughout the test below
                24.. => 2., // different RGB but identical opaque coverage
                _ => 0.,
            };
            // The material itself stays fully opaque. The mask has alpha
            // 192/255, so a threshold change can make its shadow disappear.
            if (26..32).contains(&i) {
                mats[1].policy[2] = if (28..30).contains(&i) { 0.8 } else { 0.7 };
            }
            input.maps = Some(pm_studio3d_engine::extract::TextureMaps {
                width: 1,
                height: 1,
                layers: vec![
                    Arc::new(vec![255, 255, 255, 255]),
                    Arc::new(vec![255, 255, 255, 0]),
                    Arc::new(vec![250, 250, 250, 255]),
                    Arc::new(vec![255, 255, 255, 192]),
                ],
            });
            input.materials = Some(mats);
            Ok(input)
        }
    }
    let source = Shadow(Source::new());
    for tier in [Tier::QualityLive, Tier::QualityPlayback] {
        let mut live = StudioService::for_image_comparison();
        let mut failures = vec![];
        for i in 0..34 {
            let req = SceneRequest { ticks: i * FRAME_30, width: 320, height: 180, ..request() };
            let frame = live.render(&source, req.clone(), tier).unwrap();
            if i == 0 && (!frame.hardware_rt || frame.timings.export_path.is_none()) { return; }
            assert!(frame.failures.is_empty());
            let cut = ((4..=22).contains(&i) || (26..=32).contains(&i)) && i % 2 == 0;
            if cut {
                let actual = pixels(&live, &frame);
                assert_eq!(actual.len(), 1);
                let errors = clean_starts(&source, &req, tier).iter().map(|expected| {
                    assert_eq!(actual[0].len(), expected[0].len());
                    actual[0].iter().zip(&expected[0]).filter(|(a, b)| a != b).count()
                }).min().unwrap();
                eprintln!("{tier:?} shadow transition {i}: history={} differing channels={errors}", frame.timings.reused_history);
                if errors != 0 || frame.timings.reused_history { failures.push(i); }
            } else if i > 0 {
                assert!(frame.timings.reused_history, "lost smooth motion at frame {i}");
            }
        }
        assert!(failures.is_empty(), "shadow transitions retaining stale history: {failures:?}");
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn grouped_models_preserve_separate_world_and_individual_mask_requests() {
    use pm_studio3d_engine::extract::{AuxiliaryLayer, FinalQuality};
    struct Set(BackdropSource, bool);
    impl SceneSource for Set {
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            self.0.scene(req)
        }
        fn auxiliary_layers(&self, _: &SceneRequest) -> Result<Vec<AuxiliaryLayer>, String> {
            let mut layers = vec![AuxiliaryLayer { id: "sky".into(), include_void: self.1 }];
            if !self.1 {
                layers.push(AuxiliaryLayer { id: "left".into(), include_void: true });
            }
            Ok(layers)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 32, noise_threshold: 0.1, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }
    for sky_visible in [true, false] {
        let source = Set(BackdropSource { source: Source::new(), owners: vec![] }, sky_visible);
        let req = SceneRequest { width: 320, height: 180, ..request() };
        let tier = Tier::QualityPlayback;
        let mut plain = StudioService::for_image_comparison();
        let frame = plain.render_bottom_up(&source, req.clone(), tier).unwrap();
        if !frame.hardware_rt || frame.timings.export_path.is_none() { return; }
        let parts = pixels(&plain, &frame);
        assert_eq!(parts.len(), 3);
        let mut service = StudioService::for_image_comparison();
        let group = service.render_bottom_up_combined(&source, req.clone(), tier, &["right","left"]).unwrap();
        assert_eq!(group.layers.len(), 2);
        assert_eq!(group.layers[0].layer, "");
        assert_eq!(group.layers[1].layer, "sky");
        let images = pixels(&service, &group);
        assert!(images[1] == parts[2], "world pixels changed");
        assert_eq!(images[1][3] > 0, sky_visible);
        assert!(images[0].iter().zip(parts[0].iter().zip(&parts[1])).all(|(x,(a,b))| *x == (*a).max(*b)));
        let single = service.render_bottom_up(&source, req.clone(), tier).unwrap();
        assert_eq!(single.layers.len(), 3, "a combined hold must not replace the original masks");
        let subset = service.render_bottom_up_combined(&source, req, tier, &["right","sky"]).unwrap();
        assert_eq!(subset.layers.len(), 3, "a partial geometry group cannot include the other model");
    }
}

#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn native_video_hands_over_its_background_without_changing_the_frame() {
    use pm_studio3d_engine::extract::{AuxiliaryLayer, FinalQuality};
    use pm_studio::strategy::Path;
    struct Film { inner: BackdropSource, owner: &'static str, shadow_lens: bool, single: bool, strict: bool, lamps: usize }
    impl SceneSource for Film {
        fn is_video_sequence(&self) -> bool { true }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.inner.scene(req)?;
            if self.single { input.instances.truncate(1); }
            for k in 0..self.lamps {
                input.scene.lights.push(pm_studio::scene::Softbox::aimed(
                    Vec3::ZERO, k as f32 * 30., 40., 6., 0.6, 0.6, Vec3::splat(0.4),
                ));
            }
            if self.shadow_lens {
                input.scene.shadow_catcher = true;
                input.scene.camera = Camera::lens(v3(0., 0.4, 5.), Vec3::ZERO, 32., 1.4);
            }
            Ok(input)
        }
        fn auxiliary_layers(&self, req: &SceneRequest) -> Result<Vec<AuxiliaryLayer>, String> {
            let mut layers = self.inner.auxiliary_layers(req)?;
            layers[0].include_void = self.owner == "sky";
            if self.owner == "left" {
                layers.push(AuxiliaryLayer { id: "left".into(), include_void: true });
            }
            Ok(layers)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 32, noise_threshold: if self.strict { 0. } else { 0.1 }, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: self.strict, high: false,
            }))
        }
    }
    let tier = Tier::Final { samples: 16, salt: 1, denoise: Denoise::Oidn };
    let req = SceneRequest { width: 320, height: 180, ..request() };
    // A dozen lamps, as around a product, take the same path as one.
    for (owner, shadow_lens, single, lamps) in [
        ("sky", false, false, 0), ("sky", true, false, 0), ("sky", false, true, 0), ("left", false, false, 0),
        ("", false, false, 0), ("sky", false, false, 12), ("", false, true, 12),
    ] {
        let source = Film {
            inner: BackdropSource { source: Source::new(), owners: vec!["sky".into()] },
            owner, shadow_lens, single, strict: false, lamps,
        };
        let models: &[&str] = if single { &["left"] } else { &["left", "right"] };
        let mut whole = StudioService::for_image_comparison();
        let all: Vec<_> = models.iter().copied().chain(["sky"]).collect();
        let frame = whole.render_bottom_up_combined(&source, req.clone(), tier, &all).unwrap();
        if !frame.hardware_rt { return; }
        assert_eq!(frame.timings.export_path, Some(Path::Native));
        let frame = pixels(&whole, &frame).remove(0);

        let mut service = StudioService::for_image_comparison();
        let parts = if single {
            service.render_bottom_up(&source, req.clone(), tier).unwrap()
        } else {
            service.render_bottom_up_combined(&source, req.clone(), tier, models).unwrap()
        };
        assert_eq!(parts.timings.export_path, Some(Path::Native));
        let names: Vec<_> = parts.layers.iter().map(|l| l.layer.as_str()).collect();
        assert_eq!(names, [if single { "left" } else { "" }, "sky"]);
        let images = pixels(&service, &parts);
        let (mut model, mut background) = (0, 0);
        for (i, pixel) in frame.chunks_exact(4).enumerate() {
            let layer = |n: usize| &images[n][i * 4..i * 4 + 4];
            if layer(0)[3] > 0 {
                model += 1;
                assert_eq!((layer(0), layer(1)), (pixel, &[0; 4][..]), "pixel {i}");
            } else {
                background += 1;
                let kept = if owner == "sky" { pixel } else { &[0; 4] };
                assert_eq!(layer(1), kept, "pixel {i}");
            }
        }
        // The corners are background and the models cover the middle.
        if owner == "left" {
            assert_eq!(background, 0);
        } else {
            assert!(images[0][3] == 0 && model > 2000 && background > 20_000, "{model} {background}");
        }
    }
    // A reference-quality film samples every pixel until it converges. Its
    // background must still arrive on its own, not inside the models' layer.
    let source = Film {
        inner: BackdropSource { source: Source::new(), owners: vec!["sky".into()] },
        owner: "sky", shadow_lens: false, single: false, strict: true, lamps: 0,
    };
    let mut service = StudioService::for_image_comparison();
    let parts = service.render_bottom_up_combined(&source, req, tier, &["left", "right"]).unwrap();
    let images = pixels(&service, &parts);
    assert_eq!(parts.layers.last().unwrap().layer, "sky");
    let behind = images.last().unwrap();
    assert!(images[..images.len() - 1].iter().all(|image| image[3] == 0), "a model layer holds the background");
    let background = behind.chunks_exact(4).filter(|p| p[3] > 0).count();
    assert!(background > 20_000, "{background}");
}

/// A High still is several takes averaged, as a video's frames are. A Fast one is a
/// single take, which leaves it less steady, but not so that it shows. Whatever is
/// left of the noise in them shows between two stills with other rays.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn stills_are_steady() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Product { inner: Source, high: bool }
    impl SceneSource for Product {
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.inner.scene(req)?;
            input.scene.shadow_catcher = true;
            input.scene.backdrop = Vec3::splat(0.95);
            input.scene.lights = vec![pm_studio::scene::Softbox::aimed(Vec3::ZERO, 40., 50., 6., 1.5, 1.5, Vec3::splat(12.))];
            input.scene.camera = Camera::lens(v3(1.5, 1.8, 5.), Vec3::ZERO, 35., 0.);
            Ok(input)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            let fast = FinalQuality {
                sampling: Default::default(),
                min_samples: 8, max_samples: 128, noise_threshold: 0.12, max_bounces: 8,
                caustics: true, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            };
            Ok(Some(if self.high { FinalQuality { min_samples: 32, max_samples: 256, noise_threshold: 0.02, high: true, ..fast } } else { fast }))
        }
    }
    // Fast: 0.94, and 0.51 from three takes, which take three times as long.
    for (high, limit) in [(false, 1.2), (true, 0.7)] {
        let source = Product { inner: Source::new(), high };
        let [one, other] = [1, 4001].map(|salt| {
            let mut service = StudioService::for_image_comparison();
            let at = SceneRequest { width: 320, height: 180, ..request() };
            let still = service.render_bottom_up_combined(&source, at, Tier::Final { samples: 128, salt, denoise: Denoise::Oidn }, &["left", "right"]).unwrap();
            still.hardware_rt.then(|| pixels(&service, &still).remove(0))
        });
        let (Some(one), Some(other)) = (one, other) else { return };
        let apart: f32 = one.iter().zip(&other).map(|(a, b)| (f32::from(*a) - f32::from(*b)).powi(2)).sum::<f32>();
        let apart = (apart / one.len() as f32).sqrt();
        println!("high={high}: two stills are {apart:.3} levels apart");
        assert!(apart < limit, "high={high}: two stills are {apart:.3} levels apart");
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn long_playback_gives_back_the_paused_pictures_scaler() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Viewer { inner: Source, moving: bool }
    impl SceneSource for Viewer {
        fn is_interactive_preview(&self) -> bool { true }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.inner.scene(req)?;
            let x = if self.moving { req.ticks as f32 / FRAME_30 as f32 * 0.005 } else { 0. };
            input.scene.camera = Camera::lens(v3(x, 0., 5.), Vec3::ZERO, 35., 0.);
            Ok(input)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 16, noise_threshold: 0.12, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }
    let still = Tier::Final { samples: 16, salt: 0, denoise: Denoise::Oidn };
    for moving in [true, false] {
        let source = Viewer { inner: Source::new(), moving };
        let mut service = StudioService::for_image_comparison();
        let mut draw = |frame: i64, tier| {
            let at = SceneRequest { ticks: frame * FRAME_30, width: 1280, height: 720, ..request() };
            let drawn = service.render(&source, at, tier).unwrap();
            (service.holds_spare_scaler(), drawn.hardware_rt && drawn.timings.export_path.is_some())
        };
        if !draw(0, Tier::QualityPlayback).1 { return; }
        // Pausing and playing again at once switches between two ready scalers.
        assert!(draw(1, still).0, "the playing scaler stays ready while paused");
        assert!(draw(2, Tier::QualityPlayback).0, "a short play keeps both scalers");
        for frame in 3..80 { draw(frame, Tier::QualityPlayback); }
        // Whether it moves or not: a still scene plays its own frames too.
        assert!(!draw(80, Tier::QualityPlayback).0, "a long play keeps one scaler");
        assert!(draw(81, still).0, "pausing again parks the playing scaler");
    }
}

#[test]
fn live_orbit_never_cancels_even_when_preview_cancelled_is_true() {
    struct OrbitingViewer {
        inner: Source,
        interactive: bool,
    }
    impl SceneSource for OrbitingViewer {
        fn is_interactive_preview(&self) -> bool {
            self.interactive
        }
        fn is_cancellable_preview(&self) -> bool {
            true
        }
        fn preview_cancelled(&self, _: &SceneRequest) -> bool {
            true
        }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            self.inner.scene(req)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<pm_studio3d_engine::extract::FinalQuality>, String> {
            Ok(Some(pm_studio3d_engine::extract::FinalQuality {
                sampling: Default::default(),
                min_samples: 8,
                max_samples: 64,
                noise_threshold: 0.08,
                max_bounces: 4,
                caustics: false,
                denoise: true,
                half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }
    let req = SceneRequest { width: 320, height: 180, ..request() };
    let mut service = StudioService::for_image_comparison();
    // Live orbit/playback frames must NEVER abort on preview_cancelled.
    let live_src = OrbitingViewer { inner: Source::new(), interactive: true };
    let live_frame = service
        .render_bottom_up_combined(&live_src, req.clone(), Tier::QualityLive, &["left", "right"])
        .expect("live orbit frame must not cancel on pose stamp change");
    assert_eq!(live_frame.layers.len(), 1);
    // Paused Full Quality viewer frames (interactive=false, cancellable=true) MUST abort.
    let full_src = OrbitingViewer { inner: Source::new(), interactive: false };
    let err = service
        .render_bottom_up_combined(
            &full_src,
            req,
            Tier::Final { samples: 64, salt: 1, denoise: Denoise::Oidn },
            &["left", "right"],
        )
        .err()
        .expect("paused Full Quality viewer frame must cancel");
    assert_eq!(err, pm_studio::SUPERSEDED);
}

/// Auto's picture at rest asks for the guided cleanup. Up to 1440p it is Full's
/// picture; larger ones must not hold input up in Open Image Denoise.
#[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
#[test]
fn a_viewer_at_rest_in_auto_gets_the_picture_of_full_within_a_time_limit() {
    use pm_studio3d_engine::extract::FinalQuality;
    use pm_studio::strategy::Path;
    struct Resting(Source, FinalQuality);
    impl SceneSource for Resting {
        fn is_cancellable_preview(&self) -> bool { true }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(req)?;
            input.scene.camera.f_stop = 2.;
            Ok(input)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(self.1))
        }
    }
    let preset = FinalQuality {
        sampling: Default::default(),
        min_samples: 4,
        max_samples: 16,
        noise_threshold: 0.1,
        max_bounces: 4,
        caustics: false,
        denoise: true,
        half_resolution_guides: true,
        custom: false, high: false,
    };
    let mut service = StudioService::for_image_comparison();
    let mut revision = 0;
    let mut draw = |quality: FinalQuality, denoise, width, height| {
        revision += 1;
        let source = Resting(Source::new(), quality);
        let req = SceneRequest { revision, width, height, ..request() };
        let tier = Tier::Final { samples: quality.max_samples, salt: 1, denoise };
        let frame = service.render_bottom_up_combined(&source, req, tier, &["left", "right"]).unwrap();
        (frame.timings.export_path, frame.samples, pixels(&service, &frame))
    };
    let full = draw(preset, Denoise::Oidn, 160, 90);
    if full.0 != Some(Path::Native) { return; } // no hardware ray tracing
    assert!(draw(preset, Denoise::Guided, 160, 90) == full);
    let large = draw(preset, Denoise::Guided, 2720, 1530);
    assert_ne!(large.0, Some(Path::Native));

    // An authored sample count is no reason to keep the viewer drawing.
    let custom = FinalQuality { min_samples: 1024, max_samples: 4096, noise_threshold: 0., custom: true, ..preset };
    let began = std::time::Instant::now();
    let (_, samples, _) = draw(custom, Denoise::Guided, 160, 90);
    assert!((32..=1024).contains(&samples), "{samples} samples in {:?}", began.elapsed());
}

#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn custom_low_sample_and_zero_threshold_stills_honor_authored_bounds_through_service() {
    use pm_studio3d_engine::extract::FinalQuality;
    use pm_studio::strategy::Path;
    struct CustomStill {
        inner: Source,
        quality: FinalQuality,
        dof_catcher: bool,
        preview: bool,
    }
    impl SceneSource for CustomStill {
        fn is_cancellable_preview(&self) -> bool { self.preview }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.inner.scene(req)?;
            if self.dof_catcher {
                input.scene.shadow_catcher = true;
                input.scene.backdrop = Vec3::splat(0.5);
                input.scene.camera.f_stop = 2.0;
                input.view.backdrop_opaque = Some(true);
            }
            Ok(input)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(self.quality))
        }
    }
    let req = SceneRequest { width: 160, height: 90, ..request() };
    let mut service = StudioService::for_image_comparison();

    // 1) Custom low-sample range [12, 20] must honor authored bounds on the
    //    zero-copy Metal OIDN path instead of falling back to fixed mode-3.
    let low_src = CustomStill {
        inner: Source::new(),
        preview: false,
        dof_catcher: false,
        quality: FinalQuality {
            sampling: Default::default(),
            min_samples: 12,
            max_samples: 20,
            noise_threshold: 0.02,
            max_bounces: 4,
            caustics: false,
            denoise: true,
            half_resolution_guides: true,
            custom: true, high: false,
        },
    };
    let low = service
        .render_bottom_up_combined(
            &low_src,
            req.clone(),
            Tier::Final { samples: 20, salt: 1, denoise: Denoise::Oidn },
            &["left", "right"],
        )
        .expect("custom 12..20 still");
    assert_eq!(low.timings.export_path, Some(Path::Native));
    assert!(
        (12..=20).contains(&low.samples),
        "custom [12, 20] still violated authored bounds: got {}",
        low.samples
    );

    // 2) noiseThreshold == 0 must disable adaptive termination and run full max_samples.
    let zero_src = CustomStill {
        inner: Source::new(),
        preview: false,
        dof_catcher: false,
        quality: FinalQuality {
            sampling: Default::default(),
            min_samples: 4,
            max_samples: 16,
            noise_threshold: 0.0,
            max_bounces: 4,
            caustics: false,
            denoise: true,
            half_resolution_guides: true,
            custom: true, high: false,
        },
    };
    let exact = service
        .render_bottom_up_combined(
            &zero_src,
            SceneRequest { revision: 2, ..req.clone() },
            Tier::Final { samples: 16, salt: 1, denoise: Denoise::Oidn },
            &["left", "right"],
        )
        .expect("zero-threshold still");
    assert_eq!(exact.timings.export_path, Some(Path::Native));
    assert_eq!(exact.samples, 16, "noiseThreshold=0 must run full max_samples");

    // A cancellable Full Quality render must not round a short render up
    // to the viewer's eight-sample floor, even with a nonzero threshold.
    for (revision, threshold) in [(5, 0.0), (6, 0.02)] {
        let full = CustomStill {
            inner: Source::new(),
            preview: true,
            dof_catcher: false,
            quality: FinalQuality {
                min_samples: 1,
                max_samples: 4,
                noise_threshold: threshold,
                max_bounces: 16,
                ..zero_src.quality
            },
        };
        let frame = service
            .render_bottom_up_combined(
                &full,
                SceneRequest { revision, ..req.clone() },
                Tier::Final { samples: 4, salt: 1, denoise: Denoise::Oidn },
                &["left", "right"],
            )
            .expect("custom Full Quality preview");
        assert_eq!(frame.timings.export_path, Some(Path::Native));
        assert!((1..=4).contains(&frame.samples));
        if threshold == 0.0 {
            assert_eq!(frame.samples, 4);
        }
    }

    // 3) Uncombined multi-layer custom still [18, 20] disables zero-copy OIDN
    //    early (service.rs:786) and must route through classic adaptive OIDN
    //    (Path::Adaptive), NEVER downgrading to fixed-budget MetalFX.
    let multi_src = CustomStill {
        inner: Source::new(),
        preview: false,
        dof_catcher: false,
        quality: FinalQuality {
            sampling: Default::default(),
            min_samples: 18,
            max_samples: 20,
            noise_threshold: 0.04,
            max_bounces: 4,
            caustics: false,
            denoise: true,
            half_resolution_guides: true,
            custom: true, high: false,
        },
    };
    let multi = service
        .render(
            &multi_src,
            SceneRequest { revision: 3, ..req.clone() },
            Tier::Final { samples: 20, salt: 1, denoise: Denoise::Oidn },
        )
        .expect("uncombined multi-layer custom 18..20 still");
    assert_eq!(multi.layers.len(), 2);
    assert_eq!(multi.timings.export_path, Some(Path::Adaptive));
    assert!(
        (18..=20).contains(&multi.samples),
        "uncombined multi-layer custom [18, 20] still violated authored bounds: got {}",
        multi.samples
    );

    // 4) A lens over a floor that catches shadows, in front of an opaque
    //    backdrop, was once refused by the zero-copy path. It takes it now, and
    //    must honor [18, 20] there as well.
    let floor_src = CustomStill {
        inner: Source::new(),
        preview: false,
        dof_catcher: true,
        quality: FinalQuality {
            sampling: Default::default(),
            min_samples: 18,
            max_samples: 20,
            noise_threshold: 0.04,
            max_bounces: 4,
            caustics: false,
            denoise: true,
            half_resolution_guides: true,
            custom: true, high: false,
        },
    };
    let floor = service
        .render_bottom_up_combined(
            &floor_src,
            SceneRequest { revision: 4, ..req },
            Tier::Final { samples: 20, salt: 1, denoise: Denoise::Oidn },
            &["left", "right"],
        )
        .expect("blurred floor custom 18..20 still");
    assert_eq!(floor.timings.export_path, Some(Path::Native));
    assert!(
        (18..=20).contains(&floor.samples),
        "blurred floor custom [18, 20] still violated authored bounds: got {}",
        floor.samples
    );
}

#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn deferred_shutter_samples_keep_their_own_pixels() {
    use pm_studio::strategy::Path;
    use pm_studio3d_engine::extract::FinalQuality;

    struct Motion(Source);
    impl SceneSource for Motion {
        fn is_video_sequence(&self) -> bool { true }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(req)?;
            input.instances[0].world.0[13] = req.ticks as f32 / FRAME_30 as f32;
            Ok(input)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 32, noise_threshold: 0.1, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }

    let source = Motion(Source::new());
    let mut service = StudioService::for_image_comparison();
    let mut samples = Vec::new();
    // Five samples wrap both the three- and four-slot output rings.
    for i in 0..5 {
        let req = SceneRequest {
            ticks: i * FRAME_30 / 5,
            width: 160,
            height: 90,
            ..request()
        };
        let tier = Tier::Final { samples: 16, salt: i as u32 + 1, denoise: Denoise::Oidn };
        let frame = service
            .render_bottom_up_combined(&source, req, tier, &["left", "right"])
            .unwrap();
        assert_eq!(frame.timings.export_path, Some(Path::Native));
        samples.push((pixels(&service, &frame), frame));
    }
    assert!(samples.windows(2).all(|pair| pair[0].0 != pair[1].0));
    for (i, (expected, frame)) in samples.iter().enumerate() {
        assert!(pixels(&service, frame) == *expected, "shutter sample {i} was overwritten");
    }
}

/// The blur of a frame in which something stops belongs to that frame alone,
/// though its last moment already shows the pose that then holds.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn a_stop_within_the_shutter_does_not_hold_its_blur() {
    use pm_studio3d_engine::extract::FinalQuality;

    struct Stops(Source);
    impl SceneSource for Stops {
        fn is_video_sequence(&self) -> bool { true }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(req)?;
            input.instances[0].world.0[13] = 1. - (req.ticks as f32 / FRAME_30 as f32).min(1.);
            Ok(input)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 32, noise_threshold: 0.1, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }
    let source = Stops(Source::new());
    let at = |ticks| SceneRequest { ticks, width: 320, height: 180, ..request() };
    let tier = Tier::Final { samples: 16, salt: 1, denoise: Denoise::Oidn };
    let layers = ["left", "right"];
    let mut service = StudioService::for_image_comparison();
    let mut expose = |frame: i64, count: i64| {
        let moments: Vec<_> = (1..=count).map(|i| at((frame - 1) * FRAME_30 + i * FRAME_30 / count)).collect();
        let picture = service.render_exposure(&source, &moments, tier, &layers, &mut |_| Ok(())).unwrap()?;
        Some(pixels(&service, &picture).remove(0))
    };
    // Devices without the native denoiser render the moments apart.
    let Some(stopping) = expose(1, 5) else { return };
    let [held, later] = [2, 3].map(|frame| expose(frame, 5).unwrap());
    let mut alone = StudioService::for_image_comparison();
    let sharp = alone.render_bottom_up_combined(&source, at(2 * FRAME_30), tier, &layers).unwrap();
    let sharp = pixels(&alone, &sharp).remove(0);
    let error = |a: &[u8]| {
        a.iter().zip(&sharp).map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2)).sum::<f64>() / a.len() as f64
    };
    assert!(error(&stopping) > 50., "the stop is blurred: {}", error(&stopping));
    assert!(error(&held) < error(&stopping) / 20., "{} of {}", error(&held), error(&stopping));
    assert!(held == later, "a hold shows one picture");
    // The most moments that an export takes, opaque and with alpha.
    assert!([16, 20].into_iter().all(|count| expose(1, count).is_some()));
}

/// The first frame after a cut is the one that an export from the cut starts
/// with, and the last one before it has nothing of the shot to come.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn an_export_carries_nothing_across_a_cut() {
    use pm_studio3d_engine::extract::FinalQuality;

    const CUT: i64 = 2 * FRAME_30;
    struct Cuts(Source);
    impl SceneSource for Cuts {
        fn is_video_sequence(&self) -> bool { true }
        fn same_shot(&self, one: &SceneRequest, other: &SceneRequest) -> bool {
            (one.ticks < CUT) == (other.ticks < CUT)
        }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(req)?;
            input.instances[0].world.0[13] = req.ticks as f32 / (8 * FRAME_30) as f32;
            if req.ticks >= CUT {
                input.scene.camera.position.x += 0.4;
            }
            Ok(input)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 32, noise_threshold: 0.1, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }
    let source = Cuts(Source::new());
    let at = |ticks| SceneRequest { ticks, width: 320, height: 180, ..request() };
    let tier = Tier::Final { samples: 16, salt: 1, denoise: Denoise::Oidn };
    let layers = ["left", "right"];
    let sharp = |service: &mut StudioService, ticks| {
        let picture = service.render_bottom_up_combined(&source, at(ticks), tier, &layers).unwrap();
        pixels(service, &picture).remove(0)
    };
    let blurred = |service: &mut StudioService, ticks: [i64; 4]| {
        let picture = service.render_exposure(&source, &ticks.map(at), tier, &layers, &mut |_| Ok(())).unwrap()?;
        Some(pixels(service, &picture).remove(0))
    };
    let [mut through, mut from_cut] = [(); 2].map(|()| StudioService::for_image_comparison());
    sharp(&mut through, CUT - FRAME_30);
    assert!(sharp(&mut through, CUT) == sharp(&mut from_cut, CUT), "the old shot shows through");

    let [mut through, mut from_cut] = [(); 2].map(|()| StudioService::for_image_comparison());
    let part = FRAME_30 / 8;
    let around = |ticks: i64| [-3, -1, 1, 3].map(|i| ticks + i * part);
    // Devices without the native denoiser render the moments apart.
    if blurred(&mut through, around(CUT - FRAME_30)).is_none() { return }
    // The frame on the cut opens its shutter before it.
    let within = [CUT, CUT, CUT + part, CUT + 3 * part];
    assert!(blurred(&mut through, around(CUT)) == blurred(&mut from_cut, within), "the blur crosses the cut");
    // A cut between two frames of the export belongs to the later one.
    let [mut through, mut alone] = [(); 2].map(|()| StudioService::for_image_comparison());
    let own = CUT - part / 2;
    let within = [own - 3 * part, own - part, own, own];
    assert!(blurred(&mut through, around(own)) == blurred(&mut alone, within), "the frame shows the shot to come");
}

/// A scaler made ahead for motion, or for a size that never comes, draws the
/// same pictures as one made when its first frame needs it.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_scaler_made_ahead_draws_the_same_frames() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Viewer(Source);
    impl SceneSource for Viewer {
        fn is_interactive_preview(&self) -> bool { true }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> { self.0.scene(req) }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 16, noise_threshold: 0.12, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }
    let source = Viewer(Source::new());
    let still = Tier::Final { samples: 16, salt: 0, denoise: Denoise::Oidn };
    let draw = |(width, height): (u32, u32), expected: Option<(u32, u32)>| {
        let mut service = StudioService::for_image_comparison();
        let mut drawn = Vec::new();
        for (frame, tier) in [still, Tier::QualityPlayback, Tier::QualityPlayback, still].into_iter().enumerate() {
            let at = SceneRequest { ticks: frame as i64 * FRAME_30, width, height, ..request() };
            let picture = service.render(&source, at, tier).unwrap();
            if !picture.hardware_rt || picture.timings.export_path.is_none() { return None; }
            if let Some((width, height)) = expected {
                let moving = tier == Tier::QualityPlayback;
                let start = std::time::Instant::now();
                while !service.expect_motion(width, height, moving) {
                    assert!(start.elapsed().as_secs() < 20, "never ready");
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            drawn.push(pixels(&service, &picture));
        }
        Some(drawn)
    };
    for size in [(3200, 1800), (1280, 720)] {
        let Some(plain) = draw(size, None) else { return };
        for expected in [size, (1600, 900)] {
            assert!(draw(size, Some(expected)).unwrap() == plain, "{size:?} {expected:?}");
        }
    }
}

/// What a scene lets go of at rest is not seen: motion, stills and refinement
/// go on with the pictures they would have drawn anyway.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_scene_released_at_rest_draws_the_same_frames() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Viewer(Source);
    impl SceneSource for Viewer {
        fn is_interactive_preview(&self) -> bool { true }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> { self.0.scene(req) }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 16, noise_threshold: 0.12, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }
    let source = Viewer(Source::new());
    let still = Tier::Final { samples: 16, salt: 0, denoise: Denoise::Oidn };
    let draw = |size: (u32, u32), tiers: &[Tier], rest: bool| {
        let mut service = StudioService::for_image_comparison();
        let mut drawn = Vec::new();
        for (frame, &tier) in tiers.iter().enumerate() {
            let ticks = if matches!(tier, Tier::QualityRefine { .. }) { 0 } else { frame as i64 * FRAME_30 };
            let at = SceneRequest { ticks, width: size.0, height: size.1, ..request() };
            let picture = service.render(&source, at, tier).unwrap();
            if !picture.hardware_rt { return None; }
            if rest { service.release_at_rest(); }
            drawn.push(pixels(&service, &picture));
        }
        Some(drawn)
    };
    let refine = |samples| Tier::QualityRefine { samples };
    for size in [(3200, 1800), (1280, 720)] {
        let tiers = [still, Tier::QualityPlayback, still, still];
        let Some(plain) = draw(size, &tiers, false) else { return };
        assert!(draw(size, &tiers, true).unwrap() == plain, "{size:?}");
        let refined = draw(size, &[refine(8), refine(16)], true).unwrap();
        assert!(refined[1] == draw(size, &[refine(16)], false).unwrap()[0], "{size:?} refined");
    }
}

/// Camera / Viewport switched in play: the first frame of the other view looks
/// like one of a shot that has played for a while, not like a flash of grain.
/// A cut inside the composition is not held up for that.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_view_switched_in_play_shows_no_grain() {
    use pm_studio3d_engine::extract::FinalQuality;
    /// From frame 10 on, another eye: a view of the viewer's own, or a cut.
    struct Viewer { scene: Source, moves: bool, own: bool }
    impl Viewer {
        fn moved(&self, req: &SceneRequest) -> bool { self.moves && req.ticks >= 10 * FRAME_30 }
    }
    impl SceneSource for Viewer {
        fn is_interactive_preview(&self) -> bool { true }
        fn through_shot(&self, req: &SceneRequest) -> bool { !(self.own && self.moved(req)) }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.scene.scene(req)?;
            input.scene.materials[0] = Material::glass(Vec3::splat(1.), 0.35);
            let side = if self.moves && !self.moved(req) { -3. } else { 0. };
            let x = side + req.ticks as f32 / FRAME_30 as f32 * 0.005;
            input.scene.camera = Camera::lens(v3(x, 0., 5.), Vec3::ZERO, 35., 0.);
            Ok(input)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 16, noise_threshold: 0.12, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }
    let play = |moves, own| {
        let source = Viewer { scene: Source::new(), moves, own };
        let mut service = StudioService::for_image_comparison();
        let mut drawn = Vec::new();
        for frame in 0..20 {
            let at = SceneRequest { ticks: frame * FRAME_30, width: 960, height: 540, ..request() };
            let picture = service.render(&source, at, Tier::QualityPlayback).unwrap();
            if !picture.hardware_rt || picture.timings.export_path.is_none() { return None; }
            drawn.push(pixels(&service, &picture));
        }
        Some(drawn)
    };
    let Some(steady) = play(false, false) else { return };
    let off = |drawn: &[Vec<Vec<u8>>], frame: usize| {
        let pairs = drawn[frame].iter().flatten().zip(steady[frame].iter().flatten());
        let (sum, n) = pairs.fold((0., 0.), |(sum, n), (a, b)| (sum + (f64::from(*a) - f64::from(*b)).powi(2), n + 1.));
        f64::sqrt(sum / n)
    };
    let (view, cut) = (play(true, true).unwrap(), play(true, false).unwrap());
    let (view, settled, cut) = (off(&view, 10), off(&view, 19), off(&cut, 10));
    eprintln!("view {view:.3} settled {settled:.3} cut {cut:.3}");
    assert!(view < 1.6 * settled, "{view} against {settled}");
    assert!(view < 0.8 * cut, "{view} against {cut} after a cut");
}

/// Auto may change the size of a playing scene. The first frame at the other
/// size has no history: it looks like one that was drawn at that size all
/// along, not like a flash of grain.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_new_size_in_play_shows_no_grain() {
    use pm_studio3d_engine::extract::FinalQuality;
    struct Viewer(Source);
    impl SceneSource for Viewer {
        fn is_interactive_preview(&self) -> bool { true }
        fn scene(&self, req: &SceneRequest) -> Result<SceneInput, String> {
            let mut input = self.0.scene(req)?;
            input.scene.materials[0] = Material::glass(Vec3::splat(1.), 0.35);
            let x = req.ticks as f32 / FRAME_30 as f32 * 0.005;
            input.scene.camera = Camera::lens(v3(x, 0., 5.), Vec3::ZERO, 35., 0.);
            Ok(input)
        }
        fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
            Ok(Some(FinalQuality {
                sampling: Default::default(),
                min_samples: 4, max_samples: 16, noise_threshold: 0.12, max_bounces: 4,
                caustics: false, denoise: true, half_resolution_guides: true,
                custom: false, high: false,
            }))
        }
    }
    let source = Viewer(Source::new());
    let play = |sizes: &dyn Fn(i64) -> (u32, u32)| {
        let mut service = StudioService::for_image_comparison();
        let mut drawn = Vec::new();
        for frame in 0..20 {
            let (width, height) = sizes(frame);
            let at = SceneRequest { ticks: frame * FRAME_30, width, height, ..request() };
            let picture = service.render(&source, at, Tier::QualityPlayback).unwrap();
            if !picture.hardware_rt || picture.timings.export_path.is_none() { return None; }
            drawn.push(pixels(&service, &picture));
        }
        Some(drawn)
    };
    let (small, large) = ((480, 270), (960, 540));
    for (from, to) in [(small, large), (large, small)] {
        let Some(steady) = play(&|_| to) else { return };
        let changed = play(&|frame| if frame < 10 { from } else { to }).unwrap();
        let off = |frame: usize| {
            let (a, b) = (&changed[frame], &steady[frame]);
            let mut sum = 0.;
            let mut n = 0.;
            for (a, b) in a.iter().flatten().zip(b.iter().flatten()) {
                sum += (f64::from(*a) - f64::from(*b)).powi(2);
                n += 1.;
            }
            (sum / n).sqrt()
        };
        assert!(off(10) < 1.6 * off(19), "{from:?} to {to:?}: {} against {}", off(10), off(19));
    }
}

/// Edited, then given up as soon as its scene has been read.
struct GivenUp {
    source: Source,
    abandon: AtomicU32,
}
impl SceneSource for GivenUp {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let input = self.source.scene(request);
        self.abandon.fetch_add(1, Ordering::SeqCst);
        input
    }
    fn is_interactive_preview(&self) -> bool {
        true
    }
    fn is_cancellable_preview(&self) -> bool {
        true
    }
    fn preview_cancelled(&self, _: &SceneRequest) -> bool {
        self.abandon.load(Ordering::SeqCst) == 2
    }
}
#[test]
fn a_frame_given_up_partway_never_shows_in_the_next_one() {
    let source = GivenUp { source: Source::new(), abandon: AtomicU32::new(0) };
    let mut service = StudioService::default();
    let tier = Tier::Final { samples: 8, salt: 0, denoise: Denoise::None };
    let first = service.render(&source, request(), tier).unwrap();
    let red = pixels(&service, &first);
    // The new colour reaches the GPU, then the frame is dropped.
    source.source.changed.store(1, Ordering::SeqCst);
    assert!(service.render(&source, request(), tier).is_err());
    // Undone: the picture is the first one again.
    source.source.changed.store(0, Ordering::SeqCst);
    source.abandon.store(5, Ordering::SeqCst);
    let undone = service.render(&source, request(), tier).unwrap();
    assert_eq!(red, pixels(&service, &undone));
}

/// A sheet that waves beside a mirror and a glass ball.
struct Waving {
    rest: Source,
    ball: Arc<mesh::Mesh>,
    sheet: Material,
}
impl SceneSource for Waving {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let frame = request.ticks / FRAME_30;
        // From frame 10 it is finer: it no longer fits where it was.
        let n = if frame < 10 { 24u32 } else { 30 };
        let mut sheet = mesh::Mesh::default();
        for y in 0..=n {
            for x in 0..=n {
                let (u, v) = (x as f32 / n as f32, y as f32 / n as f32);
                let wave = (u * 6. + frame as f32 * 0.7).sin() * 0.15;
                sheet.positions.push(v3(u * 2.4 - 1.2, -0.8 + wave, v * 1.6 - 0.8));
                sheet.normals.push(v3(-(u * 6. + frame as f32 * 0.7).cos() * 0.375, 1., 0.).normalize());
                sheet.uvs.push([u, v]);
            }
        }
        for y in 0..n {
            for x in 0..n {
                let a = y * (n + 1) + x;
                sheet.indices.extend([[a, a + n + 1, a + 1], [a + 1, a + n + 1, a + n + 2]]);
            }
        }
        let mut input = self.rest.scene(request)?;
        input.scene.materials = vec![Material::metal(Vec3::splat(0.9), 0.02), Material::glass(Vec3::splat(1.), 0.), self.sheet];
        for (i, instance) in input.instances.iter_mut().enumerate() {
            instance.mesh = self.ball.clone();
            instance.material = i;
        }
        input.instances.push(MeshInstance {
            layer: "sheet".into(),
            mesh: Arc::new(sheet),
            material: 2,
            material_palette: None,
            attributes: None,
            primary_visible: true,
            world: Transform::default(),
        });
        Ok(input)
    }
}
/// What does not move stays on the GPU as it is, and the picture is that of a
/// scene uploaded whole.
#[test]
fn a_waving_sheet_is_written_in_place_and_draws_the_same() {
    let mut lamp = Material::dielectric(Vec3::splat(0.6), 0.5);
    lamp.emission = v3(6., 3., 1.);
    let sheets = [
        Material::dielectric(v3(0.2, 0.4, 0.8), 0.6),
        Material::metal(Vec3::splat(0.9), 0.02),
        Material::glass(Vec3::splat(1.), 0.),
        lamp,
    ];
    for (kind, sheet) in sheets.into_iter().enumerate() {
        let source = Waving { rest: Source::new(), ball: Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 24, 48)), sheet };
        let tier = Tier::Final { samples: 8, salt: 3, denoise: Denoise::None };
        let at = |frame: i64| SceneRequest { ticks: frame * FRAME_30, width: 160, height: 120, ..request() };
        let mut playing = StudioService::for_image_comparison();
        let mut before = None;
        for frame in [0, 1, 2, 3, 10, 11, 3] {
            let uploads = playing.geometry_uploads();
            let built = playing.blas_builds();
            let picture = playing.render(&source, at(frame), tier).unwrap();
            if !picture.hardware_rt { return; }
            let drawn = pixels(&playing, &picture);
            assert_eq!(playing.geometry_uploads(), uploads + 1);
            let whole = [0, 10].contains(&frame) || before == Some(11);
            // Only the sheet's own structure is built again.
            assert!(whole || playing.blas_builds() - built == 1, "sheet {kind} at frame {frame}");
            let mut fresh = StudioService::for_image_comparison();
            let expected = fresh.render(&source, at(frame), tier).unwrap();
            assert!(drawn == pixels(&fresh, &expected), "sheet {kind} at frame {frame}");
            before = Some(frame);
        }
    }
}
/// In play, what a moving mesh leaves in place keeps its history: a wall
/// beside it is as free of grain as one with nothing moving near it.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_waving_sheet_in_play_leaves_the_rest_steady() {
    let source = Waving {
        rest: Source::new(),
        ball: Arc::new(mesh::sphere(Vec3::ZERO, 0.7, 24, 48)),
        sheet: Material::dielectric(v3(0.2, 0.4, 0.8), 0.6),
    };
    let mut service = StudioService::for_image_comparison();
    let mut last: Option<Vec<Vec<u8>>> = None;
    let mut change = 0.;
    for frame in 0..10 {
        let at = SceneRequest { ticks: frame * FRAME_30, width: 640, height: 480, ..request() };
        let picture = service.render(&source, at, Tier::QualityPlayback).unwrap();
        if !picture.hardware_rt { return; }
        let drawn = pixels(&service, &picture);
        if let Some(last) = &last && frame > 6 {
            // The top quarter of the balls, away from the sheet.
            let rows = 640 * 4 * 200;
            let sum: u64 = drawn[0][..rows].iter().zip(&last[0][..rows]).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
            change = f64::max(change, sum as f64 / rows as f64);
        }
        last = Some(drawn);
    }
    assert!(change < 1., "{change}");
}

/// Two balls of several materials, and a third one that comes and goes ahead of
/// them. Its material comes first too, so that theirs are numbered anew.
struct Entering {
    rest: Source,
    ball: Arc<mesh::Mesh>,
    small: Arc<mesh::Mesh>,
}
impl Entering {
    fn new() -> Self {
        let mut ball = mesh::sphere(Vec3::ZERO, 0.7, 24, 48);
        ball.triangle_materials = (0..ball.indices.len()).map(|i| i / 400 % 3).collect();
        Self { rest: Source::new(), ball: Arc::new(ball), small: Arc::new(mesh::sphere(v3(0., -0.9, 0.5), 0.3, 12, 24)) }
    }
}
impl SceneSource for Entering {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let third = [3, 4, 7].contains(&(request.ticks / FRAME_30));
        let mut input = self.rest.scene(request)?;
        input.scene.materials = vec![
            Material::metal(Vec3::splat(0.9), 0.02),
            Material::glass(Vec3::splat(1.), 0.),
            Material::dielectric(v3(0.2, 0.7, 0.3), 0.5),
        ];
        let first = usize::from(third);
        for (i, instance) in input.instances.iter_mut().enumerate() {
            instance.mesh = self.ball.clone();
            if i == 1 {
                // Not one structure twice.
                instance.mesh = Arc::new((*self.ball).clone());
            }
            instance.material = first;
            instance.material_palette = Some(Arc::new(vec![first, first + 1, first + 2]));
        }
        if third {
            input.scene.materials.insert(0, Material::dielectric(v3(0.8, 0.1, 0.1), 0.4));
            input.instances.insert(0, MeshInstance {
                layer: "third".into(),
                mesh: self.small.clone(),
                material: 0,
                material_palette: None,
                attributes: None,
                primary_visible: true,
                world: Transform::default(),
            });
        }
        Ok(input)
    }
}
/// When something enters a shot in play, only that is written. What the GPU
/// then holds is what a whole upload would have put there.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn what_enters_a_shot_in_play_joins_what_is_there() {
    // Only on a device of the caller's own is geometry sent mesh by mesh.
    let Ok(r) = pm_studio3d_engine::gpu::Renderer::new(64, 48) else { return };
    if !r.has_hardware_rt() { return; }
    let service = || StudioService::with_device(r.device().clone(), r.queue().clone(), 160, 120).unwrap();
    let source = Entering::new();
    let at = |frame: i64| SceneRequest { ticks: frame * FRAME_30, width: 160, height: 120, ..request() };
    let still = Tier::Final { samples: 8, salt: 3, denoise: Denoise::None };
    let mut playing = service();
    for (frame, whole) in [(0, true), (3, false), (4, false), (5, false), (7, false), (8, false)] {
        let holds = playing.whole_uploads();
        let shown = playing.render(&source, at(frame), Tier::QualityPlayback).unwrap();
        assert!(shown.hardware_rt);
        assert_eq!(playing.whole_uploads() - holds, u64::from(whole), "frame {frame}");
        let picture = playing.render(&source, at(frame), still).unwrap();
        let drawn = pixels(&playing, &picture);
        let mut fresh = service();
        let expected = fresh.render(&source, at(frame), still).unwrap();
        assert!(drawn == pixels(&fresh, &expected), "frame {frame}");
    }
}

/// Two balls, and a flat white square with a colour of its own: before them, or
/// behind the left one.
struct Lettered {
    rest: Source,
    square: Arc<mesh::Mesh>,
}
impl Lettered {
    fn new(z: f32) -> Self {
        let square = mesh::Mesh {
            positions: vec![v3(-0.53, -0.31, z), v3(0.27, -0.31, z), v3(0.27, 0.33, z), v3(-0.53, 0.33, z)],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        };
        Self { rest: Source::new(), square: Arc::new(square) }
    }
}
impl SceneSource for Lettered {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.rest.scene(request)?;
        let mut flat = Material::dielectric(Vec3::splat(1.), 1.);
        flat.emission = v3(0.1, 0.7, 0.2);
        input.scene.materials.push(flat);
        let mut materials: Vec<_> = input.scene.materials.iter().map(Material::gpu).collect();
        // Two-sided, unlit, and unseen by other surfaces: as a flat title is.
        materials[1].policy[1] = (4 | 8 | 32) as f32;
        input.materials = Some(materials);
        input.instances.push(MeshInstance {
            layer: "title".into(),
            mesh: self.square.clone(),
            material: 1,
            material_palette: None,
            attributes: None,
            primary_visible: true,
            world: Transform::default(),
        });
        Ok(input)
    }
}
/// Flat lettering is drawn over a moving picture at its full size. It lies where
/// a still has it, with edges as sharp, and a still taken after is untouched.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn flat_lettering_in_play_is_that_of_a_still() {
    for z in [1.2, 0.1] {
        let source = Lettered::new(z);
        let at = |frame: i64| SceneRequest { ticks: frame * FRAME_30, width: 640, height: 480, ..request() };
        let still = Tier::Final { samples: 64, salt: 3, denoise: Denoise::None };
        let mut playing = StudioService::for_image_comparison();
        let mut moving = vec![];
        for frame in 0..4 {
            let picture = playing.render(&source, at(frame), Tier::QualityPlayback).unwrap();
            if !picture.hardware_rt { return; }
            moving = pixels(&playing, &picture);
        }
        let picture = playing.render(&source, at(3), still).unwrap();
        let after = pixels(&playing, &picture);
        let mut fresh = StudioService::for_image_comparison();
        let picture = fresh.render(&source, at(3), still).unwrap();
        let alone = pixels(&fresh, &picture);
        assert!(after == alone, "the still after it, at {z}");
        assert_eq!(moving.len(), alone.len());
        // Green is the square. A still takes in a little of what is next to each pixel.
        let green = |p: &[u8]| p[1] > p[0].max(p[2]).saturating_add(20);
        let at = |picture: &[u8], x: usize, y: usize| -> [u8; 4] { picture[(y * 640 + x) * 4..][..4].try_into().unwrap() };
        let (mut inside, mut edge) = (0, 0);
        for (moving, alone) in moving.iter().zip(&alone) {
            for (x, y) in (2..478).flat_map(|y| (2..638).map(move |x| (x, y))) {
                let (m, a) = (at(moving, x, y), at(alone, x, y));
                let around = (0..25).filter(|i| green(&at(alone, x + i % 5 - 2, y + i / 5 - 2))).count();
                match around {
                    25 => {
                        inside += 1;
                        assert!(m.iter().zip(a).all(|(m, a)| m.abs_diff(a) <= 2), "{m:?} for {a:?} at {x} {y}, z {z}");
                    }
                    0 => assert!(!green(&m), "{m:?} for {a:?} at {x} {y}, z {z}"),
                    _ => edge += 1,
                }
            }
        }
        assert!(inside > if z > 1. { 12_000 } else { 2_000 } && edge < inside, "{inside} inside, {edge} at the edge");
    }
}

/// The two balls, seen from a camera that slides by.
struct Passing(Source);
impl SceneSource for Passing {
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut input = self.0.scene(request)?;
        let x = request.ticks as f32 / FRAME_30 as f32 * 0.013;
        input.scene.camera = Camera::lens(v3(x, 0., 5.), v3(x, 0., 0.), 32., 0.);
        Ok(input)
    }
}
/// How much a moving object covers of each pixel at its outline is what a still
/// has there, for each layer on its own, and what it covers has its own colour.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn outlines_in_play_are_those_of_a_still() {
    let source = Passing(Source::new());
    let at = |frame: i64| SceneRequest { ticks: frame * FRAME_30, width: 640, height: 480, ..request() };
    let mut playing = StudioService::for_image_comparison();
    for frame in 0..8 {
        let picture = playing.render(&source, at(frame), Tier::QualityPlayback).unwrap();
        if !picture.hardware_rt { return; }
        if frame < 4 { continue; }
        let moving = pixels(&playing, &picture);
        let mut fresh = StudioService::for_image_comparison();
        let picture = fresh.render(&source, at(frame), Tier::Final { samples: 256, salt: 3, denoise: Denoise::None }).unwrap();
        let still = pixels(&fresh, &picture);
        assert_eq!(moving.len(), still.len());
        let (mut edge, mut off, mut dark) = (0, 0., 0);
        for (moving, still) in moving.iter().zip(&still) {
            for (m, s) in moving.chunks_exact(4).zip(still.chunks_exact(4)) {
                if s[3] == 0 || s[3] == 255 {
                    // A still's own filter reaches a little further than a pixel.
                    assert!(m[3].abs_diff(s[3]) < 90, "{m:?} for {s:?}");
                    continue;
                }
                edge += 1;
                off += f32::from(m[3].abs_diff(s[3]));
                dark += usize::from(m[3] > 128 && m[0] < m[3] / 8);
            }
        }
        let off = off / edge as f32;
        println!("frame {frame}: {edge} at the edge, {off} off, {dark} dark");
        assert!(edge > 1000 && off < 24. && dark == 0, "frame {frame}: {edge} at the edge, {off} off, {dark} dark");
    }
}
