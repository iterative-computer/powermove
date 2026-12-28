//! Worker-only service boundaries. The app injects its engine/export child;
//! standalone builds fail explicitly when no real host is installed.
use crate::{Automation, CaptureRequest, Error, Result};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
};

#[derive(Clone, Debug)]
pub struct FrozenProject {
    pub project_id: String,
    pub document_id: u64,
    pub revision: u64,
    pub project: Arc<Value>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaOperation {
    Probe,
    SampleFrames,
    ContactSheet,
    Waveform,
}
impl MediaOperation {
    pub fn tool(&self) -> &'static str {
        match self {
            Self::Probe => "probe_media",
            Self::SampleFrames => "sample_media_frames",
            Self::ContactSheet => "media_contact_sheet",
            Self::Waveform => "media_waveform",
        }
    }
}
/// What [`crate::automation::EngineHook::cut_out`] kept.
#[derive(Clone, Copy, Debug)]
pub struct Cutout {
    pub person: bool,
    /// The share of the picture the subject fills.
    pub coverage: f64,
    pub frames: u64,
}
#[derive(Clone, Debug)]
pub struct MediaRequest {
    pub operation: MediaOperation,
    pub snapshot: FrozenProject,
    /// Frozen schema arguments; times for layer targets are composition time.
    /// The engine must evaluate timing/remapping from this exact snapshot.
    pub arguments: Value,
    pub asset: Option<Value>,
    pub layer: Option<Value>,
}
#[derive(Clone, Debug)]
pub struct Image {
    /// MCP uses base64, never a local path or a data URL.
    pub data: String,
    pub mime_type: String,
}
#[derive(Clone, Debug)]
pub struct ToolOutput {
    pub value: Value,
    pub images: Vec<Image>,
}
impl ToolOutput {
    pub fn text(value: Value) -> Self {
        Self {
            value,
            images: vec![],
        }
    }
    pub fn content(self) -> Result<Value> {
        let mut content = vec![
            json!({"type":"text","text":pm_model::json::to_canonical_string(&crate::model(&self.value))}),
        ];
        for image in self.images {
            let bytes = image.data.as_bytes();
            let padding = bytes.iter().rev().take_while(|b| **b == b'=').count();
            if !["image/png", "image/jpeg"].contains(&image.mime_type.as_str())
                || bytes.is_empty()
                || bytes.len() % 4 != 0
                || padding > 2
                || !bytes[..bytes.len() - padding]
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(b))
            {
                return Err(Error::invalid("Engine returned invalid MCP image content"));
            }
            content.push(json!({"type":"image","data":image.data,"mimeType":image.mime_type}));
        }
        Ok(json!(content))
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct VideoOptions {
    pub name: Option<String>,
    pub format: String,
    pub range: String,
    pub audio: bool,
    pub motion_blur: bool,
    pub alpha: bool,
    pub studio_quality: Option<Value>,
    pub studio_render_scale: Option<f32>,
    /// The Export sheet's own options an agent gave, under the sheet's
    /// names: laid over this export's defaults and checked by the same
    /// planner as a person's export.
    pub sheet: serde_json::Map<String, Value>,
    /// Export as `<name>.<extension>` in the export folder, replacing an
    /// earlier file of that name (and its caption files) once the export
    /// succeeded, the old ones kept in the export archive. Off: a fresh name,
    /// and nothing already there is ever replaced.
    pub replace: bool,
    /// Sound only (wav, m4a): one file per track as well as the mix.
    pub stems: bool,
    /// The picture's (or an m4a's) data rate, kb/s.
    pub bitrate_kbps: Option<u32>,
    /// A size the file must stay under, megabytes: the data rate follows.
    pub target_megabytes: Option<f64>,
    /// A still (png, jpeg): the composition time it shows.
    pub at: Option<f64>,
    /// Only these seconds of the composition (`start`, `end`).
    pub span: Option<(f64, f64)>,
    /// Only these layers: every other one is left out of the file.
    pub layers: Vec<String>,
}
/// Sound-only export formats.
pub const AUDIO_FORMATS: [&str; 3] = ["wav", "m4a", "mp3"];
/// Formats that can leave the background out (`alpha`).
const ALPHA_FORMATS: [&str; 4] = ["prores", "png", "png-sequence", "gif"];
/// The Export sheet's options an agent gives under the sheet's own names.
pub const SHEET_OPTIONS: [&str; 15] = [
    "profile",
    "codec",
    "quality",
    "scale",
    "width",
    "height",
    "fps",
    "dynamicRange",
    "colorTag",
    "timecode",
    "audioCoding",
    "useProxies",
    "captionsBurn",
    "captionsSidecar",
    "dolbyVision",
];
impl VideoOptions {
    pub fn parse(a: &Value) -> Result<Self> {
        let format = a["format"].as_str().unwrap_or("mp4").to_owned();
        if format == "mp3" {
            return Err(Error::invalid(
                "MP3 needs an encoder Powermove doesn't ship. Export m4a (AAC, plays everywhere MP3 does) or wav.",
            ));
        }
        if a["stems"] == true && !AUDIO_FORMATS.contains(&format.as_str()) {
            return Err(Error::invalid("Stems are sound files: pass format wav or m4a with stems."));
        }
        if a["at"].is_number() && !matches!(format.as_str(), "png" | "jpeg") {
            return Err(Error::invalid("at is the time of a still: pass format png or jpeg."));
        }
        let alpha = a["alpha"].as_bool().unwrap_or(false);
        if alpha && !ALPHA_FORMATS.contains(&format.as_str()) {
            return Err(Error::invalid(
                "Transparent video requires ProRes. Pictures can be transparent as png, png-sequence or gif.",
            ));
        }
        if alpha && format == "prores" && !a["profile"].as_str().unwrap_or("4444").starts_with("4444") {
            return Err(Error::invalid(
                "Transparent video requires ProRes 4444 or 4444 XQ.",
            ));
        }
        let sheet: serde_json::Map<String, Value> = SHEET_OPTIONS
            .iter()
            .filter_map(|k| a.get(*k).map(|v| ((*k).to_owned(), v.clone())))
            .collect();
        // A custom size is scale "custom" with both dimensions; a dimension
        // without it would export at the composition's size.
        let sized = sheet.contains_key("width") || sheet.contains_key("height");
        let custom = sheet.get("scale").and_then(Value::as_str) == Some("custom");
        let both = sheet.contains_key("width") && sheet.contains_key("height");
        if (sized || custom) && !(custom && both) {
            return Err(Error::invalid(
                "A custom size takes scale \"custom\" with both width and height.",
            ));
        }
        let span = match (a["start"].as_f64(), a["end"].as_f64()) {
            (None, None) => None,
            (Some(start), Some(end)) if start >= 0. && end > start => Some((start, end)),
            _ => {
                return Err(Error::invalid(
                    "A part of the composition takes both start and end, in seconds, end after start.",
                ));
            }
        };
        if span.is_some() && matches!(format.as_str(), "png" | "jpeg") {
            return Err(Error::invalid("A still takes at, not start and end. For every frame of a part, use png-sequence."));
        }
        let layers: Vec<String> = a["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let studio_render_scale = a
            .get("studioRenderScale")
            .map(|v| {
                v.as_f64()
                    .filter(|v| v.is_finite() && *v > 0. && *v <= 1.)
                    .map(|v| v as f32)
                    .filter(|v| *v > 0.)
                    .ok_or_else(|| {
                        Error::invalid(
                            "Studio render scale must be greater than zero and at most one",
                        )
                    })
            })
            .transpose()?;
        Ok(Self {
            name: a["name"].as_str().map(str::to_owned),
            format,
            range: a["range"].as_str().unwrap_or("all").into(),
            audio: a["audio"].as_bool().unwrap_or(true),
            motion_blur: a["motionBlur"].as_bool().unwrap_or(true),
            alpha,
            studio_quality: a.get("studioQuality").cloned(),
            studio_render_scale,
            sheet,
            replace: a["replace"].as_bool().unwrap_or(false),
            stems: a["stems"].as_bool().unwrap_or(false),
            bitrate_kbps: a["bitrateKbps"].as_f64().filter(|v| *v > 0.).map(|v| v.round() as u32),
            target_megabytes: a["targetMegabytes"].as_f64().filter(|v| *v > 0.),
            at: a["at"].as_f64().filter(|v| v.is_finite() && *v >= 0.),
            span,
            layers,
        })
    }
}
#[derive(Clone, Debug)]
pub struct VideoExportRequest {
    pub snapshot: FrozenProject,
    /// Pin the native publication before the worker starts, including media and
    /// the targeted composition. A later edit cannot invalidate this export.
    pub publication: Option<Arc<pm_kernel::Published>>,
    pub cancel: Arc<AtomicBool>,
    pub options: VideoOptions,
    /// Explicit isolated destination. Host must use atomic no-clobber publish,
    /// originals-only media (unless separately authorized), and reap its child.
    pub directory: PathBuf,
    /// Who asked, as Background Tasks shows it after the file's name.
    pub by: String,
}
/// Runs on the MCP worker, never the UI thread. Video adapters own child
/// cancellation/draining. Caption export is pure text and needs no subprocess.
/// A worker copies an original into durable media and admits it through the kernel.
#[derive(Clone, Debug)]
pub struct SvgPlacement {
    pub at: f64,
    pub comp: Option<String>,
    pub image: bool,
}

#[derive(Clone, Debug)]
pub struct MediaImport {
    pub frozen: FrozenProject,
    pub path: PathBuf,
    pub folder: Option<String>,
    pub replace: Option<String>,
    pub expected_fingerprint: Option<String>,
    pub writer: u32,
    /// An image sequence (`path` its folder or one of its files) at this
    /// frame rate, as File ▸ Import Image Sequence imports it.
    pub sequence: Option<f64>,
    pub svg: Option<SvgPlacement>,
}
#[derive(Clone, Debug)]
pub struct ImportedMedia {
    pub status: &'static str,
    pub asset: String,
    pub name: String,
    pub kind: String,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub duration: Option<f64>,
    pub has_audio: bool,
    pub fingerprint: String,
    pub revision: u64,
    /// What else the import found (an image sequence's missing frames).
    pub note: Option<String>,
    pub layer: Option<String>,
    pub svg_report: Option<Vec<String>>,
}
pub struct SvgUpdate {
    pub revision: u64,
    pub notes: Vec<String>,
}
pub trait MediaImporter: Send + Sync {
    fn import(&self, request: &MediaImport) -> Result<ImportedMedia>;
    fn update_svg(&self, _frozen: &FrozenProject, _layer: &str, _writer: u32) -> Result<SvgUpdate> {
        Err(crate::Error::unavailable(
            "The app's linked SVG service is unavailable.",
        ))
    }
}
/// Speech to text on this Mac, as the app's transcription service.
pub trait Speech: Send + Sync {
    /// `transcribe_media`'s answer: the transcript page, `transcribing` with
    /// progress while a job runs, or `model-required`.
    fn transcribe(&self, snapshot: &FrozenProject, args: &Value) -> Result<Value>;
    /// [`Self::transcribe`] for a run that `stopped` says has stopped: its
    /// wait ends then, and a transcription only stopped runs asked for is
    /// dropped before it starts.
    fn transcribe_for_run(&self, snapshot: &FrozenProject, args: &Value, _stopped: &crate::media_tools::Stop) -> Result<Value> {
        self.transcribe(snapshot, args)
    }
    /// `generate_captions`: `{status:"running", jobId, progress}` while it
    /// transcribes, then `{status:"done", command}` with the `add_captions`
    /// command the session applies in its own transaction.
    fn captions(&self, snapshot: &FrozenProject, args: &Value, owner: u32) -> Result<Value>;
    /// The word spans (composition seconds) of a finished transcript of what
    /// layer `layer` of `composition` (None: the open one) plays now, for the
    /// cut gate to measure; None when none is ready.
    fn words(
        &self,
        _snapshot: &FrozenProject,
        _composition: Option<&str>,
        _layer: &str,
    ) -> Option<Vec<(f64, f64)>> {
        None
    }
    /// The cut gate on `edit_video` cut's arguments: `{ranges, snapped,
    /// held}` with every edge that would split a sounding word (or speech no
    /// word explains) moved onto measured quiet, at most 0.12 s, or its
    /// range held back with the measurement. None when the clip's sound and
    /// words aren't known: the cut then removes exactly the ranges asked.
    fn gate_cut(&self, _snapshot: &FrozenProject, _args: &Value) -> Option<Value> {
        None
    }
}
/// Reads the durable agent thread archive, whose format the app owns.
pub trait ThreadArchive: Send + Sync {
    fn read(&self, tool: &str, project: Option<&str>, args: &Value) -> Result<Value>;
}
/// What an engine export delivered.
#[derive(Clone, Debug)]
pub struct VideoDelivered {
    pub path: PathBuf,
    /// The file's size and frame rate (`None`: the project's).
    pub size: Option<(u32, u32)>,
    pub fps: Option<f64>,
    /// What the person would be told with the file: sound clipped, fine
    /// detail the data rate did not keep.
    pub notes: Vec<String>,
    /// The codec it was encoded with and its length (s), when known: the
    /// result reports them with the file's size and data rate (w244).
    pub codec: Option<String>,
    pub seconds: Option<f64>,
    /// The burned-in captions read back from the written file (w243): `ok`,
    /// cues checked and seen, and blocking findings for missing ones.
    pub captions: Option<Value>,
    /// The file read back against the edit (w257): its words heard against
    /// the words the edit keeps, and every cue against when its words are
    /// said and what the frames show: `ok`, `words`, `captions`, `findings`.
    pub verified: Option<Value>,
}
impl From<PathBuf> for VideoDelivered {
    fn from(path: PathBuf) -> Self {
        Self {
            path,
            size: None,
            fps: None,
            codec: None,
            seconds: None,
            notes: vec![],
            captions: None,
            verified: None,
        }
    }
}
pub trait ExportChild: Send + Sync {
    fn video(&self, request: &VideoExportRequest) -> Result<VideoDelivered>;
    fn video_progress(&self, _: u64) -> Option<crate::export_jobs::Progress> {
        None
    }
    fn captions(&self, layer: &Value, format: &str) -> Result<String> {
        captions(layer, format)
    }
}
pub struct NativeExportChild;
impl ExportChild for NativeExportChild {
    fn video(&self, _: &VideoExportRequest) -> Result<VideoDelivered> {
        Err(Error::unavailable(
            "pm-engine-service export child, original media resolver, fonts and extension definitions",
        ))
    }
}
/// The media a media tool reads: an asset or a layer of the project, or a
/// file by absolute path (not imported).
pub(crate) fn media_target(p: &Value, args: &Value) -> Result<(Option<Value>, Option<Value>)> {
    // A file by path, read without importing it (an export, any media).
    let file = args["path"].as_str().filter(|s| !s.trim().is_empty());
    Ok(if let Some(path) = file {
        if args["assetId"].is_string() || args["layerId"].is_string() {
            return Err(Error::invalid("Pass a path, an assetId or a layerId: one of them."));
        }
        let path = std::path::Path::new(path.trim());
        if !path.is_absolute() {
            return Err(Error::invalid("A file read takes an absolute path."));
        }
        if !path.is_file() {
            return Err(Error::invalid(format!("No file at {}.", path.display())));
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        (Some(json!({"id": format!("file:{}", path.display()), "name": name, "path": path})), None)
    } else {
        let layer = args["layerId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|id| {
                p["layers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|l| {
                        l["id"] == id
                            && ["video", "audio"].contains(&l["type"].as_str().unwrap_or(""))
                    })
                    .cloned()
                    .ok_or_else(|| {
                        Error::invalid("Choose a media layer from get_project_state.")
                    })
            })
            .transpose()?;
        let asset_id = layer
            .as_ref()
            .and_then(|l| l["d"]["asset"].as_str())
            .or_else(|| args["assetId"].as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::invalid("Supply assetId or layerId."))?;
        if let Some(explicit) = args["assetId"].as_str().filter(|s| !s.is_empty())
            && explicit != asset_id
        {
            return Err(Error::invalid(
                "The selected layer plays a different asset. Pass one or the other.",
            ));
        }
        let asset = p["assets"]
            .get(asset_id)
            .filter(|v| v.is_object())
            .cloned()
            .ok_or_else(|| Error::invalid("Choose an existing assetId from list_media."))?;
        (Some(asset), layer)
    })
}

impl Automation {
    pub fn freeze(&self, id: &str) -> Result<FrozenProject> {
        let view = self.view(id)?;
        let key = (
            id.to_owned(),
            view.document,
            view.revision,
            self.composition.clone(),
        );
        if let Some(cached) = self.cached_frozen(&key) {
            return Ok(FrozenProject {
                project_id: key.0,
                document_id: key.1,
                revision: key.2,
                project: cached,
            });
        }
        let project = Arc::new(crate::automation::document_json(&view.snapshot)?);
        self.store_frozen(key.clone(), project.clone());
        Ok(FrozenProject {
            project_id: key.0,
            document_id: key.1,
            revision: key.2,
            project,
        })
    }
    /// Frames of the project: a look, so an edit landing between the
    /// snapshot and the engine starting on it takes a fresh snapshot, and
    /// one landing while the frames render keeps them (they say which
    /// revision they show).
    pub fn render(&self, id: &str, args: &Value) -> Result<ToolOutput> {
        let mut attempts = 0;
        loop {
            match self.render_once(id, args) {
                Err(error) if error.code == "revision_conflict" && attempts < 3 => attempts += 1,
                result => return result,
            }
        }
    }
    fn render_once(&self, id: &str, args: &Value) -> Result<ToolOutput> {
        let snapshot = self.freeze(id)?;
        let p = &snapshot.project;
        let duration = p["dur"]
            .as_f64()
            .filter(|v| *v != 0.)
            .unwrap_or(10.)
            .max(0.1);
        // The last frame starts one frame before the end: a time at or past
        // the end shows it (the end itself is after every layer).
        let fps = p["fps"].as_f64().filter(|f| *f > 0.).unwrap_or(30.);
        let last = (((duration * fps).round() - 1.).max(0.) / fps * 1000.).floor() / 1000.;
        let mut past_end = vec![];
        let mut safe = |values: Vec<f64>| {
            let mut out = vec![];
            for value in values {
                if value > last && !past_end.contains(&value) {
                    past_end.push(value);
                }
                let t = (value.clamp(0., last) * 1000.).round() / 1000.;
                if !out.contains(&t) {
                    out.push(t)
                }
                if out.len() == 5 {
                    break;
                }
            }
            out
        };
        let mut times = args["times"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .collect::<Vec<_>>();
        if times.is_empty() {
            let selection = self.view(id)?.selection.layers().to_vec();
            let selected = p["layers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|l| {
                    l["id"]
                        .as_str()
                        .is_some_and(|s| selection.iter().any(|id| id == s))
                })
                .collect::<Vec<_>>();
            let from = selected
                .iter()
                .filter_map(|l| l["from"].as_f64())
                .reduce(f64::min)
                .unwrap_or(p["work"][0].as_f64().unwrap_or(0.));
            let to = selected
                .iter()
                .map(|l| l["from"].as_f64().unwrap_or(0.) + l["dur"].as_f64().unwrap_or(0.))
                .reduce(f64::max)
                .unwrap_or(p["work"][1].as_f64().unwrap_or(duration));
            times = vec![
                self.playhead(id),
                from,
                from + (to - from) * 0.5,
                from.max(to - 1. / p["fps"].as_f64().unwrap_or(30.)),
            ];
        }
        let times = safe(times);
        // Measured frames read at up to 960 px wide (or the width asked).
        let measure = args.get("measure").filter(|m| m.is_object());
        let width = args["width"].as_u64().unwrap_or(if measure.is_some() {
            p["w"].as_f64().unwrap_or(960.).clamp(16., 960.) as u64
        } else {
            720
        }) as u32;
        let request = CaptureRequest {
            project_id: id.into(),
            revision: snapshot.revision,
            times: times.clone(),
            width,
        };
        let engine=self.engine.as_ref().ok_or_else(||Error::unavailable("pm-engine-service Headless frame renderer, encoded PNG/JPEG, fonts and original media resolver"))?;
        let result = engine.capture_snapshot(&request, &snapshot)?;
        // Capture is document-bound even if a host completes work late.
        let moved = self.moved_on(&snapshot)?;
        let urls = result["images"]
            .as_array()
            .ok_or_else(|| Error::invalid("Engine capture must return images"))?;
        if urls.len() != times.len() {
            return Err(Error::invalid(
                "Engine capture did not return every requested frame",
            ));
        }
        let images = urls
            .iter()
            .map(|v| {
                let url = v
                    .as_str()
                    .ok_or_else(|| Error::invalid("Engine capture must return data URLs"))?;
                let (header, data) = url
                    .split_once(",")
                    .ok_or_else(|| Error::invalid("Invalid capture data URL"))?;
                let mime = header
                    .strip_prefix("data:")
                    .and_then(|v| v.strip_suffix(";base64"))
                    .ok_or_else(|| Error::invalid("Invalid capture data URL"))?;
                Ok(Image {
                    data: data.into(),
                    mime_type: mime.into(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut value = json!({"times":times,"width":width,"rendered":images.len()});
        let images = match measure {
            Some(m) => {
                let region = region_of(&m["region"]);
                let measured = images
                    .iter()
                    .zip(&times)
                    .map(|(image, t)| {
                        let mut v = crate::color_measure::measure_base64(&image.data, region)
                            .map_err(|e| Error::invalid(format!("The rendered frame could not be measured: {e}")))?;
                        v["time"] = json!(t);
                        Ok(v)
                    })
                    .collect::<Result<Vec<_>>>()?;
                value["measured"] = json!(measured);
                value["note"] = json!(crate::color_measure::NOTE);
                vec![]
            }
            None => images,
        };
        if let Some(left) = result["leftOut"].as_array().filter(|l| !l.is_empty()) {
            value["leftOut"] = json!(left);
        }
        if !past_end.is_empty() {
            value["pastEnd"] = json!({"asked":past_end,"lastFrame":last,"duration":duration});
        }
        if let Some(note) = moved {
            value["revision"] = json!(snapshot.revision);
            value["note"] = json!(note);
        }
        Ok(ToolOutput { value, images })
    }
    /// After engine work on a frozen project: an error if the project was
    /// replaced, and a note if it was edited meanwhile (the work shows it as
    /// it was frozen).
    fn moved_on(&self, p: &FrozenProject) -> Result<Option<String>> {
        let view = self.view(&p.project_id)?;
        if view.document != p.document_id {
            return Err(Error::conflict(
                "The project was replaced during engine work",
            ));
        }
        Ok((view.revision != p.revision).then(|| {
            format!(
                "The project changed while this ran (revision {} to {}); it shows the project at revision {}.",
                p.revision, view.revision, p.revision
            )
        }))
    }
    /// A media read (frames, a contact sheet, a waveform): like `render`, an
    /// edit before the work starts takes a fresh snapshot, and one during it
    /// keeps the result with a note.
    pub fn media_tool(
        &self,
        id: &str,
        operation: MediaOperation,
        args: &Value,
    ) -> Result<ToolOutput> {
        let mut attempts = 0;
        let (snapshot, mut result) = loop {
            let (snapshot, job) = self.media_job(id, operation.clone(), args)?;
            match job() {
                Err(error) if error.code == "revision_conflict" && attempts < 3 => attempts += 1,
                result => break (snapshot, result?),
            }
        };
        if let Some(note) = self.moved_on(&snapshot)?
            && result.value.is_object()
        {
            result.value["note"] = json!(note);
        }
        Ok(result)
    }
    /// A media tool's work, checked and prepared against a frozen project,
    /// to run without the host (a script's parallel read). It reads the
    /// project as it was when it started.
    #[allow(clippy::type_complexity)]
    pub fn media_job(
        &self,
        id: &str,
        operation: MediaOperation,
        args: &Value,
    ) -> Result<(
        FrozenProject,
        Box<dyn FnOnce() -> Result<ToolOutput> + Send>,
    )> {
        let snapshot = self.freeze(id)?;
        let p = &snapshot.project;
        let composition = matches!(
            operation,
            MediaOperation::ContactSheet | MediaOperation::Waveform
        ) && args["target"] == "composition";
        let (asset, layer) = if composition { (None, None) } else { media_target(p, args)? };
        // A second recording to line this one up with (pm.audio.align).
        let mut args = args.clone();
        if operation == MediaOperation::Waveform && args["align"].is_object() {
            let (other, other_layer) = media_target(p, &args["align"])?;
            args["align"]["$asset"] = other.unwrap_or(Value::Null);
            args["align"]["$layer"] = other_layer.unwrap_or(Value::Null);
        }
        let engine = self.engine.as_ref().ok_or_else(|| {
            Error::unavailable(format!(
                "pm-engine-service {} worker, original media resolver and encoded results",
                operation.tool()
            ))
        })?;
        let engine = engine.clone();
        let request = MediaRequest {
            operation,
            snapshot: snapshot.clone(),
            arguments: args.clone(),
            asset,
            layer,
        };
        Ok((
            snapshot,
            Box::new(move || crate::media_tools::run(engine.as_ref(), &request)),
        ))
    }
    pub fn export_video(&self, id: &str, args: &Value) -> Result<Value> {
        run_video(self.export_child.as_ref(), &self.video_request(id, args)?)
    }
    pub fn export_captions(&self, id: &str, args: &Value) -> Result<Value> {
        let p = self.read_document(id)?;
        let layer = p["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|l| l["id"] == args["layerId"] && l["type"] == "captions")
            .ok_or_else(|| Error::invalid("Read a captions layer ID from get_project_state."))?;
        let format = args["format"].as_str().unwrap_or("srt");
        let from = layer["from"].as_f64().unwrap_or(0.);
        let source_cues = || {
            let mut n = 0;
            pm_captions::normalize_cues(&layer["d"]["cues"], &mut || {
                n += 1;
                format!("c{n}")
            })
        };
        // The sentences to translate, in composition seconds.
        if args["sentences"] == true {
            let list: Vec<Value> = pm_captions::deliver::sentences(&source_cues())
                .iter()
                .enumerate()
                .map(|(i, w)| json!({"i": i, "text": w.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" "), "start": round(from + w[0].start), "end": round(from + w[w.len() - 1].end)}))
                .collect();
            return Ok(json!({"layerId": layer["id"], "sentences": list}));
        }
        // A translation, one line per sentence: re-timed to the speech and
        // cut to the rules (composition seconds).
        if let Some(lines) = args["translate"].as_array() {
            let lines: Vec<String> = lines.iter().map(|l| l.as_str().unwrap_or_default().to_owned()).collect();
            let rules: pm_captions::deliver::Rules = serde_json::from_value(args.get("rules").cloned().filter(|r| r.is_object()).unwrap_or(json!({})))
                .map_err(|e| Error::invalid(format!("Caption rules: {e}")))?;
            let timed = pm_captions::deliver::translated(&source_cues(), &lines).map_err(Error::invalid)?;
            let (out, report) = pm_captions::deliver::deliver(&timed, &rules.sane());
            let cues: Vec<Value> = out.iter().map(|c| json!({"start": round(from + c.start), "end": round(from + c.end), "text": c.text})).collect();
            return Ok(json!({"layerId": layer["id"], "cues": cues, "report": report}));
        }
        let mut result = json!({"layerId":layer["id"],"format":format,"cues":layer["d"]["cues"].as_array().map_or(0,Vec::len)});
        // Deliverable rules: the cues re-cut by phrase from their words
        // (characters per line, lines, durations, reading speed, fillers).
        let text = match args.get("rules").filter(|r| r.is_object()) {
            Some(rules) => {
                let rules: pm_captions::deliver::Rules = serde_json::from_value(rules.clone())
                    .map_err(|e| Error::invalid(format!("Caption rules: {e}")))?;
                let (out, report, text) = delivered(layer, format, &rules);
                result["cues"] = json!(out.len());
                if report.over_cps > 0 {
                    // w262: an agent read a stricter maxCps as making it worse.
                    result["note"] = json!(format!(
                        "{} cue(s) read faster than {} characters a second (fastest {}): the speech there is that fast, and those cues already stay up into the pause after them. Only shorter text (rewording) meets it.",
                        report.over_cps, rules.clone().sane().max_cps, report.max_cps
                    ));
                }
                result["report"] = json!(report);
                if args["returnCues"] == true {
                    result["delivered"] = json!(out);
                }
                text
            }
            None => self.export_child.captions(layer, format)?,
        };
        // Written where the person finds their exports, under the name asked.
        if let Some(asked) = args["path"].as_str().filter(|s| !s.trim().is_empty()) {
            std::fs::create_dir_all(&self.exports)?;
            let extension = if format == "vtt" { "vtt" } else { "srt" };
            let stem = std::path::Path::new(asked.trim())
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let stem = stem
                .strip_suffix(&format!(".{extension}"))
                .map(str::to_owned)
                .unwrap_or(stem);
            let name = export_file_name(&self.exports, &stem, extension, args["replace"] == true);
            let path = self.exports.join(&name);
            std::fs::write(&path, text.as_bytes())?;
            result["path"] = json!(path);
            if name != format!("{}.{extension}", stem.trim()) {
                result["note"] = json!(format!("“{}.{extension}” is already in the export folder: written as “{name}” (replace: true writes over it).", stem.trim()));
            }
        }
        result["text"] = json!(text);
        Ok(result)
    }
}
/// A captions layer's cues re-cut to `rules`, and the file text in
/// composition seconds (clipped to the layer's span).
pub fn delivered(
    layer: &Value,
    format: &str,
    rules: &pm_captions::deliver::Rules,
) -> (Vec<pm_captions::CaptionCue>, pm_captions::deliver::Report, String) {
    let mut n = 0;
    let cues = pm_captions::normalize_cues(&layer["d"]["cues"], &mut || {
        n += 1;
        format!("c{n}")
    });
    let (out, report) = pm_captions::deliver::deliver(&cues, rules);
    let from = layer["from"].as_f64().unwrap_or(0.);
    let to = from + layer["dur"].as_f64().unwrap_or(f64::INFINITY);
    let options = pm_captions::WriteOptions {
        offset: from,
        from: Some(from),
        to: Some(to),
        rebase: 0.,
        language: layer["d"]["language"].as_str().map(str::to_owned),
    };
    let kind = if format == "vtt" { pm_captions::CaptionFormat::Vtt } else { pm_captions::CaptionFormat::Srt };
    let text = pm_captions::format_captions(kind, &out, &options);
    (out, report, text)
}
/// An export's file name in `directory`: the name asked for as it was given
/// (spaces, dots, dashes, brackets and any letters kept; only what a file
/// name can't hold — a slash, a colon, control characters, a leading dot —
/// becomes "_"), unless a file of that name is there and `replace` is off:
/// then the name with a fresh suffix, so nothing already there is replaced.
///
/// An empty `extension` names a folder (an image sequence's).
pub fn export_file_name(directory: &std::path::Path, name: &str, extension: &str, replace: bool) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| if matches!(c, '/' | ':' | '\\') || c.is_control() { '_' } else { c })
        .take(120)
        .collect();
    let mut stem = cleaned.trim().trim_start_matches('.').to_owned();
    if stem.is_empty() {
        stem = "Untitled".into();
    }
    let dot = if extension.is_empty() { "" } else { "." };
    let exact = format!("{stem}{dot}{extension}");
    if replace || !directory.join(&exact).exists() {
        return exact;
    }
    let mut n = 2;
    loop {
        let next = format!("{stem} {n}{dot}{extension}");
        if !directory.join(&next).exists() {
            return next;
        }
        n += 1;
    }
}
fn round(n: f64) -> f64 {
    (n * 1000.).round() / 1000.
}
/// `[x0, y0, x1, y1]` fractions of the frame, when given.
pub(crate) fn region_of(v: &Value) -> Option<[f64; 4]> {
    let a = v.as_array().filter(|a| a.len() == 4)?;
    let n: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
    (n.len() == 4 && n.iter().all(|x| x.is_finite())).then(|| [n[0], n[1], n[2], n[3]])
}
fn stamp(n: f64, separator: char) -> String {
    let ms = (n * 1000.).round().max(0.) as u64;
    format!(
        "{:02}:{:02}:{:02}{}{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        separator,
        ms % 1000
    )
}
/// Normalise the tagged caption text/times, sort/de-overlap, then clip to the
/// visible layer interval. IDs/styles/words do not affect exported text.
pub fn captions(layer: &Value, format: &str) -> Result<String> {
    let mut cues = vec![];
    let spaces = regex::Regex::new(r"[\t ]+").unwrap();
    for cue in layer["d"]["cues"].as_array().into_iter().flatten() {
        let finite = |v: Option<&Value>| -> Option<f64> {
            let v = v?;
            if v.as_str()
                .is_some_and(|s| pm_model::json::js_trim(s).is_empty())
            {
                return None;
            }
            let n = match v {
                Value::Null => 0.,
                Value::Bool(b) => {
                    if *b {
                        1.
                    } else {
                        0.
                    }
                }
                Value::Number(n) => n.as_f64()?,
                _ => pm_model::json::string_to_number(
                    &crate::model(v).to_js_string().to_string_lossy(),
                ),
            };
            n.is_finite().then_some(n)
        };
        let (Some(mut start), Some(mut end)) = (finite(cue.get("start")), finite(cue.get("end")))
        else {
            continue;
        };
        if end < start {
            std::mem::swap(&mut start, &mut end)
        }
        start = start.max(0.);
        end = end.max(0.);
        if end - start < 0.04 - 1e-6 {
            continue;
        }
        let raw = cue
            .get("text")
            .filter(|v| !v.is_null())
            .map(|v| crate::model(v).to_js_string().to_string_lossy())
            .unwrap_or_default()
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let text = raw
            .lines()
            .map(|s| pm_model::json::js_trim(&spaces.replace_all(s, " ")).to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            cues.push(((start * 1e6).round() / 1e6, (end * 1e6).round() / 1e6, text));
        }
    }
    cues.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut normal: Vec<(f64, f64, String)> = vec![];
    for cue in cues {
        if let Some(prev) = normal.last_mut()
            && cue.0 < prev.1 - 1e-6
        {
            if cue.0 - prev.0 < 0.04 {
                prev.2.push('\n');
                prev.2.push_str(&cue.2);
                prev.1 = prev.1.max(cue.1);
                continue;
            } else {
                prev.1 = cue.0;
            }
        }
        normal.push(cue);
    }
    let from = layer["from"].as_f64().unwrap_or(0.);
    let to = from + layer["dur"].as_f64().unwrap_or(0.);
    let mut blocks = vec![];
    for (start, end, text) in normal {
        let start = (start + from).max(from);
        let end = (end + from).min(to);
        if end - start < 0.02 {
            continue;
        }
        let start = round(start);
        let end = round(end).max(start + 0.001);
        let text = if format == "vtt" {
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        } else {
            text
        };
        let separator = if format == "vtt" { '.' } else { ',' };
        let prefix = if format == "vtt" {
            String::new()
        } else {
            format!("{}\n", blocks.len() + 1)
        };
        blocks.push(format!(
            "{prefix}{} --> {}\n{text}\n",
            stamp(start, separator),
            stamp(end, separator)
        ));
    }
    if format == "vtt" {
        let language = layer["d"]["language"].as_str().filter(|s| {
            regex::Regex::new(r"^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8})*$")
                .unwrap()
                .is_match(s)
        });
        let header =
            language.map_or_else(|| "WEBVTT\n".into(), |l| format!("WEBVTT\nLanguage: {l}\n"));
        blocks.insert(0, header);
    }
    Ok(blocks.join("\n"))
}

pub(crate) fn run_video(child: &dyn ExportChild, request: &VideoExportRequest) -> Result<Value> {
    let delivered = child.video(request)?;
    let path = &delivered.path;
    let canonical = std::fs::canonicalize(&path)?;
    let directory = std::fs::canonicalize(&request.directory)?;
    // An image sequence is a folder of its frames; everything else one file.
    let sequence = request.options.format == "png-sequence";
    let (bytes, files) = if sequence {
        let mut total = (0, 0);
        for entry in std::fs::read_dir(&canonical)? {
            let meta = entry?.metadata()?;
            if meta.is_file() {
                total = (total.0 + meta.len(), total.1 + 1);
            }
        }
        total
    } else {
        let meta = std::fs::metadata(&canonical)?;
        (if meta.is_file() { meta.len() } else { 0 }, 1)
    };
    if !canonical.starts_with(directory) || bytes == 0 {
        return Err(Error::invalid(
            "Export produced no saved file in the explicit export directory.",
        ));
    }
    let project = &request.snapshot.project;
    let (width, height) = delivered
        .size
        .map_or((project["w"].clone(), project["h"].clone()), |(w, h)| {
            (json!(w), json!(h))
        });
    let fps = delivered.fps.map_or(project["fps"].clone(), |f| json!(f));
    let mut result = json!({"path":path,"projectId":request.snapshot.project_id,"width":width,"height":height,"fps":fps});
    if AUDIO_FORMATS.contains(&request.options.format.as_str()) {
        // Sound only: no picture to describe.
        for key in ["width", "height", "fps"] {
            result.as_object_mut().unwrap().remove(key);
        }
    }
    // What the file is: its codec, size and data rate (w244: an agent
    // couldn't say what it delivered).
    if sequence {
        result["files"] = json!(files);
    }
    result["bytes"] = json!(bytes);
    result["megabytes"] = json!((bytes as f64 / 1e4).round() / 100.);
    if let Some(codec) = &delivered.codec {
        result["codec"] = json!(codec);
    }
    if let Some(seconds) = delivered.seconds.filter(|s| *s > 0.) {
        result["seconds"] = json!((seconds * 1000.).round() / 1000.);
        result["bitrateMbps"] = json!((bytes as f64 * 8. / seconds / 1e4).round() / 100.);
    }
    // v1's result, with what the person would be told when there is any.
    if !delivered.notes.is_empty() {
        result["notes"] = json!(delivered.notes);
    }
    if let Some(captions) = &delivered.captions {
        result["captions"] = captions.clone();
    }
    if let Some(verified) = &delivered.verified {
        result["verified"] = verified.clone();
    }
    Ok(result)
}

/// Optional host-supplied live editor control-plane hooks (wired by `pm-app` in Wave 3C).
/// Every method returns `Option<...>` so standalone/headless sessions run the
/// in-session `SessionControlPlane` fallback by default when `None` is returned.
pub trait McpServices: Send + Sync {
    /// Unified control-plane entrypoint (`"tools.set"`, `"layout.movePanel"`, etc.).
    fn control_call(
        &self,
        _project: Option<&str>,
        _op: &str,
        _args: &Value,
    ) -> Option<Result<Value>> {
        None
    }
    /// Captures an opaque UI state snapshot before a script runs for atomic rollback.
    fn capture_ui_snapshot(&self, _project: Option<&str>) -> Option<Result<Value>> {
        None
    }
    /// Restores a previously captured opaque UI state snapshot on script failure.
    fn restore_ui_snapshot(&self, _project: Option<&str>, _snapshot: &Value) -> Option<Result<()>> {
        None
    }
    /// Register a completed interface-only history step, separate from document undo.
    fn record_ui_history(&self, _project: Option<&str>, _before: &Value, _after: &Value) -> Option<Result<()>> {
        None
    }
    /// Waits for newly published extension registrations to settle and returns health diagnostics.
    fn extension_ready_health(
        &self,
        _project: Option<&str>,
        _ids: &[String],
    ) -> Option<Result<Value>> {
        None
    }
}
