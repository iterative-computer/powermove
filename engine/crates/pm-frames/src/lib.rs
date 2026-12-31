//! One export of a project as a folder that holds everything it is drawn from
//! (`docs/engine/sent-folder.md`): [`pack`] writes it on the Mac the project is
//! on, [`Sent`] opens it on any machine, [`Frames`] draws from it and [`movie`]
//! makes its video.
//!
//! A frame is the export's: the same plan, request and render path
//! (`pm_export::render`). What cannot be drawn is an error that names it,
//! never a picture with something missing.

pub mod contract;
pub mod layers;
pub mod link;
pub mod movie;
#[cfg(target_os = "macos")]
pub mod pack;
pub mod reading;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pm_export::Overwrite;
use pm_export::render::{
    ExportJob, ExportPlan, JobError, MediaPaths, Problem, ReadFrame, Unrestricted,
    offline_audible_media, offline_media_with_audio, plan_export_for, render_frame_reusing,
};
use pm_media::image::sequence;
use pm_model::Document;
use pm_protocol::common::{TICKS_PER_SECOND, Ticks};
use pm_protocol::definitions::DefinitionSnapshot;
use pm_render::Renderer;
use pm_render::text::lines::SentFonts;
use pm_studio_scene::Fonts;

use contract::{Asset, Folder, Sequence, Solid};
use reading::Reading;

/// Why a folder was not read or drawn.
#[derive(Debug)]
pub enum Stop {
    Cancelled,
    /// The folder is not one this can read.
    Folder(String),
    /// Clips whose file isn't in it, though nobody chose to go without them.
    NoFile(Vec<Problem>),
    /// What this machine cannot draw, each thing by name.
    CannotDraw(Vec<Problem>),
    /// This file isn't the one it was when the export was asked for.
    Changed(String),
    /// The card has too little memory.
    NoRoom(String),
    /// Drawing went wrong.
    Failed(String),
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Cancelled => f.write_str("cancelled"),
            Stop::Folder(why) => write!(f, "folder: {why}"),
            Stop::NoFile(what) => f.write_str(&texts(what)),
            Stop::CannotDraw(what) => write!(f, "cannot draw: {}", texts(what)),
            Stop::Changed(name) => write!(f, "{name} changed since the export was started"),
            Stop::NoRoom(why) => f.write_str(why),
            Stop::Failed(why) => write!(f, "failed: {why}"),
        }
    }
}

impl std::error::Error for Stop {}

impl From<JobError> for Stop {
    fn from(e: JobError) -> Self {
        match e {
            JobError::Cancelled => Stop::Cancelled,
            JobError::Unsupported(what) => Stop::CannotDraw(what),
            JobError::Unread { problem, .. } => Stop::CannotDraw(vec![problem]),
            other => Stop::Failed(other.to_string()),
        }
    }
}

fn texts(problems: &[Problem]) -> String {
    let texts: Vec<_> = problems.iter().map(|p| p.text.as_str()).collect();
    texts.join("; ")
}

/// What is wrong, where no layer or asset says where.
fn problem(text: impl ToString) -> Problem {
    Problem {
        text: text.to_string(),
        ..Problem::default()
    }
}

/// `Ok` when there is nothing to name.
fn all_drawn(what: Vec<Problem>) -> Result<(), Stop> {
    if what.is_empty() { Ok(()) } else { Err(Stop::CannotDraw(what)) }
}

/// A folder opened as the export it holds.
pub struct Sent {
    /// The export. Where it goes is for whoever runs it to say.
    pub job: ExportJob,
    folder: Folder,
    definitions: Vec<DefinitionSnapshot>,
}

impl Sent {
    /// Opens `folder`, checking all of it. `work` is an empty folder of the
    /// reader's own that stays as long as this does: image sequences get their
    /// numbered names in it.
    pub fn open(folder: &Path, work: &Path, cancel: &AtomicBool) -> Result<Sent, Stop> {
        let folder = Folder::open(folder, cancel)?;
        let manifest = &folder.manifest;
        let project = String::from_utf8(folder.read(&manifest.project)?)
            .map_err(|e| e.to_string())
            .and_then(|text| pm_model::json::parse(&text).map_err(|e| e.to_string()))
            .map_err(|e| Stop::Folder(format!("the project: {e}")))?;
        let mut document = Document::new(Some(project), 1);
        document.set_saving_app_version(manifest.saving_app_version.clone());
        let definitions = match &manifest.definitions {
            Some(hash) => serde_json::from_slice(&folder.read(hash)?)
                .map_err(|e| Stop::Folder(format!("the definitions: {e}")))?,
            None => vec![],
        };
        let job = ExportJob {
            document: Arc::new(document),
            composition: manifest.composition.clone(),
            settings: manifest.settings.clone(),
            media: Arc::new(media(&folder, work)?),
            destination: "export".into(),
            overwrite: Overwrite::Fail,
            mode: None,
            seed: 1,
        };
        let missing = without_a_file(&job, &manifest.left_out);
        if !missing.is_empty() {
            return Err(Stop::NoFile(missing));
        }
        Ok(Sent {
            job,
            folder,
            definitions,
        })
    }

    /// Gives `renderer` what the export draws with: its effects, its 3D, its
    /// laid-out text in place of fonts, and the layers extensions drew.
    pub fn equip(&self, renderer: &mut Renderer) -> Result<(), Stop> {
        let manifest = &self.folder.manifest;
        let fonts = SentFonts::open(&self.folder.read(&manifest.text)?)
            .map_err(|e| Stop::Folder(format!("the text: {e}")))?;
        renderer.set_text_fonts(Some(Box::new(fonts.clone())));
        let layers = manifest.layers.as_ref();
        let layers = layers.map(|list| layers::Sent::open(&self.folder, list)).transpose()?;
        renderer.set_compat_rasters(match layers {
            Some(layers) => Some(Arc::new(layers)),
            None => None,
        });
        all_drawn(give_effects(renderer, &self.job, &self.definitions)?)?;
        give_3d(renderer, &self.job, &manifest.solid, Fonts::sent(fonts))
    }
}

/// Where each asset's media is. What a file is read as has to be what the Mac
/// read it as.
fn media(folder: &Folder, work: &Path) -> Result<MediaPaths, Stop> {
    let assets: Vec<_> = folder.manifest.assets.iter().collect();
    // A file, and the facts that aren't the Mac's.
    type Found = Result<(PathBuf, Vec<String>), Stop>;
    let found = pm_model::parallel::map(assets.len(), |i| -> Found {
        match assets[i].1 {
            Asset::File { file, reads } => {
                let path = folder.path(file)?;
                let here = Reading::of(&path).map_err(|e| Stop::Folder(format!("{file}: {e}")))?;
                Ok((path, here.differs(reads)))
            }
            Asset::Sequence(numbers) => {
                Ok((numbered(folder, numbers, &work.join(i.to_string()))?, vec![]))
            }
        }
    });
    let (mut out, mut differ) = (MediaPaths::default(), vec![]);
    for ((id, _), found) in assets.into_iter().zip(found) {
        let (path, facts) = found?;
        if !facts.is_empty() {
            differ.push(Problem {
                text: format!("asset {id} reads differently here: {}", facts.join(", ")),
                asset: Some(id.clone()),
                ..Problem::default()
            });
        }
        out.insert(id, path);
    }
    all_drawn(differ)?;
    Ok(out)
}

/// The sequence as the engine reads one: numbered names in a folder, and a
/// small file that says so.
fn numbered(folder: &Folder, numbers: &Sequence, work: &Path) -> Result<PathBuf, Stop> {
    let dir = work.join("frames");
    let failed = |e: std::io::Error| Stop::Failed(format!("{}: {e}", dir.display()));
    std::fs::create_dir_all(&dir).map_err(failed)?;
    for (number, file) in &numbers.frames {
        let file = std::path::absolute(folder.path(file)?).map_err(failed)?;
        std::os::unix::fs::symlink(file, dir.join(number.to_string())).map_err(failed)?;
    }
    let names = sequence::Manifest {
        powermove_image_sequence: 1,
        dir: std::path::absolute(&dir).map_err(failed)?,
        prefix: String::new(),
        suffix: String::new(),
        padding: 0,
        first: numbers.first,
        last: numbers.last,
        rate: numbers.rate,
    };
    let path = work.join("sequence");
    std::fs::write(&path, names.to_bytes()).map_err(failed)?;
    Ok(path)
}

/// The clips the export needs that have no file, but those it goes without.
/// Sound is never gone without.
fn without_a_file(job: &ExportJob, left_out: &BTreeSet<String>) -> Vec<Problem> {
    let s = &job.settings;
    let (document, media) = (&*job.document, &*job.media);
    let sound = s.audio && !s.format.is_image();
    let mut missing = BTreeMap::new();
    for clip in offline_media_with_audio(document, &job.composition, media, sound) {
        if !left_out.contains(&clip.asset) {
            missing.insert(clip.asset, clip.name);
        }
    }
    if sound {
        let seconds = |t: Ticks| t.get() as f64 / TICKS_PER_SECOND as f64;
        let range = (seconds(s.range.start), seconds(s.range.end));
        for clip in offline_audible_media(document, &job.composition, media, range) {
            missing.insert(clip.asset, clip.name);
        }
    }
    let missing = missing.into_iter().map(|(asset, name)| Problem {
        text: format!("{name} has no file"),
        asset: Some(asset),
        ..Problem::default()
    });
    missing.collect()
}

/// Gives `renderer` the project's effects, as an export's renderer has them,
/// and names what it cannot draw of them.
fn give_effects(
    renderer: &mut Renderer,
    job: &ExportJob,
    definitions: &[DefinitionSnapshot],
) -> Result<Vec<Problem>, Stop> {
    let policy = pm_render::effects::watchdog::Policy::Job;
    renderer.effects_mut().watchdog.set_policy(policy);
    let refused = renderer
        .set_document_effects(&job.document, definitions)
        .map_err(Stop::Failed)?;
    let missing = renderer.missing_effects_in(&job.document, &job.composition);
    let missing = missing.into_iter().map(|m| match m.revision {
        Some(revision) => format!("effect {}: version {revision} is a newer app's", m.effect),
        None => format!("effect {} isn't installed", m.effect),
    });
    Ok(refused.into_iter().map(|e| e.message).chain(missing).map(problem).collect())
}

/// Whether 3D is drawn away from a Mac, and so whether it is sent. It is
/// refused by name until a graphics card's has been compared with a Mac's;
/// `PM_FRAMES_3D=1` is for comparing it.
fn draws_3d() -> bool {
    std::env::var_os("PM_FRAMES_3D").is_some_and(|v| v == "1")
}

/// Gives `renderer` the project's 3D as an export on a Mac has it, with the
/// effects it was given already.
fn give_3d(
    renderer: &mut Renderer,
    job: &ExportJob,
    solid: &Solid,
    fonts: Fonts,
) -> Result<(), Stop> {
    renderer.set_draws_3d(draws_3d());
    if draws_3d() && renderer.has_3d(&job.document, &job.composition) {
        let side = |pixels: u32| ((pixels as f32 * solid.scale).ceil() as u32).max(1);
        let size = job.settings.size;
        pm_studio_scene::fits(renderer, &job.document, side(size.width), side(size.height))
            .map_err(Stop::NoRoom)?;
    }
    pm_studio_scene::attach_frames(
        renderer,
        job.document.clone(),
        &job.media,
        &job.composition,
        solid.quality.clone(),
        solid.scale,
        Some(fonts),
        pm_studio_scene::is_sequence(&job.settings),
        pm_studio_scene::frames(&job.settings),
    )
    .map_err(|why| Stop::Failed(format!("3D: {why}")))
}

/// An export ready to draw frames of.
pub struct Frames {
    renderer: Renderer,
    plan: ExportPlan,
    job: ExportJob,
}

impl Frames {
    /// `renderer` is one that draws `job` already ([`Sent::equip`]).
    pub fn new(job: ExportJob, renderer: Renderer) -> Result<Frames, Stop> {
        let plan = plan_export_for(&job, &renderer)?;
        Ok(Frames {
            renderer,
            plan,
            job,
        })
    }

    /// The frame at `seconds`: premultiplied working values, as an export
    /// hands them to its encoder. Text is there for the export's own frames
    /// only.
    pub fn draw(&mut self, seconds: f64) -> Result<ReadFrame, Stop> {
        let time = pm_time::ticks_from_seconds(seconds)
            .ok()
            .and_then(|t| Ticks::new(t).ok())
            .ok_or_else(|| Stop::Failed(format!("no time {seconds}")))?;
        let frame = render_frame_reusing(
            &mut self.renderer,
            &self.plan.document,
            &self.job.composition,
            time,
            &self.plan.request,
            &self.job.media,
            &Unrestricted,
            0,
            &AtomicBool::new(false),
        )?;
        let failures = frame.failures.iter();
        all_drawn(
            failures
                .map(|l| Problem {
                    text: format!("layer {} in {}: {}", l.layer, l.composition, l.message),
                    composition: Some(l.composition.clone()),
                    layer: Some(l.layer.clone()),
                    asset: None,
                })
                .collect(),
        )?;
        Ok(frame)
    }
}

/// A folder for [`Sent::open`]'s names of image sequences, gone with this.
pub struct Work(PathBuf);

impl Work {
    #[expect(clippy::new_without_default, reason = "it is this process's one")]
    pub fn new() -> Work {
        let folder = std::env::temp_dir().join(format!("pm-frames-{}", std::process::id()));
        // One that was killed had the same number.
        let _ = std::fs::remove_dir_all(&folder);
        Work(folder)
    }
}

impl std::ops::Deref for Work {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `frame` as `<out>/<name>.png`, and its values as they are beside it when
/// `floats`.
pub fn save(frame: &ReadFrame, out: &Path, name: &str, floats: bool) -> Result<(), Stop> {
    let failed = |e: String| Stop::Failed(format!("{}/{name}: {e}", out.display()));
    let pixels = pm_protocol::snapshot::SnapshotPixels::Opaque;
    let rgba = pm_export::raster::encode_rgba8_f32(&frame.rgba, pixels);
    std::fs::create_dir_all(out).map_err(|e| failed(e.to_string()))?;
    let file = std::fs::File::create(out.join(format!("{name}.png")));
    let file = std::io::BufWriter::new(file.map_err(|e| failed(e.to_string()))?);
    let mut png = png::Encoder::new(file, frame.width, frame.height);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()
        .and_then(|mut w| w.write_image_data(&rgba))
        .map_err(|e| failed(e.to_string()))?;
    if floats {
        let bytes: Vec<u8> = frame.rgba.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(out.join(format!("{name}.rgba32f")), bytes)
            .map_err(|e| failed(e.to_string()))?;
    }
    Ok(())
}
