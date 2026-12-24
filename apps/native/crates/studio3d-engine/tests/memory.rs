//! Memory of the paths a project takes through Studio 3D, in a process of its
//! own: Metal counts what it gave out for all of a process. One test guards a
//! ceiling; the other is a manual survey.
//!
//! cargo test --release -p pm-studio3d-engine --features oidn --test memory -- --ignored --nocapture
//! PM_MEMORY=<scene:phase,..>, PM_MEMORY_W=1920, PM_MEMORY_H=1080,
//! PM_MEMORY_OUT=<dir> (raw RGBA of every frame, to compare two builds),
//! PM_MEMORY_REST=1 (rest between pictures, as the app does while paused).
//!
//! Each phase is a fresh service, as each viewer and each export has its own.
mod common;
use pm_studio3d_engine::{
    extract::{
        AuxiliaryLayer, FinalQuality, MeshInstance, SceneInput, SceneRequest, SceneSource, TextureMaps, Transform,
    },
    math::v3,
    mesh::{self, Mesh},
    scene::{Material, Object, Scene, preset, preset_screen},
    service::{Denoise, StudioService, Tier},
};
use std::sync::Arc;

const TPS: i64 = pm_protocol::common::TICKS_PER_SECOND;

#[derive(Clone, Copy, PartialEq)]
enum Phase { Orbit, Play, Paused, Full, Still, Video }

struct Source { scene: Scene, meshes: Vec<Arc<Mesh>>, maps: Option<TextureMaps>, phase: Phase }

impl Source {
    fn new(name: &str, phase: Phase) -> Self {
        let mut scene = preset(if matches!(name, "dense" | "textured") { "hero" } else { name }, "space-gray", 0.).unwrap();
        let (screen, w, h) = preset_screen(name);
        let mut maps = Some(TextureMaps { width: w, height: h, layers: vec![Arc::new(screen)] });
        if name == "dense" {
            // Two million triangles of separate detailed parts.
            let r = (scene.camera.target - scene.camera.position).length() * 0.05;
            for i in 0..16 {
                let at = scene.camera.target + v3((i % 4) as f32 - 1.5, (i / 4) as f32 - 1., 0.) * (2.2 * r);
                scene.materials.push(Material::metal(v3(0.9, 0.5 + 0.02 * i as f32, 0.3), 0.2));
                scene.objects.push(Object { mesh: mesh::sphere(at, r, 250, 250), material: scene.materials.len() - 1 });
            }
        }
        if name == "textured" {
            // Eight 2K maps, as an imported model brings.
            let side = 2048u32;
            let layers = (0..8u32).map(|l| {
                Arc::new((0..side * side).flat_map(|i| {
                    let (x, y) = (i % side, i / side);
                    [(x ^ y) as u8, (x * (l + 1) / 8) as u8, (y / 8) as u8, 255]
                }).collect::<Vec<u8>>())
            }).collect();
            maps = Some(TextureMaps { width: side, height: side, layers });
        }
        let meshes = scene.objects.iter().map(|o| Arc::new(o.mesh.clone())).collect();
        Self { scene, meshes, maps, phase }
    }
}

impl SceneSource for Source {
    fn auxiliary_layers(&self, _: &SceneRequest) -> Result<Vec<AuxiliaryLayer>, String> {
        Ok(vec![AuxiliaryLayer { id: "scene".into(), include_void: true }])
    }
    fn is_interactive_preview(&self) -> bool { matches!(self.phase, Phase::Orbit | Phase::Play) }
    fn is_cancellable_preview(&self) -> bool { !matches!(self.phase, Phase::Still | Phase::Video) }
    fn is_video_sequence(&self) -> bool { self.phase == Phase::Video }
    fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
        Ok(Some(FinalQuality {
            sampling: pm_studio3d_engine::sampling::SamplingPolicy::PRODUCTION,
            min_samples: 8,
            max_samples: 128,
            noise_threshold: 0.12,
            max_bounces: 8,
            caustics: true,
            denoise: true,
            fast_denoise: false,
            half_resolution_guides: true,
            custom: false,
        }))
    }
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut scene = self.scene.clone();
        let angle = ((request.ticks * 30 / TPS) as f32 * 0.5).to_radians();
        let c = scene.camera;
        scene.camera.position = c.target + (c.position - c.target).rotate_y(angle);
        let instances = std::mem::take(&mut scene.objects).iter().zip(&self.meshes).map(|(o, mesh)| MeshInstance {
            layer: "scene".into(),
            mesh: mesh.clone(),
            material: o.material,
            material_palette: None,
            attributes: None,
            primary_visible: true,
            world: Transform::default(),
        }).collect();
        Ok(SceneInput { scene, instances, materials: None, maps: self.maps.clone(), view: Default::default() })
    }
}

fn var(name: &str) -> Option<String> { std::env::var(name).ok().filter(|v| !v.is_empty()) }

/// Tells an injected allocation probe that a phase is over.
fn mark(name: &str) {
    unsafe extern "C" { fn dlsym(handle: *mut std::ffi::c_void, name: *const std::ffi::c_char) -> *mut std::ffi::c_void; }
    let name = std::ffi::CString::new(name).unwrap();
    // SAFETY: RTLD_DEFAULT is -2 on macOS. The symbol, when present, takes one C string.
    unsafe {
        let probe = dlsym(-2isize as *mut _, c"memprobe_mark".as_ptr());
        if !probe.is_null() {
            std::mem::transmute::<*mut std::ffi::c_void, extern "C" fn(*const std::ffi::c_char)>(probe)(name.as_ptr());
        }
    }
}

#[test]
#[ignore = "manual memory survey"]
fn memory_survey() {
    let size = |name, or| var(name).and_then(|v| v.parse().ok()).unwrap_or(or);
    let (width, height) = (size("PM_MEMORY_W", 1920), size("PM_MEMORY_H", 1080));
    let runs = var("PM_MEMORY").unwrap_or_else(|| "hero:orbit".into());
    for run in runs.split(',') {
        let (name, phase_name) = run.split_once(':').expect("scene:phase");
        let phase = match phase_name {
            "orbit" => Phase::Orbit, "play" => Phase::Play, "paused" => Phase::Paused,
            "full" => Phase::Full, "still" => Phase::Still, "video" => Phase::Video,
            other => panic!("unknown phase {other}"),
        };
        let source = Source::new(name, phase);
        let mut service = StudioService::for_image_comparison();
        let (tier, frames) = match phase {
            Phase::Orbit => (Tier::QualityLive, 12),
            Phase::Play => (Tier::QualityPlayback, 80),
            Phase::Paused => (Tier::Final { samples: 128, salt: 0, denoise: Denoise::Guided }, 2),
            Phase::Full | Phase::Still => (Tier::Final { samples: 128, salt: 0, denoise: Denoise::Oidn }, 2),
            Phase::Video => (Tier::Final { samples: 128, salt: 0, denoise: Denoise::Oidn }, 6),
        };
        mark(&format!("{run} setup"));
        let mut times = Vec::new();
        for frame in 0..frames {
            let request = SceneRequest {
                composition: "memory".into(), revision: 1, ticks: frame * TPS / 30, width, height, still: None,
            };
            let start = std::time::Instant::now();
            let rendered = service.render_bottom_up_combined(&source, request, tier, &["scene"]).unwrap();
            let (device, queue) = (service.device().unwrap(), service.queue().unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            times.push(start.elapsed().as_secs_f64() * 1000.);
            if let Some(dir) = var("PM_MEMORY_OUT") && (frame < 6 || frame == frames - 1) {
                std::fs::create_dir_all(&dir).unwrap();
                let pixels = common::read(device, queue, &rendered.layers[0].texture);
                std::fs::write(format!("{dir}/{name}-{phase_name}-{width}x{height}-{frame:02}.rgba"), pixels).unwrap();
            }
            // The app rests after every paused picture.
            if var("PM_MEMORY_REST").is_some() && frame + 1 < frames { service.release_at_rest(); }
        }
        mark(run);
        let held = service.allocated_gpu_bytes().unwrap_or(0) as f64 / f64::from(1 << 20);
        let mut steady = times[1..].to_vec();
        steady.sort_by(f64::total_cmp);
        println!("MEMORY {run:<18} {width}x{height} held_mib={held:.1} first_ms={:.1} median_ms={:.1}", times[0], steady[steady.len() / 2]);
        service.release_at_rest();
        service.device().unwrap().poll(wgpu::PollType::wait_indefinitely()).unwrap();
        mark(&format!("{run} rest"));
        drop(service);
    }
}

/// Finished pictures once held 1.4 GB at this size, drawn and at rest.
#[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
#[test]
fn finished_pictures_and_what_they_leave_stay_small() {
    let (width, height) = (1280, 720);
    for (phase, denoise) in [(Phase::Video, Denoise::Oidn), (Phase::Paused, Denoise::Guided)] {
        let source = Source::new("hero", phase);
        let mut service = StudioService::for_image_comparison();
        let held = |service: &StudioService| service.allocated_gpu_bytes().unwrap() >> 20;
        for frame in 0..2 {
            let request = SceneRequest {
                composition: "memory".into(), revision: 1, ticks: frame * TPS / 30, width, height, still: None,
            };
            let tier = Tier::Final { samples: 128, salt: 0, denoise };
            let rendered = service.render_bottom_up_combined(&source, request, tier, &["scene"]).unwrap();
            if !rendered.hardware_rt { return; }
        }
        let wait = |service: &StudioService| { service.device().unwrap().poll(wgpu::PollType::wait_indefinitely()).unwrap(); };
        wait(&service);
        let drawn = held(&service);
        service.release_at_rest();
        wait(&service);
        let rest = held(&service);
        assert!(drawn < 480, "{drawn} MiB drawn");
        assert!(rest < 80, "{rest} MiB at rest");
    }
}
