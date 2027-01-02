//! One export as it is asked for, and what it delivered.
use crate::{Error, FrozenProject, Result, captions, jobs::Progress};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
};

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
        let high = match a["studioRender"].as_str() {
            None | Some("fast") => false,
            Some("high") => true,
            Some(_) => return Err(Error::invalid("studioRender is fast or high")),
        };
        if high && a.get("studioQuality").is_some() {
            return Err(Error::invalid("Choose studioRender or studioQuality, not both"));
        }
        Ok(Self {
            name: a["name"].as_str().map(str::to_owned),
            format,
            range: a["range"].as_str().unwrap_or("all").into(),
            audio: a["audio"].as_bool().unwrap_or(true),
            motion_blur: a["motionBlur"].as_bool().unwrap_or(true),
            alpha,
            studio_quality: if high { Some("high".into()) } else { a.get("studioQuality").cloned() },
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
    fn video_progress(&self, _: u64) -> Option<Progress> {
        None
    }
    fn captions(&self, layer: &Value, format: &str) -> Result<String> {
        captions::text(layer, format)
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

/// Takes `file` for one export's own use, told by a file of that name in
/// `taken`, an empty folder of the export's: whether it was still free. The
/// disk decides which names are one ("Voice" and "voice", an accent written
/// two ways).
pub fn take_name(taken: &std::path::Path, file: &str) -> Result<bool> {
    match std::fs::File::create_new(taken.join(file.to_lowercase())) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// The file name of one track's stem: [`export_file_name`]'s, numbered when
/// another file of the same export has it.
pub fn stem_file_name(
    directory: &std::path::Path,
    name: &str,
    extension: &str,
    replace: bool,
    taken: &std::path::Path,
) -> Result<String> {
    let mut file = export_file_name(directory, name, extension, replace);
    let mut n = 2;
    while !take_name(taken, &file)? {
        // A name is cut to 120 characters: its number has to fit in them.
        let number = format!(" {n}");
        let short: String = name.trim().chars().take(120 - number.len()).collect();
        file = export_file_name(directory, &format!("{short}{number}"), extension, replace);
        n += 1;
    }
    Ok(file)
}

/// What `replace` allows a file the export writes.
pub fn overwrite(replace: bool) -> pm_export::Overwrite {
    if replace { pm_export::Overwrite::Replace } else { pm_export::Overwrite::Fail }
}

/// Writes a caption file as an export is: whole or not at all, never over a
/// file it was not told to replace, and a replaced one kept in the archive.
pub(crate) fn write_text(path: &std::path::Path, text: &str, replace: bool) -> Result<()> {
    pm_export::atomic::write_file(path, text.as_bytes(), overwrite(replace)).map_err(|e| Error {
        code: "io_error".into(),
        message: e.to_string(),
        backing: None,
    })
}

pub fn run_video(child: &dyn ExportChild, request: &VideoExportRequest) -> Result<Value> {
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
