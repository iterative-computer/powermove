//! Frames of a project, drawn from a folder that holds all they need:
//!
//! - `project.json`: the document;
//! - `definitions.json`: the definitions its extensions contribute (a
//!   `DefinitionSetSnapshot`), when it has any;
//! - `media.json`: `{"<asset id>": "<file in this folder>"}`;
//! - `text.lines`: its text, laid out on a Mac ([`Frames::lay_out_text`]), for
//!   a machine that has no fonts.
//!
//! A frame is the export's: the same plan, request and render path
//! (`pm_export::render`). What cannot be drawn is an error that names it,
//! never a picture with something missing.

pub mod movie;

use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pm_export::Overwrite;
use pm_export::render::{
    ExportJob, ExportPlan, JobError, MediaPaths, ReadFrame, Unrestricted, composition_size,
    lay_out_text, plan_export_for, render_frame_reusing,
};
use pm_model::Document;
use pm_protocol::color::OutputColor;
use pm_protocol::common::{FrameRate, Size, TickRange, Ticks};
use pm_protocol::definitions::DefinitionSetSnapshot;
use pm_protocol::priority::{AlphaOutput, DeliveryOptions, ExportFormat, ExportSettings, QualityTier};
use pm_render::Renderer;
use pm_render::text::{TextFonts, lines::SentFonts};

/// Why frames were not drawn.
#[derive(Debug)]
pub enum Stop {
    /// The folder is not one this can read.
    Folder(String),
    /// What this machine cannot draw, each thing by name.
    CannotDraw(Vec<String>),
    /// Drawing went wrong.
    Failed(String),
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Folder(why) => write!(f, "folder: {why}"),
            Stop::CannotDraw(what) => write!(f, "cannot draw: {}", what.join("; ")),
            Stop::Failed(why) => write!(f, "failed: {why}"),
        }
    }
}

impl std::error::Error for Stop {}

impl From<JobError> for Stop {
    fn from(e: JobError) -> Self {
        match e {
            JobError::Unsupported(what) => {
                Stop::CannotDraw(what.into_iter().map(|p| p.text).collect())
            }
            JobError::Unread { problem, .. } => Stop::CannotDraw(vec![problem.text]),
            other => Stop::Failed(other.to_string()),
        }
    }
}

/// A project ready to draw.
pub struct Frames {
    renderer: Renderer,
    plan: ExportPlan,
    job: ExportJob,
}

/// The text that came with the folder, in place of fonts.
pub fn sent_text(folder: &Path) -> Result<Option<Box<dyn TextFonts>>, Stop> {
    let Some(bytes) = read(folder, "text.lines")? else {
        return Ok(None);
    };
    let fonts = SentFonts::open(&bytes)
        .map_err(|e| Stop::Folder(format!("text.lines: {e}")))?;
    Ok(Some(Box::new(fonts)))
}

fn read(folder: &Path, name: &str) -> Result<Option<Vec<u8>>, Stop> {
    match std::fs::read(folder.join(name)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Stop::Folder(format!("{name}: {e}"))),
    }
}

fn media(folder: &Path) -> Result<MediaPaths, Stop> {
    let mut out = MediaPaths::default();
    let Some(bytes) = read(folder, "media.json")? else {
        return Ok(out);
    };
    let list: std::collections::BTreeMap<String, String> =
        serde_json::from_slice(&bytes).map_err(|e| Stop::Folder(format!("media.json: {e}")))?;
    for (asset, name) in list {
        // Only files of the folder: no absolute path, no way up.
        let inside = Path::new(&name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        let path = folder.join(&name);
        if !inside || !path.is_file() {
            return Err(Stop::Folder(format!("media.json: {asset}: no file {name}")));
        }
        out.insert(asset, path);
    }
    Ok(out)
}

/// The project in `folder` as an export of its frames, with `renderer` made
/// ready to draw it.
pub fn job(folder: &Path, renderer: &mut Renderer) -> Result<ExportJob, Stop> {
    let project =
        read(folder, "project.json")?.ok_or_else(|| Stop::Folder("no project.json".into()))?;
    let project = std::str::from_utf8(&project)
        .map_err(|e| e.to_string())
        .and_then(|text| pm_model::json::parse(text).map_err(|e| e.to_string()))
        .map_err(|e| Stop::Folder(format!("project.json: {e}")))?;
    let composition = pm_model::canonical::open_comp_id(&project)
        .ok_or_else(|| Stop::Folder("project.json: no open composition".into()))?
        .to_owned();
    let document = Arc::new(Document::new(Some(project), 1));
    let contributed = match read(folder, "definitions.json")? {
        Some(bytes) => {
            let set: DefinitionSetSnapshot = serde_json::from_slice(&bytes)
                .map_err(|e| Stop::Folder(format!("definitions.json: {e}")))?;
            set.definitions
        }
        None => vec![],
    };
    // A refused definition stops the project only when a layer uses it;
    // the plan's check names that layer.
    renderer
        .set_document_effects(&document, &contributed)
        .map_err(Stop::Failed)?;
    Ok(ExportJob {
        settings: settings(&document, &composition)?,
        document,
        composition,
        media: Arc::new(media(folder)?),
        destination: "frames".into(),
        overwrite: Overwrite::Fail,
        mode: None,
        seed: 1,
    })
}

impl Frames {
    /// The project in `folder`, checked against what `renderer` can draw.
    pub fn open(folder: &Path, mut renderer: Renderer) -> Result<Frames, Stop> {
        let job = job(folder, &mut renderer)?;
        let plan = plan_export_for(&job, &renderer)?;
        if !plan.offline.is_empty() {
            let clips = plan.offline.iter();
            return Err(Stop::CannotDraw(
                clips
                    .map(|c| format!("{} has no file", c.name))
                    .collect(),
            ));
        }
        Ok(Frames {
            renderer,
            plan,
            job,
        })
    }

    /// The text of the whole export for `text.lines`, laid out with `fonts`.
    pub fn lay_out_text(mut self, fonts: Box<dyn TextFonts>) -> Result<Vec<u8>, Stop> {
        let go_on = AtomicBool::new(false);
        Ok(lay_out_text(&mut self.renderer, fonts, &self.job, &self.plan, &go_on)?)
    }

    /// The frame at `seconds`: premultiplied working values, as an export
    /// hands them to its encoder.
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
        if !frame.failures.is_empty() {
            let failures = frame.failures.iter();
            return Err(Stop::CannotDraw(
                failures
                    .map(|l| format!("layer {} in {}: {}", l.layer, l.composition, l.message))
                    .collect(),
            ));
        }
        Ok(frame)
    }
}

/// An opaque export of the whole composition at its own size and depth.
fn settings(document: &Document, composition: &str) -> Result<ExportSettings, Stop> {
    let (width, height) = composition_size(document, composition)?;
    let comp = pm_eval::Comp::resolve(document, composition)
        .map_err(|_| Stop::Folder(format!("no composition {composition}")))?;
    let end = pm_time::ticks_from_seconds(comp.duration())
        .ok()
        .and_then(|t| Ticks::new(t).ok())
        .ok_or_else(|| Stop::Folder("the composition has no length".into()))?;
    let precision = document
        .root()
        .map(pm_render::composite::project_color)
        .transpose()
        .map_err(|e| Stop::CannotDraw(vec![e]))?
        .map(|c| c.precision)
        .ok_or_else(|| Stop::Folder("project.json is empty".into()))?;
    Ok(ExportSettings {
        format: ExportFormat::PngSequence { sixteen_bit: false },
        alpha: AlphaOutput::None,
        quality: QualityTier::High,
        size: Size::new(width, height),
        frame_rate: FrameRate::new(30, 1),
        range: TickRange {
            start: Ticks::ZERO,
            end,
        },
        audio: false,
        audio_index_playhead: None,
        motion_blur: true,
        color: OutputColor::SrgbImage,
        precision,
        dither: false,
        draft_from_proxies: false,
        delivery: DeliveryOptions::default(),
    })
}
