//! Packs projects on a Mac and draws them there, for `compare`:
//!
//! ```text
//! pack <capture> <root>
//! pack <project.pmv> <root> [--definitions <file>] [--movie | --hevc] [--planes] [--export] <seconds>...
//! pack --check <project.pmv> <root> [--definitions <file>]
//! ```
//!
//! Each project becomes `<root>/sent/<name>/` (`docs/engine/sent-folder.md`),
//! with the times to draw in `<name>.times` beside it, each the start of one
//! of the export's frames. The project itself, with this Mac's fonts, shaders
//! and files, is drawn at them into `<root>/mac/<name>/`.
//!
//! `--definitions` is a `DefinitionSetSnapshot` of the extensions it uses.
//! `--movie` packs an H.264 movie with sound instead of pictures, `--hevc`
//! one in HEVC with 10 bits. `--export` makes the movie here too, as the app
//! does, at `<root>/mac/<name>.mp4`, and says how long packing and that took.
//! `--planes` writes what the Mac's encoder would be given for it: every
//! frame's planes to `<root>/mac/<name>.yuv`, one after another, and the mix
//! to `<name>.f32`. `--check` only says what keeps the project on the Mac.

#[cfg(target_os = "macos")]
#[path = "../../pm-cli/src/corpus.rs"]
#[allow(dead_code)]
mod corpus;
#[cfg(target_os = "macos")]
#[path = "../../pm-cli/src/fonts.rs"]
#[allow(dead_code)]
mod fonts;

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    mac::run()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("a project is packed on a Mac");
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    use pm_export::convert::PlaneData;
    use pm_export::render::{
        Unrestricted, composition_size, plan_export_for, run_export_into, sink_for,
    };
    use pm_export::{EncoderInput, Error, Overwrite, Sink};
    use pm_frames::contract::Solid;
    use pm_frames::pack::{Export, Locked, Mac};
    use pm_frames::{Frames, save};
    use pm_model::{Document, Value};
    use pm_protocol::color::OutputColor;
    use pm_protocol::common::{FrameRate, Size, TickRange, Ticks};
    use pm_protocol::definitions::{DefinitionOrigin, DefinitionSetSnapshot, DefinitionSnapshot};
    use pm_protocol::priority::{
        AlphaOutput, Container, DeliveryOptions, ExportFormat, ExportSettings, QualityTier,
    };
    use pm_render::Renderer;
    use pm_studio_scene::Fonts;

    use super::{corpus, fonts};

    type Result<T, E = String> = std::result::Result<T, E>;

    /// A project to pack.
    struct Project {
        name: String,
        document: Document,
        composition: String,
        media: BTreeMap<String, PathBuf>,
        times: Vec<f64>,
    }

    #[derive(Default)]
    struct Options {
        definitions: Vec<DefinitionSnapshot>,
        movie: Option<ExportFormat>,
        planes: bool,
        export: bool,
        check: bool,
    }

    pub fn run() -> Result<()> {
        let mut args = std::env::args().skip(1);
        let (mut options, mut rest) = (Options::default(), vec![]);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--check" => options.check = true,
                "--movie" => options.movie = Some(ExportFormat::H264),
                "--hevc" => {
                    options.movie =
                        Some(ExportFormat::Hevc { ten_bit: true, container: Container::Mp4 });
                }
                "--planes" => options.planes = true,
                "--export" => options.export = true,
                "--definitions" => {
                    let file = args.next().ok_or("--definitions <file>")?;
                    let bytes = std::fs::read(&file).map_err(|e| format!("{file}: {e}"))?;
                    let set: DefinitionSetSnapshot =
                        serde_json::from_slice(&bytes).map_err(|e| format!("{file}: {e}"))?;
                    let own = |d: &DefinitionSnapshot| d.origin != DefinitionOrigin::BuiltIn;
                    options.definitions = set.definitions.into_iter().filter(own).collect();
                }
                _ => rest.push(arg),
            }
        }
        let [from, root, times @ ..] = rest.as_slice() else {
            return Err("pack <capture | project.pmv> <root> [seconds]...".into());
        };
        let (from, root) = (Path::new(from), Path::new(root));
        let mut stopped = 0;
        let projects = if from.is_dir() { capture(from)? } else { vec![file(from, root, times)?] };
        for project in projects {
            if let Err(why) = pack(&project, root, &options) {
                stopped += 1;
                println!("{}: {why}", project.name);
            }
        }
        if stopped > 0 { Err(format!("{stopped} not packed")) } else { Ok(()) }
    }

    fn pack(project: &Project, root: &Path, options: &Options) -> Result<()> {
        let settings = settings(project, options.movie)?;
        let mut locked = Locked::new(Export {
            document: &project.document,
            composition: project.composition.clone(),
            settings,
            solid: Solid::default(),
            definitions: options.definitions.clone(),
            media: &project.media,
            without_offline: true,
        })
        .map_err(|e| e.to_string())?;
        let folder = root.join("sent").join(&project.name);
        let cancel = AtomicBool::new(false);
        let mac = Mac {
            fonts: Fonts::new(|| {
                fonts::registry_fonts(fonts::DEFAULT_UI_SCALE).expect("the fonts start")
            }),
            layers: None,
            cancel: &cancel,
        };
        let failed = |e: pm_frames::Stop| e.to_string();
        if options.check {
            for refusal in locked.refusals(&folder, &mac).map_err(failed)? {
                println!("{refusal:?}");
            }
            return Ok(());
        }
        let started = Instant::now();
        let packed = locked.pack(&folder, &mac).map_err(failed)?;
        packed.complete(&cancel).map_err(failed)?;
        let took = started.elapsed().as_secs_f64();
        let rate = match options.movie {
            Some(_) => rate(project).map(|rate| f64::from(rate.num) / f64::from(rate.den))?,
            None => 30.,
        };
        let mut times: Vec<_> =
            project.times.iter().map(|t| ((t * rate).round() / rate).to_string()).collect();
        times.dedup();
        std::fs::write(folder.with_extension("times"), times.join(" "))
            .map_err(|e| e.to_string())?;

        let mut job = locked.job().map_err(failed)?;
        // The project as it is, with all that isn't sent.
        job.document = Arc::new(project.document.clone());
        let renderer = || -> Result<_> {
            let gpu = pm_gpu::Gpu::new("mac").map_err(|e| e.to_string())?;
            let mut renderer = Renderer::new(gpu.device, gpu.queue);
            renderer.set_text_fonts(Some(mac.fonts.make()));
            renderer.set_document_effects(&job.document, &options.definitions)?;
            let Solid { quality, scale } = Solid::default();
            let sequence = pm_studio_scene::is_sequence(&job.settings);
            pm_studio_scene::attach_frames(
                &mut renderer,
                job.document.clone(),
                &job.media,
                &job.composition,
                quality,
                scale,
                Some(mac.fonts.clone()),
                sequence,
                pm_studio_scene::frames(&job.settings),
            )?;
            Ok(renderer)
        };
        if options.planes {
            let mut renderer = renderer()?;
            let plan = plan_export_for(&job, &renderer).map_err(|e| e.to_string())?;
            let planes = Planes::create(&root.join("mac"), &project.name)?;
            run_export_into(&mut renderer, &job, plan, planes, &Unrestricted, &cancel, &mut |_| {})
                .map_err(|e| e.to_string())?;
        }
        if options.export {
            println!("packed {took:.3}");
            job.destination = root.join("mac").join(format!("{}.mp4", project.name));
            job.overwrite = Overwrite::Replace;
            std::fs::create_dir_all(root.join("mac")).map_err(|e| e.to_string())?;
            let started = Instant::now();
            let mut renderer = renderer()?;
            let plan = plan_export_for(&job, &renderer).map_err(|e| e.to_string())?;
            let sink = sink_for(&plan).map_err(|e| e.to_string())?;
            run_export_into(&mut renderer, &job, plan, sink, &Unrestricted, &cancel, &mut |_| {})
                .map_err(|e| e.to_string())?;
            println!("exported {:.3}", started.elapsed().as_secs_f64());
        }
        let mut frames = Frames::new(job.clone(), renderer()?).map_err(failed)?;
        for time in &times {
            let frame = frames.draw(time.parse().expect("a number")).map_err(failed)?;
            save(&frame, &root.join("mac").join(&project.name), time, true).map_err(failed)?;
        }
        println!("{}: {} frames", project.name, times.len());
        Ok(())
    }

    /// What an encoder is given, into files.
    struct Planes {
        frames: BufWriter<File>,
        sound: BufWriter<File>,
    }

    impl Planes {
        fn create(dir: &Path, name: &str) -> Result<Planes> {
            let file = |ending: &str| {
                let path = dir.join(format!("{name}.{ending}"));
                let file = File::create(&path).map_err(|e| format!("{}: {e}", path.display()));
                Ok::<_, String>(BufWriter::new(file?))
            };
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            Ok(Planes {
                frames: file("yuv")?,
                sound: file("f32")?,
            })
        }
    }

    fn put(out: &mut impl Write, bytes: &[u8]) -> Result<(), Error> {
        out.write_all(bytes).map_err(|e| Error::Io(e.to_string()))
    }

    impl Sink for Planes {
        type Output = ();

        fn video(&mut self, _: u64, input: &EncoderInput) -> Result<(), Error> {
            input.planes.iter().try_for_each(|plane| match &plane.data {
                PlaneData::U8(v) => put(&mut self.frames, v),
                PlaneData::U16(v) => {
                    let bytes: Vec<u8> = v.iter().flat_map(|s| s.to_le_bytes()).collect();
                    put(&mut self.frames, &bytes)
                }
            })
        }

        fn audio(&mut self, mix: &[f32]) -> Result<(), Error> {
            let bytes: Vec<u8> = mix.iter().flat_map(|s| s.to_le_bytes()).collect();
            put(&mut self.sound, &bytes)
        }

        fn finish(mut self) -> Result<(), Error> {
            let flushed = self.frames.flush().and_then(|()| self.sound.flush());
            flushed.map_err(|e| Error::Io(e.to_string()))
        }
    }

    fn rate(project: &Project) -> Result<FrameRate> {
        let comp = pm_eval::Comp::resolve(&project.document, &project.composition)
            .map_err(|_| "no composition")?;
        let fps = pm_eval::node::to_number(comp.member("fps"));
        let whole = fps.round();
        // 29.97 and its like are 30000/1001.
        Ok(if (fps - whole).abs() < 1e-6 {
            FrameRate::new(whole as u32, 1)
        } else {
            FrameRate::new(whole as u32 * 1000, 1001)
        })
    }

    /// An opaque export of the whole composition at its own size and depth.
    fn settings(project: &Project, movie: Option<ExportFormat>) -> Result<ExportSettings> {
        let (document, composition) = (&project.document, &project.composition);
        let (width, height) =
            composition_size(document, composition).map_err(|e| e.to_string())?;
        let comp = pm_eval::Comp::resolve(document, composition).map_err(|_| "no composition")?;
        let end = pm_time::ticks_from_seconds(comp.duration())
            .ok()
            .and_then(|t| Ticks::new(t).ok())
            .ok_or("the composition has no length")?;
        let root = document.root().ok_or("the project is empty")?;
        let still = ExportSettings {
            format: ExportFormat::PngSequence { sixteen_bit: false },
            alpha: AlphaOutput::None,
            quality: QualityTier::High,
            size: Size::new(width, height),
            frame_rate: FrameRate::new(30, 1),
            range: TickRange { start: Ticks::ZERO, end },
            audio: false,
            audio_index_playhead: None,
            motion_blur: true,
            color: OutputColor::SrgbImage,
            precision: pm_render::composite::project_color(root)?.precision,
            dither: false,
            draft_from_proxies: false,
            delivery: DeliveryOptions::default(),
        };
        Ok(match movie {
            Some(format) => ExportSettings {
                format,
                size: Size::new(width & !1, height & !1),
                frame_rate: rate(project)?,
                audio: true,
                color: OutputColor::Rec709Broadcast,
                dither: true,
                ..still
            },
            None => still,
        })
    }

    fn capture(capture: &Path) -> Result<Vec<Project>> {
        let mut dirs = corpus::projects(capture);
        dirs.extend(corpus::real_projects(capture));
        let load = |dir: PathBuf| {
            let project = corpus::load_project(capture, &dir)?;
            if !project.missing_media.is_empty() {
                eprintln!("{}: missing {}", project.name, project.missing_media.join(", "));
            }
            Ok(Project {
                name: project.name.replace('/', "-"),
                document: project.document,
                composition: project.composition,
                media: project.media.paths,
                times: project.samples.iter().map(|s| s.time).collect(),
            })
        };
        dirs.into_iter().map(load).collect()
    }

    /// A project file, or the project alone as JSON. What is packed inside it
    /// is unpacked beside the folders.
    fn file(file: &Path, root: &Path, times: &[String]) -> Result<Project> {
        let failed = |e: String| format!("{}: {e}", file.display());
        let bytes = std::fs::read(file).map_err(|e| failed(e.to_string()))?;
        let name = file.file_stem().and_then(|n| n.to_str()).unwrap_or("project").to_owned();
        let mut media = BTreeMap::new();
        let project = if bytes.starts_with(b"{") {
            let text = std::str::from_utf8(&bytes).map_err(|e| failed(e.to_string()))?;
            pm_model::json::parse(text).map_err(|e| failed(e.to_string()))?
        } else {
            let container = pm_model::container::read_container_bytes(&bytes, Default::default())
                .map_err(|e| failed(e.to_string()))?;
            let unpacked = root.join("media").join(&name);
            std::fs::create_dir_all(&unpacked).map_err(|e| failed(e.to_string()))?;
            for (n, record) in container.media.iter().enumerate() {
                let Some(data) = container.media_bytes(&bytes, record) else {
                    continue;
                };
                let kind = record.media_type.to_string_lossy();
                let ext = match kind.rsplit(['/', '+']).next().unwrap_or("bin") {
                    "quicktime" => "mov",
                    "jpeg" => "jpg",
                    "xml" => "svg",
                    other => other,
                };
                let path = unpacked.join(format!("{n}.{ext}"));
                std::fs::write(&path, data).map_err(|e| failed(e.to_string()))?;
                media.insert(record.id.to_string_lossy(), path);
            }
            container.project().clone()
        };
        let project = pm_model::canonical::project_of(&project).clone();
        if let Some(Value::Object(assets)) = corpus::member(&project, "assets") {
            for (id, record) in assets.iter() {
                if let Some(source) = corpus::string(corpus::member(record, "sourcePath"))
                    && Path::new(&source).is_file()
                {
                    media.entry(id.to_string_lossy()).or_insert(source.into());
                }
            }
        }
        let composition = pm_model::canonical::open_comp_id(&project)
            .ok_or_else(|| failed("no open composition".into()))?
            .to_owned();
        let times: Result<Vec<f64>> = times
            .iter()
            .map(|t| t.parse().map_err(|_| format!("{t:?} is not a time")))
            .collect();
        Ok(Project {
            name,
            document: Document::new(Some(project), 1),
            composition,
            media,
            times: times?,
        })
    }
}
