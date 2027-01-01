//! Manual measurement harness: exports a short frame range of a locally
//! supplied, read-only project through the video-export path and writes the
//! decoded frames as PNGs, so temporal noise can be compared between builds.
//!
//! PM_NOISE_PROJECT=<file.pmv> PM_NOISE_OUT=<dir> PM_NOISE_FIRST=<frame>
//! PM_NOISE_FRAMES=<n> PM_NOISE_FPS=<fps> [PM_NOISE_QUALITY=<preset>]
//! [PM_NOISE_W=960 PM_NOISE_H=540] [PM_NOISE_PNG=1: lossless frames]
//! [PM_NOISE_TRIM=1: leave out layers that are not on during the range, e.g.
//! those whose extension effects this harness has no definitions for]
//! [PM_NOISE_BLUR=1: every 3D layer has motion blur]

use pm_export::render::{
    ExportJob, MediaPaths, Unrestricted, plan_export_for, run_export_into, sink_for,
};
use pm_export::settings::Overwrite;
use pm_engine_service::studio;
use pm_kernel::project_io::open_project;
use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
use pm_protocol::priority::{AlphaOutput, ExportFormat, ExportSettings, QualityTier};
use pm_render::Renderer;
use pm_render::text::host::RenderFonts;
use pm_text::host::{FontBroker, FontService, serve};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn main() {
    let Some(project) = var("PM_NOISE_PROJECT") else {
        println!("ignored: supply PM_NOISE_PROJECT and PM_NOISE_OUT");
        return;
    };
    let output = PathBuf::from(var("PM_NOISE_OUT").expect("PM_NOISE_OUT"));
    let mut service = FontService::new().unwrap();
    let broker = FontBroker::new();
    broker.set_wake(Arc::new(|| {}));
    broker.set_generation(service.generation());
    let fonts = RenderFonts::new(broker.clone());
    let run = std::thread::spawn(move || export(Path::new(&project), &output, fonts));
    while !run.is_finished() {
        pm_text::system_fonts::pump();
        serve(&mut service, broker.take_asks());
        std::thread::sleep(Duration::from_millis(1));
    }
    run.join().unwrap();
    println!("test result: ok. 1 passed; 0 failed; 0 ignored");
}

fn export(project_path: &Path, output: &Path, fonts: RenderFonts) {
    let parse = |name: &str, default: i64| var(name).map_or(default, |v| v.parse().unwrap());
    let first = parse("PM_NOISE_FIRST", 0);
    let frames = parse("PM_NOISE_FRAMES", 8);
    let fps = parse("PM_NOISE_FPS", 30);
    let size = Size::new(parse("PM_NOISE_W", 960) as u32, parse("PM_NOISE_H", 540) as u32);
    std::fs::create_dir_all(output).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let project = open_project(project_path, Default::default()).unwrap();
    let comp = var("PM_NOISE_COMP").unwrap_or_else(|| project.open_comp.clone().unwrap());
    let mut document = project.document;
    let (trim, blur) = (var("PM_NOISE_TRIM").is_some(), var("PM_NOISE_BLUR").is_some());
    if trim || blur {
        let from = first as f64 / fps as f64;
        let to = (first + frames) as f64 / fps as f64;
        let text = pm_model::json::to_canonical_string(&document.to_value().unwrap());
        let mut root: serde_json::Value = serde_json::from_str(&text).unwrap();
        let on = |layer: &serde_json::Value| {
            let start = layer["from"].as_f64().unwrap_or(0.);
            start < to && start + layer["dur"].as_f64().unwrap_or(f64::MAX) > from
        };
        let layers = root["comps"][&comp]["layers"].as_array_mut().unwrap();
        if trim {
            layers.retain(on);
        }
        if blur {
            for layer in layers {
                if layer.to_string().contains("\"definition\":\"powermove.3d.") {
                    layer["mblur"] = true.into();
                }
            }
        }
        document = pm_model::Document::new(Some(pm_model::json::parse(&root.to_string()).unwrap()), 1);
    }
    let doc = Arc::new(document);
    let assets = pm_eval::node::member(doc.root(), "assets");
    let mut media = MediaPaths::default();
    for (index, entry) in project.file.media.iter().enumerate() {
        let id = entry.id.to_string_lossy();
        let asset = pm_eval::node::member(assets, &id);
        let name = pm_eval::node::string(pm_eval::node::member(asset, "name"))
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        let mut path = scratch.path().join(index.to_string());
        if let Some(extension) = Path::new(&name).extension() {
            path.set_extension(extension);
        }
        entry.copy_to(&path).unwrap();
        media.insert(id, path);
    }
    let media = Arc::new(media);
    let at = |index: i64| Ticks::new(index * (TICKS_PER_SECOND / fps)).unwrap();
    let lossless = var("PM_NOISE_PNG").is_some();
    let settings = ExportSettings {
        format: if lossless { ExportFormat::PngSequence { sixteen_bit: false } } else { ExportFormat::H264 },
        alpha: AlphaOutput::None,
        quality: QualityTier::High,
        size,
        frame_rate: FrameRate::new(fps as u32, 1),
        range: TickRange { start: at(first), end: at(first + frames) },
        audio: false,
        audio_index_playhead: None,
        motion_blur: true,
        color: if lossless {
            OutputColor::SrgbImage
        } else {
            OutputColor::Rec709QuickTime { candidate: QuickTimeTag::Cicp1_13_1 }
        },
        precision: Precision::Float16,
        dither: false,
        draft_from_proxies: false,
        delivery: Default::default(),
    };
    let destination = if lossless { output.join("frames") } else { output.join("export.mp4") };
    let mut renderer = Renderer::headless().unwrap();
    #[cfg(not(target_os = "macos"))]
    renderer.set_draws_3d(var("PM_FRAMES_3D").as_deref() == Some("1"));
    renderer.set_document_effects(&doc, &[]).unwrap();
    fonts.sync(&mut renderer, &mut None);
    let quality = var("PM_NOISE_QUALITY")
        .map(|q| serde_json::from_str(&q).unwrap_or(serde_json::Value::String(q)));
    let schedule = pm_export::schedule::FrameSchedule::new(
        at(first).get(), at(first + frames).get(), pm_time::Rate::new(fps, 1).unwrap(),
    )
    .unwrap();
    studio::attach_frames(
        &mut renderer, doc.clone(), &media, &comp, quality, 1., Some((&fonts).into()), frames > 1,
        (frames > 1).then_some(schedule),
    )
    .unwrap();
    let job = ExportJob {
        document: doc.clone(),
        composition: comp.clone(),
        settings,
        media: media.clone(),
        destination: destination.clone(),
        overwrite: Overwrite::Replace,
        mode: Some(0o600),
        seed: 1,
    };
    let started = Instant::now();
    let plan = plan_export_for(&job, &renderer).unwrap();
    let sink = sink_for(&plan).unwrap();
    run_export_into(
        &mut renderer, &job, plan, sink, &Unrestricted, &AtomicBool::new(false), &mut |_| {},
    )
    .unwrap();
    let elapsed = started.elapsed().as_secs_f64();
    println!("NOISE_EXPORT frames={frames} wall_s={elapsed:.3} per_frame_ms={:.1}", elapsed * 1000. / frames as f64);
    if lossless {
        return;
    }
    let status = Command::new("ffmpeg")
        .env_remove("DYLD_LIBRARY_PATH")
        .args(["-v", "error", "-y", "-i"])
        .arg(&destination)
        .arg(output.join("f%03d.png"))
        .status()
        .unwrap();
    assert!(status.success());
}
