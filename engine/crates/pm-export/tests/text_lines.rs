//! A whole export's text laid out on this Mac and exported by a renderer
//! whose only text service is what was sent (`docs/engine/text-lines.md`):
//! the encoder is handed the same frames, to the bit. Runs without the
//! harness (the CoreText font registry needs the main thread).
//!
//! `PM_LINES_EVERY=<n>` compares every n-th frame of the private corpus's
//! real projects (default 40); every frame's questions are asked regardless.

#[cfg(target_os = "macos")]
mod support;

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    use pm_export::pipeline::test_sinks::MemorySink;
    use pm_export::render::*;
    use pm_export::{EncoderInput, Overwrite};
    use pm_protocol::color::{OutputColor, Precision, QuickTimeTag};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{AlphaOutput, ExportFormat, ExportSettings, QualityTier};
    use pm_render::Renderer;
    use pm_render::text::TextFonts;
    use pm_render::text::lines::{SentFonts, Tape};
    use serde_json::json;

    use crate::support::doc::*;

    fn fonts() -> Box<dyn TextFonts> {
        use pm_render::text::served::{FixedSeeds, ServedFonts};
        let server = Arc::new(pm_text::served::DirectServer::new(
            pm_text::registry::CoreTextRegistry::new(),
            |r| r.generation(),
        ));
        Box::new(ServedFonts::new(server, Arc::new(FixedSeeds(vec![]))))
    }

    fn renderer() -> Renderer {
        let mut renderer = Renderer::headless().expect("a Metal device");
        renderer
            .set_definitions(&pm_render::all_builtin_definitions())
            .expect("built-in definitions");
        renderer
    }

    fn job(
        document: pm_model::Document,
        composition: &str,
        media: MediaPaths,
        size: (u32, u32),
        (start, end): (f64, f64),
    ) -> ExportJob {
        let at = |s: f64| Ticks::new((s * TICKS_PER_SECOND as f64).round() as i64).unwrap();
        ExportJob {
            document: Arc::new(document),
            composition: composition.into(),
            settings: ExportSettings {
                format: ExportFormat::H264,
                alpha: AlphaOutput::None,
                quality: QualityTier::Max,
                size: Size::new(size.0, size.1),
                frame_rate: FrameRate::new(30, 1),
                range: TickRange {
                    start: at(start),
                    end: at(end),
                },
                audio: false,
                audio_index_playhead: None,
                motion_blur: true,
                color: OutputColor::Rec709QuickTime {
                    candidate: QuickTimeTag::Cicp1_13_1,
                },
                precision: Precision::Float32,
                dither: false,
                draft_from_proxies: false,
                delivery: Default::default(),
            },
            media: Arc::new(media),
            destination: PathBuf::from("/unused.mp4"),
            overwrite: Overwrite::Fail,
            mode: None,
            seed: 3,
        }
    }

    fn export(renderer: &mut Renderer, job: &ExportJob) -> Result<Vec<EncoderInput>, JobError> {
        let plan = plan_export_for(job, renderer)?;
        let out = run_export_into(
            renderer,
            job,
            plan,
            MemorySink::default(),
            &Unrestricted,
            &AtomicBool::new(false),
            &mut |_| {},
        )?;
        Ok(out.frames)
    }

    fn lay_out(renderer: &mut Renderer, job: &ExportJob) -> Vec<u8> {
        let tape = Tape::default();
        renderer.set_text_fonts(Some(Box::new(tape.record(fonts()))));
        let plan = plan_export_for(job, renderer).unwrap();
        lay_out_text(renderer, &tape, job, &plan, &AtomicBool::new(false)).unwrap()
    }

    fn sent(bytes: &[u8]) -> Option<Box<dyn TextFonts>> {
        Some(Box::new(SentFonts::open(bytes).unwrap()))
    }

    /// A clip whose own chroma an export keeps while nothing touches it.
    fn footage(renderer: &mut Renderer, path: &Path, dur: f64) {
        let d = json!({ "color": "#E83A5E", "w": 90, "h": 60 });
        let mut mover = layer("mover", "solid", d, 40.0, 60.0, dur);
        let moves = keys(json!(40), &[(0.0, json!(40)), (dur, json!(260))]);
        set(&mut mover, "position.x", moves);
        let doc = project(320, 180, dur, solid_fill("#208060"), vec![mover]);
        let media = MediaPaths::default();
        let mut job = job(load(&doc), "Ptest-root", media, (320, 180), (0.0, dur));
        job.destination = path.to_path_buf();
        let cancel = AtomicBool::new(false);
        run_export(renderer, &job, &Unrestricted, &cancel, &mut |_| {}).unwrap();
    }

    /// Footage, then text over it from 0.7 s: an export of 0.2 to 0.6 s draws
    /// no text but looks ahead at it to choose its chroma.
    fn footage_and_text() {
        let dur = 1.0;
        let mut title = layer(
            "title",
            "text",
            json!({ "text": "Later", "font": "Helvetica Neue", "size": 60, "color": "#FFFFFF" }),
            160.0,
            90.0,
            0.3,
        );
        title["from"] = json!(0.7);
        title["mblur"] = json!(true);
        let moves = keys(json!(40), &[(0.0, json!(40)), (0.3, json!(260))]);
        set(&mut title, "position.x", moves);
        let clip = layer(
            "clip",
            "video",
            json!({ "asset": "v", "fit": "stretch", "w": 320, "h": 180, "trim": 0, "speed": 1 }),
            160.0,
            90.0,
            dur,
        );
        let mut doc = project(320, 180, dur, solid_fill("#000000"), vec![title, clip]);
        asset(&mut doc, "v", "video", "mp4", 320, 180, dur);
        let (mut mac, mut other) = (renderer(), renderer());
        let path = std::env::temp_dir().join(format!("pm-text-lines-{}.mp4", std::process::id()));
        footage(&mut mac, &path, dur);
        let mut media = MediaPaths::default();
        media.insert("v", path.clone());
        for range in [(0.2, 0.6), (0.0, dur)] {
            let job = job(load(&doc), "Ptest-root", media.clone(), (320, 180), range);
            let text = lay_out(&mut mac, &job);
            mac.set_text_fonts(Some(fonts()));
            let expected = export(&mut mac, &job).unwrap();
            other.set_text_fonts(sent(&text));
            let got = export(&mut other, &job).unwrap();
            assert!(expected == got, "{range:?}: other frames");
            println!(
                "footage and text {range:?}: {} frames, {} bytes sent",
                got.len(),
                text.len()
            );
            // Nothing was laid out: the first text asked for stops the export,
            // drawn or only looked at.
            other.set_text_fonts(sent(&pm_text::render::lines::TextLines::new().to_bytes()));
            let why = export(&mut other, &job).err().expect("no text was sent");
            assert!(why.to_string().contains("“Later”"), "{range:?}: {why}");
        }
        std::fs::remove_file(path).unwrap();
    }

    /// The private corpus's real projects, whole.
    fn real_projects() {
        let Some(root) = std::env::var_os("PM_ENGINE_CORPUS_ROOT").map(PathBuf::from) else {
            return println!("NOT RUN real projects: no private corpus");
        };
        let every = std::env::var("PM_LINES_EVERY").map_or(40, |n| n.parse().unwrap());
        let mut captures: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("v1-"))
            .collect();
        captures.sort();
        let real = captures.pop().expect("a v1 capture").join("real");
        for project in std::fs::read_dir(real).unwrap() {
            let loaded = project.unwrap().path().join("loaded.json");
            let doc: serde_json::Value =
                serde_json::from_slice(&std::fs::read(loaded).unwrap()).unwrap();
            let (w, h) = (doc["w"].as_u64().unwrap(), doc["h"].as_u64().unwrap());
            let dur = doc["dur"].as_f64().unwrap();
            let composition = doc["compId"].as_str().unwrap();
            let size = (w as u32, h as u32);
            let job = job(
                load(&doc),
                composition,
                MediaPaths::default(),
                size,
                (0.0, dur),
            );
            let (mut mac, mut other) = (renderer(), renderer());
            let started = Instant::now();
            let text = lay_out(&mut mac, &job);
            let plan = plan_export_for(&job, &mac).unwrap();
            println!(
                "a real project: {} frames laid out in {:.1} s, {} bytes sent",
                plan.timeline.frames,
                started.elapsed().as_secs_f64(),
                text.len()
            );
            mac.set_text_fonts(Some(fonts()));
            other.set_text_fonts(sent(&text));
            let mut compared = 0;
            for n in 0..plan.timeline.frames {
                let time = plan.timeline.tick(n);
                let (_, failures) = other
                    .planned(
                        &plan.document,
                        composition,
                        time,
                        &plan.request,
                        &*job.media,
                    )
                    .unwrap();
                assert!(failures.is_empty(), "frame {n}: {failures:?}");
                if n % every != 0 {
                    continue;
                }
                let draw = |renderer: &mut Renderer| {
                    let gate = &Unrestricted;
                    let cancel = &AtomicBool::new(false);
                    let (doc, request) = (&*plan.document, &plan.request);
                    let media = &job.media;
                    render_frame(
                        renderer,
                        doc,
                        composition,
                        time,
                        request,
                        media,
                        gate,
                        3,
                        cancel,
                    )
                    .unwrap()
                    .rgba
                };
                assert!(draw(&mut mac) == draw(&mut other), "frame {n} differs");
                compared += 1;
            }
            assert_eq!(other.unanswered_text(), Vec::<String>::new());
            println!("    every question answered, {compared} frames drawn the same");
        }
    }

    pub fn main() {
        footage_and_text();
        real_projects();
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    mac::main();
}
