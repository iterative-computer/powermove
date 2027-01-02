//! Import Media. Probing and byte retention run on the caller's worker. The
//! kernel admits `RetainedAsset` receipts and any placed layers as one
//! transaction: one Undo step, and no asset without its layer.
use crate::{
    Builtins, RetainedAsset,
    svg_import::{self, ImportedSvg, SvgMode},
};
use pm_kernel::commands::transform::FrameFit;
use pm_kernel::{
    Caller, Command, KernelError, LayerCommand, Published, Reply, Request, SelectionCall,
    TransactionError, media_archive::Archive,
};
use pm_model::{Map, Value};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

/// `shared/media-formats.ts`. Formats the engine decodes natively need no proxy.
/// The stills the still path draws (`pm_media::image::read`), EXR, DPX and
/// Photoshop documents at their depth.
const IMAGES: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico", "svg", "tif", "tiff", "heic",
    "heif", "exr", "dpx", "tga", "psd",
];
const AUDIO: &[&str] = &[
    "wav", "mp3", "m4a", "aac", "ogg", "oga", "opus", "weba", "flac", "aif", "aiff", "aifc", "caf",
];
/// Camera raw: named when refused (no raw development in the engine).
const RAW_EXTENSIONS: &[&str] = &[
    "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef",
    "srw", "x3f", "3fr", "iiq", "erf", "mos", "braw", "r3d", "ari",
];
const VIDEO: &[&str] = &[
    "mp4", "mov", "m4v", "webm", "mkv", "avi", "wmv", "asf", "flv", "mpg", "mpeg", "m2v", "mts",
    "m2ts", "ts", "3gp", "3g2", "mxf", "ogv", "dv", "vob",
];
/// What Import Media says of a file it cannot read (a drop of one says
/// why in the status line: "notes.txt · Not a video, …").
const UNSUPPORTED: &str = "Not a video, audio, image or 3D model file Powermove can read";
/// What Import Media says of a camera raw file.
const RAW: &str =
    "Camera raw files can't be imported yet · export TIFF or EXR from your raw developer";
/// Every extension Import Media accepts, for the open panel's filter.
pub fn extensions() -> Vec<&'static str> {
    [
        IMAGES,
        AUDIO,
        VIDEO,
        pm_scene3d::import::path::EXTENSIONS,
        pm_scene3d::import::path::UNSUPPORTED,
    ]
    .concat()
}

/// An HTML `accept` list (`image/*`, `.png`, `video/mp4`) as open-panel
/// extensions; empty when any file is allowed.
pub fn accept_extensions(accept: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for token in accept.split(',').map(|t| t.trim().to_ascii_lowercase()) {
        let listed: &[&str] = match token.as_str() {
            "" => continue,
            "image/*" => IMAGES,
            "video/*" => VIDEO,
            "audio/*" => AUDIO,
            "image/jpeg" => &["jpg", "jpeg"],
            "image/svg+xml" => &["svg"],
            "image/tiff" => &["tif", "tiff"],
            "video/quicktime" => &["mov"],
            "video/x-matroska" => &["mkv"],
            "audio/mpeg" => &["mp3"],
            "audio/mp4" => &["m4a"],
            "audio/wav" | "audio/x-wav" => &["wav"],
            "application/json" => &["json"],
            "text/plain" => &["txt"],
            other => {
                match other.strip_prefix('.').or_else(|| other.split('/').nth(1)) {
                    Some(extension) if !extension.is_empty() && extension != "*" => {
                        out.push(extension.into())
                    }
                    // `*/*` or an unknown wildcard: anything goes.
                    _ => return vec![],
                }
                continue;
            }
        };
        out.extend(listed.iter().map(|e| e.to_string()));
    }
    out.dedup();
    out
}
fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}
fn kind(path: &Path) -> Option<&'static str> {
    let extension = extension(path);
    let has = |list: &[&str]| list.contains(&extension.as_str());
    [
        (IMAGES, "image"),
        (VIDEO, "video"),
        (AUDIO, "audio"),
        (pm_scene3d::import::path::EXTENSIONS, "model"),
        (pm_scene3d::import::path::UNSUPPORTED, "model"),
    ]
    .into_iter()
    .find_map(|(list, kind)| has(list).then_some(kind))
    .or_else(|| pm_scene3d::import::path::supports_extension(&extension).then_some("model"))
}
fn mime(path: &Path, kind: &str) -> String {
    let extension = extension(path);
    match (kind, extension.as_str()) {
        ("model", _) => pm_scene3d::import::path::mime(&extension).into(),
        ("image", "jpg" | "jpeg") => "image/jpeg".into(),
        ("image", "svg") => "image/svg+xml".into(),
        ("image", "tif") => "image/tiff".into(),
        ("image", "exr") => "image/x-exr".into(),
        ("image", "dpx") => "image/x-dpx".into(),
        ("image", "tga") => "image/x-tga".into(),
        ("image", "psd") => "image/vnd.adobe.photoshop".into(),
        ("audio", "aif" | "aifc") => "audio/aiff".into(),
        ("audio", "caf") => "audio/x-caf".into(),
        ("video", "mov") => "video/quicktime".into(),
        ("video", "mkv") => "video/x-matroska".into(),
        ("audio", "mp3") => "audio/mpeg".into(),
        ("audio", "m4a") => "audio/mp4".into(),
        ("audio", "wav") => "audio/wav".into(),
        _ => format!("{kind}/{extension}"),
    }
}

/// The kind Import Media gives a file and the type its bytes are kept as.
pub fn classify(path: &Path) -> Option<(&'static str, String)> {
    kind(path).map(|kind| (kind, mime(path, kind)))
}

/// Folders expand to their media, recursively and in name order.
pub fn expand(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = vec![];
    for path in paths {
        if path.is_dir() {
            let mut entries: Vec<_> = std::fs::read_dir(&path)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|p| {
                    !p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                })
                .collect();
            entries.sort();
            out.extend(expand(entries).into_iter().filter(|p| kind(p).is_some()));
        } else {
            out.push(path);
        }
    }
    out
}

/// File ▸ Import Folder…: each chosen folder becomes a Project folder with
/// its subfolders, in name order. A folder with no media anywhere inside is
/// left out. Answers the folders (parents first) and every media file with
/// the folder it goes in; a loose file goes to the destination.
pub fn folder_tree(
    paths: Vec<PathBuf>,
) -> (
    Vec<pm_panel_media::NewFolder>,
    Vec<(PathBuf, Option<String>)>,
) {
    fn walk(
        paths: Vec<PathBuf>,
        parent: Option<&str>,
        folders: &mut Vec<pm_panel_media::NewFolder>,
        files: &mut Vec<(PathBuf, Option<String>)>,
    ) {
        for path in paths {
            if !path.is_dir() {
                files.push((path, parent.map(str::to_owned)));
                continue;
            }
            let mut entries: Vec<_> = std::fs::read_dir(&path)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|p| {
                    !p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                        && (p.is_dir() || kind(p).is_some())
                })
                .collect();
            // A folder's own files come before its subfolders, each by name.
            entries.sort_by_key(|p| (p.is_dir(), p.clone()));
            let (at, had) = (folders.len(), files.len());
            let id = pm_kernel::new_id("f");
            folders.push(pm_panel_media::NewFolder {
                id: id.clone(),
                name: path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                parent: parent.map(str::to_owned),
            });
            walk(entries, Some(&id), folders, files);
            if files.len() == had {
                folders.truncate(at);
            }
        }
    }
    let (mut folders, mut files) = (vec![], vec![]);
    walk(paths, None, &mut folders, &mut files);
    (folders, files)
}

/// `assetIdentity`: what the Project panel and layers read from an asset,
/// and the file's audio streams. Lengths are measured as an asset with
/// `timing` reads the file.
fn metadata(
    path: &Path,
    kind: &str,
    size: u64,
    timing: pm_media::clip::ClipTiming,
) -> Result<(Value, Vec<pm_protocol::media::AudioStreamFacts>), String> {
    let facts = pm_media::facts::media_facts_as(path, None, timing).map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("The file has no name")?;
    let [w, h] = facts.display_size.unwrap_or([0, 0]);
    let (channels, sample_rate) = facts
        .audio
        .as_ref()
        .map_or((0, 0), |a| (a.channels, a.sample_rate));
    let mut asset = json!({
        "name": name,
        "kind": kind,
        "size": size,
        "dur": facts.duration.unwrap_or(0.),
        "w": w,
        "h": h,
        "channels": channels,
        "sampleRate": sample_rate,
        "playbackProxy": false,
        "playbackProxyVersion": 0,
        "persisted": true,
        "sourcePath": path.to_string_lossy(),
    });
    if kind == "video" {
        asset["hasAudio"] = json!(facts.audio.is_some());
        asset["audioDur"] = json!(facts.audio_duration.unwrap_or(0.));
    }
    // A file with several audio streams (camera and recorder tracks) lists
    // them all, each on: every one is heard until it is switched off.
    if let Some(streams) = pm_media::facts::asset_audio_streams(&facts.audio_streams) {
        asset["audioStreams"] = streams;
    }
    if kind == "image" {
        asset["format"] = json!(extension(path));
    }
    Ok((crate::data::model(&asset)?, facts.audio_streams))
}

/// How an asset record reads its file's times (its `timing` member).
pub fn asset_timing(record: Option<&serde_json::Value>) -> pm_media::clip::ClipTiming {
    pm_media::clip::ClipTiming::of_asset(record.and_then(|r| r["timing"].as_f64()))
}

/// A relinked asset's `audioStreams`: the old member reconciled with the new
/// file (`pm_media::facts::relinked_audio_streams`). The new bytes are the
/// old ones when their hashes agree; without retained old bytes that cannot
/// be told.
pub fn relink_streams(
    asset: &mut serde_json::Value,
    old: Option<&serde_json::Value>,
    streams: &[pm_protocol::media::AudioStreamFacts],
    previous: Option<&pm_kernel::media_archive::Original>,
    original: &pm_kernel::media_archive::Original,
) {
    let same = previous.map(|previous| previous.hash() == original.hash());
    let Some(asset) = asset.as_object_mut() else {
        return;
    };
    match pm_media::facts::relinked_audio_streams(old, streams, same) {
        Some(list) => asset.insert("audioStreams".into(), list),
        None => asset.remove("audioStreams"),
    };
}

/// What the probe proves before any byte is retained.
fn decodes(path: &Path, kind: &str) -> Result<(), String> {
    crate::delivery::probe_media(path, kind)
}

/// A native drop remains readable through an asynchronous import. Only
/// imports that read the files in place register them as durable sources.
pub trait ReceivedMedia: std::fmt::Debug + Send + Sync {
    fn owns(&self, path: &Path) -> bool;
    fn keep(&self, paths: &[PathBuf]);
}

#[derive(Debug, Default)]
pub struct ImportRequest {
    pub paths: Vec<PathBuf>,
    /// Destination Project folder (`None`: the root).
    pub folder: Option<String>,
    /// Relink: exactly one file replaces this asset's bytes.
    pub replace: Option<String>,
    /// `placement`: a layer per file at this time. `None`: Project panel only.
    pub place_at: Option<f64>,
    /// Where the placed layers join the stack (0: the top, the default),
    /// each next file below the one before (a drop between timeline rows).
    pub place_index: Option<usize>,
    /// An explicit model import controls when its 3D layer is placed.
    pub models: bool,
    /// The layer definition an extension asked its asset to place as.
    pub layer_definition: Option<String>,
    /// Import Image Sequence: `paths` are the frames of one clip.
    pub sequence: Option<SequenceImport>,
    /// The placed layer's name and fitted size, instead of the file's.
    pub placed_as: Option<PlacedAs>,
    /// Scratch holding generated `paths`, removed once the import is done.
    pub staged: Option<tempfile::TempDir>,
    pub received: Option<std::sync::Arc<dyn ReceivedMedia>>,
    /// What the status bar says once it lands, instead of the summary.
    pub note: Option<String>,
    /// Layer ▸ Add 3D Layer ▸ Import 3D Model…: each imported model becomes
    /// a 3D layer once its asset lands.
    pub add_3d: bool,
    /// Import Folder: chosen folders stay folders in the Project panel, in
    /// sync with the ones in Finder ([`crate::linked_folders`]). Folders
    /// another app handed over as temporary files are copied instead.
    pub keep_folders: bool,
    /// How far the import has come, for the toolbar's task pill.
    pub progress: ImportProgress,
    /// The files the project's items play from now (the app's resolved
    /// originals): an item not here is missing. A file that is one of them
    /// is that item again ([`known`]).
    pub originals: std::collections::BTreeMap<String, PathBuf>,
    /// How long a placed still lasts (Settings › Media › Still Duration;
    /// `None`: until the composition ends).
    pub still: Option<f64>,
    /// How media whose size differs from the composition lands (Settings ›
    /// Media › Media Not the Frame Size; `None`: at its own size).
    pub fit: Option<FrameFit>,
    /// The Tracks timeline: placed files lie end to end from `place_at`
    /// instead of on top of each other ([`TrackRun`]).
    pub track_run: Option<TrackRun>,
    pub svg: SvgPlacement,
    /// Cut Out Subject: what each of `paths` was cut out of, in order.
    pub cutouts: Vec<CutoutOf>,
}

/// The layer a cutout's file goes right above, as a copy of it that shows
/// the file, and the record of the media it was cut out of.
#[derive(Clone, Debug, Default)]
pub struct CutoutOf {
    pub layer: String,
    pub source: serde_json::Value,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SvgPlacement {
    pub mode: SvgMode,
    pub center: Option<(f64, f64)>,
    pub at: Option<f64>,
}
/// How far an import has come: files read of the total, and the file
/// being read. Shared with whoever shows it; the import only writes.
#[derive(Clone, Debug, Default)]
pub struct ImportProgress(Arc<Mutex<(usize, usize, String)>>);
impl ImportProgress {
    /// Files done, the total (0 before the files are known) and the file
    /// being read.
    pub fn read(&self) -> (usize, usize, String) {
        self.0.lock().map(|p| p.clone()).unwrap_or_default()
    }
    pub(crate) fn set(&self, done: usize, total: usize, file: &str) {
        if let Ok(mut p) = self.0.lock() {
            *p = (done, total, file.to_owned());
        }
    }
}
/// Figma's image fallback: the layer is named for the selection and fitted
/// into the selection's size, keeping the image's aspect.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlacedAs {
    pub name: String,
    pub fit: Option<(f64, f64)>,
}
/// How placed media lands: how long a still lasts (`None`: to the
/// composition's end) and how a picture whose size differs from the
/// composition is placed in its frame (`None`: at its own size, centred).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placing {
    pub still: Option<f64>,
    pub fit: Option<FrameFit>,
}
impl From<Option<f64>> for Placing {
    fn from(still: Option<f64>) -> Self {
        Self { still, fit: None }
    }
}
/// File ▸ Import Image Sequence…'s choice, with the line its progress reads from.
#[derive(Debug, Default)]
pub struct SequenceImport {
    pub fps: f64,
    pub progress: Arc<Mutex<String>>,
}
/// `chooseSequence`'s ordering, in today's words: frame-number order, gaps
/// reported (a missing number shows as Media Offline, never another frame).
pub fn order_sequence(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    use pm_media::image::sequence::ImageSequence;
    if paths.len() < 2 {
        return Err("Choose at least 2 numbered image frames".into());
    }
    match ImageSequence::from_paths(paths) {
        Ok(sequence) => Ok(sequence.frames.into_iter().map(|(_, path)| path).collect()),
        Err(error) => {
            let error = error.to_string();
            Err(match error.split("duplicate frame number ").nth(1) {
                Some(number) => format!("Duplicate frame number {number}"),
                None => "Choose images with the same name and extension, ending in frame \
                    numbers (for example frame_0001.png)"
                    .into(),
            })
        }
    }
}
/// The type a sequence's retained manifest is kept as.
pub const SEQUENCE_MIME: &str = "application/x-powermove-image-sequence";
/// Chosen frames as a sequence read in place: a manifest in scratch
/// (removed when dropped) that the asset retains as its original, and the
/// asset record. Frames are never transcoded: each is read as a still at
/// its own depth when it is drawn.
pub struct ChosenSequence {
    _dir: tempfile::TempDir,
    /// The manifest to retain as the asset's original ([`SEQUENCE_MIME`]).
    pub path: PathBuf,
    /// The asset record.
    pub asset: serde_json::Value,
    /// Numbers in the range with no file, as the status line says them.
    pub missing: Option<String>,
}

/// The Tracks timeline as an import finds it: what each lane holds, so
/// several files imported at once lie end to end on lanes free for them.
#[derive(Clone, Debug, Default)]
pub struct TrackRun {
    /// Each clip's area (audio or not), lane, start and end.
    pub occupied: Vec<(bool, u32, f64, f64)>,
    /// Optional target `(is_audio, lane)` when dropping onto a specific track.
    pub preferred_lane: Option<(bool, u32)>,
}
impl TrackRun {
    /// The lowest lane of the area (at or above any matching `preferred_lane`)
    /// with nothing in `from..end`.
    pub fn lane(&self, audio: bool, from: f64, end: f64) -> u32 {
        let start = self
            .preferred_lane
            .filter(|&(a, _)| a == audio)
            .map_or(0, |(_, lane)| lane);
        (start..)
            .find(|lane| {
                !self.occupied.iter().any(|&(a, l, f, e)| {
                    a == audio && l == *lane && f < end - 1e-6 && e > from + 1e-6
                })
            })
            .unwrap_or(start)
    }
}
/// A file about to be imported: what identifies it.
#[derive(Debug)]
pub(crate) struct Facts {
    pub name: String,
    pub kind: &'static str,
    pub size: u64,
    pub fingerprint: String,
}
/// `None` for what is not a plain media file (a folder, an unknown kind).
fn file_facts(path: &Path) -> Option<Facts> {
    let meta = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file)?;
    let kind = kind(path)?;
    Some(Facts {
        name: path.file_name()?.to_string_lossy().into_owned(),
        kind,
        size: meta.len(),
        fingerprint: pm_kernel::media_archive::sampled_fingerprint(path, meta.len()).ok()?,
    })
}
/// What an imported file already is in the project (v1 `findExistingAsset`).
#[derive(Debug, PartialEq)]
pub(crate) enum Known {
    /// An item that plays from the same content: used again, so a file is
    /// one Project item however often it is imported.
    Present(String),
    /// A missing item this file is: relinked to it.
    Missing(String),
}
/// The item `file` already is, by content (`fingerprint`), which survives a
/// rename. An item kept without one is the same when it plays from a file
/// with the same fingerprint, or, when missing, by v1's rule for such items:
/// the same name, kind and size. A missing match comes first.
pub(crate) fn known(
    assets: &Value,
    originals: &std::collections::BTreeMap<String, PathBuf>,
    file: &Facts,
) -> Option<Known> {
    let mut present = None;
    for (id, record) in assets.as_object()?.iter() {
        let id = id.to_string();
        if record.get("kind").and_then(Value::as_str) != Some(file.kind)
            || record.get("imageSequence").is_some()
        {
            continue;
        }
        let size = record.get("size").and_then(Value::as_f64).map(|s| s as u64);
        let same = match record.get("fingerprint").and_then(Value::as_str) {
            Some(fingerprint) => fingerprint == file.fingerprint,
            None => match originals.get(&id) {
                Some(path) => {
                    size.is_none_or(|s| s == file.size)
                        && std::fs::metadata(path).is_ok_and(|m| m.len() == file.size)
                        && pm_kernel::media_archive::sampled_fingerprint(path, file.size)
                            .is_ok_and(|f| f == file.fingerprint)
                }
                None => {
                    size == Some(file.size)
                        && record
                            .get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|n| n.eq_ignore_ascii_case(&file.name))
                }
            },
        };
        if !same {
            continue;
        }
        if !originals.contains_key(&id) {
            return Some(Known::Missing(id));
        }
        present.get_or_insert(id);
    }
    present.map(Known::Present)
}
/// The project's other missing items whose files are in `folder` (a Locate
/// just found one there), each with its file: by name first, checked by
/// content (or v1's size rule for an item kept without a fingerprint), then
/// any file of its content under another name. Never one file for two items.
fn siblings(
    assets: &Value,
    originals: &std::collections::BTreeMap<String, PathBuf>,
    located: &str,
    folder: &Path,
) -> Vec<(String, PathBuf)> {
    let Some(records) = assets.as_object() else {
        return vec![];
    };
    let files: Vec<(PathBuf, u64)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok().filter(std::fs::Metadata::is_file)?;
            Some((e.path(), meta.len()))
        })
        .collect();
    let mut taken = std::collections::HashSet::new();
    let mut found = vec![];
    for (id, record) in records.iter() {
        let id = id.to_string();
        let kind = record.get("kind").and_then(Value::as_str);
        if id == located
            || originals.contains_key(&id)
            || record.get("imageSequence").is_some()
            || !matches!(kind, Some("image" | "video" | "audio"))
        {
            continue;
        }
        let name = record.get("name").and_then(Value::as_str).unwrap_or("");
        let fingerprint = record.get("fingerprint").and_then(Value::as_str);
        let size = record.get("size").and_then(Value::as_f64).map(|s| s as u64);
        let is = |path: &Path, len: u64| match fingerprint {
            Some(f) => pm_kernel::media_archive::sampled_fingerprint(path, len).is_ok_and(|g| g == f),
            None => size == Some(len),
        };
        let named = files.iter().find(|(path, len)| {
            !taken.contains(path)
                && path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
                && self::kind(path) == kind
                && is(path, *len)
        });
        let renamed = || {
            let wanted: u64 = fingerprint?.split(':').nth(1)?.parse().ok()?;
            files
                .iter()
                .find(|(path, len)| *len == wanted && !taken.contains(path) && is(path, *len))
        };
        if let Some((path, _)) = named.or_else(renamed) {
            taken.insert(path.clone());
            found.push((id, path.clone()));
        }
    }
    found
}

/// An image sequence chosen as File ▸ Import Image Sequence chooses it, for
/// a host that imports it another way (the agent's `import_media`): `path`
/// is the sequence's folder or one of its files (its numbering is read
/// there), `fps` the sheet's Frame Rate (1 to 240). The same checks and
/// refusals as the sheet. `None`: cancelled.
pub fn choose_image_sequence(
    path: &Path,
    fps: f64,
    cancel: &AtomicBool,
) -> Result<Option<ChosenSequence>, String> {
    if !fps.is_finite() || !(1.0..=240.0).contains(&fps) {
        return Err("Choose a frame rate from 1 to 240".into());
    }
    let frame = if path.is_dir() {
        // The folder's first numbered still names the sequence.
        let mut stills: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| kind(p) == Some("image"))
            .collect();
        stills.sort();
        stills
            .into_iter()
            .find(|p| matches!(pm_media::image::sequence::detect(p), Ok(Some(_))))
            .ok_or("This folder has no numbered image frames")?
    } else {
        path.to_path_buf()
    };
    let frames: Vec<PathBuf> = pm_media::image::sequence::detect(&frame)
        .map_err(|e| e.to_string())?
        .ok_or("Choose at least 2 numbered image frames")?
        .frames
        .into_iter()
        .map(|(_, p)| p)
        .collect();
    let sequence = SequenceImport {
        fps,
        progress: Default::default(),
    };
    choose_sequence(&frames, &sequence, cancel)
}
fn choose_sequence(
    paths: &[PathBuf],
    sequence: &SequenceImport,
    cancel: &AtomicBool,
) -> Result<Option<ChosenSequence>, String> {
    use pm_media::image::sequence::{ImageSequence, MAX_FRAMES, Manifest};
    order_sequence(paths)?;
    let chosen = ImageSequence::from_paths(paths).map_err(|e| e.to_string())?;
    if chosen.last().saturating_sub(chosen.first()) >= MAX_FRAMES as i64 {
        return Err(format!(
            "These frames are numbered {} to {}, too far apart to be one sequence. Choose frames numbered closer together.",
            chosen.first(),
            chosen.last()
        ));
    }
    // 23.976 is 24000/1001: the clip's length and frames stay on the grid.
    let rate = pm_time::SUPPORTED_RATES
        .into_iter()
        .find(|r| (r.to_f64() - sequence.fps).abs() < 1e-3)
        .or_else(|| pm_time::Rate::new((sequence.fps * 1000.0).round() as i64, 1000).ok())
        .ok_or("Choose a frame rate above 0")?;
    let fps = rate.to_f64();
    let manifest = Manifest::of(&chosen, rate).map_err(|_| {
        "Choose frames numbered the same way (for example frame_0001.png)".to_owned()
    })?;
    if let Ok(mut progress) = sequence.progress.lock() {
        *progress = "Importing image sequence…".into();
    }
    // The first frame proves the format reads; it gives the clip its size.
    let first = &chosen.frames[0].1;
    decodes(first, "image")?;
    // Every frame is drawn at that size: one of another size is refused now
    // (read from each file's header, not decoded).
    let size_of = |path: &Path| pm_media::image::imageio::pixel_size(path).ok();
    if let Some(expected) = size_of(first) {
        for (_, path) in &chosen.frames[1..] {
            if cancel.load(Ordering::Acquire) {
                return Ok(None);
            }
            if let Some((w, h)) = size_of(path).filter(|size| *size != expected) {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                return Err(format!(
                    "{name} is {w}×{h}, but the sequence’s first frame is {}×{}. Render every frame at one size.",
                    expected.0, expected.1
                ));
            }
        }
    }
    let facts =
        pm_media::facts::media_facts_as(first, None, pm_media::clip::ClipTiming::Presentation)
            .map_err(|e| e.to_string())?;
    let [w, h] = facts.display_size.unwrap_or([0, 0]);
    let size: u64 = chosen
        .frames
        .iter()
        .filter_map(|(_, p)| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    let frames = manifest.frames();
    let asset = json!({
        "name": manifest.name(),
        "kind": "video",
        "size": size,
        "dur": frames as f64 / fps,
        "w": w,
        "h": h,
        "channels": 0,
        "sampleRate": 0,
        "playbackProxy": false,
        "playbackProxyVersion": 0,
        "persisted": true,
        "hasAudio": false,
        "audioDur": 0,
        "format": extension(first),
        "fps": fps,
        "imageSequence": {"fps": fps, "frames": frames, "first": manifest.first, "last": manifest.last},
    });
    let Some(missing) = manifest.missing_until(cancel) else {
        return Ok(None);
    };
    let missing = (!missing.is_empty()).then(|| {
        let ranges: Vec<String> = missing
            .iter()
            .map(|(a, b)| {
                if a == b {
                    a.to_string()
                } else {
                    format!("{a}–{b}")
                }
            })
            .collect();
        let single = missing.len() == 1 && missing[0].0 == missing[0].1;
        format!(
            "{} {} missing",
            if single { "frame" } else { "frames" },
            ranges.join(", ")
        )
    });
    let dir = tempfile::Builder::new()
        .prefix("powermove-image-sequence-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let path = dir.path().join("sequence.json");
    std::fs::write(&path, manifest.to_bytes()).map_err(|e| e.to_string())?;
    Ok(Some(ChosenSequence {
        _dir: dir,
        path,
        asset,
        missing,
    }))
}
/// A sequence asset relinked by choosing one of its files in their new
/// folder: every file numbered as that one is the sequence again, at the
/// rate it was imported at.
struct RelinkedSequence {
    frames: Vec<PathBuf>,
    sequence: SequenceImport,
    /// The first and last number the asset had, when it says.
    was: Option<(i64, i64)>,
}
impl RelinkedSequence {
    /// The status line's word on a range that changed.
    fn range_note(&self, asset: &serde_json::Value) -> Option<String> {
        let number = |key: &str| asset["imageSequence"][key].as_i64();
        let now = (number("first")?, number("last")?);
        let was = self.was.filter(|was| *was != now)?;
        Some(format!(
            "frames {}–{}, were {}–{}",
            now.0, now.1, was.0, was.1
        ))
    }
}
/// `paths` (one numbered still) as the new place of the sequence `record`
/// is, or None when the asset is not a sequence or the file is not one of a
/// numbered set (it then replaces the asset as any file does).
fn relinked_sequence(
    record: Option<&serde_json::Value>,
    paths: &[PathBuf],
) -> Option<RelinkedSequence> {
    let numbers = record?.get("imageSequence")?;
    let [frame] = paths else {
        return None;
    };
    if kind(frame) != Some("image") {
        return None;
    }
    let found = pm_media::image::sequence::detect(frame).ok()??;
    let fps = numbers["fps"]
        .as_f64()
        .or_else(|| record?["fps"].as_f64())
        .filter(|fps| fps.is_finite() && *fps > 0.0)
        .unwrap_or(30.0);
    Some(RelinkedSequence {
        frames: found.frames.into_iter().map(|(_, path)| path).collect(),
        sequence: SequenceImport {
            fps,
            progress: Default::default(),
        },
        was: numbers["first"].as_i64().zip(numbers["last"].as_i64()),
    })
}
/// A 3D model's type, for imports that take models.
fn model_mime(path: &Path) -> Option<&'static str> {
    let extension = extension(path);
    pm_scene3d::import::path::supports_extension(&extension)
        .then(|| pm_scene3d::import::path::mime(&extension))
}
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub imported: Vec<String>,
    /// The imported (or replaced) assets' ids.
    pub assets: Vec<String>,
    /// File name and reason, in the panel's words.
    pub failed: Vec<(String, String)>,
    /// What else a person should know (frames missing from a sequence).
    pub notes: Vec<String>,
    pub cancelled: bool,
    /// Missing items these files were, relinked to them.
    pub relinked: Vec<String>,
    /// Files already in the project as an item that plays: used again.
    pub reused: Vec<String>,
    pub svg: Vec<ImportedSvg>,
}
impl Outcome {
    pub fn summary(&self) -> String {
        let mut parts = vec![];
        match self.imported.len() {
            0 => {}
            1 => parts.push(format!("Imported {}", self.imported[0])),
            n => parts.push(format!("Imported {n} files")),
        }
        match self.relinked.len() {
            0 => {}
            1 => parts.push(format!("Relinked {}", self.relinked[0])),
            n => parts.push(format!("Relinked {n} missing files")),
        }
        match self.reused.len() {
            0 => {}
            1 => parts.push(format!("{} is already in the project", self.reused[0])),
            n => parts.push(format!("{n} files are already in the project")),
        }
        parts.extend(self.notes.iter().cloned());
        parts.extend(
            self.failed
                .iter()
                .map(|(file, why)| format!("{file} · {why}")),
        );
        if self.cancelled {
            parts.push("Import cancelled".into());
        }
        parts.join(" · ")
    }
}
const SWITCHED: &str =
    "Import stopped because you switched projects · import again in the intended project";
const EDIT_OPEN: &str = "Finish the current edit, then import again";
/// Concurrent edits move the revision; the receipts stay valid across retries.
const ADMIT_ATTEMPTS: usize = 8;
/// An open edit or drag refuses admission. Bytes are already retained, so wait
/// it out on this worker: 10 seconds, in steps.
const EDIT_WAITS: usize = 100;
const EDIT_WAIT: std::time::Duration = std::time::Duration::from_millis(100);
/// A panel's drag that took no step for this long was left open: it is kept as
/// it stands and the import goes on.
const EDIT_LEFT: std::time::Duration = std::time::Duration::from_secs(2);

impl Builtins {
    /// Blocks the caller for probing, copying and the actor's reply. Run it on
    /// a worker only. Nothing is admitted unless `document` is still open.
    ///
    /// As v1 did, a file that is already an item is never a second one: a
    /// missing item it is gets relinked to it, and one that plays is used
    /// again (placed, if the import places). A Locate or Replace that
    /// relinks a missing file then looks in that file's folder for the
    /// project's other missing files and relinks those too.
    pub fn import_media(
        &self,
        document: u64,
        profile: &Path,
        mut request: ImportRequest,
        cancel: &AtomicBool,
    ) -> Result<Outcome, String> {
        let assets = || -> Result<Value, String> {
            let published = self.broker.kernel.published(&self.broker.project).ok_or(SWITCHED)?;
            Ok(published
                .snapshot
                .root()
                .and_then(|r| r.get("assets"))
                .map(|a| a.to_value())
                .unwrap_or(Value::Null))
        };
        if request.keep_folders
            && request.received.is_none()
            && request.replace.is_none()
            && !request.paths.is_empty()
            && request.paths.iter().all(|path| path.is_dir())
        {
            let into = request.folder.as_deref();
            return self.link_folders(document, &request.paths, into, &request.progress, cancel);
        }
        let originals = request.originals.clone();
        if let Some(replaced) = request.replace.clone() {
            let chosen = request.paths.first().cloned();
            // A Locate that chose other content than the item had: allowed
            // (it is a Replace then), and said.
            let differs = request.sequence.is_none()
                && !originals.contains_key(&replaced)
                && chosen.as_deref().and_then(file_facts).is_some_and(|facts| {
                    assets().ok().is_some_and(|a| {
                        a.get(&replaced)
                            .and_then(|r| r.get("fingerprint"))
                            .and_then(Value::as_str)
                            .is_some_and(|f| f != facts.fingerprint)
                    })
                });
            let mut outcome = self.import_once(document, profile, request, cancel)?;
            if outcome.cancelled || outcome.assets.is_empty() {
                return Ok(outcome);
            }
            if differs {
                outcome
                    .notes
                    .push("The file chosen is not the one that went missing".into());
            }
            // A missing item's file found: it is relinked, not imported.
            if !originals.contains_key(&replaced) {
                outcome.relinked = std::mem::take(&mut outcome.imported);
            }
            let Some(folder) = chosen.as_deref().and_then(Path::parent) else {
                return Ok(outcome);
            };
            let mut more = 0;
            for (id, path) in siblings(&assets()?, &originals, &replaced, folder) {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                let relink = ImportRequest {
                    paths: vec![path],
                    replace: Some(id),
                    ..Default::default()
                };
                if self
                    .import_once(document, profile, relink, cancel)
                    .is_ok_and(|o| !o.assets.is_empty())
                {
                    more += 1;
                }
            }
            if more > 0 {
                outcome.notes.push(format!(
                    "Relinked {more} more from the same folder"
                ));
            }
            return Ok(outcome);
        }
        if request.sequence.is_some() || request.staged.is_some() {
            return self.import_once(document, profile, request, cancel);
        }
        let received = request.received.clone();
        let known_now = assets()?;
        let (mut relink, mut reuse) = (vec![], vec![]);
        let mut fresh = vec![];
        for path in std::mem::take(&mut request.paths) {
            match file_facts(&path)
                .and_then(|facts| known(&known_now, &originals, &facts).map(|k| (k, facts.name)))
            {
                Some((Known::Missing(id), name)) => relink.push((id, path, name)),
                Some((Known::Present(id), name)) => reuse.push((id, path, name)),
                None => fresh.push(path),
            }
        }
        let (place_at, place_index) = (request.place_at, request.place_index);
        let still = Placing { still: request.still, fit: request.fit };
        let run = request.track_run.clone();
        let svg = request.svg;
        let mut outcome = if fresh.is_empty() {
            Outcome::default()
        } else {
            request.paths = fresh;
            self.import_once(document, profile, request, cancel)?
        };
        let mut placed = vec![];
        for (id, path, name) in relink {
            if cancel.load(Ordering::Acquire) {
                outcome.cancelled = true;
                break;
            }
            let request = ImportRequest {
                paths: vec![path],
                replace: Some(id.clone()),
                received: received.clone(),
                ..Default::default()
            };
            match self.import_once(document, profile, request, cancel) {
                Ok(o) if !o.assets.is_empty() => {
                    outcome.relinked.push(name);
                    outcome.assets.push(id.clone());
                    placed.push(id);
                }
                Ok(o) => outcome.failed.extend(o.failed),
                Err(error) => outcome.failed.push((name, error)),
            }
        }
        let mut svg_sources = std::collections::HashMap::new();
        for (id, path, name) in reuse {
            if !outcome.assets.contains(&id) {
                if is_svg_path(&path) {
                    svg_sources.insert(id.clone(), path);
                }
                outcome.assets.push(id.clone());
                placed.push(id);
            }
            if place_at.is_none() {
                outcome.reused.push(name);
            }
        }
        if let Some(at) = place_at
            && !placed.is_empty()
        {
            // In a Tracks run, after the new files that just landed there.
            let at = match &run {
                Some(_) => self.run_end(&outcome.assets, at)?,
                None => at,
            };
            if !outcome.cancelled {
                outcome.svg.extend(self.place_known(
                    document,
                    &placed,
                    at,
                    place_index,
                    still,
                    run.as_ref(),
                    svg,
                    &svg_sources,
                )?);
            }
        }
        Ok(outcome)
    }
    /// Where the layers of `assets` just placed from `at` end (`at` when none
    /// did): the next part of a Tracks run starts there.
    fn run_end(&self, assets: &[String], at: f64) -> Result<f64, String> {
        let published = self.broker.kernel.published(&self.broker.project).ok_or(SWITCHED)?;
        let root = published.snapshot.root().ok_or(SWITCHED)?;
        let layers = pm_kernel::model::comp_node(root, published.snapshot.open_comp().as_deref())
            .and_then(|c| c.get("layers"))
            .map(|l| l.to_value())
            .unwrap_or(Value::Null);
        let number = |l: &Value, k: &str| l.get(k).and_then(Value::as_f64).unwrap_or(0.);
        Ok(layers
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| {
                number(l, "from") >= at - 1e-6
                    && l.get("d")
                        .and_then(|d| d.get("asset").or_else(|| d.get("svgSourceAsset")))
                        .and_then(Value::as_str)
                        .is_some_and(|a| assets.iter().any(|x| x == a))
            })
            .map(|l| number(l, "from") + number(l, "dur"))
            .fold(at, f64::max))
    }
    /// Items already in the project, placed as an import places its new ones,
    /// in one Undo step, and selected.
    #[allow(clippy::too_many_arguments)]
    fn place_known(
        &self,
        document: u64,
        assets: &[String],
        at: f64,
        index: Option<usize>,
        still: Placing,
        run: Option<&TrackRun>,
        svg: SvgPlacement,
        svg_sources: &std::collections::HashMap<String, PathBuf>,
    ) -> Result<Vec<ImportedSvg>, String> {
        let project = &self.broker.project;
        let published = self.broker.kernel.published(project).ok_or(SWITCHED)?;
        if published.snapshot.doc_id != document {
            return Err(SWITCHED.into());
        }
        let mut records = published
            .snapshot
            .root()
            .and_then(|r| r.get("assets"))
            .map(|a| a.to_value())
            .unwrap_or(Value::Null);
        if let Some(records) = records.as_object_mut() {
            for (id, path) in svg_sources {
                let Some(record) = records.get_mut(id.as_str()).and_then(Value::as_object_mut)
                else {
                    continue;
                };
                record.insert("sourcePath", Value::from(path.to_string_lossy().as_ref()));
                if let Some(file) = path.file_name() {
                    record.insert("name", Value::from(file.to_string_lossy().as_ref()));
                }
            }
        }
        let items: Vec<(&str, &Value)> = assets
            .iter()
            .filter_map(|id| Some((id.as_str(), records.get(id)?)))
            .collect();
        let (layers, mut commands, notices) = placement(
            &published,
            &items,
            &std::collections::HashMap::new(),
            at,
            index,
            None,
            still,
            run,
            svg,
        )
        .ok_or("Open a project first")?;
        commands.extend(pm_panel_timeline::into_open_group(&published, &layers, at));
        let call = pm_kernel::Call::Transact {
            label: Some("Add to Timeline".into()),
            expected_revision: Some(published.revision()),
            body: pm_kernel::WriteBody::Commands(commands),
        };
        match self
            .broker
            .kernel
            .call(project, Request::new(Caller::native(), call).with_document(document))
            .wait()
        {
            Some(Ok(ack)) => {
                if let Reply::Throw(error) = ack.reply {
                    return Err(error.to_string());
                }
            }
            Some(Err(error)) => return Err(format!("{error:?}")),
            None => return Err("Project closed".into()),
        }
        let selection = SelectionCall::Layers { ids: layers, add: false };
        let _ = self
            .broker
            .kernel
            .call(project, Request::new(Caller::native(), selection).with_document(document))
            .wait();
        Ok(notices)
    }
    /// One import as asked: each file a new item, or `replace`'s new file.
    fn import_once(
        &self,
        document: u64,
        profile: &Path,
        mut request: ImportRequest,
        cancel: &AtomicBool,
    ) -> Result<Outcome, String> {
        let project = self.broker.project.clone();
        let archive = Archive::open(profile).map_err(|e| e.to_string())?;
        let mut outcome = Outcome::default();
        let mut items = vec![];
        // A relink retains the old bytes and reads which of the old file's
        // audio streams were heard and how the asset reads its file's times.
        let mut timing = pm_media::clip::ClipTiming::Presentation;
        let mut relinked = None;
        let (previous, old_streams) = match &request.replace {
            Some(id) => {
                let published = self.broker.kernel.published(&project).ok_or(SWITCHED)?;
                let entry = published.media.get(id).cloned();
                let previous = entry
                    .map(|entry| archive.retain_entry(&entry))
                    .transpose()
                    .map_err(|e| e.to_string())?;
                let record = published
                    .snapshot
                    .root()
                    .and_then(|root| root.get("assets")?.get(id))
                    .map(|record| crate::data::wire(&record.to_value()));
                timing = asset_timing(record.as_ref());
                if request.sequence.is_none() {
                    relinked = relinked_sequence(record.as_ref(), &request.paths);
                }
                let streams = record.and_then(|record| record.get("audioStreams").cloned());
                (previous, streams)
            }
            None => (None, None),
        };
        let chosen = match (&request.sequence, &relinked) {
            (Some(sequence), _) => Some(choose_sequence(&request.paths, sequence, cancel)?),
            (None, Some(relinked)) => Some(choose_sequence(
                &relinked.frames,
                &relinked.sequence,
                cancel,
            )?),
            (None, None) => None,
        };
        let sequence = match chosen {
            Some(None) => {
                outcome.cancelled = true;
                return Ok(outcome);
            }
            Some(Some(sequence)) => Some(sequence),
            None => None,
        };
        let (mut folders, mut folder_of) = (vec![], std::collections::HashMap::new());
        let paths = match &sequence {
            Some(sequence) => vec![sequence.path.clone()],
            None if request.keep_folders && request.replace.is_none() => {
                let (made, files) = folder_tree(std::mem::take(&mut request.paths));
                folders = made;
                files
                    .into_iter()
                    .map(|(path, folder)| {
                        if let Some(folder) = folder {
                            folder_of.insert(path.clone(), folder);
                        }
                        path
                    })
                    .collect()
            }
            None => expand(std::mem::take(&mut request.paths)),
        };
        let total = paths.len();
        let mut above = vec![];
        for (done, path) in paths.into_iter().enumerate() {
            if cancel.load(Ordering::Acquire) {
                outcome.cancelled = true;
                break;
            }
            let name = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            request.progress.set(done, total, &name);
            if let Some(error) = pm_scene3d::import::path::unsupported(&path) {
                outcome.failed.push((name, error));
                continue;
            }
            let prepared = if kind(&path) == Some("model") {
                match pm_scene3d::import::path::prepare(&path) {
                    Ok(model) => Some(model),
                    Err(error) => {
                        outcome.failed.push((name, error.to_string()));
                        continue;
                    }
                }
            } else {
                None
            };
            let staged_model = prepared
                .as_ref()
                .map(|model| {
                    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
                    let file = dir.path().join(&model.name);
                    std::fs::write(&file, &model.bytes).map_err(|e| e.to_string())?;
                    Ok::<_, String>((dir, file))
                })
                .transpose()?;
            let retained_path = staged_model
                .as_ref()
                .map_or(path.as_path(), |(_, p)| p.as_path());
            let model = prepared.as_ref().and_then(|_| model_mime(retained_path));
            let kind = match &sequence {
                Some(_) => Some("video"),
                None => kind(&path).or(model.map(|_| "model")),
            };
            let Some(kind) = kind else {
                let raw = RAW_EXTENSIONS.contains(&extension(&path).as_str());
                outcome
                    .failed
                    .push((name, if raw { RAW } else { UNSUPPORTED }.into()));
                continue;
            };
            let type_ = match (&sequence, model) {
                (Some(_), _) => SEQUENCE_MIME.to_owned(),
                (None, Some(model)) => model.to_owned(),
                (None, None) => mime(&path, kind),
            };
            // A sequence's first frame was read when it was chosen.
            let retained = (if model.is_some() || sequence.is_some() {
                Ok(())
            } else {
                decodes(&path, kind)
            })
            .and_then(|()| {
                let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
                let (mut asset, streams) = if let Some(sequence) = &sequence {
                    (sequence.asset.clone(), vec![])
                } else {
                    match model {
                        // A model has no media facts; the scene system reads its bytes.
                        Some(_) => (
                            json!({"name":name,"kind":"model","format":extension(retained_path),"size":size,"persisted":true,
                            "native3dSourceFormat":extension(&path),"sourcePath":path.to_string_lossy()}),
                            vec![],
                        ),
                        None => {
                            let (asset, streams) = metadata(&path, kind, size, timing)?;
                            (crate::data::wire(&asset), streams)
                        }
                    }
                };
                // Its identity, as v1 kept it: a later import of the same
                // file finds this item (`known`).
                if sequence.is_none()
                    && let Ok(fingerprint) = pm_kernel::media_archive::sampled_fingerprint(&path, size)
                {
                    asset["fingerprint"] = json!(fingerprint);
                }
                // A new clip's times address the file's presentation. A
                // relinked asset keeps the reading its edits were made with:
                // the merge leaves its `timing` member (or its absence) alone.
                if request.replace.is_none()
                    && sequence.is_none()
                    && matches!(kind, "video" | "audio")
                {
                    asset["timing"] = json!(pm_media::clip::ClipTiming::imported());
                    mark_new_video(&mut asset, pm_render::footage::detected_camera_log(&path));
                }
                if let Some(cutout) = request.cutouts.get(done) {
                    read_as_source(&mut asset, &cutout.source);
                }
                if let Some(definition) = &request.layer_definition {
                    asset["layerDefinition"] = json!(definition);
                }
                if let Some(folder) = folder_of.get(&path) {
                    asset["folder"] = json!(folder);
                }
                // Generated and received copies go into the archive. The
                // received path is only a source for a read-in-place sequence.
                if (request.staged.is_some()
                    || (sequence.is_none()
                        && request
                            .received
                            .as_ref()
                            .is_some_and(|received| received.owns(&path))))
                    && let Some(asset) = asset.as_object_mut()
                {
                    asset.remove("sourcePath");
                }
                Ok((asset, streams))
            })
            .and_then(|(mut asset, streams)| {
                let original = archive
                    .retain_path(retained_path, &type_, cancel)
                    .map_err(|e| e.to_string())?;
                if request.replace.is_some() {
                    relink_streams(
                        &mut asset,
                        old_streams.as_ref(),
                        &streams,
                        previous.as_ref(),
                        &original,
                    );
                }
                Ok(RetainedAsset {
                    id: pm_kernel::new_id("a"),
                    metadata: crate::data::model(&asset)?,
                    original,
                    previous: previous.clone(),
                })
            });
            match retained {
                Ok(item) => {
                    if let Some(cutout) = request.cutouts.get(done) {
                        above.push((cutout.layer.clone(), item.id.to_string()));
                    }
                    items.push(item);
                }
                Err(error) => outcome.failed.push((name, error)),
            }
        }
        request.progress.set(total, total, "");
        if items.is_empty() {
            return Ok(outcome);
        }
        // A folder whose every file was refused is not made.
        let mut used: std::collections::HashSet<String> = items
            .iter()
            .filter_map(|item| Some(item.metadata.get("folder")?.as_str()?.to_owned()))
            .collect();
        for folder in folders.iter().rev() {
            if used.contains(&folder.id)
                && let Some(parent) = &folder.parent
            {
                used.insert(parent.clone());
            }
        }
        folders.retain(|folder| used.contains(&folder.id));
        let into = pm_panel_media::Destination {
            folder: request.folder.clone(),
            new_folders: folders,
        };
        // Each with its asset: two clips of one file have cutouts of one name.
        let mut names: Vec<(String, String)> = items
            .iter()
            .filter_map(|item| Some((item.id.to_string(), item.metadata.get("name")?.as_str()?.to_owned())))
            .collect();
        let mut assets: Vec<String> = match &request.replace {
            Some(id) => vec![id.clone()],
            None => items.iter().map(|item| item.id.to_string()).collect(),
        };
        let (mut attempt, mut waits) = (0, 0);
        let (layers, notices) = loop {
            attempt += 1;
            let published = self.broker.kernel.published(&project).ok_or(SWITCHED)?;
            if published.snapshot.doc_id != document {
                return Err(SWITCHED.into());
            }
            let stamp = pm_panel_media::Catalog::published(&published)
                .map_err(|_| "The project's media could not be read")?
                .stamp;
            if !above.is_empty() {
                let root = published.snapshot.root().ok_or(SWITCHED)?;
                // A cutout whose layer is gone by now has nowhere to go, and one
                // locked can't be copied. Neither costs the others.
                let mut why = LAYER_GONE;
                above.retain(|(layer, asset)| {
                    why = match pm_kernel::model::find_layer(root, layer) {
                        None => LAYER_GONE,
                        Some(at) if pm_kernel::model::is_locked(root, &at) => LAYER_LOCKED,
                        Some(_) => return true,
                    };
                    if let Some(at) = items.iter().position(|item| item.id.to_string() == *asset) {
                        let item = items.remove(at);
                        let name = item.metadata.get("name").and_then(Value::as_str).unwrap_or_default();
                        names.retain(|(id, _)| id != asset);
                        assets.retain(|a| a != asset);
                        outcome.failed.push((name.to_owned(), why.into()));
                    }
                    false
                });
                if above.is_empty() {
                    return Err(why.into());
                }
            }
            let cutouts = (!above.is_empty()).then(|| cutout_commands(&published, &above)).transpose()?;
            let label = cutouts.is_some().then_some("Cut Out Subject");
            let model_only = request.place_at.is_none() && !request.models && !request.add_3d;
            let (layers, place, notices) = match request
                .place_at
                .or_else(|| model_only.then_some(0.))
                .filter(|_| request.replace.is_none())
            {
                Some(at) => {
                    let retained_paths: std::collections::HashMap<&str, PathBuf> = items
                        .iter()
                        .map(|i| (i.id.as_str(), i.original.path()))
                        .collect();
                    let items: Vec<(&str, &Value)> = items
                        .iter()
                        .filter(|i| {
                            !model_only
                                || i.metadata.get("kind").and_then(Value::as_str) == Some("model")
                        })
                        .map(|i| (i.id.as_str(), &i.metadata))
                        .collect();
                    let (layers, mut place, notices) = placement(
                        &published,
                        &items,
                        &retained_paths,
                        at,
                        request.place_index,
                        request.placed_as.as_ref(),
                        Placing { still: request.still, fit: request.fit },
                        request.track_run.as_ref(),
                        request.svg,
                    )
                    .ok_or(SWITCHED)?;
                    place.extend(pm_panel_timeline::into_open_group(&published, &layers, at));
                    (layers, place, notices)
                }
                None => (vec![], vec![], vec![]),
            };
            let (layers, place) = cutouts.unwrap_or((layers, place));
            let reply = self
                .admit_media_as(
                    label,
                    &stamp,
                    items.clone(),
                    &into,
                    request.replace.clone(),
                    place,
                    Caller::native(),
                )?
                .wait()
                .ok_or("Project closed")?;
            let stale = self
                .broker
                .kernel
                .published(&project)
                .is_some_and(|p| p.revision() != stamp.revision);
            match reply.map(|ack| ack.reply) {
                Ok(Reply::Throw(error)) if edit_open(&error) => {
                    waits += 1;
                    if cancel.load(Ordering::Acquire) {
                        outcome.cancelled = true;
                        return Ok(outcome);
                    }
                    // A panel's drag whose release never arrived would hold
                    // every import back for good.
                    let settle = pm_kernel::GestureCall::Settle { idle: EDIT_LEFT };
                    let _ = self
                        .broker
                        .kernel
                        .call(&project, Request::new(Caller::native(), settle))
                        .wait();
                    if waits >= EDIT_WAITS {
                        return Err(EDIT_OPEN.into());
                    }
                    attempt -= 1;
                    std::thread::sleep(EDIT_WAIT);
                }
                Ok(Reply::Throw(_)) if stale && attempt < ADMIT_ATTEMPTS => {}
                Ok(Reply::Throw(error)) => return Err(error.to_string()),
                Ok(_) => break (layers, notices),
                Err(_) if stale && attempt < ADMIT_ATTEMPTS => {}
                Err(error) => return Err(error.to_string()),
            }
        };
        if sequence.is_some()
            && let Some(received) = &request.received
        {
            let paths = relinked
                .as_ref()
                .map_or(&request.paths, |relinked| &relinked.frames);
            received.keep(paths);
        }
        if !layers.is_empty() {
            // The import landed; a refused selection does not undo that.
            let selection = SelectionCall::Layers {
                ids: layers,
                add: false,
            };
            let request = Request::new(Caller::native(), selection);
            let _ = self.broker.kernel.call(&project, request).wait();
        }
        outcome.svg = notices;
        outcome.imported = names.into_iter().map(|(_, name)| name).collect();
        outcome.assets = assets;
        if let (Some(relinked), Some(sequence)) = (&relinked, &sequence)
            && let Some(note) = relinked.range_note(&sequence.asset)
        {
            outcome.notes.push(note);
        }
        outcome.notes.extend(sequence.and_then(|s| s.missing));
        Ok(outcome)
    }
}

const LAYER_GONE: &str = "The layer was deleted while its subject was being cut out";
const LAYER_LOCKED: &str = "The layer was locked while its subject was being cut out";

fn layer_name(root: &pm_model::Node, layer: &str) -> Option<String> {
    let at = pm_kernel::model::find_layer(root, layer)?;
    let name = pm_kernel::model::layer_at(root, &at)?.get("name").map(|n| n.to_value());
    Some(name.and_then(|n| n.as_str().map(str::to_owned)).unwrap_or_default())
}

/// A copy right above each layer, showing the asset paired with it: the
/// copies' ids and the commands making them.
fn cutout_commands(
    published: &Published,
    above: &[(String, String)],
) -> Result<(Vec<String>, Vec<Command>), String> {
    let root = published.snapshot.root().ok_or(SWITCHED)?;
    let (mut ids, mut commands) = (vec![], vec![]);
    for (layer, asset) in above {
        let name = layer_name(root, layer).ok_or(LAYER_GONE)?;
        let id = pm_kernel::commands::new_id("L");
        commands.push(
            LayerCommand::Duplicate { layer_ids: vec![layer.clone()], new_ids: vec![id.clone()] }.into(),
        );
        let mut patch = Map::new();
        patch.insert("asset", Value::from(asset.as_str()));
        // The sound stays with the clip.
        patch.insert("embeddedAudio", Value::Bool(false));
        commands.push(
            pm_kernel::ContentCommand::Set { layer_id: id.clone(), patch, time: 0. }.into(),
        );
        let patch = pm_kernel::commands::layers::LayerPatch {
            name: Some(format!("{name} cutout")),
            ..Default::default()
        };
        commands.push(LayerCommand::Set { layer_id: id.clone(), patch }.into());
        ids.push(id);
    }
    Ok((ids, commands))
}
/// A cutout holds its source's own colour codes at its source's own times,
/// so it is read as the source is, with the same Interpret Footage choices.
/// Only its alpha is its own. `source` is the source's record less what its
/// cutout can't take over.
pub fn read_as_source(asset: &mut serde_json::Value, source: &serde_json::Value) {
    let Some(asset) = asset.as_object_mut() else {
        return;
    };
    for key in ["timing", "videoColor", "cameraLog", "interpret"] {
        match source.get(key) {
            Some(value) => asset.insert(key.into(), value.clone()),
            None => asset.remove(key),
        };
    }
    // Beside its source in the Project panel.
    if let Some(folder) = source.get("folder").filter(|f| f.is_string()) {
        asset.insert("folder".into(), folder.clone());
    }
    // As long and as large as its source, which those choices count in.
    for key in ["dur", "w", "h"] {
        if let Some(value) = source.get(key).filter(|v| v.as_f64().is_some_and(|v| v > 0.)) {
            asset.insert(key.into(), value.clone());
        }
    }
    if let Some(interpret) = asset.get_mut("interpret").and_then(|i| i.as_object_mut()) {
        for key in ["alpha", "alphaMatte", "gainMap"] {
            interpret.remove(key);
        }
    }
}

/// Whether `asset`, a cutout in the project already, is read as a new one of
/// `source` would be ([`read_as_source`]).
pub fn reads_as_source(asset: &serde_json::Value, source: &serde_json::Value) -> bool {
    let mut anew = asset.clone();
    read_as_source(&mut anew, source);
    ["timing", "videoColor", "cameraLog", "interpret"].iter().all(|key| anew.get(key) == asset.get(key))
}

/// What a transient edit refuses, as opposed to what retrying cannot fix.
fn edit_open(error: &KernelError) -> bool {
    matches!(
        error,
        KernelError::Guard(_) | KernelError::Transaction(TransactionError::GestureInProgress)
    )
}

/// Project items placed on the timeline (dragged from the Project panel):
/// a layer per media asset as an import places it, a precomposition per
/// composition, at `at` from `index` in the stack. New layer ids and the
/// commands adding them; `Err` says in a sentence why nothing can be placed.
pub fn place_items(
    published: &Published,
    assets: &[String],
    compositions: &[String],
    at: f64,
    index: Option<usize>,
    still: impl Into<Placing>,
) -> Result<(Vec<String>, Vec<Command>), String> {
    let (layers, commands, _) = place_items_with_svg(
        published,
        assets,
        compositions,
        at,
        index,
        still,
        SvgPlacement::default(),
    )?;
    Ok((layers, commands))
}

pub fn place_items_with_svg(
    published: &Published,
    assets: &[String],
    compositions: &[String],
    at: f64,
    index: Option<usize>,
    still: impl Into<Placing>,
    svg: SvgPlacement,
) -> Result<(Vec<String>, Vec<Command>, Vec<ImportedSvg>), String> {
    place_items_in_tracks(published, assets, compositions, at, index, still, None, svg)
}

#[allow(clippy::too_many_arguments)]
pub fn place_items_in_tracks(
    published: &Published,
    assets: &[String],
    compositions: &[String],
    at: f64,
    index: Option<usize>,
    still: impl Into<Placing>,
    run: Option<&TrackRun>,
    svg: SvgPlacement,
) -> Result<(Vec<String>, Vec<Command>, Vec<ImportedSvg>), String> {
    let root = published.snapshot.root().ok_or("Open a project first")?;
    let records = root
        .get("assets")
        .map(|a| a.to_value())
        .unwrap_or(Value::Null);
    let items: Vec<(&str, &Value)> = assets
        .iter()
        .filter_map(|id| Some((id.as_str(), records.get(id)?)))
        .collect();
    let (mut layers, mut commands, notices) = placement(
        published,
        &items,
        &std::collections::HashMap::new(),
        at,
        index,
        None,
        still.into(),
        run,
        svg,
    )
    .ok_or("Open a project first")?;
    let open = published.snapshot.open_comp();
    let comps = root
        .get("comps")
        .map(|c| c.to_value())
        .unwrap_or(Value::Null);
    let mut comp_at = at;
    for (n, id) in compositions.iter().enumerate() {
        if open.as_deref() == Some(id.as_str()) {
            return Err("A composition can't be placed inside itself".into());
        }
        let comp = comps
            .get(id)
            .ok_or("That composition is no longer in the project")?;
        let number =
            |key: &str, default: f64| comp.get(key).and_then(Value::as_f64).unwrap_or(default);
        let dur = number("dur", 1.);
        let mut content = Map::new();
        content.insert("comp", Value::from(id.as_str()));
        content.insert("w", Value::from(number("w", 1920.)));
        content.insert("h", Value::from(number("h", 1080.)));
        let track = run.map(|r| r.lane(false, comp_at, comp_at + dur));
        let from = run.map(|_| comp_at);
        if run.is_some() {
            comp_at += dur;
        }
        let layer = pm_kernel::commands::new_id("L");
        layers.push(layer.clone());
        commands.push(
            LayerCommand::Add(Box::new(pm_kernel::commands::layers::AddLayer {
                id: layer,
                layer_type: "precomp".into(),
                comp: None,
                name: comp.get("name").and_then(Value::as_str).map(str::to_owned),
                from,
                duration: Some(dur),
                content,
                properties: Map::new(),
                color: None,
                index: index.map(|i| i + items.len() + n),
                parent: None,
                blend: None,
                motion_blur: None,
                visible: None,
                shy: None,
                collapsed: None,
                track,
                time: at,
            }))
            .into(),
        );
    }
    if layers.is_empty() {
        return Err("Nothing here can be placed on the timeline".into());
    }
    commands.extend(pm_panel_timeline::into_open_group(published, &layers, at));
    Ok((layers, commands, notices))
}

/// Project panel ▸ New Comp from Selection (v1 `PM.Comps.fromAsset`): a
/// composition the size of the media and as long as it (a still: as long
/// as the open composition), at the open composition's frame rate, named
/// after the file, holding the media as its one layer from 0, in one Undo
/// step. The new composition's id, the layer's, and the commands.
pub fn comp_from_asset(
    published: &Published,
    asset: &str,
) -> Result<(String, Vec<String>, Vec<Command>), String> {
    let root = published.snapshot.root().ok_or("Open a project first")?;
    let record = root
        .get("assets")
        .and_then(|a| a.get(asset))
        .map(|n| n.to_value())
        .ok_or("That media is no longer in the project")?;
    if matches!(
        record.get("kind").and_then(Value::as_str),
        Some("audio" | "model")
    ) {
        return Err("A composition can't be made from audio or a 3D model".into());
    }
    let field = |key: &str| record.get(key).and_then(Value::as_f64).filter(|n| *n > 0.);
    let file = record.get("name").and_then(Value::as_str).unwrap_or("Comp");
    let name = Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(file);
    let comp_id = pm_kernel::commands::new_id("C");
    let create = pm_kernel::CompCommand::Create {
        comp_id: comp_id.clone(),
        settings: pm_kernel::commands::comps::NewComp {
            name: Some(name.to_owned()),
            width: field("w"),
            height: field("h"),
            // The open composition's (the kernel's default), as v1.
            fps: None,
            duration: field("dur").map(|d| d.clamp(0.1, 3600.)),
            background: None,
        },
    };
    let (layers, mut commands, _) = placement(
        published,
        &[(asset, &record)],
        &std::collections::HashMap::new(),
        0.,
        None,
        None,
        Placing::default(),
        None,
        SvgPlacement {
            center: field("w").zip(field("h")).map(|(w, h)| (w / 2., h / 2.)),
            ..Default::default()
        },
    )
    .ok_or("Open a project first")?;
    for command in &mut commands {
        match command {
            Command::Layer(LayerCommand::Add(add)) => add.comp = Some(comp_id.clone()),
            Command::Layer(LayerCommand::Svg(block)) => block.comp = Some(comp_id.clone()),
            _ => {}
        }
    }
    commands.insert(0, Command::Comp(create));
    Ok((comp_id, layers, commands))
}

fn svg_property(value: Value) -> Value {
    let mut prop = Map::new();
    prop.insert("v", value);
    prop.insert("kf", Value::Array(vec![]));
    Value::Object(prop)
}

fn is_svg_asset(published: &Published, id: &str, asset: &Value) -> bool {
    if asset
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| is_svg_path(Path::new(name)))
    {
        return true;
    }
    published
        .media
        .get(id)
        .is_some_and(|entry| {
            entry
                .media_type
                .as_str()
                .is_some_and(|m| m.eq_ignore_ascii_case("image/svg+xml"))
        })
}

fn read_svg_bytes(
    published: &Published,
    id: &str,
    asset: &Value,
    retained_paths: &std::collections::HashMap<&str, PathBuf>,
) -> Option<Vec<u8>> {
    if let Some(path) = retained_paths.get(id)
        && let Ok(bytes) = std::fs::read(path)
    {
        return Some(bytes);
    }
    if let Some(entry) = published.media.get(id) {
        match &entry.source {
            pm_kernel::project_io::MediaSource::Memory(bytes) => return Some(bytes.to_vec()),
            pm_kernel::project_io::MediaSource::File { path, .. } => {
                if let Ok(bytes) = std::fs::read(path) {
                    return Some(bytes);
                }
            }
            pm_kernel::project_io::MediaSource::Embedded {
                file,
                offset,
                length,
                ..
            } => {
                use std::io::{Read, Seek, SeekFrom};
                if let Ok(mut f) = std::fs::File::open(&file.path)
                    && f.seek(SeekFrom::Start(*offset)).is_ok()
                {
                    let mut bytes = Vec::with_capacity((*length).min(64 * 1024 * 1024) as usize);
                    if f.take(*length).read_to_end(&mut bytes).is_ok() {
                        return Some(bytes);
                    }
                }
            }
        }
    }
    asset
        .get("sourcePath")
        .and_then(Value::as_str)
        .and_then(|path| std::fs::read(path).ok())
}

fn svg_shape_content(bytes: &[u8], fit: Option<(f64, f64)>) -> Option<Map> {
    let doc = pm_media::image::svg::SvgDocument::from_data(bytes).ok()?;
    let vector = doc.extract_vector();
    if vector.paths.is_empty() {
        return None;
    }
    let scale = match fit {
        Some((fw, fh)) if vector.width > 0. && vector.height > 0. => {
            (fw / vector.width).min(fh / vector.height)
        }
        _ => 1.0,
    };
    let mut paths = Vec::with_capacity(vector.paths.len());
    for svg_path in vector.paths {
        let mut p = Map::new();
        for (k, v) in [
            ("x", 0.),
            ("y", 0.),
            ("rotation", 0.),
            ("scaleX", 100.),
            ("scaleY", 100.),
            ("trimStart", 0.),
            ("trimEnd", 100.),
            ("trimOffset", 0.),
            ("copies", 1.),
            ("repeatX", 30.),
            ("repeatY", 0.),
            ("repeatRotation", 0.),
        ] {
            p.insert(k, svg_property(Value::from(v)));
        }
        p.insert("closed", svg_property(Value::Bool(svg_path.closed)));
        p.insert("fill", svg_property(Value::from(svg_path.fill.as_str())));
        p.insert(
            "fillEnabled",
            svg_property(Value::Bool(svg_path.fill_enabled)),
        );
        p.insert(
            "fillOpacity",
            svg_property(Value::from(svg_path.fill_opacity)),
        );
        p.insert("stroke", svg_property(Value::from(svg_path.stroke.as_str())));
        p.insert(
            "strokeWidth",
            svg_property(Value::from(svg_path.stroke_width * scale)),
        );
        p.insert(
            "strokeOpacity",
            svg_property(Value::from(svg_path.stroke_opacity)),
        );
        if let Some(group) = &svg_path.fill_group {
            p.insert("fillGroup", Value::from(group.as_str()));
        }
        if svg_path.fill_rule != "nonzero" || svg_path.fill_group.is_some() {
            p.insert("fillRule", Value::from(svg_path.fill_rule));
        }
        let vertices = svg_path
            .vertices
            .into_iter()
            .map(|v| {
                let mut vp = Map::new();
                for (k, value) in [
                    ("x", v.x * scale),
                    ("y", v.y * scale),
                    ("inX", v.in_x * scale),
                    ("inY", v.in_y * scale),
                    ("outX", v.out_x * scale),
                    ("outY", v.out_y * scale),
                ] {
                    vp.insert(k, svg_property(Value::from(value)));
                }
                let mut vertex = Map::new();
                vertex.insert("id", Value::from(pm_kernel::new_id("v").as_str()));
                vertex.insert("p", Value::Object(vp));
                Value::Object(vertex)
            })
            .collect();
        let mut entry = Map::new();
        entry.insert("id", Value::from(pm_kernel::new_id("path").as_str()));
        entry.insert("name", Value::from(svg_path.name.as_str()));
        entry.insert("parent", Value::Null);
        entry.insert("vertices", Value::Array(vertices));
        entry.insert("p", Value::Object(p));
        paths.push(Value::Object(entry));
    }
    let mut content = Map::new();
    content.insert("w", Value::from(vector.width * scale));
    content.insert("h", Value::from(vector.height * scale));
    content.insert("paths", Value::Array(paths));
    if vector.compound {
        content.insert("compound", Value::Bool(true));
    }
    Some(content)
}

/// `PM.commandForAsset` for each asset: new layer ids and the commands
/// adding them at `at`, from stack `index` down. `None`: no project to
/// place in.
#[allow(clippy::too_many_arguments)]
fn placement(
    published: &Published,
    items: &[(&str, &Value)],
    retained_paths: &std::collections::HashMap<&str, PathBuf>,
    at: f64,
    index: Option<usize>,
    placed_as: Option<&PlacedAs>,
    placing: Placing,
    run: Option<&TrackRun>,
    svg: SvgPlacement,
) -> Option<(Vec<String>, Vec<Command>, Vec<ImportedSvg>)> {
    let root = published.snapshot.root()?;
    let open = published.snapshot.open_comp();
    let composition = pm_kernel::model::comp_node(root, open.as_deref()).unwrap_or(root);
    let number = |key: &str, default: f64| {
        composition
            .get(key)
            .and_then(|n| n.to_value().as_f64())
            .unwrap_or(default)
    };
    let (fps, dur, w, h) = (
        number("fps", 30.),
        number("dur", 1.),
        number("w", 1920.),
        number("h", 1080.),
    );
    // How long each lasts: the whole source, even past the composition
    // end; a still as long as Settings › Media › Still Duration says, else
    // to the composition end.
    let length = |asset: &Value, from: f64| {
        asset
            .get("dur")
            .and_then(Value::as_f64)
            .filter(|n| *n > 0.)
            .unwrap_or_else(|| placing.still.unwrap_or_else(|| (dur - from).max(1. / fps)))
    };
    let audio = |asset: &Value| asset.get("kind").and_then(Value::as_str) == Some("audio");
    // In the Tracks timeline (`run`), one after another from `at`, each
    // area's files on one lane free across their whole run.
    let mut starts = vec![at; items.len()];
    let mut lanes: [Option<u32>; 2] = [None, None];
    if let Some(run) = run {
        let mut next = at;
        for (n, (_, asset)) in items.iter().enumerate() {
            starts[n] = next;
            next += length(asset, next);
        }
        for area in [false, true] {
            let span = items
                .iter()
                .enumerate()
                .filter(|(_, (_, asset))| audio(asset) == area)
                .map(|(n, (_, asset))| (starts[n], starts[n] + length(asset, starts[n])))
                .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)));
            lanes[usize::from(area)] = span.map(|(from, end)| run.lane(area, from, end));
        }
    }
    let mut commands: Vec<Command> = vec![];
    let mut layers = vec![];
    let mut notices = vec![];
    let mut added_rows = 0;
    for (n, &(id, asset)) in items.iter().enumerate() {
        let stack_index = Some(index.unwrap_or_default() + added_rows);
        let field = |key: &str| asset.get(key).and_then(Value::as_f64).filter(|n| *n > 0.);
        let kind = asset.get("kind").and_then(Value::as_str).unwrap_or("image");
        if kind == "model" {
            let layer = pm_kernel::commands::new_id("L");
            let name = asset
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("3D Model");
            commands.push(
                pm_kernel::Scene3dCommand::Apply {
                    selection: vec![],
                    autokey: false,
                    comp: open.clone(),
                    time: at,
                    args: crate::data::model(
                        &json!({"operation":"add_object","id":layer,"name":name,
                    "object":{"source":{"assetId":id},"useSourceMaterials":asset.get("format").and_then(Value::as_str) != Some("obj")}}),
                    )
                    .ok()?,
                }
                .into(),
            );
            if !items[..n]
                .iter()
                .any(|(_, a)| a.get("kind").and_then(Value::as_str) == Some("model"))
            {
                let wire = crate::data::wire(&composition.to_value());
                let existing = wire["layers"].as_array().cloned().unwrap_or_default();
                for args in pm_panel_studio3d::view::starter(&existing, &layer) {
                    commands.push(
                        pm_kernel::Scene3dCommand::Apply {
                            comp: open.clone(),
                            args: crate::data::model(&args).ok()?,
                            selection: vec![],
                            time: at,
                            autokey: false,
                        }
                        .into(),
                    );
                }
            }
            layers.push(layer);
            continue;
        }
        let is_svg = kind == "image" && is_svg_asset(published, id, asset);
        let start = if is_svg {
            svg.at.unwrap_or(starts[n])
        } else {
            starts[n]
        };
        let file = asset.get("name").and_then(Value::as_str).unwrap_or("SVG");
        if is_svg && placed_as.is_none()
            && let Some(bytes) = read_svg_bytes(published, id, asset, retained_paths)
        {
            let place = svg_import::Placement {
                file,
                source: asset.get("sourcePath").and_then(Value::as_str).map(Path::new),
                asset: Some(id),
                at: start,
                duration: length(asset, start),
                center: svg.center.unwrap_or((w / 2., h / 2.)),
                index: stack_index,
                track: lanes[0],
                comp: open.clone(),
                update: None,
            };
            match svg.mode {
                SvgMode::Editable => {
                    if let Ok((notice, command)) = svg_import::plan(&bytes, place) {
                        if let Command::Layer(LayerCommand::Svg(block)) = &command {
                            added_rows += block.layers.len();
                        }
                        layers.push(notice.layer.clone());
                        notices.push(notice);
                        commands.push(command);
                        continue;
                    }
                }
                SvgMode::Image => {
                    if let Ok(doc) = pm_media::image::svg::SvgDocument::from_data(&bytes)
                        && let Ok((layer, command)) = svg_import::flat_image(id, file, doc.size(), &place)
                    {
                        added_rows += 1;
                        layers.push(layer);
                        commands.push(command);
                        continue;
                    }
                }
            }
        }
        let svg_shape = (is_svg && placed_as.is_some())
            .then(|| read_svg_bytes(published, id, asset, retained_paths))
            .flatten()
            .and_then(|bytes| svg_shape_content(&bytes, placed_as.and_then(|p| p.fit)));
        let (layer_type, content) = if let Some(shape_content) = svg_shape {
            ("shape", shape_content)
        } else {
            let mut content = Map::new();
            content.insert("asset", Value::from(id));
            match kind {
                "audio" => {
                    for (key, value) in [("trim", 0.), ("gain", 1.), ("fadeIn", 0.), ("fadeOut", 0.)] {
                        content.insert(key, Value::from(value));
                    }
                }
                "video" => {
                    content.insert("trim", Value::from(0.));
                    content.insert("speed", Value::from(1.));
                    let audio = asset.get("hasAudio").cloned().unwrap_or(Value::Bool(false));
                    content.insert("embeddedAudio", audio);
                }
                _ => {}
            }
            if kind != "audio" {
                let (mut cw, mut ch) = (field("w").unwrap_or(w), field("h").unwrap_or(h));
                if let Some((fw, fh)) = placed_as.and_then(|p| p.fit)
                    && let (Some(aw), Some(ah)) = (field("w"), field("h"))
                {
                    let scale = (fw / aw).min(fh / ah);
                    (cw, ch) = (aw * scale, ah * scale);
                }
                content.insert("w", Value::from(cw));
                content.insert("h", Value::from(ch));
            }
            (
                if kind == "audio" || kind == "video" {
                    kind
                } else {
                    "image"
                },
                content,
            )
        };
        let layer = pm_kernel::commands::new_id("L");
        layers.push(layer.clone());
        // A picture that is not the composition's size lands as the
        // setting says, through Layer ▸ Transform's own command.
        let framed = placing
            .fit
            .filter(|_| layer_type == "image" || layer_type == "video")
            .filter(|_| !is_svg && placed_as.is_none_or(|p| p.fit.is_none()))
            .filter(|_| match (field("w"), field("h")) {
                (Some(aw), Some(ah)) => (aw - w).abs() > 0.5 || (ah - h).abs() > 0.5,
                _ => false,
            })
            .map(|fit| {
                pm_kernel::TransformCommand::Frame {
                    layer_ids: vec![layer.clone()],
                    fit,
                    time: if run.is_some() { start } else { at },
                }
                .into()
            });
        let name = match placed_as {
            Some(placed) => Some(placed.name.clone()),
            None => asset.get("name").and_then(Value::as_str).map(str::to_owned),
        };
        commands.push(
            LayerCommand::Add(Box::new(pm_kernel::commands::layers::AddLayer {
                id: layer,
                layer_type: layer_type.into(),
                comp: None,
                name,
                from: run.map(|_| start),
                duration: Some(length(asset, start)),
                content,
                properties: if is_svg {
                    let (x, y) = svg.center.unwrap_or((w / 2., h / 2.));
                    let mut p = Map::new();
                    p.insert("position.x", Value::from(x));
                    p.insert("position.y", Value::from(y));
                    p
                } else {
                    Map::new()
                },
                color: None,
                index: if is_svg || added_rows > n {
                    stack_index
                } else {
                    index.map(|i| i + n)
                },
                parent: None,
                blend: None,
                motion_blur: None,
                visible: None,
                shy: None,
                collapsed: None,
                track: lanes[usize::from(kind == "audio")],
                time: if is_svg { start } else { at },
            }))
            .into(),
        );
        commands.extend(framed);
        added_rows += 1;
    }
    Some((layers, commands, notices))
}

#[cfg(test)]
mod tests {
    #[test]
    fn svg_places_an_editable_group_at_the_drop_point_and_keeps_file_size() {
        let f = fixture();
        let path = write(&f.root, "icon.svg", br##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80">
            <g id="logo" transform="translate(10 12)">
                <rect x="10" y="10" width="40" height="30" fill="#ff3366"/>
                <path id="ring" fill="#22cc88" fill-rule="evenodd" d="M60 10H110V70H60Z M75 25H95V55H75Z"/>
            </g>
        </svg>"##);
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![path.clone()],
                    place_at: Some(1.),
                    svg: SvgPlacement {
                        center: Some((123., 234.)),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome.imported, ["icon.svg"]);
        assert_eq!(outcome.svg[0].shapes, 2);
        let published = f.actor.handle().published("p").unwrap();
        let layers = svg_layers(&published);
        assert_eq!(layers.len(), 4);
        let group = &layers[0];
        assert_eq!(group["name"], "icon");
        assert_eq!(group["type"], "group");
        assert_eq!(group["collapsed"], true);
        assert_eq!(group["from"], 1.);
        assert_eq!(group["p"]["position.x"]["v"], 123.);
        assert_eq!(group["p"]["position.y"]["v"], 234.);
        assert_eq!(group["p"]["anchor.x"]["v"], 60.);
        assert_eq!(group["d"]["svgWidth"], 120.);
        assert_eq!(group["d"]["svgHeight"], 80.);
        assert_eq!(
            group["d"]["svgSource"]["path"],
            path.canonicalize().unwrap().to_str().unwrap()
        );
        assert_eq!(layers[1]["name"], "logo");
        assert_eq!(layers[1]["p"]["position.x"]["v"], 10.);
        assert_eq!(layers[1]["group"], group["id"]);
        assert_eq!(layers[2]["group"], layers[1]["id"]);
        assert_eq!(layers[2]["d"]["paths"][0]["p"]["fillRule"], "evenodd");
        assert_eq!(layers[2]["d"]["paths"].as_array().unwrap().len(), 1);
        assert_eq!(
            layers[2]["d"]["paths"][0]["p"]["path"]["v"]["contours"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(layers[3]["name"], "Rect 1");
        assert_eq!(layers[3]["d"]["paths"][0]["p"]["fill"]["v"], "#ff3366");

        let (_, commands) = place_items(&published, &outcome.assets, &[], 1., None, None).unwrap();
        assert!(
            matches!(&commands[..], [Command::Layer(LayerCommand::Svg(block))] if block.layers.len() == 4)
        );

        // Reusing identical retained bytes still links the group to the file
        // the person actually chose this time.
        let copied_file = write(&f.root, "copy.svg", &std::fs::read(&path).unwrap());
        let reused = f.runtime.import_media(
            document(&f),
            &f.root,
            ImportRequest {
                paths: vec![copied_file.clone()],
                originals: [(outcome.assets[0].clone(), path)].into(),
                place_at: Some(2.),
                ..Default::default()
            },
            &AtomicBool::new(false),
        ).unwrap();
        assert_eq!(reused.assets, outcome.assets);
        let layers = svg_layers(&f.actor.handle().published("p").unwrap());
        let copy = layers.iter().find(|layer| layer["name"] == "copy").unwrap();
        assert_eq!(
            copy["d"]["svgSource"]["path"],
            copied_file.canonicalize().unwrap().to_str().unwrap()
        );
        assert_eq!(copy["from"], 2.);
    }

    #[test]
    fn svg_flat_image_can_be_imported_directly_or_replaces_the_group_in_one_undo() {
        let f = fixture();
        let path = write(
            &f.root,
            "icon.svg",
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="30">
            <rect id="mark" width="12" height="18"/>
        </svg>"#,
        );
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![path.clone()],
                    place_at: Some(1.),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        let kernel = f.actor.handle();
        let before = kernel.published("p").unwrap();
        let group = &outcome.svg[0].layer;
        let request = Request::new(
            Caller::native(),
            pm_kernel::Call::Transact {
                label: Some("Use SVG as Image".into()),
                expected_revision: Some(before.revision()),
                body: pm_kernel::WriteBody::Commands(vec![
                    LayerCommand::UseSvgImage {
                        layer: group.clone(),
                        image: "flat".into(),
                        time: 1.,
                    }
                    .into(),
                ]),
            },
        );
        let ack = kernel.call("p", request).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, Reply::Throw(_)), "{:?}", ack.reply);
        let layers = svg_layers(&kernel.published("p").unwrap());
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0]["type"], "image");
        assert_eq!(layers[0]["p"]["anchor.x"]["v"], 0.);
        assert_eq!(layers[0]["from"], 1.);
        let ack = kernel
            .call(
                "p",
                Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert!(!matches!(ack.reply, Reply::Throw(_)));
        assert_eq!(
            svg_layers(&kernel.published("p").unwrap()),
            svg_layers(&before)
        );
        let direct = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![path],
                    place_at: Some(2.),
                    svg: SvgPlacement {
                        mode: SvgMode::Image,
                        center: Some((75., 30.)),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(direct.svg.is_empty());
        let layers = svg_layers(&kernel.published("p").unwrap());
        assert_eq!(layers[0]["type"], "image");
        assert_eq!(layers[0]["from"], 2.);
        assert_eq!(layers[0]["p"]["position.x"]["v"], 75.);
    }

    #[test]
    fn pasted_svg_keeps_an_image_source_without_a_file_link() {
        let f = fixture();
        let staged = tempfile::tempdir_in(&f.root).unwrap();
        let file = write(
            staged.path(),
            "Pasted SVG.svg",
            br#"<svg width="20" height="30">
          <rect width="12" height="18"/>
        </svg>"#,
        );
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![file.clone()],
                    place_at: Some(1.),
                    staged: Some(staged),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(!file.exists());
        assert_eq!(outcome.svg.len(), 1);
        assert_eq!(outcome.svg[0].shapes, 1);
        let published = f.actor.handle().published("p").unwrap();
        let layers = svg_layers(&published);
        assert_eq!(layers[0]["type"], "group");
        assert_eq!(layers[0]["d"]["svgSourceAsset"], outcome.assets[0]);
        assert!(layers[0]["d"].get("svgSource").is_none());
        assert!(published.media.get(&outcome.assets[0]).is_some());
    }

    #[test]
    fn svg_update_matches_ids_and_keeps_keyframes_and_animators() {
        let f = fixture();
        let file = write(
            &f.root,
            "linked.svg",
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="80">
            <rect id="mark" width="12" height="14" fill="#123456"/>
            <circle id="retired" cx="10" cy="10" r="4"/>
        </svg>"##,
        );
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![file.clone()],
                    place_at: Some(1.),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        let kernel = f.actor.handle();
        let before = kernel.published("p").unwrap();
        let group = &outcome.svg[0].layer;
        let mark = svg_layers(&before)
            .into_iter()
            .find(|layer| layer["name"] == "mark")
            .unwrap();
        let mark_id = mark["id"].as_str().unwrap();
        use pm_kernel::commands::vector::{PathEdit, VectorCommand};
        use pm_model::schema::{ShapeAnimator, ShapeAnimatorKind};

        let commands = vec![
            VectorCommand::EditPath {
                layer_id: mark_id.to_owned(),
                path_id: mark["d"]["paths"][0]["id"].as_str().unwrap().to_owned(),
                time: 2.,
                edit: PathEdit::Key,
            }.into(),
            VectorCommand::AddAnimator {
                layer_id: mark_id.to_owned(),
                animator: ShapeAnimator {
                    id: Some("svg-trim".into()),
                    kind: Some(ShapeAnimatorKind::Trim),
                    ..Default::default()
                },
            }.into(),
        ];
        let ack = kernel
            .call(
                "p",
                Request::new(
                    Caller::native(),
                    pm_kernel::Call::Transact {
                        label: Some("Animate SVG".into()),
                        expected_revision: Some(before.revision()),
                        body: pm_kernel::WriteBody::Commands(commands),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert!(!matches!(ack.reply, Reply::Throw(_)), "{:?}", ack.reply);
        let before = kernel.published("p").unwrap();
        let old_hash = svg_layers(&before)[0]["d"]["svgSource"]["contentHash"]
            .as_str()
            .unwrap()
            .to_owned();
        std::fs::write(
            &file,
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="80">
            <g id="frame"><rect id="mark" width="30" height="35" fill="#abcdef"/></g>
            <rect id="added" width="8" height="9"/>
        </svg>"##,
        )
        .unwrap();
        let updated =
            svg_import::update_from_file(&kernel, "p", &before, &f.root, group, Caller::native())
                .unwrap();
        assert!(updated.notes.iter().any(|note| note.contains("retired")));
        let after = kernel.published("p").unwrap();
        assert_eq!(after.revision(), updated.revision);
        let layers = svg_layers(&after);
        let source = &layers[0]["d"]["svgSource"];
        assert_eq!(layers[0]["id"], group.as_str());
        assert_ne!(source["contentHash"].as_str().unwrap(), old_hash);
        let mark = layers.iter().find(|layer| layer["id"] == mark_id).unwrap();
        let frame = layers
            .iter()
            .find(|layer| layer["name"] == "frame")
            .unwrap();
        assert_eq!(mark["group"], frame["id"]);
        assert_eq!(mark["d"]["paths"][0]["p"]["fill"]["v"], "#abcdef");
        let before_layers = svg_layers(&before);
        let old = before_layers.iter().find(|layer| layer["id"] == mark_id).unwrap();
        let old_channel = &old["d"]["paths"][0]["p"]["path"];
        let new_channel = &mark["d"]["paths"][0]["p"]["path"];
        assert_eq!(old_channel["kf"].as_array().unwrap().len(), 1);
        assert_eq!(new_channel["kf"], old_channel["kf"]);
        assert_eq!(new_channel["v"]["contours"][0]["points"][1]["x"], 30.);
        assert_eq!(mark["d"]["shapeAnimators"], old["d"]["shapeAnimators"]);
        assert!(
            layers
                .iter()
                .any(|layer| layer["name"] == "added" && layer["on"] == true)
        );
        assert!(
            layers
                .iter()
                .any(|layer| layer["name"] == "retired" && layer["on"] == false)
        );
        assert!(
            layers[0]["d"]["importNotes"][0]
                .as_str()
                .unwrap()
                .contains("removed")
        );
        assert_eq!(
            svg_import::update_from_file(&kernel, "p", &after, &f.root, group, Caller::native())
                .unwrap()
                .revision,
            updated.revision
        );
        let ack = kernel
            .call(
                "p",
                Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert!(!matches!(ack.reply, Reply::Throw(_)));
        assert_eq!(
            svg_layers(&kernel.published("p").unwrap()),
            svg_layers(&before)
        );
    }

    fn svg_layers(published: &Published) -> Vec<serde_json::Value> {
        let root = published.snapshot.root().unwrap();
        let comp =
            pm_kernel::model::comp_node(root, published.snapshot.open_comp().as_deref()).unwrap();
        crate::data::wire(&comp.to_value())["layers"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[test]
    fn models_use_the_shared_import_and_scene_placement() {
        let f = fixture();
        assert!(
            std::process::Command::new("python3")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/model-import/generate.py"
                ))
                .arg(&f.root)
                .status()
                .unwrap()
                .success()
        );
        let glb_path = f.root.join("cube.glb");
        let gltf = f.root.join("cube.gltf");
        let obj = f.root.join("cube.obj");
        let fbx = write(
            &f.root,
            "cube.fbx",
            include_bytes!("../../../../../engine/crates/pm-import-fbx/fixtures/tiny-static.fbx"),
        );
        let stl = write(
            &f.root,
            "triangle.stl",
            b"solid triangle\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid triangle\n",
        );
        for path in [
            glb_path,
            gltf,
            obj,
            fbx,
            stl,
            f.root.join("points.ply"),
            f.root.join("points.splat"),
        ] {
            assert_eq!(classify(&path).unwrap().0, "model");
            let models = extension(&path) != "stl";
            let result = f
                .runtime
                .import_media(
                    document(&f),
                    &f.root,
                    ImportRequest {
                        paths: vec![path],
                        place_at: models.then_some(1.),
                        models,
                        ..Default::default()
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert!(result.failed.is_empty(), "{:?}", result.failed);
            assert_eq!(result.assets.len(), 1);
            let published = f.actor.handle().published("p").unwrap();
            let root = crate::data::wire(&published.snapshot.root().unwrap().to_value());
            let asset = &root["assets"][&result.assets[0]];
            assert_eq!(asset["kind"], "model");
            if !models {
                assert_eq!(asset["format"], "glb");
                assert_eq!(asset["native3dSourceFormat"], "stl");
            }
            let comp = pm_kernel::model::comp_node(
                published.snapshot.root().unwrap(),
                published.snapshot.open_comp().as_deref(),
            ).unwrap();
            let composition = crate::data::wire(&comp.to_value());
            assert!(
                composition["layers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|l| l["d"]["data"]["object"]["source"]["assetId"] == result.assets[0])
            );
        }
    }
    #[test]
    fn linked_folders_discover_models_and_report_unsupported_new_files() {
        let f = fixture();
        let root = f.root.join("Models");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join("cube.glb"),
            pm_scene3d::import::triangle_glb(
                &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
                &[0, 1, 2],
            ),
        )
        .unwrap();
        std::fs::write(root.join("legacy.blend"), b"unsupported").unwrap();
        let root_canon = root.canonicalize().unwrap();
        let tree = crate::linked_folders::Tree::scan(&root_canon).unwrap();
        let root_stat = tree.dirs[&root_canon];
        let before = f.actor.handle().published("p").unwrap();
        let mut project = crate::data::wire(&before.snapshot.root().unwrap().to_value());
        project["assetFolders"] = serde_json::json!({
            "f_root": {
                "id": "f_root",
                "name": "Models",
                "parent": null,
                "link": {"path": root_canon.to_string_lossy(), "ino": root_stat.ino, "dev": root_stat.dev}
            }
        });
        f.actor
            .handle()
            .call(
                "p",
                Request::new(
                    Caller::native(),
                    pm_kernel::Call::Restore {
                        project: crate::data::model(&project).unwrap(),
                        label: "Seed linked folder".into(),
                        fonts: None,
                        expected_revision: before.revision(),
                        expected_document: document(&f),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let first = f
            .runtime
            .sync_linked(document(&f), "f_root", &tree, &AtomicBool::new(false))
            .unwrap();
        assert!(
            first
                .failed
                .iter()
                .any(|(file, error)| file == "legacy.blend" && error.contains("Export as glTF (.glb)"))
        );
        let published = f.actor.handle().published("p").unwrap();
        let wire = crate::data::wire(&published.snapshot.root().unwrap().to_value());
        assert!(
            wire["assets"]
                .as_object()
                .unwrap()
                .values()
                .any(|a| a["kind"] == "model")
        );
        std::fs::write(root.join("new.blend"), b"unsupported").unwrap();
        let tree = crate::linked_folders::Tree::scan(&root_canon).unwrap();
        let done = f
            .runtime
            .sync_linked(document(&f), "f_root", &tree, &AtomicBool::new(false))
            .unwrap();
        assert!(
            done.failed
                .iter()
                .any(|(file, error)| file == "new.blend" && error.contains("Export as glTF (.glb)"))
        );
    }
    #[test]
    fn model_filters_and_missing_companions_are_explicit() {
        for ext in pm_scene3d::import::path::EXTENSIONS
            .iter()
            .chain(pm_scene3d::import::path::UNSUPPORTED)
        {
            assert!(extensions().contains(ext));
            assert_eq!(
                classify(Path::new(&format!("model.{ext}"))).unwrap().0,
                "model"
            );
        }
        let f = fixture();
        let path = write(
            &f.root,
            "bad.gltf",
            br#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":12,"uri":"missing.bin"}]}"#,
        );
        let message = pm_scene3d::import::path::prepare(&path)
            .unwrap_err()
            .to_string();
        assert!(message.contains("missing.bin"), "{message}");
        let unsupported = write(&f.root, "model.blend", b"unsupported");
        let result = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![unsupported],
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(result.failed[0].1.contains("Export as glTF (.glb)"));
    }

    use super::*;
    use pm_kernel::{KernelActor, KernelConfig, persistence::DiskFormat, session::*};

    /// A real 2×2 PNG, decoded by the same production probes.
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x06, 0x00, 0x00, 0x00, 0x72,
        0xb6, 0x0d, 0x24, 0x00, 0x00, 0x00, 0x11, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x84, 0x19, 0x60, 0x0c, 0x00, 0x47, 0xca, 0x07, 0xf9, 0x67, 0x59,
        0x6e, 0xb7, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        actor: KernelActor,
        runtime: Builtins,
    }
    fn fixture() -> Fixture {
        opened(
            r##"{"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[]}"##,
        )
        .0
    }
    /// A session on `project` and its handle.
    fn opened(project: &str) -> (Fixture, SessionHandle) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(root.join("journals")),
            ..Default::default()
        });
        let kernel = actor.handle();
        kernel
            .shell(ShellCall::AttachLibrary {
                profile: root.clone(),
                format: DiskFormat::V1_2,
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let project = pm_model::json::parse(project).unwrap();
        let reply = kernel
            .shell(ShellCall::Open {
                id: "p".into(),
                source: SessionSource::New(project),
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let ShellReply::Opened { session, .. } = reply else {
            panic!("the project did not open");
        };
        let runtime = Builtins::new(kernel, "p", || {}).unwrap();
        let fixture = Fixture {
            _dir: dir,
            root,
            actor,
            runtime,
        };
        (fixture, session)
    }
    /// A panel's live edit that was never let go (its release went missing)
    /// refused every import after ten seconds, for as long as the app ran.
    #[test]
    fn an_import_ends_a_drag_a_panel_left_open_and_comes_in() {
        let f = fixture();
        let kernel = f.actor.handle();
        let panel = Caller::realm(7, 1, pm_kernel::Origin::Interface);
        let begin = pm_kernel::GestureCall::Begin { label: "Tilt".into() };
        let left = kernel.call("p", Request::new(panel, begin)).wait().unwrap().unwrap();
        assert!(matches!(left.reply, Reply::Gesture(_)));
        let request = ImportRequest {
            paths: vec![write(&f.root, "Screen.png", PNG)],
            ..Default::default()
        };
        let document = kernel.published("p").unwrap().snapshot.doc_id;
        let outcome = f
            .runtime
            .import_media(document, &f.root, request, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(outcome.assets.len(), 1, "{}", outcome.summary());
        f.actor.shutdown();
    }
    /// Projects opened in turn keep their own items: media imported into
    /// one, and the archive and library stores it fills, never show up in
    /// the next, nor does a file already in the first count as known in the
    /// second (PM-486: a new project listed an item it never had; that was
    /// an extension importing into each project it mounted in).
    #[test]
    fn projects_opened_in_turn_keep_their_own_items() {
        let f = fixture();
        let a = write(&f.root, "A.png", PNG);
        let first = import_with(&f, vec![a.clone()], None, &[], None);
        assert_eq!(first.assets.len(), 1);
        let kernel = f.actor.handle();
        let open = |id: &str| {
            let project = pm_model::json::parse(&format!(
                r##"{{"id":"{id}","name":"{id}","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{{}},"comps":{{}},"layers":[]}}"##
            ))
            .unwrap();
            kernel
                .shell(ShellCall::Open {
                    id: id.into(),
                    source: SessionSource::New(project),
                    electron_profile: None,
                })
                .wait()
                .unwrap()
                .unwrap();
        };
        open("q");
        let items = |id: &str| {
            let published = kernel.published(id).unwrap();
            let catalog = pm_panel_media::Catalog::published(&published).unwrap();
            catalog.assets.keys().cloned().collect::<Vec<_>>()
        };
        assert_eq!(items("p"), first.assets, "the first keeps its item");
        assert!(items("q").is_empty(), "the second never had one: {:?}", items("q"));
        // Importing the same file into the second makes its own item there.
        let second = Builtins::new(kernel.clone(), "q", || {}).unwrap();
        let document = kernel.published("q").unwrap().snapshot.doc_id;
        let outcome = second
            .import_media(
                document,
                &f.root,
                ImportRequest { paths: vec![a], ..Default::default() },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome.imported, ["A.png"], "{outcome:?}");
        assert!(outcome.reused.is_empty() && outcome.relinked.is_empty());
        assert_eq!(items("q"), outcome.assets);
        assert_eq!(items("p"), first.assets, "and the first is untouched");
    }
    /// In the Tracks timeline, files imported together lie end to end from
    /// the playhead in the order chosen, on one lane free across the whole
    /// run, instead of on top of each other at the playhead (PM-486).
    #[test]
    fn files_imported_together_in_tracks_lie_end_to_end_on_a_free_lane() {
        let f = fixture();
        let a = write(&f.root, "A.png", PNG);
        let b = write(&f.root, "B.png", &[PNG, b"other"].concat());
        // Lane 0 holds a clip across the run; lane 1 is free.
        let run = TrackRun {
            occupied: vec![(false, 0, 0., 10.), (true, 0, 0., 10.)],
            ..Default::default()
        };
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![b, a],
                    place_at: Some(1.),
                    still: Some(2.),
                    track_run: Some(run),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome.imported, ["B.png", "A.png"], "{outcome:?}");
        let p = f.actor.handle().published("p").unwrap();
        let layers = pm_kernel::model::comp_node(p.snapshot.root().unwrap(), p.snapshot.open_comp().as_deref())
            .unwrap().to_value().get("layers").unwrap().as_array().unwrap().clone();
        let placed: Vec<(String, f64, f64, f64)> = layers
            .iter()
            .map(|l| {
                let n = |k: &str| l.get(k).and_then(Value::as_f64).unwrap_or(-1.);
                (l.get("name").and_then(Value::as_str).unwrap_or("").to_owned(), n("from"), n("dur"), n("track"))
            })
            .collect();
        assert!(placed.contains(&("B.png".into(), 1., 2., 1.)), "{placed:?}");
        assert!(placed.contains(&("A.png".into(), 3., 2., 1.)), "{placed:?}");
        // Without the Tracks run they stack at the playhead, as v1 did.
        assert!(TrackRun::default().lane(false, 0., 1.) == 0);
        // The same files again are the items they are, laid out the same
        // way: lanes 0 and 1 busy, so lane 2, from 20 s.
        let ids = outcome.assets.clone();
        let again = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![f.root.join("B.png"), f.root.join("A.png")],
                    place_at: Some(20.),
                    still: Some(2.),
                    originals: [(ids[0].clone(), f.root.join("B.png")), (ids[1].clone(), f.root.join("A.png"))]
                        .into_iter()
                        .collect(),
                    track_run: Some(TrackRun {
                        occupied: vec![(false, 0, 0., 30.), (false, 1, 0., 30.)],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(again.imported.is_empty(), "{again:?}");
        let p = f.actor.handle().published("p").unwrap();
        let later: Vec<(f64, f64)> = pm_kernel::model::comp_node(p.snapshot.root().unwrap(), p.snapshot.open_comp().as_deref())
            .unwrap().to_value().get("layers").unwrap().as_array().unwrap().iter()
            .filter(|l| l.get("from").and_then(Value::as_f64).is_some_and(|t| t >= 20.))
            .map(|l| (l.get("from").and_then(Value::as_f64).unwrap(), l.get("track").and_then(Value::as_f64).unwrap_or(-1.)))
            .collect();
        assert!(later.contains(&(20., 2.)) && later.contains(&(22., 2.)), "{later:?}");
        // Dropping directly onto a specific track (e.g. V2 / A2) honors that lane when free,
        // and bumps upward only if occupied on the same media kind.
        let targeted = TrackRun {
            occupied: vec![(false, 2, 0., 5.)],
            preferred_lane: Some((false, 1)),
            ..Default::default()
        };
        assert_eq!(targeted.lane(false, 0., 2.), 1);
        assert_eq!(targeted.lane(true, 0., 2.), 0);
        let occupied_target = TrackRun {
            occupied: vec![(false, 1, 0., 5.)],
            preferred_lane: Some((false, 1)),
            ..Default::default()
        };
        assert_eq!(occupied_target.lane(false, 0., 2.), 2);
    }
    /// Imports `paths` as the Project panel does, with `originals` the
    /// files the project's items play from now.
    fn import_with(
        f: &Fixture,
        paths: Vec<PathBuf>,
        replace: Option<&str>,
        originals: &[(&str, &Path)],
        place_at: Option<f64>,
    ) -> Outcome {
        f.runtime
            .import_media(
                document(f),
                &f.root,
                ImportRequest {
                    paths,
                    replace: replace.map(Into::into),
                    place_at,
                    originals: originals
                        .iter()
                        .map(|(id, path)| (id.to_string(), path.to_path_buf()))
                        .collect(),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap()
    }
    fn assets_now(f: &Fixture) -> Value {
        f.actor.handle().published("p").unwrap().snapshot.root().unwrap()
            .get("assets").unwrap().to_value()
    }
    fn source_of(f: &Fixture, id: &str) -> String {
        assets_now(f).get(id).and_then(|a| a.get("sourcePath")).and_then(Value::as_str)
            .unwrap_or_default().to_owned()
    }
    /// The same file imported again is the item it already is (v1 kept one
    /// per file, by content): nothing new in the Project panel, said so;
    /// imported to the timeline, the item is placed again (PM-486).
    #[test]
    fn a_file_imported_again_is_the_item_it_already_is() {
        let f = fixture();
        let a = write(&f.root, "A.png", PNG);
        let first = import_with(&f, vec![a.clone()], None, &[], None);
        let id = first.assets[0].clone();
        let again = import_with(&f, vec![a.clone()], None, &[(id.as_str(), a.as_path())], None);
        assert!(again.imported.is_empty(), "{again:?}");
        assert_eq!(again.reused, ["A.png"]);
        assert_eq!(again.assets, [id.clone()]);
        assert_eq!(again.summary(), "A.png is already in the project");
        // A copy under another name is the same content.
        let copy = write(&f.root, "A copy.png", PNG);
        let placed = import_with(&f, vec![copy], None, &[(id.as_str(), a.as_path())], Some(0.));
        assert_eq!(placed.assets, [id.clone()]);
        assert_eq!(assets_now(&f).as_object().unwrap().len(), 1, "one item per file");
        let p = f.actor.handle().published("p").unwrap();
        let layers = pm_kernel::model::comp_node(p.snapshot.root().unwrap(), p.snapshot.open_comp().as_deref())
            .unwrap().to_value().get("layers").unwrap().as_array().unwrap().clone();
        assert_eq!(layers.len(), 1, "placed again");
        assert_eq!(layers[0].get("d").and_then(|d| d.get("asset")).and_then(Value::as_str), Some(id.as_str()));
    }
    /// A missing item's file imported again, renamed or not, relinks the
    /// item instead of adding one (v1: "relinked N missing assets") (PM-494).
    #[test]
    fn importing_a_missing_items_file_relinks_it() {
        let f = fixture();
        let a = write(&f.root, "A.png", PNG);
        let id = import_with(&f, vec![a], None, &[], None).assets[0].clone();
        let moved = f.root.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        let renamed = write(&moved, "A renamed.png", PNG);
        // Nothing plays from a file now: the item is missing.
        let outcome = import_with(&f, vec![renamed.clone()], None, &[], None);
        assert_eq!(outcome.relinked, ["A renamed.png"], "{outcome:?}");
        assert!(outcome.imported.is_empty());
        assert_eq!(outcome.summary(), "Relinked A renamed.png");
        assert_eq!(assets_now(&f).as_object().unwrap().len(), 1);
        assert_eq!(source_of(&f, &id), renamed.to_string_lossy());
    }
    /// Locating one missing file relinks the project's other missing files
    /// in the same folder: by name, and by content under another name; a
    /// file that is not one of them stays out (PM-494).
    #[test]
    fn locating_one_missing_file_relinks_the_others_in_its_folder() {
        let f = fixture();
        let b_bytes = [PNG, b"other"].concat();
        let a = write(&f.root, "A.png", PNG);
        let b = write(&f.root, "B.png", &b_bytes);
        let ids = import_with(&f, vec![a, b], None, &[], None).assets;
        let moved = f.root.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        let a2 = write(&moved, "A.png", PNG);
        let b2 = write(&moved, "B renamed.png", &b_bytes);
        write(&moved, "C.png", &[PNG, b"unrelated"].concat());
        let outcome = import_with(&f, vec![a2.clone()], Some(&ids[0]), &[], None);
        assert_eq!(outcome.summary(), "Relinked A.png · Relinked 1 more from the same folder");
        assert!(
            outcome.notes.contains(&"Relinked 1 more from the same folder".to_owned()),
            "{outcome:?}"
        );
        assert_eq!(source_of(&f, &ids[0]), a2.to_string_lossy());
        assert_eq!(source_of(&f, &ids[1]), b2.to_string_lossy());
        assert_eq!(assets_now(&f).as_object().unwrap().len(), 2);
    }
    fn write(root: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = root.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
    fn document(f: &Fixture) -> u64 {
        f.actor.handle().published("p").unwrap().snapshot.doc_id
    }

    /// Project items dragged onto the timeline: each a layer at the time
    /// under the pointer, joining the stack where the pointer is, first item
    /// on top, in one Undo step; a composition nests; the open composition
    /// is refused in a sentence.
    #[test]
    fn project_items_are_placed_at_a_time_and_a_place_in_the_stack() {
        let f = fixture();
        let a = write(&f.root, "A.png", PNG);
        let b = write(&f.root, "B.png", PNG);
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![a, b],
                    // An existing layer first, then the two stills only in
                    // the Project panel.
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome.imported, ["A.png", "B.png"], "{outcome:?}");
        let kernel = f.actor.handle();
        let commit = |commands: Vec<Command>| {
            let call = pm_kernel::Call::Transact {
                label: Some("Add media".into()),
                expected_revision: None,
                body: pm_kernel::WriteBody::Commands(commands),
            };
            let reply = kernel
                .call("p", Request::new(Caller::native(), call))
                .wait()
                .unwrap()
                .unwrap();
            assert!(!matches!(reply.reply, Reply::Throw(_)), "{:?}", reply.reply);
        };
        let solid = pm_kernel::commands::layers::AddLayer {
            id: "S".into(),
            layer_type: "solid".into(),
            comp: None,
            name: Some("Solid".into()),
            from: None,
            duration: Some(10.),
            content: Map::new(),
            properties: Map::new(),
            color: None,
            index: None,
            parent: None,
            blend: None,
            motion_blur: None,
            visible: None,
            shy: None,
            collapsed: None,
            track: None,
            time: 0.,
        };
        commit(vec![LayerCommand::Add(Box::new(solid)).into()]);
        let published = kernel.published("p").unwrap();
        let (placed, commands) =
            place_items(&published, &outcome.assets, &[], 1.5, Some(1), None).unwrap();
        assert_eq!(placed.len(), 2);
        commit(commands);
        let published = kernel.published("p").unwrap();
        let open = published.snapshot.open_comp();
        let layers =
            pm_kernel::model::comp_node(published.snapshot.root().unwrap(), open.as_deref())
                .unwrap()
                .to_value()
                .get("layers")
                .unwrap()
                .as_array()
                .unwrap()
                .clone();
        let ids: Vec<&str> = layers
            .iter()
            .map(|l| l.get("id").unwrap().as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["S", placed[0].as_str(), placed[1].as_str()],
            "under the solid, A above B"
        );
        for layer in &layers[1..] {
            assert_eq!(layer.get("from").unwrap().as_f64(), Some(1.5));
        }
        assert_eq!(
            place_items(&published, &[], open.as_slice(), 0., None, None).unwrap_err(),
            "A composition can't be placed inside itself"
        );
    }

    /// Project panel ▸ New Comp from Selection (v1 `Comps.fromAsset`): a
    /// composition named after the file, the media's size, as long as the
    /// open one for a still, at its frame rate, holding the media from 0, in
    /// one Undo step; the open composition is left as it was.
    #[test]
    fn a_new_comp_from_selection_matches_its_media_and_holds_it() {
        let (f, _) = opened(
            r##"{"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":25,"dur":8,"bg":"#000000","assets":{"a":{"id":"a","name":"Sky.png","kind":"image","w":200,"h":100},"s":{"id":"s","name":"Song.wav","kind":"audio","dur":3}},"comps":{},"layers":[]}"##,
        );
        let kernel = f.actor.handle();
        let p = kernel.published("p").unwrap();
        assert_eq!(
            comp_from_asset(&p, "s").unwrap_err(),
            "A composition can't be made from audio or a 3D model"
        );
        let (comp, layers, commands) = comp_from_asset(&p, "a").unwrap();
        kernel
            .call(
                "p",
                Request::new(
                    Caller::native(),
                    pm_kernel::Call::Transact {
                        label: Some("New Comp from Selection".into()),
                        expected_revision: Some(p.revision()),
                        body: pm_kernel::WriteBody::Commands(commands),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let p = kernel.published("p").unwrap();
        let root = p.snapshot.root().unwrap();
        let made = root.get("comps").unwrap().get(&comp).unwrap().to_value();
        let n = |key: &str| made.get(key).and_then(Value::as_f64);
        assert_eq!(made.get("name").and_then(Value::as_str), Some("Sky"));
        assert_eq!(
            (n("w"), n("h"), n("fps"), n("dur")),
            (Some(200.), Some(100.), Some(25.), Some(8.))
        );
        let held = made.get("layers").unwrap().as_array().unwrap().clone();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].get("id").and_then(Value::as_str), Some(layers[0].as_str()));
        assert_eq!(
            held[0].get("d").and_then(|c| c.get("asset")).and_then(Value::as_str),
            Some("a")
        );
        assert_eq!(held[0].get("from").and_then(Value::as_f64), Some(0.));
        let open = pm_kernel::model::comp_node(root, p.snapshot.open_comp().as_deref())
            .unwrap()
            .to_value();
        assert!(
            open.get("layers").unwrap().as_array().unwrap().is_empty(),
            "the open composition is left as it was"
        );
        kernel
            .call("p", Request::new(Caller::native(), pm_kernel::HistoryCall::Undo))
            .wait()
            .unwrap()
            .unwrap();
        let p = kernel.published("p").unwrap();
        assert!(
            p.snapshot.root().unwrap().get("comps").unwrap().get(&comp).is_none(),
            "one Undo step"
        );
    }

    /// A placed still lasts Settings › Media › Still Duration, else to the
    /// composition end (PM-486).
    #[test]
    fn a_placed_still_lasts_the_still_duration() {
        let (f, _) = opened(
            r##"{"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":25,"dur":30,"bg":"#000000","assets":{"a":{"id":"a","name":"Sky.png","kind":"image","w":200,"h":100}},"comps":{},"layers":[]}"##,
        );
        let p = f.actor.handle().published("p").unwrap();
        let length = |still: Option<f64>| {
            let (_, commands) = place_items(&p, &["a".into()], &[], 2., None, still).unwrap();
            match &commands[0] {
                Command::Layer(LayerCommand::Add(add)) => add.duration,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(length(None), Some(28.), "to the composition end");
        assert_eq!(length(Some(5.)), Some(5.));
    }

    #[test]
    fn parity_add_composition_uses_drop_placement_at_playhead() {
        let (f, _) = opened(
            r##"{"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{"nested":{"id":"nested","name":"Nested","w":320,"h":180,"fps":30,"dur":4,"layers":[]}},"layers":[]}"##,
        );
        let kernel = f.actor.handle();
        let p = kernel.published("p").unwrap();
        let (ids, commands) = place_items(&p, &[], &["nested".into()], 2.5, None, None).unwrap();
        assert_eq!(ids.len(), 1);
        kernel
            .call(
                "p",
                Request::new(
                    Caller::native(),
                    pm_kernel::Call::Transact {
                        label: Some("Add to Timeline".into()),
                        expected_revision: Some(p.revision()),
                        body: pm_kernel::WriteBody::Commands(commands),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let p = kernel.published("p").unwrap();
        let layers = pm_kernel::model::comp_node(
            p.snapshot.root().unwrap(),
            p.snapshot.open_comp().as_deref(),
        )
        .unwrap()
        .get("layers")
        .unwrap()
        .to_value();
        assert_eq!(layers.as_array().unwrap().len(), 1);
        assert_eq!(
            layers.as_array().unwrap()[0].get("from").unwrap().as_f64(),
            Some(2.5)
        );
        kernel
            .call(
                "p",
                Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
            )
            .wait()
            .unwrap()
            .unwrap();
        let p = kernel.published("p").unwrap();
        assert!(
            pm_kernel::model::comp_node(
                p.snapshot.root().unwrap(),
                p.snapshot.open_comp().as_deref()
            )
            .unwrap()
            .get("layers")
            .unwrap()
            .to_value()
            .as_array()
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn a_picked_image_is_retained_admitted_placed_and_survives_source_deletion() {
        let f = fixture();
        let source = write(&f.root, "Sky.png", PNG);
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![source.clone()],
                    place_at: Some(2.),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome.imported, ["Sky.png"]);
        assert!(outcome.failed.is_empty(), "{outcome:?}");
        assert_eq!(outcome.summary(), "Imported Sky.png");
        std::fs::remove_file(&source).unwrap();

        let kernel = f.actor.handle();
        let published = kernel.published("p").unwrap();
        let root = published.snapshot.root().unwrap().to_value();
        let ids = pm_kernel::asset_order::keys(&root);
        assert_eq!(ids.len(), 1);
        let asset = root.get("assets").unwrap().get(&ids[0]).unwrap();
        assert_eq!(asset.get("kind").unwrap().as_str(), Some("image"));
        assert_eq!(asset.get("w").unwrap().as_f64(), Some(2.));
        assert!(asset.get("originalVersion").is_some());
        let copied = f.root.join("copied.png");
        published
            .media
            .get(&ids[0])
            .unwrap()
            .copy_to(&copied)
            .unwrap();
        assert_eq!(
            std::fs::read(copied).unwrap(),
            PNG,
            "bytes outlive the source"
        );

        let open = published.snapshot.open_comp();
        let composition =
            pm_kernel::model::comp_node(published.snapshot.root().unwrap(), open.as_deref())
                .unwrap()
                .to_value();
        let layers = composition.get("layers").unwrap().as_array().unwrap();
        let layer = &layers[0];
        assert_eq!(layer.get("type").unwrap().as_str(), Some("image"));
        assert_eq!(layer.get("from").unwrap().as_f64(), Some(2.));
        assert_eq!(
            layer.get("d").unwrap().get("asset").unwrap().as_str(),
            Some(ids[0].as_str())
        );
        assert_eq!(
            published.selection.primary(),
            layer.get("id").and_then(Value::as_str)
        );
    }

    #[derive(Debug)]
    struct ReceivedFixture {
        paths: Vec<PathBuf>,
        kept: std::sync::Mutex<Vec<PathBuf>>,
    }

    impl ReceivedMedia for ReceivedFixture {
        fn owns(&self, path: &Path) -> bool {
            self.paths.iter().any(|owned| owned == path)
        }

        fn keep(&self, paths: &[PathBuf]) {
            self.kept.lock().unwrap().extend_from_slice(paths);
        }
    }

    impl Drop for ReceivedFixture {
        fn drop(&mut self) {
            let kept = self.kept.get_mut().unwrap();
            for path in self.paths.iter().filter(|path| !kept.contains(path)) {
                std::fs::remove_file(path).unwrap();
            }
        }
    }

    #[test]
    fn received_copies_release_the_source_but_sequences_register_their_frames() {
        let f = fixture();
        let received = |paths: Vec<PathBuf>| -> std::sync::Arc<dyn ReceivedMedia> {
            std::sync::Arc::new(ReceivedFixture {
                paths,
                kept: Default::default(),
            })
        };
        let original = write(&f.root, "Drop.png", PNG);
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![original.clone()],
                    received: Some(received(vec![original.clone()])),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome.imported, ["Drop.png"]);
        assert!(!original.exists());
        assert!(!has_source_path(&f, &outcome.assets[0]));
        let restored = f.root.join("restored.png");
        f.actor
            .handle()
            .published("p")
            .unwrap()
            .media
            .get(&outcome.assets[0])
            .unwrap()
            .copy_to(&restored)
            .unwrap();
        assert_eq!(std::fs::read(restored).unwrap(), PNG);

        let frames = [
            write(&f.root, "shot.0001.png", PNG),
            write(&f.root, "shot.0002.png", PNG),
        ];
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: frames.to_vec(),
                    received: Some(received(frames.to_vec())),
                    sequence: Some(SequenceImport {
                        fps: 24.,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome.assets.len(), 1, "{outcome:?}");
        assert!(frames.iter().all(|path| path.is_file()));
    }

    fn has_source_path(f: &Fixture, id: &str) -> bool {
        assets_now(f)
            .get(id)
            .and_then(|asset| asset.get("sourcePath"))
            .is_some()
    }

    /// A 16-bit RGBA PNG of `w`×`h` samples `pixel(x, y)`.
    fn png16(w: u32, h: u32, pixel: impl Fn(u32, u32) -> [u16; 4]) -> Vec<u8> {
        fn crc(bytes: &[u8]) -> u32 {
            let mut c = !0u32;
            for b in bytes {
                c ^= u32::from(*b);
                for _ in 0..8 {
                    c = if c & 1 == 1 {
                        0xedb8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
            out.extend((data.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend(kind);
            out.extend(data);
            let sum = crc(&out[start..]);
            out.extend(sum.to_be_bytes());
        }
        let mut raw = vec![];
        for y in 0..h {
            raw.push(0);
            for x in 0..w {
                for v in pixel(x, y) {
                    raw.extend(v.to_be_bytes());
                }
            }
        }
        let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
        std::io::Write::write_all(&mut z, &raw).unwrap();
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = vec![];
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([16, 6, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &z.finish().unwrap());
        chunk(&mut out, b"IEND", &[]);
        out
    }

    /// Frame `number`'s samples: a red ramp far finer than 8 bits, green
    /// coding the frame number, and rows of full, partial and no alpha.
    fn coded(number: u32, x: u32, y: u32) -> [u16; 4] {
        let alpha = [65535, 40000, 0, 65535][y as usize];
        [
            30000 + x as u16 * 37,
            number as u16 * 9000,
            65535 - x as u16 * 500,
            alpha,
        ]
    }

    #[test]
    fn an_image_sequence_is_read_in_place_at_its_depth_with_its_alpha() {
        use pm_protocol::color::Precision;
        use pm_protocol::common::{Size, Ticks};
        use pm_render::{MapResolver, RenderRequest, Renderer};
        for (depth, precision) in [(16, Precision::Float16), (32, Precision::Float32)] {
            let (f, _session) = opened(&format!(
                r##"{{"id":"p","name":"Film","compId":"c","w":64,"h":4,"fps":23.976,"dur":10,"bg":"#000000","colorDepth":{depth},"assets":{{}},"comps":{{}},"layers":[]}}"##,
            ));
            // Numbers 1 to 6 at 23.976 with 4 never rendered.
            let frames: Vec<_> = [6, 1, 3, 2, 5]
                .iter()
                .map(|&n| {
                    write(
                        &f.root,
                        &format!("shot.{n:04}.png"),
                        &png16(64, 4, |x, y| coded(n, x, y)),
                    )
                })
                .collect();
            let progress = Arc::new(Mutex::new(String::new()));
            let outcome = f
                .runtime
                .import_media(
                    document(&f),
                    &f.root,
                    ImportRequest {
                        paths: frames.clone(),
                        place_at: Some(0.),
                        sequence: Some(SequenceImport {
                            fps: 23.976,
                            progress: progress.clone(),
                        }),
                        ..Default::default()
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert_eq!(outcome.imported, ["shot.[0001-0006].png"], "{outcome:?}");
            assert_eq!(
                outcome.summary(),
                "Imported shot.[0001-0006].png · frame 4 missing"
            );
            let published = f.actor.handle().published("p").unwrap();
            let root = published.snapshot.root().unwrap().to_value();
            let id = pm_kernel::asset_order::keys(&root).remove(0);
            let asset = root.get("assets").unwrap().get(&id).unwrap();
            let field = |key: &str| asset.get(key).and_then(Value::as_f64);
            assert_eq!(asset.get("kind").unwrap().as_str(), Some("video"));
            assert_eq!((field("w"), field("h")), (Some(64.), Some(4.)));
            assert_eq!(asset.get("hasAudio").unwrap().as_bool(), Some(false));
            let sequence = asset.get("imageSequence").unwrap();
            let number = |key: &str| sequence.get(key).and_then(Value::as_f64);
            assert_eq!(
                (number("first"), number("last"), number("frames")),
                (Some(1.), Some(6.), Some(6.))
            );
            assert!((field("dur").unwrap() - 6. * 1001. / 24000.).abs() < 1e-9);
            // The asset retains the reference, not the pixels.
            let manifest = f.root.join("retained.json");
            published
                .media
                .get(&id)
                .unwrap()
                .copy_to(&manifest)
                .unwrap();
            assert!(std::fs::metadata(&manifest).unwrap().len() < 4096);
            // The Project panel reads it as ready media, not a failed video.
            assert_eq!(crate::delivery::probe_media(&manifest, "video"), Ok(()));

            // A frame rendered into the hole later is picked up; one deleted
            // after import is missing, never another frame.
            write(
                &f.root,
                "shot.0004.png",
                &png16(64, 4, |x, y| coded(4, x, y)),
            );
            std::fs::remove_file(f.root.join("shot.0005.png")).unwrap();
            let mut resolver = MapResolver::default();
            resolver.paths.insert(id.clone(), manifest);
            let document = &published.snapshot.document;
            let comp = published.snapshot.open_comp().unwrap();
            {
                let mut renderer = Renderer::headless().unwrap();
                // At 16 bits a sample is within half a half-float step; an
                // 8-bit read would be off by up to 1/510.
                let tolerance = if precision == Precision::Float16 {
                    3e-4
                } else {
                    2e-6
                };
                for k in 0..6u32 {
                    // Composition frame k starts at k × 1001/24000 s exactly.
                    let time = Ticks::new(i64::from(k) * 29_429_400).unwrap();
                    // No background: the frame keeps the files' alpha.
                    let mut request = RenderRequest::sized(Size::new(64, 4), precision);
                    request.background = false;
                    let frame = renderer
                        .render(document, &comp, time, &request, &resolver)
                        .unwrap();
                    let shown = k + 1;
                    if shown == 5 {
                        assert_eq!(frame.failures.len(), 1, "{:?}", frame.failures);
                        assert!(
                            frame.failures[0].message.contains(
                                "frame 5 of the image sequence is missing: shot.0005.png"
                            ),
                            "{:?}",
                            frame.failures
                        );
                        continue;
                    }
                    assert!(
                        frame.failures.is_empty(),
                        "{precision:?} frame {k}: {:?}",
                        frame.failures
                    );
                    let pixels = renderer.read_rgba(&frame).unwrap();
                    let mut reds = std::collections::BTreeSet::new();
                    for y in 0..4 {
                        for x in 0..64 {
                            let want = coded(shown, x, y).map(|v| f32::from(v) / 65535.);
                            let at = ((y * 64 + x) * 4) as usize;
                            let got = &pixels[at..at + 4];
                            // Premultiplied, as the frame is read back.
                            let want = [
                                want[0] * want[3],
                                want[1] * want[3],
                                want[2] * want[3],
                                want[3],
                            ];
                            for c in 0..4 {
                                assert!(
                                    (got[c] - want[c]).abs() <= tolerance,
                                    "{precision:?} comp frame {k} (file {shown}) pixel {x},{y} channel {c}: {} vs {}",
                                    got[c],
                                    want[c]
                                );
                            }
                            if y == 0 {
                                reds.insert(got[0].to_bits());
                            }
                        }
                    }
                    // 64 reds within nine 8-bit codes stay apart.
                    let apart = if precision == Precision::Float16 {
                        40
                    } else {
                        64
                    };
                    assert!(
                        reds.len() >= apart,
                        "{precision:?}: {} distinct reds",
                        reds.len()
                    );
                }
            }
        }
    }

    /// A sequence whose folder was renamed is relinked by choosing one of its
    /// files there (Replace): the numbering and range are read again from
    /// the new folder, a changed range and missing numbers are reported, and
    /// its layers show the new folder's files.
    #[test]
    fn a_sparse_or_mixed_size_sequence_is_refused_in_plain_words() {
        let (f, _session) = opened(
            r##"{"id":"p","name":"Film","compId":"c","w":64,"h":4,"fps":24,"dur":10,"bg":"#000000","colorDepth":16,"assets":{},"comps":{},"layers":[]}"##,
        );
        let import = |request: ImportRequest| {
            f.runtime
                .import_media(document(&f), &f.root, request, &AtomicBool::new(false))
        };
        let sequence = || {
            Some(SequenceImport {
                fps: 24.,
                progress: Default::default(),
            })
        };
        // Two files a billion numbers apart: refused at once, with no look
        // at the numbers between.
        let sparse = f.root.join("sparse");
        std::fs::create_dir(&sparse).unwrap();
        let far: Vec<_> = [1, 1_000_000_001]
            .iter()
            .map(|n| {
                write(
                    &sparse,
                    &format!("shot.{n:010}.png"),
                    &png16(64, 4, |x, y| coded(1, x, y)),
                )
            })
            .collect();
        let started = std::time::Instant::now();
        let refused = import(ImportRequest {
            paths: far,
            sequence: sequence(),
            ..Default::default()
        })
        .unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(
            refused,
            "These frames are numbered 1 to 1000000001, too far apart to be one sequence. Choose frames numbered closer together."
        );
        // A frame rendered at another size.
        let renders = f.root.join("renders");
        std::fs::create_dir(&renders).unwrap();
        let mut frames: Vec<_> = (1..=3)
            .map(|n| {
                write(
                    &renders,
                    &format!("shot.{n:04}.png"),
                    &png16(64, 4, |x, y| coded(n, x, y)),
                )
            })
            .collect();
        let odd = write(
            &renders,
            "shot.0004.png",
            &png16(32, 4, |x, y| coded(4, x, y)),
        );
        frames.push(odd.clone());
        let words = "shot.0004.png is 32×4, but the sequence’s first frame is 64×4. Render every frame at one size.";
        let refused = import(ImportRequest {
            paths: frames.clone(),
            sequence: sequence(),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(refused, words);
        // Imported without it, then relinked to a folder holding it.
        let imported = import(ImportRequest {
            paths: frames[..3].to_vec(),
            sequence: sequence(),
            ..Default::default()
        })
        .unwrap();
        let refused = import(ImportRequest {
            paths: vec![frames[0].clone()],
            replace: Some(imported.assets[0].clone()),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(refused, words);
    }

    #[test]
    fn a_sequence_relinked_by_one_of_its_files_reads_its_numbering_again() {
        use pm_protocol::color::Precision;
        use pm_protocol::common::{Size, Ticks};
        use pm_render::{MapResolver, RenderRequest, Renderer};
        let (f, _session) = opened(
            r##"{"id":"p","name":"Film","compId":"c","w":64,"h":4,"fps":24,"dur":10,"bg":"#000000","colorDepth":16,"assets":{},"comps":{},"layers":[]}"##,
        );
        let renders = f.root.join("renders");
        std::fs::create_dir(&renders).unwrap();
        let frames: Vec<_> = (1..=6)
            .map(|n| {
                write(
                    &renders,
                    &format!("shot.{n:04}.png"),
                    &png16(64, 4, |x, y| coded(n, x, y)),
                )
            })
            .collect();
        let import = |request: ImportRequest| {
            f.runtime
                .import_media(document(&f), &f.root, request, &AtomicBool::new(false))
                .unwrap()
        };
        let imported = import(ImportRequest {
            paths: frames,
            place_at: Some(0.),
            sequence: Some(SequenceImport {
                fps: 24.,
                progress: Default::default(),
            }),
            ..Default::default()
        });
        let id = imported.assets[0].clone();
        // The folder is renamed; a frame is rendered past the end, one is lost.
        let moved = f.root.join("renders v2");
        std::fs::rename(&renders, &moved).unwrap();
        write(
            &moved,
            "shot.0007.png",
            &png16(64, 4, |x, y| coded(7, x, y)),
        );
        std::fs::remove_file(moved.join("shot.0003.png")).unwrap();
        let relinked = import(ImportRequest {
            paths: vec![moved.join("shot.0005.png")],
            replace: Some(id.clone()),
            ..Default::default()
        });
        assert_eq!(
            relinked.summary(),
            "Relinked shot.[0001-0007].png · frames 1–7, were 1–6 · frame 3 missing"
        );
        assert_eq!(relinked.assets, std::slice::from_ref(&id));
        let published = f.actor.handle().published("p").unwrap();
        let root = published.snapshot.root().unwrap().to_value();
        let asset = root.get("assets").unwrap().get(&id).unwrap();
        let sequence = asset.get("imageSequence").unwrap();
        let number = |key: &str| sequence.get(key).and_then(Value::as_f64);
        assert_eq!(
            (
                number("first"),
                number("last"),
                number("frames"),
                number("fps")
            ),
            (Some(1.), Some(7.), Some(7.), Some(24.))
        );
        let manifest = f.root.join("retained.json");
        published
            .media
            .get(&id)
            .unwrap()
            .copy_to(&manifest)
            .unwrap();
        let read = pm_media::image::sequence::Manifest::read(&manifest)
            .unwrap()
            .unwrap();
        assert_eq!(read.dir, moved);
        // What a shared project makes of it says the same.
        let bytes = read.to_bytes();
        let (folder, shared) = pm_model::shared_tree::Sequence::from_local(&bytes).unwrap();
        assert_eq!(shared.to_local(&folder), bytes);
        let mut resolver = MapResolver::default();
        resolver.paths.insert(id.clone(), manifest);
        let comp = published.snapshot.open_comp().unwrap();
        let mut renderer = Renderer::headless().unwrap();
        let mut request = RenderRequest::sized(Size::new(64, 4), Precision::Float16);
        request.background = false;
        let at = |frame: i64| Ticks::new(frame * Ticks::from_whole_seconds(1).get() / 24).unwrap();
        // The placed layer keeps its length (six frames): its fifth shows
        // file 5, read from the new folder (the old one is gone).
        let fifth = renderer
            .render(
                &published.snapshot.document,
                &comp,
                at(4),
                &request,
                &resolver,
            )
            .unwrap();
        assert!(fifth.failures.is_empty(), "{:?}", fifth.failures);
        let green = renderer.read_rgba(&fifth).unwrap()[1];
        assert!((green - f32::from(coded(5, 0, 0)[1]) / 65535.).abs() < 3e-4);
        let lost = renderer
            .render(
                &published.snapshot.document,
                &comp,
                at(2),
                &request,
                &resolver,
            )
            .unwrap();
        assert!(
            lost.failures[0]
                .message
                .contains("frame 3 of the image sequence is missing: shot.0003.png"),
            "{:?}",
            lost.failures
        );
    }

    #[test]
    fn stills_and_sound_a_pro_receives_import_and_draw_at_their_depth() {
        use pm_protocol::color::Precision;
        use pm_protocol::common::{Size, Ticks};
        use pm_render::{MapResolver, RenderRequest, Renderer};
        let scratch = tempfile::tempdir().unwrap();
        let make = |name: &str, args: &[&str]| {
            let path = scratch.path().join(name);
            let status = std::process::Command::new(ffmpeg())
                .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
                .args(args)
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success(), "{name}");
            path
        };
        let color = "color=c=0x336699:s=16x16";
        let one = ["-frames:v", "1"];
        // (file, decoded bits, float, scene-linear samples)
        let stills = [
            (
                make("deep.tif", &[color, one[0], one[1], "-pix_fmt", "rgba64le"]),
                16,
                false,
                false,
            ),
            (
                make(
                    "half.exr",
                    &[
                        color,
                        one[0],
                        one[1],
                        "-pix_fmt",
                        "gbrapf32le",
                        "-format",
                        "half",
                    ],
                ),
                16,
                true,
                true,
            ),
            (
                make(
                    "float.exr",
                    &[
                        color,
                        one[0],
                        one[1],
                        "-pix_fmt",
                        "gbrpf32le",
                        "-format",
                        "float",
                    ],
                ),
                32,
                true,
                true,
            ),
        ];
        let srgb = |v: f32| {
            if v <= 0.003_130_8 {
                v * 12.92
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            }
        };
        // Imported into a 32-bit project and drawn alone: the centre pixel.
        let drawn = |path: &PathBuf| -> Vec<f32> {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let (f, _session) = opened(
                r##"{"id":"p","name":"Film","compId":"c","w":16,"h":16,"fps":30,"dur":1,"bg":"#000000","colorDepth":32,"assets":{},"comps":{},"layers":[]}"##,
            );
            let outcome = f
                .runtime
                .import_media(
                    document(&f),
                    &f.root,
                    ImportRequest {
                        paths: vec![path.clone()],
                        place_at: Some(0.),
                        ..Default::default()
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert_eq!(outcome.imported, std::slice::from_ref(&name), "{outcome:?}");
            let published = f.actor.handle().published("p").unwrap();
            let root = published.snapshot.root().unwrap().to_value();
            let id = pm_kernel::asset_order::keys(&root).remove(0);
            let retained = f.root.join(&name);
            published
                .media
                .get(&id)
                .unwrap()
                .copy_to(&retained)
                .unwrap();
            let mut resolver = MapResolver::default();
            resolver.paths.insert(id, retained);
            let mut renderer = Renderer::headless().unwrap();
            let frame = renderer
                .render(
                    &published.snapshot.document,
                    &published.snapshot.open_comp().unwrap(),
                    Ticks::ZERO,
                    &RenderRequest::sized(Size::new(16, 16), Precision::Float32),
                    &resolver,
                )
                .unwrap();
            assert!(frame.failures.is_empty(), "{name}: {:?}", frame.failures);
            renderer.read_rgba(&frame).unwrap()[(8 * 16 + 8) * 4..][..4].to_vec()
        };
        for (path, bits, float, linear) in &stills {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let still = pm_media::image::read(path, &pm_media::pool::FramePool::new(0)).unwrap();
            assert_eq!((still.bit_depth, still.float), (*bits, *float), "{name}");
            let pixel = drawn(path);
            for (got, code) in pixel.iter().zip([0x33, 0x66, 0x99]) {
                let v = code as f32 / 255.;
                // Scene-linear files hold the code value as light.
                let want = if *linear { srgb(v) } else { v };
                assert!((got - want).abs() < 0.01, "{name}: {pixel:?}");
            }
        }
        // Film scans and design files: DPX at 10, 12 and 16 bits, TGA with
        // alpha, a 16-bit Photoshop document, each from exact samples and
        // drawn finer than an 8-bit step (each code is further than the
        // tolerance from one).
        let codes = [202u16, 410, 618].map(|c| c << 6 | c >> 4);
        let raw = scratch.path().join("codes.rgb48");
        std::fs::write(
            &raw,
            codes
                .iter()
                .flat_map(|c| c.to_le_bytes())
                .collect::<Vec<_>>()
                .repeat(256),
        )
        .unwrap();
        let from_codes = |name: &str, args: &[&str]| {
            let path = scratch.path().join(name);
            let status = std::process::Command::new(ffmpeg())
                .args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb48le"])
                .args(["-s", "16x16", "-i"])
                .arg(&raw)
                .args(["-frames:v", "1"])
                .args(args)
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success(), "{name}");
            path
        };
        let mut psd = b"8BPS\0\x01\0\0\0\0\0\0\0\x03".to_vec();
        psd.extend([16u32, 16].iter().flat_map(|v| v.to_be_bytes()));
        psd.extend([0, 16, 0, 3]);
        psd.extend([0; 14]);
        for c in codes {
            psd.extend(c.to_be_bytes().repeat(256));
        }
        let document_path = scratch.path().join("plate.psd");
        std::fs::write(&document_path, psd).unwrap();
        let unit = |c: u16, bits: u32| f32::from(c >> (16 - bits)) / ((1u32 << bits) - 1) as f32;
        let deep = [
            (from_codes("scan10.dpx", &["-pix_fmt", "gbrp10le"]), 10),
            (from_codes("scan12.dpx", &["-pix_fmt", "gbrp12le"]), 12),
            (from_codes("scan16.dpx", &["-pix_fmt", "rgb48le"]), 16),
            (document_path, 16),
        ];
        for (path, bits) in &deep {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let pixel = drawn(path);
            for (got, code) in pixel.iter().zip(codes) {
                let want = unit(code, *bits);
                assert!((got - want).abs() < 1e-4, "{name}: {pixel:?} vs {want}");
            }
        }
        // An 8-bit TGA with straight alpha at one half, top row first,
        // drawn over the project's black.
        let mut tga = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 16, 0, 16, 0, 32, 0x28];
        let [r, g, b] = codes.map(|c| (c >> 8) as u8);
        tga.extend([b, g, r, 128].repeat(256));
        let matte = scratch.path().join("matte.tga");
        std::fs::write(&matte, tga).unwrap();
        let pixel = drawn(&matte);
        for (got, code) in pixel.iter().zip(codes) {
            let want = unit(code, 8) * 128. / 255.;
            assert!((got - want).abs() < 1e-4, "matte.tga: {pixel:?} vs {want}");
        }
        let tone = ["sine=f=440:d=1:sample_rate=48000"];
        for (name, codec) in [("take.caf", "pcm_s24le"), ("take.aifc", "pcm_f32be")] {
            let format = if name.ends_with("caf") { "caf" } else { "aiff" };
            let path = make(name, &[tone[0], "-c:a", codec, "-f", format]);
            let f = fixture();
            let outcome = f
                .runtime
                .import_media(
                    document(&f),
                    &f.root,
                    ImportRequest {
                        paths: vec![path],
                        ..Default::default()
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert_eq!(outcome.imported, [name], "{outcome:?}");
            let root = f
                .actor
                .handle()
                .published("p")
                .unwrap()
                .snapshot
                .root()
                .unwrap()
                .to_value();
            let asset = root
                .get("assets")
                .unwrap()
                .get(&pm_kernel::asset_order::keys(&root)[0])
                .unwrap()
                .clone();
            let field = |key: &str| asset.get(key).and_then(Value::as_f64);
            assert_eq!(asset.get("kind").unwrap().as_str(), Some("audio"), "{name}");
            assert_eq!(
                (field("channels"), field("sampleRate")),
                (Some(1.), Some(48000.)),
                "{name}"
            );
            assert!(
                (field("dur").unwrap() - 1.).abs() < 0.01,
                "{name}: {asset:?}"
            );
        }
        // Camera raw is named, not "unsupported".
        let f = fixture();
        let raw = write(&f.root, "A001.dng", b"II*\0");
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![raw],
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome.failed, [("A001.dng".to_owned(), RAW.to_owned())]);
    }

    #[test]
    fn sequence_choices_read_in_todays_words() {
        let p = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(
            order_sequence(&p(&["/a/f_10.png", "/a/f_9.png"])).unwrap(),
            p(&["/a/f_9.png", "/a/f_10.png"])
        );
        assert_eq!(
            order_sequence(&p(&["/a/f_1.png"])).unwrap_err(),
            "Choose at least 2 numbered image frames"
        );
        assert_eq!(
            order_sequence(&p(&["/a/f_1.png", "/a/f_01.png"])).unwrap_err(),
            "Duplicate frame number 1"
        );
        assert!(
            order_sequence(&p(&["/a/f_1.png", "/a/g_2.png"]))
                .unwrap_err()
                .starts_with("Choose images with the same name and extension")
        );
    }

    /// One second of silence, 8 kHz mono.
    fn wav() -> Vec<u8> {
        let data = vec![0u8; 16_000];
        let mut out = b"RIFF".to_vec();
        out.extend((36 + data.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend([1, 0, 1, 0]);
        out.extend(8_000u32.to_le_bytes());
        out.extend(16_000u32.to_le_bytes());
        out.extend([2, 0, 16, 0]);
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    /// A new clip's times address its file's presentation (`timing`); a
    /// relinked asset keeps the reading its edits were made with, present or
    /// absent; and the member survives the project file.
    #[test]
    fn a_new_clip_is_stamped_with_its_timing_and_a_relink_never_changes_it() {
        let (f, session) = opened(
            r##"{"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{"old":{"id":"old","name":"Old.wav","kind":"audio","dur":1}},"comps":{},"layers":[]}"##,
        );
        let import = |name: &str, replace: Option<&str>| {
            let outcome = f
                .runtime
                .import_media(
                    document(&f),
                    &f.root,
                    ImportRequest {
                        paths: vec![write(&f.root, name, &wav())],
                        replace: replace.map(str::to_owned),
                        ..Default::default()
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert!(outcome.failed.is_empty(), "{outcome:?}");
        };
        let timings = |project: &str| -> Vec<(String, Option<f64>)> {
            let published = f.actor.handle().published(project).unwrap();
            let root = published.snapshot.root().unwrap().to_value();
            pm_kernel::asset_order::keys(&root)
                .into_iter()
                .map(|id| {
                    let asset = root.get("assets").unwrap().get(&id).unwrap();
                    let name = asset.get("name").unwrap().as_str().unwrap().to_owned();
                    (name, asset.get("timing").and_then(Value::as_f64))
                })
                .collect()
        };
        import("New.wav", None);
        let expected = vec![
            ("Old.wav".to_owned(), None),
            ("New.wav".to_owned(), Some(2.)),
        ];
        assert_eq!(timings("p"), expected);
        // Relink both: the older asset stays without the member, the new
        // one keeps it.
        let root = f.actor.handle().published("p").unwrap();
        let new = pm_kernel::asset_order::keys(&root.snapshot.root().unwrap().to_value())
            .into_iter()
            .find(|id| id != "old")
            .unwrap();
        import("Old again.wav", Some("old"));
        import("New again.wav", Some(&new));
        let relinked = vec![
            ("Old again.wav".to_owned(), None),
            ("New again.wav".to_owned(), Some(2.)),
        ];
        assert_eq!(timings("p"), relinked);
        // Saved and opened again, both records read the same.
        let file = f.root.join("Film.pmv");
        let kernel = f.actor.handle();
        let save = ShellCall::SaveAs {
            session: session.clone(),
            path: file.clone(),
            replace: false,
        };
        kernel.shell(save).wait().unwrap().unwrap();
        kernel
            .shell(ShellCall::Close(session))
            .wait()
            .unwrap()
            .unwrap();
        kernel
            .shell(ShellCall::Open {
                id: "p".into(),
                source: SessionSource::File(file),
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(timings("p"), relinked);
    }

    const RATE: usize = 48_000;
    /// Where each fixture stream's one click sits: two streams of a
    /// recorder file, a mono and a stereo replacement.
    const CLICKS: [usize; 4] = [4_800, 24_000, 14_400, 33_600];

    fn ffmpeg() -> PathBuf {
        std::env::var_os("PM_FFMPEG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var("HOME").unwrap())
                    .join("Library/Caches/powermove-engine/ffmpeg/out")
            })
            .join("bin/ffmpeg")
    }

    /// A one-second clip with a picture and one PCM stream per click
    /// (`(click, channels)`), each stream holding its one click.
    fn clip_with_streams(root: &Path, name: &str, streams: &[(usize, u32)]) -> PathBuf {
        let path = root.join(name);
        let mut command = std::process::Command::new(ffmpeg());
        command.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"]);
        command.args(["-i", "testsrc2=size=64x64:rate=25:duration=1"]);
        for &(at, channels) in streams {
            let layout = if channels == 1 { "mono" } else { "stereo" };
            command.args(["-f", "lavfi", "-i"]).arg(format!(
                "aevalsrc='0.9*eq(n\\,{at})':s={RATE}:d=1:c={layout}"
            ));
        }
        command.args(["-map", "0:v"]);
        for k in 0..streams.len() {
            command.args(["-map", &format!("{}:a", k + 1)]);
        }
        command.args(["-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le"]);
        assert!(command.arg(&path).status().unwrap().success());
        path
    }

    #[test]
    fn camera_log_reading_is_stamped_on_import_but_not_on_relink() {
        let (f, _) = opened(
            r##"{"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{"old":{"id":"old","name":"Old.mov","kind":"video","timing":2}},"comps":{},"layers":[]}"##,
        );
        let import = |name, replace: Option<&str>| {
            let outcome = f
                .runtime
                .import_media(
                    document(&f),
                    &f.root,
                    ImportRequest {
                        paths: vec![clip_with_streams(&f.root, name, &[])],
                        replace: replace.map(str::to_owned),
                        ..Default::default()
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert!(outcome.failed.is_empty(), "{outcome:?}");
        };
        let assets = || {
            let published = f.actor.handle().published("p").unwrap();
            crate::data::wire(&published.snapshot.root().unwrap().to_value())["assets"].clone()
        };
        import("New.mov", None);
        let new = assets()
            .as_object()
            .unwrap()
            .keys()
            .find(|id| *id != "old")
            .unwrap()
            .clone();
        import("Old relinked.mov", Some("old"));
        import("New relinked.mov", Some(&new));
        let assets = assets();
        assert!(assets["old"].get("videoColor").is_none());
        assert_eq!(
            assets[new]["videoColor"],
            pm_media::interpret::CAMERA_LOG_VIDEO_COLOR
        );
    }

    /// The clicks a person hears from `asset` as its only clip: the
    /// published record through the mix graph and offline PCM.
    fn heard(f: &Fixture, asset: &str) -> Vec<usize> {
        let published = f.actor.handle().published("p").unwrap();
        let mut root = crate::data::wire(&published.snapshot.root().unwrap().to_value());
        root["layers"] = json!([{"id":"V","type":"video","name":"V","from":0,"dur":1,"on":true,
            "solo":false,"group":null,"parent":null,"p":{},"fx":[],"masks":[],
            "d":{"asset":asset,"trim":0,"speed":1,"embeddedAudio":true}}]);
        let source = PathBuf::from(root["assets"][asset]["sourcePath"].as_str().unwrap());
        let doc = pm_model::Document::new(Some(crate::data::model(&root).unwrap()), 1);
        let cache = pm_audio::SourceCache::new(64 << 20, 0);
        let resolver = move |_: &str| Some(source.clone());
        let comp = root["compId"].as_str().unwrap().to_owned();
        let graph = pm_audio::MixGraph::build(
            &doc,
            &comp,
            &mut pm_eval::Evaluator::new(),
            &cache,
            &resolver,
        )
        .unwrap();
        let mut mixer = pm_audio::Mixer::new(
            pm_audio::MixFormat::stereo(RATE as u32),
            std::sync::Arc::new(doc),
            std::sync::Arc::new(graph),
            pm_eval::Evaluator::new(),
            cache.clone(),
        );
        let mut left = vec![];
        let summary = pm_audio::offline::render(&mut mixer, 0, RATE as i64, 4096, |_, inter| {
            left.extend(inter.iter().step_by(2).copied());
            Ok(())
        })
        .unwrap();
        cache.shutdown();
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        let mut found = vec![];
        for (k, &at) in CLICKS.iter().enumerate() {
            if left[at.saturating_sub(2)..(at + 3).min(left.len())]
                .iter()
                .any(|v| v.abs() > 0.2)
            {
                found.push(k);
            }
        }
        let loud = left.iter().filter(|v| v.abs() > 0.2).count();
        assert!(loud <= found.len() * 2, "sound away from any click: {loud}");
        found
    }

    fn streams_of(f: &Fixture, asset: &str) -> Option<serde_json::Value> {
        let published = f.actor.handle().published("p").unwrap();
        let root = crate::data::wire(&published.snapshot.root().unwrap().to_value());
        root["assets"][asset].get("audioStreams").cloned()
    }

    /// Relinking an asset to its own file changes nothing a person hears:
    /// an older clip without a stream list keeps playing its one stream, and
    /// a stream the person switched off stays off. Replacing it with other
    /// footage reconciles the list to the new file: a stream with the same
    /// index and layout keeps its state, anything else plays as a fresh
    /// import would, and nothing listed names a stream the file lacks.
    #[test]
    fn a_relink_keeps_which_audio_streams_are_heard() {
        let entry = |index: u32, on: bool| {
            format!(r#"{{"index":{index},"channels":1,"sampleRate":48000,"on":{on}}}"#)
        };
        let project = format!(
            r##"{{"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":25,"dur":1,"bg":"#000000","comps":{{}},"layers":[],"assets":{{
                "older":{{"id":"older","name":"Older.mov","kind":"video","dur":1}},
                "muted":{{"id":"muted","name":"Muted.mov","kind":"video","dur":1,"audioStreams":[{},{}]}},
                "first_off":{{"id":"first_off","name":"First off.mov","kind":"video","dur":1,"audioStreams":[{},{}]}},
                "both":{{"id":"both","name":"Both.mov","kind":"video","dur":1,"audioStreams":[{},{}]}}}}}}"##,
            entry(1, true),
            entry(2, false),
            entry(1, false),
            entry(2, true),
            entry(1, true),
            entry(2, true),
        );
        let (f, _session) = opened(&project);
        let recorder =
            clip_with_streams(&f.root, "recorder.mov", &[(CLICKS[0], 1), (CLICKS[1], 1)]);
        let mono = clip_with_streams(&f.root, "mono.mov", &[(CLICKS[2], 1)]);
        let stereo = clip_with_streams(&f.root, "stereo.mov", &[(CLICKS[3], 2)]);
        let relink = |asset: &str, path: &Path| {
            let outcome = f
                .runtime
                .import_media(
                    document(&f),
                    &f.root,
                    ImportRequest {
                        paths: vec![path.to_owned()],
                        replace: Some(asset.into()),
                        ..Default::default()
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert!(outcome.failed.is_empty(), "{outcome:?}");
        };
        // An older clip without a list: still the file's one best stream.
        relink("older", &recorder);
        assert_eq!(heard(&f, "older"), [0]);
        assert_eq!(streams_of(&f, "older"), None);
        // The stream the person switched off stays off.
        relink("muted", &recorder);
        assert_eq!(heard(&f, "muted"), [0]);
        // A one-stream replacement: stream 1 keeps its state (off); stream
        // 2 no longer exists and is no longer listed.
        relink("first_off", &mono);
        assert_eq!(heard(&f, "first_off"), Vec::<usize>::new());
        assert_eq!(
            streams_of(&f, "first_off"),
            Some(json!([{"index":1,"channels":1,"sampleRate":48000,"on":false}]))
        );
        // A stereo stream is not the mono one it replaces: it plays as the
        // file's one stream, without a list.
        relink("both", &stereo);
        assert_eq!(heard(&f, "both"), [3]);
        assert_eq!(streams_of(&f, "both"), None);
        // New footage known to differ (the old bytes were retained): a clip
        // that played one stream lists and plays all of the new file's.
        relink("both", &recorder);
        assert_eq!(heard(&f, "both"), [0, 1]);
        // The same bytes again: nothing changes.
        let copy = f.root.join("recorder copy.mov");
        std::fs::copy(&recorder, &copy).unwrap();
        relink("muted", &copy);
        assert_eq!(heard(&f, "muted"), [0]);
    }

    /// A relink records the clip's lengths as the asset reads its file: an
    /// older asset's frames sit at their own timestamps and its sound starts
    /// at the program's first sample; a new one reads the presentation.
    #[test]
    fn a_relink_measures_the_clip_as_its_asset_reads_it() {
        let (f, _session) = opened(
            r##"{"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":25,"dur":1,"bg":"#000000","comps":{},"layers":[],"assets":{
                "older":{"id":"older","name":"Older.mp4","kind":"video","dur":1},
                "new":{"id":"new","name":"New.mp4","kind":"video","dur":1,"timing":2}}}"##,
        );
        let run = |args: &[&str], name: &str| {
            let path = f.root.join(name);
            let status = std::process::Command::new(ffmpeg())
                .args(["-hide_banner", "-loglevel", "error", "-y"])
                .args(args)
                .args(["-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le"])
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success());
            path
        };
        let picture = [
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=25:duration=0.8",
        ];
        // Twenty frames, the first 0.4 s into the file.
        let late_picture = run(
            &[&picture[..], &["-output_ts_offset", "0.4"]].concat(),
            "late picture.mp4",
        );
        // A second of picture from zero and a second of sound from 0.25 s.
        let late_sound = run(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=25:duration=1",
                "-itsoffset",
                "0.25",
                "-f",
                "lavfi",
                "-i",
                "sine=r=48000:d=1",
                "-map",
                "0:v",
                "-map",
                "1:a",
            ],
            "late sound.mov",
        );
        let lengths = |asset: &str| {
            let published = f.actor.handle().published("p").unwrap();
            let root = crate::data::wire(&published.snapshot.root().unwrap().to_value());
            let record = &root["assets"][asset];
            (
                record["dur"].as_f64().unwrap(),
                record["audioDur"].as_f64().unwrap(),
            )
        };
        let relink = |asset: &str, path: &Path| {
            let outcome = f
                .runtime
                .import_media(
                    document(&f),
                    &f.root,
                    ImportRequest {
                        paths: vec![path.to_owned()],
                        replace: Some(asset.into()),
                        ..Default::default()
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert!(outcome.failed.is_empty(), "{outcome:?}");
        };
        let close =
            |(a, b): (f64, f64), (c, d): (f64, f64)| (a - c).abs() < 1e-3 && (b - d).abs() < 1e-3;
        for (path, older, new) in [
            (&late_picture, (1.2, 0.), (0.8, 0.)),
            (&late_sound, (1.0, 1.0), (1.25, 1.25)),
        ] {
            relink("older", path);
            relink("new", path);
            assert!(
                close(lengths("older"), older),
                "{path:?}: {:?}",
                lengths("older")
            );
            assert!(close(lengths("new"), new), "{path:?}: {:?}", lengths("new"));
        }
    }

    #[test]
    fn one_undo_removes_the_layers_and_the_media_of_a_placed_import() {
        let f = fixture();
        let sources = vec![write(&f.root, "a.png", PNG), write(&f.root, "b.png", PNG)];
        f.runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: sources,
                    place_at: Some(0.),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        let kernel = f.actor.handle();
        let state = || {
            let published = kernel.published("p").unwrap();
            let root = published.snapshot.root().unwrap().to_value();
            let open = published.snapshot.open_comp();
            let composition =
                pm_kernel::model::comp_node(published.snapshot.root().unwrap(), open.as_deref())
                    .unwrap()
                    .to_value();
            let layers = composition.get("layers").unwrap().as_array().unwrap().len();
            (pm_kernel::asset_order::keys(&root).len(), layers)
        };
        assert_eq!(state(), (2, 2));
        let published = kernel.published("p").unwrap();
        assert_eq!(
            published.history.undo_label.as_deref(),
            Some("Import 2 files")
        );
        let undo = Request::new(Caller::native(), pm_kernel::HistoryCall::Undo);
        kernel.call("p", undo).wait().unwrap().unwrap();
        assert_eq!(state(), (0, 0));
    }

    /// Cut Out Subject: the cutout is a copy of its clip right above it,
    /// read as its media is, and one Undo takes both away.
    #[test]
    fn a_cutout_lands_right_above_its_clip_and_is_read_as_its_media_is() {
        let (f, _) = opened(
            r##"{"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000",
              "assetFolders":{"takes":{"id":"takes","name":"Takes"}},
              "assets":{"talk":{"id":"talk","name":"talk.mov","kind":"video","dur":20}},"comps":{},"layers":[
                {"id":"title","type":"text","name":"Title","from":0,"dur":4,"p":{},"d":{"text":"BIG"}},
                {"id":"clip","type":"video","name":"Talk","from":1,"dur":4,"p":{},"d":{"asset":"talk","trim":2,"speed":1,"embeddedAudio":true}},
                {"id":"under","type":"text","name":"Under","from":0,"dur":4,"p":{},"d":{"text":"LOW"}}]}"##,
        );
        let kernel = f.actor.handle();
        let source = json!({"id":"talk","cameraLog":"slog3","dur":20,"folder":"takes",
            "interpret":{"frameRate":24,"alpha":"ignore","gainMap":"sdrBase"}});
        let layers = || {
            let published = kernel.published("p").unwrap();
            let root = published.snapshot.root().unwrap();
            let comp = pm_kernel::model::comp_node(root, published.snapshot.open_comp().as_deref()).unwrap();
            let comp: serde_json::Value =
                serde_json::from_str(&pm_model::json::to_canonical_string(&comp.to_value())).unwrap();
            comp["layers"].as_array().unwrap().clone()
        };
        let before = layers();
        let cut_out = |source: serde_json::Value, second: &str| {
            let staged = tempfile::tempdir().unwrap();
            let request = ImportRequest {
                // The second's layer is deleted by the time it is added.
                paths: vec![
                    write(staged.path(), "talk cutout.png", PNG),
                    write(staged.path(), "gone cutout.png", &[PNG, b" "].concat()),
                ],
                cutouts: vec![
                    CutoutOf { layer: "clip".into(), source },
                    CutoutOf { layer: second.into(), source: json!({}) },
                ],
                staged: Some(staged),
                ..Default::default()
            };
            f.runtime.import_media(document(&f), &f.root, request, &AtomicBool::new(false)).unwrap()
        };
        let outcome = cut_out(source.clone(), "gone");
        let after = layers();
        let names: Vec<_> = after.iter().map(|l| l["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Title", "Talk cutout", "Talk", "Under"]);
        let (cutout, clip) = (&after[1], &after[2]);
        let deleted = [("gone cutout.png".to_owned(), LAYER_GONE.to_owned())];
        assert_eq!(outcome.failed, deleted);
        assert_eq!((outcome.assets.len(), &outcome.imported[..]), (1, &["talk cutout.png".to_owned()][..]));
        assert_eq!(kernel.published("p").unwrap().selection.layers(), [cutout["id"].as_str().unwrap()]);
        assert_eq!(clip, &before[1], "the clip stays as it was");
        assert_eq!((&cutout["from"], &cutout["dur"], &cutout["d"]["trim"]), (&clip["from"], &clip["dur"], &clip["d"]["trim"]));
        assert_eq!(cutout["d"]["embeddedAudio"], false, "the sound stays with the clip");
        let published = kernel.published("p").unwrap();
        let root: serde_json::Value = serde_json::from_str(&pm_model::json::to_canonical_string(
            &published.snapshot.root().unwrap().to_value(),
        ))
        .unwrap();
        let asset = &root["assets"][cutout["d"]["asset"].as_str().unwrap()];
        assert_eq!((&asset["name"], &asset["dur"]), (&json!("talk cutout.png"), &json!(20)));
        assert_eq!(root["assets"].as_object().unwrap().len(), 2, "the deleted layer's cutout isn't added");
        assert_eq!((&asset["cameraLog"], &asset["interpret"]), (&json!("slog3"), &json!({"frameRate":24})));
        assert_eq!(asset["folder"], "takes");
        assert!(reads_as_source(asset, &source));
        let recoloured = json!({"cameraLog":"slog3","interpret":{"frameRate":24,"transfer":"linear"}});
        assert!(!reads_as_source(asset, &recoloured), "its source is read another way since");
        assert_eq!(published.history.undo_label.as_deref(), Some("Cut Out Subject"));
        let undo = Request::new(Caller::native(), pm_kernel::HistoryCall::Undo);
        kernel.call("p", undo).wait().unwrap().unwrap();
        assert_eq!(layers(), before);
        let root = kernel.published("p").unwrap().snapshot.root().unwrap().to_value();
        assert_eq!(pm_kernel::asset_order::keys(&root).len(), 1);
        // Its folder deleted while it was made: it is still added.
        let mut source = source;
        source["folder"] = json!("deleted");
        let outcome = cut_out(source.clone(), "gone");
        assert_eq!(outcome.failed, deleted);
        assert_eq!(layers().len(), before.len() + 1);
        // One locked while it was made doesn't cost the other.
        let patch = pm_kernel::commands::layers::LayerPatch { locked: Some(true), ..Default::default() };
        let lock = pm_kernel::Call::Transact {
            label: None,
            expected_revision: None,
            body: pm_kernel::WriteBody::Commands(vec![LayerCommand::Set { layer_id: "under".into(), patch }.into()]),
        };
        kernel.call("p", Request::new(Caller::native(), lock)).wait().unwrap().unwrap();
        let outcome = cut_out(source, "under");
        assert_eq!(outcome.failed, [("gone cutout.png".to_owned(), LAYER_LOCKED.to_owned())]);
        assert_eq!((outcome.assets.len(), outcome.imported.len()), (1, 1));
        assert_eq!(layers().len(), before.len() + 2);
    }

    #[test]
    fn an_import_waits_for_an_open_edit_and_lands_when_it_closes() {
        let f = fixture();
        let source = write(&f.root, "a.png", PNG);
        let kernel = f.actor.handle();
        let begin = pm_kernel::HistoryCall::Begin {
            label: "Drag".into(),
        };
        let open = Request::new(Caller::native(), begin);
        kernel.call("p", open).wait().unwrap().unwrap();
        let commit = std::thread::spawn({
            let kernel = kernel.clone();
            move || {
                std::thread::sleep(EDIT_WAIT * 3);
                let call = pm_kernel::HistoryCall::Commit { label: None };
                let request = Request::new(Caller::native(), call);
                kernel.call("p", request).wait().unwrap().unwrap();
            }
        });
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![source],
                    place_at: Some(0.),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        commit.join().unwrap();
        assert_eq!(outcome.imported, ["a.png"]);
        assert!(outcome.failed.is_empty());
    }

    #[test]
    fn a_cancel_stops_the_wait_for_an_open_edit() {
        let f = fixture();
        let source = write(&f.root, "a.png", PNG);
        let begin = pm_kernel::HistoryCall::Begin {
            label: "Drag".into(),
        };
        let open = Request::new(Caller::native(), begin);
        let kernel = f.actor.handle();
        kernel.call("p", open).wait().unwrap().unwrap();
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let later = std::thread::spawn({
            let cancel = cancel.clone();
            move || {
                std::thread::sleep(EDIT_WAIT * 2);
                cancel.store(true, Ordering::Release);
            }
        });
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![source],
                    ..Default::default()
                },
                &cancel,
            )
            .unwrap();
        later.join().unwrap();
        assert!(outcome.cancelled && outcome.imported.is_empty());
    }

    #[test]
    fn a_kernel_or_probe_error_reads_as_words_not_as_debug_output() {
        assert_eq!(
            KernelError::Guard("Close the edit first".into()).to_string(),
            "Close the edit first"
        );
        let f = fixture();
        let picked = write(&f.root, "broken.png", b"not a png");
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![picked],
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        let why = &outcome.failed[0].1;
        for debug in ["Unreadable(", "Unsupported(", "Throw("] {
            assert!(!why.contains(debug), "{why}");
        }
    }

    #[test]
    fn several_files_keep_picked_order_and_bad_files_are_named_without_stopping_the_rest() {
        let f = fixture();
        let picked = vec![
            write(&f.root, "zebra.png", PNG),
            write(&f.root, "notes.txt", b"text"),
            write(&f.root, "broken.png", b"not a png"),
            write(&f.root, "apple.png", PNG),
        ];
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: picked,
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome.imported, ["zebra.png", "apple.png"]);
        assert_eq!(outcome.failed.len(), 2);
        assert_eq!(outcome.failed[0], ("notes.txt".into(), UNSUPPORTED.into()));
        assert_eq!(outcome.failed[1].0, "broken.png");
        let published = f.actor.handle().published("p").unwrap();
        let root = published.snapshot.root().unwrap().to_value();
        let names: Vec<_> = pm_kernel::asset_order::keys(&root)
            .iter()
            .map(|id| {
                let asset = root.get("assets").unwrap().get(id).unwrap();
                asset.get("name").unwrap().as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(names, ["zebra.png", "apple.png"], "Project panel order");
    }

    #[test]
    fn an_import_finishing_after_the_project_changed_admits_nothing() {
        let f = fixture();
        let source = write(&f.root, "Sky.png", PNG);
        let error = f
            .runtime
            .import_media(
                document(&f) + 1,
                &f.root,
                ImportRequest {
                    paths: vec![source],
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert_eq!(error, SWITCHED);
        let published = f.actor.handle().published("p").unwrap();
        assert!(published.media.is_empty());
    }

    #[test]
    fn a_cancelled_import_stops_before_the_next_file() {
        let f = fixture();
        let source = write(&f.root, "Sky.png", PNG);
        let outcome = f
            .runtime
            .import_media(
                document(&f),
                &f.root,
                ImportRequest {
                    paths: vec![source],
                    ..Default::default()
                },
                &AtomicBool::new(true),
            )
            .unwrap();
        assert!(outcome.cancelled);
        assert!(outcome.imported.is_empty());
    }

    #[test]
    fn folders_expand_recursively_in_name_order_and_keep_media_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("shots/inner")).unwrap();
        for name in [
            "shots/b.mov",
            "shots/a.png",
            "shots/notes.txt",
            "shots/.hidden.png",
            "shots/inner/c.wav",
        ] {
            std::fs::write(root.join(name), b"x").unwrap();
        }
        let found = expand(vec![root.join("shots")]);
        let names: Vec<_> = found
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.png", "b.mov", "c.wav"]);
    }

    #[test]
    fn import_folder_keeps_folders_that_hold_media_and_says_where_each_file_goes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in ["shots/inner", "shots/notes", "shots/deep/plates"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for name in [
            "loose.png",
            "shots/b.mov",
            "shots/a.png",
            "shots/.hidden.png",
            "shots/inner/c.wav",
            "shots/notes/read.txt",
            "shots/deep/plates/d.png",
        ] {
            std::fs::write(root.join(name), b"x").unwrap();
        }
        let (folders, files) = folder_tree(vec![root.join("shots"), root.join("loose.png")]);
        let name = |id: &Option<String>| {
            id.as_ref()
                .map(|id| folders.iter().find(|f| f.id == *id).unwrap().name.clone())
        };
        // Parents come first; the folder of text notes holds no media.
        let made: Vec<_> = folders
            .iter()
            .map(|f| (f.name.clone(), name(&f.parent)))
            .collect();
        assert_eq!(
            made,
            [
                ("shots".to_owned(), None),
                ("deep".to_owned(), Some("shots".to_owned())),
                ("plates".to_owned(), Some("deep".to_owned())),
                ("inner".to_owned(), Some("shots".to_owned())),
            ]
        );
        let placed: Vec<_> = files
            .iter()
            .map(|(p, folder)| {
                (
                    p.file_name().unwrap().to_string_lossy().into_owned(),
                    name(folder),
                )
            })
            .collect();
        assert_eq!(
            placed,
            [
                ("a.png".to_owned(), Some("shots".to_owned())),
                ("b.mov".to_owned(), Some("shots".to_owned())),
                ("d.png".to_owned(), Some("plates".to_owned())),
                ("c.wav".to_owned(), Some("inner".to_owned())),
                ("loose.png".to_owned(), None),
            ]
        );
    }
}

/// Probe a linked original without retaining or copying its bytes. Lengths
/// are measured as an asset with `timing` reads the file.
pub fn probe(
    path: &Path,
    timing: pm_media::clip::ClipTiming,
) -> Result<serde_json::Value, String> {
    let (kind, _) = classify(path).ok_or("Unsupported media")?;
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if kind == "model" {
        let prepared = pm_scene3d::import::path::prepare(path).map_err(|e| e.to_string())?;
        return Ok(
            json!({"name":path.file_name().unwrap_or_default().to_string_lossy(),
            "kind":"model","format":extension(Path::new(&prepared.name)),
            "native3dSourceFormat":extension(path),"size":size,"sourcePath":path,"persisted":true}),
        );
    }
    let (record, _) = metadata(path, kind, size, timing)?;
    Ok(crate::data::wire(&record))
}

/// A new video import reads camera log metadata (`videoColor`), and keeps
/// the log it detected (`cameraLog`, [`pm_media::interpret::camera_log_record`])
/// so the reading needs no original: a proxy reads as it once that is offline.
pub fn mark_new_video(asset: &mut serde_json::Value, camera_log: Option<serde_json::Value>) {
    if asset["kind"] == "video" {
        asset["videoColor"] = json!(pm_media::interpret::CAMERA_LOG_VIDEO_COLOR);
        if let Some(log) = camera_log {
            asset["cameraLog"] = log;
        }
    }
}
