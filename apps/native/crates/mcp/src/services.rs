//! Worker-only service boundaries. The app injects its engine/export child;
//! standalone builds fail explicitly when no real host is installed.
use crate::{Automation, CaptureRequest, Error, Result};
pub use pm_exports::{
    AUDIO_FORMATS, ExportChild, FrozenProject, NativeExportChild, SHEET_OPTIONS, VideoDelivered,
    VideoExportRequest, VideoOptions, captions, captions::delivered, export_file_name, overwrite,
    run_video, stem_file_name, take_name,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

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
#[derive(Clone, Debug)]
pub struct Cutout {
    pub path: PathBuf,
    pub person: bool,
    /// The share of the picture the subject fills.
    pub coverage: f64,
    pub frames: u64,
    /// The source's record, less what its cutout can't take over.
    pub source: Value,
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
    /// A cutout is read as the media it was cut out of ([`Cutout::source`]).
    pub cut_out_of: Option<Value>,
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
    pub fn export_captions(&self, id: &str, args: &Value) -> Result<Value> {
        captions::export(&self.read_document(id)?, args, self.export_child.as_ref(), &self.exports)
    }
    pub fn export_video(&self, id: &str, args: &Value) -> Result<Value> {
        run_video(self.export_child.as_ref(), &self.video_request(id, args)?)
    }
}
/// `[x0, y0, x1, y1]` fractions of the frame, when given.
pub(crate) fn region_of(v: &Value) -> Option<[f64; 4]> {
    let a = v.as_array().filter(|a| a.len() == 4)?;
    let n: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
    (n.len() == 4 && n.iter().all(|x| x.is_finite())).then(|| [n[0], n[1], n[2], n[3]])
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
