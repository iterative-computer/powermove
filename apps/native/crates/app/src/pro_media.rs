//! Pro media control (plan section 1): proxy and optimized media made on a
//! worker into local media storage, their Background Tasks, and what
//! the viewer and the Project panel learn from them.
//!
//! - Generation goes through `pm_proxy`: validated, content-addressed
//!   transcodes at the requested size, full size for optimized media.
//! - Renditions are keyed by content identity (a media-cache object's name,
//!   or the BLAKE3 of a linked file, hashed once per file state), so
//!   byte-identical originals share them and an offline original keeps its
//!   proxy. A stored file is deleted only when no record names it; attached
//!   proxies are the user's own files: never deleted, only forgotten.
//! - Always Play Original is per project and asset.
//! - Exports read originals unless the user picks "Use Proxies (Draft)".
//! - The main thread reads memory only. File work runs on one file thread,
//!   encodes on two bounded workers; pausing a task stops its encoder and it
//!   starts again on Resume.
use pm_engine_service::MediaCatalog;
use pm_promedia::storage::{Location, Storage, StorageClass, StorageSettings};
use pm_promedia::tasks::{
    BackgroundTasks, ProgressUnit, Task, TaskFailure, TaskFailureCode, TaskId, TaskKind, TaskSpec,
    TaskState, Ticket,
};
use pm_protocol::priority::{ProxyFormat, ProxySize};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// A generated rendition of an original.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Rendition {
    Proxy,
    Optimized,
}

/// Settings › Media › Create Proxies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Create {
    /// On import, for video this Mac is unlikely to play in real time:
    /// larger than 1080p, or deeper than 8 bits at 4K and above.
    WhenNeeded,
    /// On import, for every video.
    AllVideo,
    /// Only from the Project panel.
    OnlyWhenAsked,
}

/// Settings › Media, kept beside the index (this Mac's media settings; the
/// v1.2.0 profile keys stay exactly as they were).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub create: Create,
    pub size: ProxySize,
    pub format: ProxyFormat,
    pub location: Option<PathBuf>,
    /// Settings › Media › Render Files Limit, in GB: rendered frames past it
    /// go least recently used first (kept frames never).
    pub render_limit_gb: u32,
    /// Settings › Storage › Media Cache Limit.
    pub cache_limit_gb: u32,
    /// Settings › General › Playback › Background Rendering.
    pub background_render: bool,
    /// Its delay after the last interaction, in seconds.
    pub background_delay_s: u32,
    /// Settings › Media › Still Duration, in seconds: how long a placed
    /// still lasts. 0: until the composition ends (v1, After Effects).
    pub still_duration_s: u32,
    /// Settings › Media › Add Imported Media to the Timeline: an import
    /// (⌘I, a drop on the window, a paste) places its files at the playhead,
    /// as v1 did; off, they land in the Project panel only, as After Effects
    /// and Premiere import.
    pub import_to_timeline: bool,
    /// Settings › Media › Media Not the Frame Size: how a placed picture
    /// whose size differs from the composition lands.
    pub frame_fit: FrameFitChoice,
}

/// Settings › Media › Media Not the Frame Size's choices: fitted (the whole
/// picture, centred), filling the frame (centred), or at its own size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FrameFitChoice {
    #[default]
    Fit,
    Fill,
    None,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            create: Create::OnlyWhenAsked,
            size: ProxySize::Automatic,
            format: ProxyFormat::ProResProxy,
            location: None,
            render_limit_gb: 25,
            cache_limit_gb: 1,
            background_render: true,
            background_delay_s: 5,
            still_duration_s: 0,
            import_to_timeline: true,
            frame_fit: FrameFitChoice::Fit,
        }
    }
}

/// A Settings › Media row: id, label, detail, value, and its choices.
pub type Row = (
    &'static str,
    &'static str,
    &'static str,
    serde_json::Value,
    Vec<(serde_json::Value, &'static str)>,
);

/// Settings › Media › Render Files Limit's choices, in GB.
const RENDER_LIMITS: [(u32, &str); 4] =
    [(10, "10 GB"), (25, "25 GB"), (50, "50 GB"), (100, "100 GB")];
const CACHE_LIMITS: [(u32, &str); 4] = [(1, "1 GB"), (2, "2 GB"), (5, "5 GB"), (10, "10 GB")];

/// Settings › Media › Still Duration's choices, in seconds (0: until the
/// composition ends).
const STILL_DURATIONS: [(u32, &str); 5] = [
    (0, "Until the Composition Ends"),
    (2, "2 Seconds"),
    (3, "3 Seconds"),
    (5, "5 Seconds"),
    (10, "10 Seconds"),
];
/// Settings › General › Playback › Start Rendering After's choices, in seconds.
const BACKGROUND_DELAYS: [(u32, &str); 4] = [
    (3, "3 Seconds"),
    (5, "5 Seconds"),
    (10, "10 Seconds"),
    (30, "30 Seconds"),
];

impl Preferences {
    /// Settings › Media's rows: id, label, detail, and choices (value,
    /// label), with the current value.
    pub fn rows(&self) -> Vec<Row> {
        let v = |x: &dyn erased::Wire| x.wire();
        vec![
            (
                "media.proxyCreate",
                "Create Proxies",
                "Make proxy media as video comes in, or only when you ask in the Project panel.",
                v(&self.create),
                vec![
                    (serde_json::json!("whenNeeded"), "When Needed"),
                    (serde_json::json!("allVideo"), "For All Video"),
                    (serde_json::json!("onlyWhenAsked"), "Only When I Ask"),
                ],
            ),
            (
                "media.proxySize",
                "Proxy Size",
                if cfg!(target_os = "linux") {
                    "Automatic fits within HD. Without a video encoder on the graphics card, proxies are 8-bit H.264, up to 1080p."
                } else {
                    "Automatic is half the original's height, never below 540p."
                },
                v(&self.size),
                vec![
                    (serde_json::json!("automatic"), "Automatic"),
                    (serde_json::json!("full"), "Full"),
                    (serde_json::json!("half"), "Half"),
                    (serde_json::json!("quarter"), "Quarter"),
                    (serde_json::json!("p1080"), "1080p"),
                    (serde_json::json!("p720"), "720p"),
                ],
            ),
            #[cfg(not(target_os = "linux"))]
            (
                "media.proxyFormat",
                "Proxy Format",
                "Video with alpha, or deeper than 10 bits, uses ProRes 4444.",
                v(&self.format),
                vec![
                    (serde_json::json!("proResProxy"), "ProRes 422 Proxy"),
                    (serde_json::json!("proResLt"), "ProRes 422 LT"),
                    (serde_json::json!("hevc10"), "HEVC (Smaller Files)"),
                ],
            ),
            (
                "media.importToTimeline",
                "Add Imported Media to the Timeline",
                "Imported files are placed at the playhead. Off, they go to the Project panel only.",
                serde_json::json!(self.import_to_timeline),
                vec![
                    (serde_json::json!(true), "On"),
                    (serde_json::json!(false), "Off"),
                ],
            ),
            (
                "media.stillDuration",
                "Still Duration",
                "How long an image lasts when it's placed in a composition.",
                serde_json::json!(self.still_duration_s),
                STILL_DURATIONS
                    .iter()
                    .map(|(s, label)| (serde_json::json!(s), *label))
                    .collect(),
            ),
            (
                "media.frameFit",
                "Media Not the Frame Size",
                "How a picture whose size differs from the composition lands when it's placed.",
                serde_json::json!(self.frame_fit),
                vec![
                    (serde_json::json!("fit"), "Fit to Frame"),
                    (serde_json::json!("fill"), "Fill Frame"),
                    (serde_json::json!("none"), "Keep Its Size"),
                ],
            ),
            (
                "media.cacheLimit",
                "Media Cache Limit",
                "Old copies and previews go first when the cache reaches this size.",
                serde_json::json!(self.cache_limit_gb),
                CACHE_LIMITS
                    .iter()
                    .map(|(gb, label)| (serde_json::json!(gb), *label))
                    .collect(),
            ),
            (
                "media.renderLimit",
                "Render Files Limit",
                "Rendered frames past this go oldest first; kept frames stay.",
                serde_json::json!(self.render_limit_gb),
                RENDER_LIMITS
                    .iter()
                    .map(|(gb, label)| (serde_json::json!(gb), *label))
                    .collect(),
            ),
        ]
    }

    /// Settings › General › Playback's rows, kept with these media settings
    /// (this Mac's): Background Rendering and its delay. The delay shows
    /// only while background rendering is on.
    pub fn playback_rows(&self) -> Vec<Row> {
        let mut rows = vec![(
            "media.backgroundRender",
            "Background Rendering",
            "While you're away, render parts that can't play in real time, so they play smoothly at full quality.",
            serde_json::json!(self.background_render),
            vec![
                (serde_json::json!(true), "On"),
                (serde_json::json!(false), "Off"),
            ],
        )];
        if self.background_render {
            rows.push((
                "media.backgroundDelay",
                "Start Rendering After",
                "How long Powermove waits after you last edit, play or scrub.",
                serde_json::json!(self.background_delay_s),
                BACKGROUND_DELAYS
                    .iter()
                    .map(|(s, label)| (serde_json::json!(s), *label))
                    .collect(),
            ));
        }
        rows
    }

    pub(crate) fn cache_limit(&self) -> u64 {
        let gb = CACHE_LIMITS
            .iter()
            .find(|(value, _)| self.cache_limit_gb == *value)
            .map_or(1, |(gb, _)| *gb);
        u64::from(gb) * 1_000_000_000
    }

    /// How long a placed still lasts (`None`: until the composition ends).
    pub fn still(&self) -> Option<f64> {
        (self.still_duration_s > 0).then(|| f64::from(self.still_duration_s))
    }

    /// How placed media lands: its still duration and its fit in the frame.
    pub fn placing(&self) -> pm_builtins::media_import::Placing {
        use pm_kernel::commands::transform::FrameFit;
        pm_builtins::media_import::Placing {
            still: self.still(),
            fit: match self.frame_fit {
                FrameFitChoice::Fit => Some(FrameFit::Fit),
                FrameFitChoice::Fill => Some(FrameFit::Fill),
                FrameFitChoice::None => None,
            },
        }
    }

    /// What the render cache's background rendering does.
    pub fn background(&self) -> pm_engine_service::render_cache::Background {
        pm_engine_service::render_cache::Background {
            enabled: self.background_render,
            delay: std::time::Duration::from_secs(u64::from(self.background_delay_s)),
            floor: pm_engine_service::render_cache::BACKGROUND_FLOOR,
        }
    }

    /// Sets the row `id` to `value`; an unknown row or value is refused.
    pub fn set(&mut self, id: &str, value: &serde_json::Value) -> Result<(), String> {
        let bad = |_| "Invalid setting value".to_owned();
        match id {
            "media.proxyCreate" => {
                self.create = serde_json::from_value(value.clone()).map_err(bad)?
            }
            "media.proxySize" => self.size = serde_json::from_value(value.clone()).map_err(bad)?,
            "media.proxyFormat" => {
                let format: ProxyFormat = serde_json::from_value(value.clone()).map_err(bad)?;
                if format == ProxyFormat::ProResHq {
                    return Err("Invalid setting value".into());
                }
                self.format = format;
            }
            "media.cacheLimit" => {
                let gb: u32 = serde_json::from_value(value.clone()).map_err(bad)?;
                if !CACHE_LIMITS.iter().any(|(choice, _)| *choice == gb) {
                    return Err("Invalid setting value".into());
                }
                self.cache_limit_gb = gb;
            }
            "media.renderLimit" => {
                let gb: u32 = serde_json::from_value(value.clone()).map_err(bad)?;
                if !RENDER_LIMITS.iter().any(|(choice, _)| *choice == gb) {
                    return Err("Invalid setting value".into());
                }
                self.render_limit_gb = gb;
            }
            "media.backgroundRender" => {
                self.background_render = value.as_bool().ok_or("Invalid setting value")?;
            }
            "media.importToTimeline" => {
                self.import_to_timeline = value.as_bool().ok_or("Invalid setting value")?;
            }
            "media.frameFit" => {
                self.frame_fit = serde_json::from_value(value.clone()).map_err(bad)?;
            }
            "media.stillDuration" => {
                let seconds: u32 = serde_json::from_value(value.clone()).map_err(bad)?;
                if !STILL_DURATIONS.iter().any(|(choice, _)| *choice == seconds) {
                    return Err("Invalid setting value".into());
                }
                self.still_duration_s = seconds;
            }
            "media.backgroundDelay" => {
                let seconds: u32 = serde_json::from_value(value.clone()).map_err(bad)?;
                if !BACKGROUND_DELAYS
                    .iter()
                    .any(|(choice, _)| *choice == seconds)
                {
                    return Err("Invalid setting value".into());
                }
                self.background_delay_s = seconds;
            }
            _ => return Err("Settings service is unavailable for this row".into()),
        }
        Ok(())
    }

    /// Whether importing a video with these facts creates its proxy.
    pub fn creates_on_import(&self, width: u32, height: u32, depth: u8) -> bool {
        match self.create {
            Create::OnlyWhenAsked => false,
            Create::AllVideo => true,
            Create::WhenNeeded => height > 1080 || width > 1920 || (depth > 8 && height >= 2160),
        }
    }
}

/// A rendition file: generated into the store, or the user's own (attached).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct File {
    path: PathBuf,
    /// The user's own file (Attach Proxy Media…): never deleted, only
    /// forgotten.
    #[serde(default)]
    attached: bool,
    /// A generated rendition of an image sequence: the sequence pipeline it
    /// was encoded with (`pm_proxy::SEQUENCE_PIPELINE`; 0 for any other,
    /// and for an earlier build's sequence renditions).
    #[serde(default, skip_serializing_if = "is_zero")]
    sequence: u32,
    /// A generated rendition: the `pm_proxy::ProxyRecipe::VERSION` it was
    /// encoded with (0 for an attached file, and for an earlier build's).
    #[serde(default, skip_serializing_if = "is_zero")]
    recipe: u32,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

/// What one content has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Renditions {
    proxy: Option<File>,
    optimized: Option<File>,
}

impl Renditions {
    fn slot(&mut self, kind: Rendition) -> &mut Option<File> {
        match kind {
            Rendition::Proxy => &mut self.proxy,
            Rendition::Optimized => &mut self.optimized,
        }
    }
    fn get(&self, kind: Rendition) -> Option<&File> {
        match kind {
            Rendition::Proxy => self.proxy.as_ref(),
            Rendition::Optimized => self.optimized.as_ref(),
        }
    }
}

/// A linked file at one state.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
struct Source {
    path: PathBuf,
    len: u64,
    modified: u128,
}

impl Source {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        let modified = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        Some(Self {
            path: path.to_path_buf(),
            len: meta.len(),
            modified,
        })
    }
}

const INDEX_VERSION: u32 = 2;

/// Renditions by content identity: byte-identical originals share them,
/// a moved or touched file keeps them, and an asset whose original is
/// offline still finds its proxy.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    version: u32,
    /// Linked files already hashed, at the state they were hashed.
    stamps: Vec<(Source, String)>,
    /// Content (`b3:` the BLAKE3 of the bytes, or `obj:` the name of a
    /// media-cache object, which names its bytes) to its renditions.
    contents: BTreeMap<String, Renditions>,
    /// Project → asset → content, as last identified.
    assets: BTreeMap<String, BTreeMap<String, String>>,
    /// Always Play Original: project → assets.
    play_original: BTreeMap<String, BTreeSet<String>>,
    /// Generated renditions retired because an earlier pipeline made them
    /// (project, asset, kind): made again when the asset is identified.
    regenerate: BTreeSet<(String, String, Rendition)>,
}

impl Index {
    /// Retires every generated rendition of an image sequence that an
    /// earlier sequence pipeline or proxy recipe made (its alpha or PQ white may be wrong),
    /// including an earlier build's association of a sequence by its
    /// manifest object (`obj:`), and notes the assets that had one so they
    /// are made again. Attached files are never touched.
    fn retire_earlier_sequences(&mut self, objects: &Path) {
        let is_sequence = |content: &str| {
            content.starts_with("seq:")
                || content.strip_prefix("obj:").is_some_and(|name| {
                    matches!(
                        pm_media::image::sequence::Manifest::read(&objects.join(name)),
                        Ok(Some(_))
                    )
                })
        };
        let mut retired = Vec::new();
        for (content, record) in &mut self.contents {
            for kind in [Rendition::Proxy, Rendition::Optimized] {
                let slot = record.slot(kind);
                if slot.as_ref().is_some_and(|f| {
                    !f.attached
                        && (f.sequence != pm_proxy::SEQUENCE_PIPELINE
                            || f.recipe != pm_proxy::ProxyRecipe::VERSION)
                }) && is_sequence(content)
                {
                    retired.push((content.clone(), kind, slot.take().unwrap()));
                }
            }
        }
        self.contents
            .retain(|_, r| r.proxy.is_some() || r.optimized.is_some());
        for (content, kind, file) in retired {
            self.retire_file(&file);
            for (project, assets) in &self.assets {
                for (asset, _) in assets.iter().filter(|(_, c)| **c == content) {
                    self.regenerate
                        .insert((project.clone(), asset.clone(), kind));
                }
            }
        }
    }

    /// Records naming `path` as a proxy or optimized file.
    fn references(&self, path: &Path) -> usize {
        self.contents
            .values()
            .flat_map(|r| [r.proxy.as_ref(), r.optimized.as_ref()])
            .flatten()
            .filter(|f| f.path == path)
            .count()
    }

    /// Deletes a file that left the index: only a generated one, and only
    /// when no record still names it. Returns the bytes freed.
    fn retire_file(&self, file: &File) -> u64 {
        if file.attached || self.references(&file.path) > 0 {
            return 0;
        }
        let size = std::fs::metadata(&file.path).map_or(0, |m| m.len());
        if std::fs::remove_file(&file.path).is_err() {
            return 0;
        }
        // The store's record beside its media.
        let _ = std::fs::remove_file(file.path.with_extension("json"));
        size
    }

    /// Forgets `kind` of `content` and retires its file.
    fn take(&mut self, content: &str, kind: Rendition) -> u64 {
        let Some(old) = self
            .contents
            .get_mut(content)
            .and_then(|r| r.slot(kind).take())
        else {
            return 0;
        };
        self.contents
            .retain(|_, r| r.proxy.is_some() || r.optimized.is_some());
        self.retire_file(&old)
    }

    /// Sets `kind` of `content` to `file`, retiring what it replaces.
    fn put(&mut self, content: &str, kind: Rendition, file: File) {
        let old = self
            .contents
            .entry(content.to_owned())
            .or_default()
            .slot(kind)
            .replace(file.clone());
        if let Some(old) = old
            && old.path != file.path
        {
            self.retire_file(&old);
        }
    }
}

/// One queued generation.
struct Job {
    kind: Rendition,
    project: String,
    asset: String,
    source: PathBuf,
    size: ProxySize,
    format: ProxyFormat,
    stop: Arc<AtomicBool>,
    automatic: bool,
}

/// A rendition's state for one asset (the Project panel's status).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Absent,
    Queued,
    Creating {
        percent: u8,
    },
    Ready,
    Failed,
}

/// What the main thread hears from the workers.
#[derive(Debug)]
pub enum Event {
    /// Tasks moved; the Background Tasks window redraws.
    Changed,
    /// Renditions or identities changed: the catalog changes.
    Renditions,
    /// Originals the project names are on this Mac since.
    Originals,
}

/// Bytes per storage class, for Settings › Media › Storage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub location: PathBuf,
    pub proxies: u64,
    pub optimized: u64,
    pub renders: u64,
}

struct State {
    index: Index,
    /// Original path → content, as the last identification found it. The
    /// main thread reads this, never the disk.
    known: HashMap<PathBuf, String>,
    /// Rendition files found on disk at the last identification.
    present: HashSet<PathBuf>,
    jobs: BTreeMap<TaskId, Job>,
    /// Why the running encode waits (low disk, playback or an export).
    waiting: BTreeMap<TaskId, (pm_proxy::PauseReason, u64)>,
    priorities: HashMap<(String, String), i32>,
    /// Runtime facts, independent of the saved project and user proxy intent.
    preview_checked: HashSet<String>,
    preview_large: HashSet<String>,
    /// Only sources for which hardware already declined and the processor
    /// encoder was unavailable. Other clips still get to try the card.
    #[cfg(target_os = "linux")]
    preview_deferred: HashSet<String>,
    /// Contents whose generated movie renditions from before the proxy
    /// recipe that tags colour were checked this run ([`earlier_recipe`]).
    recipe_checked: HashSet<String>,
    /// Originals the sequence watch follows, with the (project, asset)s
    /// that use each.
    watched: HashMap<PathBuf, BTreeSet<(String, String)>>,
}

type IoJob = Box<dyn FnOnce(&Arc<Inner>) + Send>;
/// An online original: asset id, title (for its task) and path.
pub(crate) type Original = (String, String, PathBuf);

struct Inner {
    profile: PathBuf,
    /// The media cache's content-addressed objects (named by their bytes).
    objects: PathBuf,
    state: Mutex<State>,
    index_write: Mutex<()>,
    tasks: Mutex<BackgroundTasks>,
    /// Kept only by the headless A/B diagnostic to reproduce the old scheduler.
    baseline: AtomicBool,
    first_frame_ready: AtomicBool,
    storage: Mutex<Option<(PathBuf, Arc<Storage>)>>,
    preferences: Mutex<Preferences>,
    /// Space used, measured off the main thread after each change.
    usage: Mutex<Option<Usage>>,
    events: async_channel::Sender<Event>,
    /// Viewer activity pauses manual transcodes; automatic playback relief continues.
    interactive: Arc<AtomicBool>,
    /// Imported assets the catalog has not resolved yet.
    imported: Mutex<Vec<String>>,
    /// File work, one job at a time, off the main thread.
    io: Mutex<Option<mpsc::Sender<IoJob>>>,
    /// The generation worker.
    wake: Mutex<Option<mpsc::Sender<()>>>,
}

pub struct ProMedia {
    inner: Arc<Inner>,
    pub event_receiver: async_channel::Receiver<Event>,
}

/// The window id media tasks are filed under (one editor window).
pub const WINDOW: &str = "main";

fn index_path(profile: &Path) -> PathBuf {
    profile.join("Pro Media").join("index.json")
}

fn settings_path(profile: &Path) -> PathBuf {
    profile.join("Pro Media").join("settings.json")
}

pub(crate) fn stored_cache_limit(profile: &Path) -> u64 {
    std::fs::read(settings_path(profile))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Preferences>(&bytes).ok())
        .unwrap_or_default()
        .cache_limit()
}

/// Generated rendition files whose linked original still matches the
/// Generated proxies/optimized media eligible for cleanup. When
/// `include_orphans` is true (explicit "Clean Up Now"), also includes
/// unattached generated proxies whose original source stamps are gone.
/// Never returns attached user files.
pub(crate) fn cleanable_proxies(
    profile: &Path,
    include_orphans: bool,
    idle: &impl Fn() -> bool,
) -> Vec<PathBuf> {
    let index_file = index_path(profile);
    let index = std::fs::symlink_metadata(&index_file)
        .is_ok_and(|meta| meta.is_file())
        .then(|| std::fs::read(&index_file).ok())
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Index>(&bytes).ok());
    let Some(index) = index else {
        return Vec::new();
    };
    let attached: HashSet<&Path> = index
        .contents
        .values()
        .flat_map(|entry| [entry.proxy.as_ref(), entry.optimized.as_ref()])
        .flatten()
        .filter(|entry| entry.attached)
        .map(|entry| entry.path.as_path())
        .collect();
    let mut sources = BTreeSet::new();
    if !include_orphans {
        for (source, content) in &index.stamps {
            if !idle() {
                return Vec::new();
            }
            if content.starts_with("b3:") && Source::of(&source.path).as_ref() == Some(source) {
                sources.insert(content.as_str());
            }
        }
    }
    let mut found: BTreeSet<PathBuf> = index
        .contents
        .iter()
        .filter(|(content, _)| include_orphans || sources.contains(content.as_str()))
        .flat_map(|(_, entry)| [entry.proxy.as_ref(), entry.optimized.as_ref()])
        .flatten()
        .filter(|entry| !entry.attached && !attached.contains(entry.path.as_path()))
        .map(|entry| entry.path.clone())
        .collect();
    if include_orphans {
        for store in ["Media Storage/Proxies/store", "Media Storage/Optimized/store"] {
            let root = profile.join(store);
            let Ok(buckets) = std::fs::read_dir(&root) else {
                continue;
            };
            for bucket in buckets.flatten() {
                if !idle() {
                    return Vec::new();
                }
                let bname = bucket.file_name();
                let Some(hex2) = bname.to_str() else { continue };
                if hex2.len() != 2
                    || !hex2.bytes().all(|b| b.is_ascii_hexdigit())
                    || !bucket.file_type().is_ok_and(|t| t.is_dir())
                {
                    continue;
                }
                let Ok(files) = std::fs::read_dir(bucket.path()) else {
                    continue;
                };
                for file in files.flatten() {
                    let path = file.path();
                    if attached.contains(path.as_path())
                        || !file.file_type().is_ok_and(|t| t.is_file())
                    {
                        continue;
                    }
                    let is_generated = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|stem| {
                            stem.len() == 64 && stem.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                        && matches!(
                            path.extension().and_then(|e| e.to_str()),
                            Some("mov" | "mp4")
                        );
                    if is_generated {
                        found.insert(path);
                    }
                }
            }
        }
    }
    found.into_iter().collect()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(path.parent().expect("a folder"))?;
    let tmp = path.with_extension("json.partial");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Space each class uses in `storage`.
fn measure(storage: &Storage) -> Usage {
    let bytes = |class| storage.usage(class).map(|u| u.active_bytes).unwrap_or(0);
    Usage {
        location: storage.settings().locations[&StorageClass::Proxies]
            .directory
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default(),
        proxies: bytes(StorageClass::Proxies),
        optimized: bytes(StorageClass::Optimized),
        renders: bytes(StorageClass::Renders),
    }
}

fn load(profile: &Path, objects: &Path) -> Index {
    let mut index = std::fs::read(index_path(profile))
        .ok()
        .and_then(|b| serde_json::from_slice::<Index>(&b).ok())
        .filter(|i| i.version == INDEX_VERSION)
        .unwrap_or(Index {
            version: INDEX_VERSION,
            ..Default::default()
        });
    index.retire_earlier_sequences(objects);
    index
}

/// Retires the generated movie renditions of `content` that a proxy recipe
/// before colour tagging (`pm_proxy::ProxyRecipe::VERSION` 4) made, when they
/// can be wrong, and returns their kinds to be made again. A copy is read as
/// its original reads (`pm_render::footage::for_copy`), so the copy of a
/// Y′CbCr original, which holds the original's codes, reads right whatever
/// its tags said, and is kept. The copy of an R′G′B′ original was converted
/// to Y′CbCr by the earlier generator, with a matrix it chose (Rec. 709 or
/// BT.2020, or swscale's Rec. 601 for the packed and paletted layouts it did
/// not know were R′G′B′), often left untagged by VideoToolbox, while the copy
/// keeps its own matrix: retired. Attached files and sequences (retired at
/// load) are never touched. Checked once per content per run; runs on the
/// file worker. Version 5 also retires VP8/VP9 alpha renditions whose
/// generator discarded the Matroska alpha stream, and portrait renditions
/// fitted into the former landscape HD box. Version 6 retires what FFmpeg's
/// default scaler got wrong: R′G′B′ and full-range codes, alpha, and
/// interlaced frames.
fn earlier_recipe(inner: &Inner, content: &str, original: &Path) -> Vec<Rendition> {
    let stale = |state: &State| -> Vec<(Rendition, u32)> {
        let Some(record) = state.index.contents.get(content) else {
            return vec![];
        };
        [Rendition::Proxy, Rendition::Optimized]
            .into_iter()
            .filter_map(|kind| {
                let f = record.get(kind)?;
                (!f.attached
                    && f.sequence == 0
                    && !content.starts_with("seq:")
                    && f.recipe < pm_proxy::ProxyRecipe::VERSION)
                    .then_some((kind, f.recipe))
            })
            .collect()
    };
    {
        let mut state = inner.state.lock().unwrap();
        if stale(&state).is_empty() || !state.recipe_checked.insert(content.to_owned()) {
            return vec![];
        }
    }
    if is_still_image(original) {
        return vec![];
    }
    let Some(v) = pm_media::probe::probe(original)
        .ok()
        .and_then(|p| p.probe.video)
    else {
        return vec![];
    };
    use pm_media::probe::FieldOrder;
    let scaled_wrong = v.codec.is_rgb()
        || v.alpha.is_some()
        || v.color.interpreted.range == pm_protocol::color::Range::Full
        || matches!(
            v.fields.order,
            FieldOrder::TopFirst | FieldOrder::BottomFirst
        );
    let portrait = v.height > v.width && v.height > 1080;
    let mut state = inner.state.lock().unwrap();
    let kinds: Vec<Rendition> = stale(&state)
        .into_iter()
        .filter(|(_, recipe)| scaled_wrong || (portrait && *recipe < 5))
        .map(|(kind, _)| kind)
        .collect();
    for kind in &kinds {
        state.index.take(content, *kind);
    }
    kinds
}

/// The FFmpeg pair pm-proxy encodes with.
pub(crate) fn ffmpeg() -> Option<(PathBuf, PathBuf)> {
    let pair = |dir: &Path| {
        let (f, p) = (dir.join("ffmpeg"), dir.join("ffprobe"));
        (f.is_file() && p.is_file()).then_some((f, p))
    };
    if let Some(f) = std::env::var_os("POWERMOVE_FFMPEG").map(PathBuf::from)
        && let Some(dir) = f.parent()
        && let Some(found) = pair(dir)
    {
        return Some(found);
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PM_FFMPEG_DIR")
        .map(|d| PathBuf::from(d).join("bin"))
        .into_iter()
        .collect();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.to_path_buf());
    }
    dirs.iter().find_map(|d| pair(d))
}

fn failure(code: TaskFailureCode, diagnostic: impl Into<String>) -> TaskFailure {
    TaskFailure {
        code,
        diagnostic: diagnostic.into(),
    }
}

/// Whether `path` is a single-file image (PNG, JPEG, TIFF, WebP, EXR, …)
/// rather than a video container or an image-sequence manifest. Still images
/// are decoded directly by the image pipeline and must never be transcoded
/// into video proxies (`ProResProxy`).
fn is_still_image(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 4096];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(n) = file.read(&mut head) else {
        return false;
    };
    !matches!(
        pm_media::image::sniff(&head[..n]),
        pm_media::image::ImageFormat::Other
    )
}

/// An original's picture: width, height, bit depth and frames. A sequence
/// read in place answers from its first frame on disk and its numbering.
/// Still images return `None` because FFmpeg probes them as 1-frame video
/// streams, which would otherwise queue video proxy transcodes for PNGs/JPEGs.
fn picture(path: &Path) -> Option<(u32, u32, u8, u64)> {
    picture_with_alpha(path).map(|(w, h, depth, frames, _)| (w, h, depth, frames))
}

fn picture_with_alpha(path: &Path) -> Option<(u32, u32, u8, u64, bool)> {
    if let Ok(Some(sequence)) = pm_media::image::sequence::Manifest::read(path) {
        let first = (sequence.first..=sequence.last)
            .map(|n| sequence.file(n))
            .find(|f| f.is_file())?;
        let still = pm_media::image::read(&first, &pm_media::pool::FramePool::new(0)).ok()?;
        let format = still.frame.format;
        return Some((
            format.width as u32,
            format.height as u32,
            still.bit_depth,
            sequence.frames(),
            still.color.alpha != pm_protocol::color::AlphaMode::Opaque,
        ));
    }
    if is_still_image(path) {
        return None;
    }
    let v = pm_media::probe::probe(path).ok()?.probe.video?;
    Some((
        v.width,
        v.height,
        v.codec.bit_depth,
        v.frames as u64,
        v.alpha.is_some(),
    ))
}

/// A failed generation in the task's words: a missing file names itself.
fn reason(error: &pm_proxy::ProxyError) -> String {
    match error {
        pm_proxy::ProxyError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => e.to_string(),
        error => error.to_string(),
    }
}

fn classify(error: &pm_proxy::ProxyError) -> TaskFailureCode {
    use pm_proxy::ProxyError as E;
    match error {
        E::Cancelled => TaskFailureCode::Cancelled,
        E::Io(e) if e.kind() == std::io::ErrorKind::NotFound => TaskFailureCode::SourceOffline,
        E::Io(e) if e.raw_os_error() == Some(28) => TaskFailureCode::DiskFull,
        E::InvalidMedia(_) => TaskFailureCode::CodecUnsupported,
        _ => TaskFailureCode::Unknown,
    }
}

/// Whether `file` can stand in for `original` as its proxy: the same
/// frames at the same rate, start and timecode, display aspect, alpha,
/// audio layout and colour interpretation (a proxy plays its own audio
/// and shows its own colour).
fn attach_check(original: &Path, file: &Path) -> Result<(), String> {
    if let Ok(Some(sequence)) = pm_media::image::sequence::Manifest::read(original) {
        return attach_check_sequence(&sequence, file);
    }
    let a = pm_media::probe::probe(original).map_err(|_| "The original can't be read.")?;
    let b =
        pm_media::probe::probe(file).map_err(|_| "This file isn't a video Powermove can read.")?;
    let (Some(va), Some(vb)) = (a.probe.video.as_ref(), b.probe.video.as_ref()) else {
        return Err("This file isn't a video Powermove can read.".into());
    };
    let refuse = |why: &str| Err(format!("This file doesn’t match the original. {why}"));
    let aspect = |v: &pm_media::probe::VideoProbe| {
        let (n, d) = v.pixel_aspect;
        v.width as f64 * n.max(1) as f64 / (v.height.max(1) as f64 * d.max(1) as f64)
    };
    if va.frames != vb.frames {
        return refuse("Check its length.");
    }
    if let (Some(ra), Some(rb)) = (&va.nominal_rate, &vb.nominal_rate)
        && ra.rate != rb.rate
    {
        return refuse("Check its frame rate.");
    }
    // Half a frame, from the original's frames over its duration.
    let half_frame_us = a
        .probe
        .duration_us
        .map_or(20_000, |d| d / (2 * va.frames.max(1) as i64));
    let near = |x: Option<i64>, y: Option<i64>| match (x, y) {
        (Some(x), Some(y)) => (x - y).abs() <= half_frame_us,
        (None, None) => true,
        _ => false,
    };
    if !near(a.probe.duration_us, b.probe.duration_us) {
        return refuse("Check its length.");
    }
    if !near(
        Some(a.probe.start_us.unwrap_or(0)),
        Some(b.probe.start_us.unwrap_or(0)),
    ) {
        return refuse("Check its start.");
    }
    if let (Some(ta), Some(tb)) = (&a.probe.timecode, &b.probe.timecode)
        && ta.text != tb.text
    {
        return refuse("Its timecode is different.");
    }
    if (aspect(va) - aspect(vb)).abs() > 0.01 * aspect(va) {
        return refuse("Check its shape.");
    }
    if va.alpha.is_some() && vb.alpha.is_none() {
        return refuse("The original has transparency; this file doesn’t.");
    }
    let audio = |p: &pm_media::probe::Probed| {
        p.probe
            .audio_stream
            .and_then(|i| p.probe.streams.iter().find(|s| s.index == i))
            .and_then(|s| s.audio.as_ref())
            .map(|au| (au.sample_rate, au.channels))
    };
    if audio(&a) != audio(&b) {
        return refuse("Its audio is different.");
    }
    let (ca, cb) = (&va.color.interpreted, &vb.color.interpreted);
    if ca.primaries != cb.primaries || ca.transfer != cb.transfer {
        return refuse("Its colour is different.");
    }
    Ok(())
}

/// [`attach_check`] for an image sequence read in place: one frame per
/// file at its rate, from its first number, in its shape and with its
/// transparency.
fn attach_check_sequence(
    sequence: &pm_media::image::sequence::Manifest,
    file: &Path,
) -> Result<(), String> {
    let unreadable = "This file isn't a video Powermove can read.";
    let b = pm_media::probe::probe(file).map_err(|_| unreadable)?;
    let vb = b.probe.video.as_ref().ok_or(unreadable)?;
    let refuse = |why: &str| Err(format!("This file doesn’t match the original. {why}"));
    if vb.frames as u64 != sequence.frames() {
        return refuse("Check its length.");
    }
    let [num, den] = sequence.rate.map(i64::from);
    if let Some(rb) = &vb.nominal_rate
        && (rb.rate.num(), rb.rate.den()) != (num, den)
    {
        return refuse("Check its frame rate.");
    }
    if b.probe.start_us.unwrap_or(0).abs() > 500_000 * den / num {
        return refuse("Check its start.");
    }
    let Some(first) = (sequence.first..=sequence.last)
        .map(|n| sequence.file(n))
        .find(|f| f.is_file())
    else {
        return Err("The original can't be read.".into());
    };
    let still = pm_media::image::read(&first, &pm_media::pool::FramePool::new(0))
        .map_err(|_| "The original can't be read.")?;
    let (w, h) = (still.frame.format.width, still.frame.format.height);
    let (n, d) = vb.pixel_aspect;
    let aspect = vb.width as f64 * n.max(1) as f64 / (vb.height.max(1) as f64 * d.max(1) as f64);
    let original = w as f64 / h.max(1) as f64;
    if (aspect - original).abs() > 0.01 * original {
        return refuse("Check its shape.");
    }
    let alpha = still.color.alpha != pm_protocol::color::AlphaMode::Opaque;
    if alpha && vb.alpha.is_none() {
        return refuse("The original has transparency; this file doesn’t.");
    }
    Ok(())
}

fn hash_file(path: &Path, stop: &AtomicBool) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "stopped",
            ));
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

impl Inner {
    /// Runs `job` on the file thread (started on first use), in order.
    fn io(self: &Arc<Self>, job: impl FnOnce(&Arc<Inner>) + Send + 'static) {
        let mut io = self.io.lock().unwrap();
        let mut job: IoJob = Box::new(job);
        if let Some(tx) = io.as_ref() {
            match tx.send(job) {
                Ok(()) => return,
                Err(mpsc::SendError(back)) => job = back,
            }
        }
        let (tx, rx) = mpsc::channel::<IoJob>();
        let _ = tx.send(job);
        let inner = Arc::downgrade(self);
        if std::thread::Builder::new()
            .name("pm-pro-media-io".into())
            .spawn(move || {
                for job in rx {
                    let Some(inner) = inner.upgrade() else { break };
                    job(&inner);
                }
            })
            .is_ok()
        {
            *io = Some(tx);
        }
    }

    /// A preview is optional. Leave the original playing without a
    /// failed task when the processor encoder cannot be installed.
    #[cfg(target_os = "linux")]
    fn defer_preview(&self, ticket: Ticket, content: &str) {
        let mut tasks = self.tasks.lock().unwrap();
        if tasks.worker_state(ticket) != Ok(TaskState::Running) {
            return;
        }
        let _ = tasks.cancel(ticket.id);
        let _ = tasks.settle_control(ticket);
        let _ = tasks.retire(ticket.id);
        let mut state = self.state.lock().unwrap();
        state.jobs.remove(&ticket.id);
        state.preview_deferred.insert(content.to_owned());
    }

    fn generate_video(
        &self,
        request: pm_proxy::GenerationRequest<'_>,
        _preview: Option<(Ticket, &str)>,
    ) -> Result<pm_proxy::GeneratedProxy, pm_proxy::ProxyError> {
        #[cfg(target_os = "linux")]
        {
            let cancel = request.control.cancel;
            let pause = request.control.on_pause;
            let library = || {
                let file = pm_builtins::delivery::openh264::for_proxy(
                    &self.profile,
                    _preview.is_some(),
                    cancel,
                    &|n| pause(Some(pm_proxy::PauseReason::GettingOpenH264(n))),
                );
                pause(None);
                file.map_err(|e| {
                    if cancel.load(Ordering::Relaxed) {
                        pm_proxy::ProxyError::Cancelled
                    } else if let Some((ticket, content)) = _preview {
                        self.defer_preview(ticket, content);
                        pm_proxy::ProxyError::Cancelled
                    } else {
                        pm_proxy::ProxyError::InvalidMedia(e.to_string())
                    }
                })
            };
            pm_proxy::generate_with_encoders(
                request,
                pm_export::movie::next_for_copy,
                // Tests use the test machine's codecs and never download.
                if cfg!(test) { None } else { Some(&library) },
            )
        }
        #[cfg(not(target_os = "linux"))]
        pm_proxy::generate(request)
    }

    fn preferences(&self) -> Preferences {
        self.preferences.lock().unwrap().clone()
    }

    /// The media storage at `prefs`' location (default: the profile's
    /// `Media Storage`), opened once per location. A folder Powermove does
    /// not own and that has other files in it is refused.
    fn storage(&self, prefs: &Preferences) -> Result<Arc<Storage>, String> {
        let root = storage_root(&self.profile, prefs);
        let mut held = self.storage.lock().unwrap();
        if let Some((at, storage)) = held.as_ref()
            && *at == root
        {
            return Ok(storage.clone());
        }
        let class = |name: &str| Location {
            directory: root.join(name),
            quota_bytes: u64::MAX,
        };
        let settings = StorageSettings {
            locations: BTreeMap::from([
                (StorageClass::Originals, class("Originals")),
                (StorageClass::Proxies, class("Proxies")),
                (StorageClass::Optimized, class("Optimized")),
                (StorageClass::Renders, class("Renders")),
            ]),
            archive: root.join("Archive"),
        };
        let storage = Arc::new(Storage::open(settings).map_err(|e| match e.kind() {
            std::io::ErrorKind::InvalidInput if e.to_string().contains("nonempty") => {
                "This folder has other files in it. Choose an empty folder.".to_owned()
            }
            std::io::ErrorKind::InvalidInput => "Choose a regular folder.".to_owned(),
            _ => format!("The media storage folder can't be used: {e}"),
        })?);
        *held = Some((root, storage.clone()));
        Ok(storage)
    }

    fn measure_usage(&self) {
        if let Ok(storage) = self.storage(&self.preferences()) {
            *self.usage.lock().unwrap() = Some(measure(&storage));
            let _ = self.events.try_send(Event::Changed);
        }
    }

    /// Writes the index (call on a worker).
    fn save(&self) {
        // Serialise snapshot + rename across the file thread and both encoders,
        // without holding the UI's state lock during filesystem writes.
        let _writing = self.index_write.lock().unwrap();
        let bytes = serde_json::to_vec_pretty(&self.state.lock().unwrap().index);
        if let Ok(bytes) = bytes {
            let _ = write_atomic(&index_path(&self.profile), &bytes);
        }
    }

    /// The content of the original at `path`: a media-cache object's name,
    /// or the BLAKE3 of a linked file (hashed once per file state). Call on
    /// a worker: it may read the whole file.
    fn content_of(&self, path: &Path, stop: &AtomicBool) -> std::io::Result<String> {
        if let Some(content) = self.sequence_content(path, stop)? {
            return Ok(content);
        }
        if path.parent() == Some(self.objects.as_path())
            && let Some(name) = path.file_name()
        {
            std::fs::metadata(path)?;
            return Ok(format!("obj:{}", name.to_string_lossy()));
        }
        let source = Source::of(path)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "offline"))?;
        if let Some((_, content)) = self
            .state
            .lock()
            .unwrap()
            .index
            .stamps
            .iter()
            .find(|(s, _)| *s == source)
        {
            return Ok(content.clone());
        }
        let content = format!("b3:{}", hash_file(path, stop)?);
        let mut state = self.state.lock().unwrap();
        state.index.stamps.retain(|(s, _)| s.path != source.path);
        state.index.stamps.push((source, content.clone()));
        Ok(content)
    }

    /// A sequence read in place is its frames: `seq:` and the aggregate of
    /// their bytes and rate (`pm_proxy::sequence_identity`, the key of its
    /// proxies), read again whenever a frame's stamp changes. A frame
    /// rendered again is another content, with no rendition yet. A missing
    /// frame fails, naming it: no rendition stands in for the sequence.
    fn sequence_content(&self, path: &Path, stop: &AtomicBool) -> std::io::Result<Option<String>> {
        let Ok(Some(sequence)) = pm_media::image::sequence::Manifest::read(path) else {
            return Ok(None);
        };
        // A missing frame: no identity, and no rendition stands in.
        for number in sequence.first..=sequence.last {
            let file = sequence.file(number);
            if !file.is_file() {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("frame {number} of the image sequence is missing: {name}"),
                ));
            }
        }
        // The member generation the sequence watch and the render cache
        // follow (length, modification and change times, inode, device):
        // the frames are hashed again whenever it moves.
        let stamp = Source {
            path: path.to_path_buf(),
            len: sequence.frames(),
            modified: u128::from(pm_engine_service::sequence_watch::generation(&sequence)),
        };
        if let Some((_, content)) = self
            .state
            .lock()
            .unwrap()
            .index
            .stamps
            .iter()
            .find(|(s, _)| *s == stamp)
        {
            return Ok(Some(content.clone()));
        }
        let identity = pm_proxy::sequence_identity(path, stop)
            .map_err(|e| match e {
                pm_proxy::ProxyError::Io(e) => e,
                pm_proxy::ProxyError::Cancelled => {
                    std::io::Error::new(std::io::ErrorKind::Interrupted, "stopped")
                }
                e => std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()),
            })?
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "not a sequence")
            })?;
        let content = format!("seq:{identity}");
        let mut state = self.state.lock().unwrap();
        state.index.stamps.retain(|(s, _)| s.path != stamp.path);
        state.index.stamps.push((stamp, content.clone()));
        Ok(Some(content))
    }

    /// Notes `asset`'s content for `project` and its original's path.
    fn note(&self, project: &str, asset: &str, path: &Path, content: &str) -> bool {
        let mut state = self.state.lock().unwrap();
        let fresh =
            state.known.insert(path.to_path_buf(), content.to_owned()) != Some(content.to_owned());
        let assets = state.index.assets.entry(project.to_owned()).or_default();
        fresh | (assets.insert(asset.to_owned(), content.to_owned()) != Some(content.to_owned()))
    }

    /// Looks for every rendition file on disk (call on a worker).
    fn refresh_present(&self) -> bool {
        let files: Vec<PathBuf> = {
            let state = self.state.lock().unwrap();
            state
                .index
                .contents
                .values()
                .flat_map(|r| [r.proxy.as_ref(), r.optimized.as_ref()])
                .flatten()
                .map(|f| f.path.clone())
                .collect()
        };
        let present: HashSet<PathBuf> = files.into_iter().filter(|p| p.is_file()).collect();
        let mut state = self.state.lock().unwrap();
        let changed = state.present != present;
        state.present = present;
        changed
    }

    /// The content `asset` of `project` has: its original's, or (original
    /// offline) the last one identified.
    fn content_for(
        state: &State,
        project: &str,
        asset: &str,
        original: Option<&Path>,
    ) -> Option<String> {
        match original {
            Some(path) => state.known.get(path).cloned(),
            None => state
                .index
                .assets
                .get(project)
                .and_then(|a| a.get(asset))
                .cloned(),
        }
    }

    /// Queues one task per asset: (asset id, title, original path). An
    /// asset already queued or creating that rendition is skipped. No file
    /// work: the worker reads the source.
    fn create(
        self: &Arc<Self>,
        project: &str,
        kind: Rendition,
        prefs: &Preferences,
        assets: Vec<Original>,
        automatic: bool,
    ) -> Result<usize, String> {
        if !pm_panel_media::MAKES_RENDITIONS {
            return Ok(0);
        }
        let mut queued = 0;
        {
            let mut tasks = self.tasks.lock().unwrap();
            let mut state = self.state.lock().unwrap();
            for (asset, title, source) in assets {
                let busy = state.jobs.iter().any(|(id, j)| {
                    j.project == project
                        && j.asset == asset
                        && j.kind == kind
                        && tasks.get(*id).is_some_and(|t| !t.state.terminal())
                });
                if busy {
                    continue;
                }
                let id = tasks
                    .enqueue(
                        WINDOW.into(),
                        project.into(),
                        TaskSpec {
                            title,
                            kind: match kind {
                                Rendition::Proxy => TaskKind::Proxy,
                                Rendition::Optimized => TaskKind::Optimized,
                            },
                            unit: ProgressUnit::Frames,
                            priority: if automatic {
                                state
                                    .priorities
                                    .get(&(project.into(), asset.clone()))
                                    .copied()
                                    .unwrap_or(0)
                            } else {
                                0
                            },
                            total: 0,
                        },
                    )
                    .map_err(|e| format!("The task could not be queued: {e:?}"))?;
                let (size, format) = match kind {
                    Rendition::Proxy => (prefs.size, prefs.format),
                    Rendition::Optimized => (ProxySize::Full, ProxyFormat::ProResHq),
                };
                state.jobs.insert(
                    id,
                    Job {
                        kind,
                        project: project.into(),
                        asset,
                        source,
                        size,
                        format,
                        stop: Arc::new(AtomicBool::new(false)),
                        automatic,
                    },
                );
                queued += 1;
            }
        }
        if queued > 0 {
            self.kick();
            let _ = self.events.try_send(Event::Changed);
        }
        Ok(queued)
    }

    /// Forgets `kind` for `assets` (id, original path or `None` offline)
    /// and retires generated files nothing else names. A proxy of an
    /// offline original stays: it is the only playable copy.
    fn delete(
        &self,
        project: &str,
        kind: Rendition,
        assets: &[(String, Option<PathBuf>)],
    ) -> usize {
        let mut removed = 0;
        let mut state = self.state.lock().unwrap();
        for (asset, original) in assets {
            if original.is_none() && kind == Rendition::Proxy {
                continue;
            }
            let Some(content) = Self::content_for(&state, project, asset, original.as_deref())
            else {
                continue;
            };
            state.index.take(&content, kind);
            removed += 1;
        }
        drop(state);
        removed
    }

    /// Attaches `file` as the proxy of `asset`'s original (checked first).
    fn attach(
        &self,
        project: &str,
        asset: &str,
        original: &Path,
        file: &Path,
    ) -> Result<(), String> {
        attach_check(original, file)?;
        let content = self
            .content_of(original, &AtomicBool::new(false))
            .map_err(|_| "The original can't be read.".to_owned())?;
        self.note(project, asset, original, &content);
        let mut state = self.state.lock().unwrap();
        state.index.put(
            &content,
            Rendition::Proxy,
            File {
                path: file.to_path_buf(),
                attached: true,
                sequence: 0,
                recipe: 0,
            },
        );
        state.present.insert(file.to_path_buf());
        Ok(())
    }

    /// Removes generated renditions the open project (`pinned` contents)
    /// does not use, and unkept renders. Never removes an attached file, a
    /// file another record names, media a task is making, or a proxy whose
    /// original is nowhere on disk (the only playable copy). Returns the
    /// bytes freed.
    fn clear(&self, pinned: &BTreeSet<String>) -> u64 {
        let mut freed = 0;
        let mut state = self.state.lock().unwrap();
        let busy: BTreeSet<PathBuf> = state.jobs.values().map(|j| j.source.clone()).collect();
        let busy_contents: BTreeSet<String> = state
            .known
            .iter()
            .filter(|(p, _)| busy.contains(*p))
            .map(|(_, c)| c.clone())
            .collect();
        // Where each content's bytes can still be read.
        let mut online: BTreeSet<String> = BTreeSet::new();
        for (source, content) in &state.index.stamps {
            if source.path.is_file() {
                online.insert(content.clone());
            }
        }
        for content in state.index.contents.keys() {
            if let Some(name) = content.strip_prefix("obj:")
                && self.objects.join(name).is_file()
            {
                online.insert(content.clone());
            }
        }
        let contents: Vec<String> = state.index.contents.keys().cloned().collect();
        for content in contents {
            if pinned.contains(&content) || busy_contents.contains(&content) {
                continue;
            }
            for kind in [Rendition::Proxy, Rendition::Optimized] {
                // An attached record is the person's: never forgotten here.
                let generated = state.index.contents[&content]
                    .get(kind)
                    .is_some_and(|f| !f.attached);
                // A proxy of bytes nowhere on disk is the only playable copy.
                if generated && (kind == Rendition::Optimized || online.contains(&content)) {
                    freed += state.index.take(&content, kind);
                }
                if !state.index.contents.contains_key(&content) {
                    break;
                }
            }
        }
        drop(state);
        if let Ok(storage) = self.storage(&self.preferences())
            && let Ok(cache) = storage.render_cache()
        {
            freed += cache.clear_unkept().unwrap_or(0);
        }
        freed
    }

    /// Two bounded encodes can run while the file thread identifies later clips.
    fn kick(self: &Arc<Self>) {
        let count = if self.baseline.load(Ordering::Acquire) {
            1
        } else {
            2
        };
        let mut wake = self.wake.lock().unwrap();
        if let Some(tx) = wake.as_ref() {
            for _ in 0..count {
                let _ = tx.send(());
            }
            return;
        }
        let (tx, rx) = mpsc::channel::<()>();
        let rx = Arc::new(Mutex::new(rx));
        for worker in 0..count {
            let rx = rx.clone();
            let inner = Arc::downgrade(self);
            std::thread::Builder::new()
                .name(format!("pm-pro-media-{worker}"))
                .spawn(move || {
                    loop {
                        let message = rx.lock().unwrap().recv();
                        if message.is_err() {
                            break;
                        }
                        let Some(inner) = inner.upgrade() else { break };
                        inner.drain();
                    }
                })
                .expect("preview worker");
        }
        for _ in 0..count {
            let _ = tx.send(());
        }
        *wake = Some(tx);
    }

    fn drain(&self) {
        loop {
            if !self.first_frame_ready.load(Ordering::Acquire) {
                return;
            }
            let ticket = {
                // Start and reset under the same task lock as act(): a
                // cancellation just after start must not be cleared here.
                let mut tasks = self.tasks.lock().unwrap();
                let state = self.state.lock().unwrap();
                let running = tasks
                    .all()
                    .iter()
                    .filter(|t| t.state == TaskState::Running && !state.waiting.contains_key(&t.id))
                    .count();
                if running >= preview_job_limit(self.interactive.load(Ordering::Acquire)) {
                    return;
                }
                drop(state);
                let Some(ticket) = tasks.start_next() else {
                    return;
                };
                if let Some(job) = self.state.lock().unwrap().jobs.get(&ticket.id) {
                    job.stop.store(false, Ordering::Release);
                }
                ticket
            };
            let _ = self.events.try_send(Event::Changed);
            let result = self.run(ticket);
            self.state.lock().unwrap().waiting.remove(&ticket.id);
            let mut tasks = self.tasks.lock().unwrap();
            match tasks.worker_state(ticket) {
                Ok(TaskState::PauseRequested | TaskState::CancelRequested) => {
                    let _ = tasks.settle_control(ticket);
                }
                Ok(_) => {
                    let _ = tasks.finish(ticket, result);
                }
                Err(_) => {}
            }
            drop(tasks);
            self.measure_usage();
            if let Some(tx) = self.wake.lock().unwrap().as_ref() {
                let _ = tx.send(());
            }
        }
    }

    fn run(&self, ticket: Ticket) -> Result<(), TaskFailure> {
        let (kind, project, asset, source, size, format, stop, automatic) = {
            let state = self.state.lock().unwrap();
            let job = state
                .jobs
                .get(&ticket.id)
                .ok_or_else(|| failure(TaskFailureCode::Unknown, "task without a job"))?;
            (
                job.kind,
                job.project.clone(),
                job.asset.clone(),
                job.source.clone(),
                job.size,
                job.format,
                job.stop.clone(),
                job.automatic,
            )
        };
        let before_source = Source::of(&source)
            .ok_or_else(|| failure(TaskFailureCode::SourceOffline, "source offline"))?;
        let facts = picture_with_alpha(&source);
        if let Some((_, _, _, frames, _)) = facts {
            let _ = self.tasks.lock().unwrap().progress(ticket, 0, frames);
        }
        let (ffmpeg, ffprobe) = ffmpeg()
            .ok_or_else(|| failure(TaskFailureCode::CodecUnsupported, "FFmpeg is not available"))?;
        let content = self
            .content_of(&source, &stop)
            .map_err(|e| failure(TaskFailureCode::SourceOffline, e.to_string()))?;
        let hash = match content
            .strip_prefix("b3:")
            .or_else(|| content.strip_prefix("seq:"))
        {
            Some(hash) => hash.to_owned(),
            None => hash_file(&source, &stop)
                .map_err(|e| failure(TaskFailureCode::SourceOffline, e.to_string()))?,
        };
        if self.note(&project, &asset, &source, &content) {
            let _ = self.events.try_send(Event::Renditions);
        }
        // What the content had when this began: anything else at the end
        // (an attachment, a delete) was the person's, and wins.
        let before = self
            .state
            .lock()
            .unwrap()
            .index
            .contents
            .get(&content)
            .and_then(|r| r.get(kind))
            .cloned();
        // The location as it is now, not when the worker started.
        let storage = self
            .storage(&self.preferences())
            .map_err(|e| failure(TaskFailureCode::Unknown, e))?;
        let class = match kind {
            Rendition::Proxy => StorageClass::Proxies,
            Rendition::Optimized => StorageClass::Optimized,
        };
        let root = storage.settings().locations[&class].directory.join("store");
        let store = pm_proxy::ProxyStore::open(&root)
            .map_err(|e| failure(TaskFailureCode::Unknown, e.to_string()))?;
        let last = Mutex::new(std::time::Instant::now());
        let on_progress = |share: f64| {
            let mut at = last.lock().unwrap();
            if at.elapsed().as_millis() < 250 {
                return;
            }
            *at = std::time::Instant::now();
            let mut tasks = self.tasks.lock().unwrap();
            let Some(task) = tasks.get(ticket.id) else {
                return;
            };
            let (done, total) = (task.completed, task.total);
            let now = ((share * total as f64) as u64).clamp(done, total);
            if total > 0 && tasks.progress(ticket, now, total).is_ok() {
                let _ = self.events.try_send(Event::Changed);
            }
        };
        let pause = || {
            if !self.interactive.load(Ordering::Acquire) {
                return false;
            }
            if !automatic || self.baseline.load(Ordering::Acquire) {
                return true;
            }
            // If playback starts during two idle encodes, suspend the later
            // one cooperatively, preserving its work until the viewer rests.
            let tasks = self.tasks.lock().unwrap();
            let state = self.state.lock().unwrap();
            let primary = tasks
                .all()
                .iter()
                .filter(|t| {
                    t.state == TaskState::Running
                        && state.jobs.get(&t.id).is_some_and(|j| j.automatic)
                })
                .map(|t| t.id)
                .min();
            primary.is_some_and(|id| id != ticket.id)
        };
        let required = facts
            .and_then(|(w, h, depth, frames, alpha)| {
                pm_proxy::ProxyRecipe::new(format, size, w, h, depth, alpha)
                    .ok()
                    .zip(pm_proxy::free_bytes(&root).ok())
                    .map(|(recipe, (_, capacity))| {
                        pm_proxy::required_free_bytes(
                            capacity,
                            pm_proxy::estimated_output_bytes(&recipe, frames),
                        )
                    })
            })
            .unwrap_or(5 << 30);
        let on_pause = |reason: Option<pm_proxy::PauseReason>| {
            {
                let mut state = self.state.lock().unwrap();
                if let Some(reason) = reason {
                    state.waiting.insert(ticket.id, (reason, required));
                } else {
                    state.waiting.remove(&ticket.id);
                }
            }
            let _ = self.events.try_send(Event::Changed);
            if let Some(tx) = self.wake.lock().unwrap().as_ref() {
                let _ = tx.send(());
            }
        };
        let generated = self
            .generate_video(
                pm_proxy::GenerationRequest {
                    source: &source,
                    source_hash: &hash,
                    format,
                    size,
                    ffmpeg: &ffmpeg,
                    ffprobe: &ffprobe,
                    store: &store,
                    control: pm_proxy::GenerationControl {
                        cancel: &stop,
                        pause: &pause,
                        on_pause: &on_pause,
                        on_progress: &on_progress,
                    },
                },
                automatic.then_some((ticket, &content)),
            )
            .map_err(|e| failure(classify(&e), reason(&e)))?;
        // A file changed while encoding is not this rendition's source.
        if Source::of(&source).as_ref() != Some(&before_source) {
            return Err(failure(TaskFailureCode::Unknown, "the source changed"));
        }
        let made = File {
            path: generated.stored.path,
            attached: false,
            sequence: generated.stored.recipe.sequence.unwrap_or(0),
            recipe: generated.stored.recipe.version,
        };
        self.publish(&content, kind, before.as_ref(), made);
        self.save();
        let _ = self.events.try_send(Event::Renditions);
        Ok(())
    }
}

impl Inner {
    /// Puts a finished generation in the index, unless the content's
    /// rendition changed while it encoded (an attachment, a delete): the
    /// person's choice wins and the made file is retired. Returns whether
    /// it was published.
    fn publish(&self, content: &str, kind: Rendition, before: Option<&File>, made: File) -> bool {
        let mut state = self.state.lock().unwrap();
        let now = state
            .index
            .contents
            .get(content)
            .and_then(|r| r.get(kind))
            .cloned();
        if now.as_ref() == before {
            state.index.put(content, kind, made.clone());
            state.present.insert(made.path);
            true
        } else {
            state.index.retire_file(&made);
            false
        }
    }
}

/// Where the media storage lives for `prefs` (no file work).
fn storage_root(profile: &Path, prefs: &Preferences) -> PathBuf {
    prefs
        .location
        .clone()
        .unwrap_or_else(|| profile.join("Media Storage"))
}

impl Inner {
    /// [`ProMedia::identify`] on the file thread. `all`: `originals` are all
    /// of `project`'s (the watch follows exactly these), else some of them
    /// again (a sequence whose files changed).
    fn identify(self: &Arc<Self>, project: &str, originals: &[(String, PathBuf)], all: bool) {
        let inner = self;
        let project = project.to_owned();
        inner.watch(&project, originals, all);
        let mut originals = originals.to_vec();
        if !inner.baseline.load(Ordering::Acquire) {
            let state = inner.state.lock().unwrap();
            originals.sort_by_key(|(asset, _)| {
                std::cmp::Reverse(
                    state
                        .priorities
                        .get(&(project.clone(), asset.clone()))
                        .copied()
                        .unwrap_or(0),
                )
            });
        }
        let mut changed = inner.refresh_present();
        let stop = AtomicBool::new(false);
        let mut previews = Vec::new();
        let mut renew: Vec<(Rendition, Original)> = Vec::new();
        for (asset, path) in &originals {
            let content = inner.content_of(path, &stop);
            if content.is_err()
                && matches!(pm_media::image::sequence::Manifest::read(path), Ok(Some(_)))
            {
                // A sequence with a frame missing now: its earlier
                // content's renditions are not its picture.
                changed |= inner.state.lock().unwrap().known.remove(path).is_some();
            }
            if let Ok(content) = content {
                // Its file (or a sequence's frame) rendered again: the
                // proxy and optimized media made of the earlier bytes
                // are made again of these.
                {
                    let state = inner.state.lock().unwrap();
                    let earlier = state
                        .index
                        .assets
                        .get(&project)
                        .and_then(|a| a.get(asset))
                        .filter(|earlier| **earlier != content)
                        .and_then(|earlier| state.index.contents.get(earlier));
                    for (kind, title) in [
                        (Rendition::Proxy, "Update proxy"),
                        (Rendition::Optimized, "Update optimized media"),
                    ] {
                        if earlier
                            .and_then(|r| r.get(kind))
                            .is_some_and(|f| !f.attached)
                        {
                            renew.push((kind, (asset.clone(), title.into(), path.clone())));
                        }
                    }
                }
                // A movie rendition an earlier proxy recipe made of an
                // R′G′B′ original: its matrix may be wrong; made again.
                for kind in earlier_recipe(inner, &content, path) {
                    let title = match kind {
                        Rendition::Proxy => "Update proxy",
                        Rendition::Optimized => "Update optimized media",
                    };
                    renew.push((kind, (asset.clone(), title.into(), path.clone())));
                    changed = true;
                }
                // Retired at load: an earlier sequence pipeline made it.
                {
                    let mut state = inner.state.lock().unwrap();
                    for (kind, title) in [
                        (Rendition::Proxy, "Update proxy"),
                        (Rendition::Optimized, "Update optimized media"),
                    ] {
                        let key = (project.clone(), asset.clone(), kind);
                        if state.index.regenerate.remove(&key) {
                            renew.push((kind, (asset.clone(), title.into(), path.clone())));
                            changed = true;
                        }
                    }
                }
                changed |= inner.note(&project, asset, path, &content);
                let unchecked = !inner
                    .state
                    .lock()
                    .unwrap()
                    .preview_checked
                    .contains(&content);
                if unchecked {
                    let large = picture_with_alpha(path).is_some_and(|(w, h, _, _, alpha)| {
                        (w > 1920 || h > 1080) && !(cfg!(target_os = "linux") && alpha)
                    });
                    let mut state = inner.state.lock().unwrap();
                    state.preview_checked.insert(content.clone());
                    if large {
                        state.preview_large.insert(content.clone());
                        changed = true;
                    }
                }
                let state = inner.state.lock().unwrap();
                let original_only = state
                    .index
                    .play_original
                    .get(&project)
                    .is_some_and(|ids| ids.contains(asset));
                let ready = state
                    .index
                    .contents
                    .get(&content)
                    .and_then(|r| r.proxy.as_ref())
                    .is_some_and(|proxy| state.present.contains(&proxy.path));
                if state.preview_large.contains(&content) && !original_only && !ready {
                    #[cfg(target_os = "linux")]
                    let deferred = state.preview_deferred.contains(&content);
                    drop(state);
                    #[cfg(target_os = "linux")]
                    if deferred
                        && !pm_builtins::delivery::openh264::preview_available(&inner.profile)
                    {
                        continue;
                    }
                    let original = (asset.clone(), "Prepare HD preview".into(), path.clone());
                    if inner.baseline.load(Ordering::Acquire) {
                        previews.push(original);
                    } else {
                        let prefs = Preferences {
                            size: ProxySize::P1080,
                            format: ProxyFormat::ProResProxy,
                            ..inner.preferences()
                        };
                        let _ =
                            inner.create(&project, Rendition::Proxy, &prefs, vec![original], true);
                    }
                }
            }
        }
        changed |= inner.refresh_present();
        if changed {
            inner.save();
            let _ = inner.events.try_send(Event::Renditions);
        }
        if !previews.is_empty() {
            // This derived preview does not change Create Proxies on
            // Import, or any authored proxy/export preference.
            let prefs = Preferences {
                size: ProxySize::P1080,
                format: ProxyFormat::ProResProxy,
                ..inner.preferences()
            };
            let _ = inner.create(&project, Rendition::Proxy, &prefs, previews, true);
        }
        for kind in [Rendition::Proxy, Rendition::Optimized] {
            let again: Vec<Original> = renew
                .iter()
                .filter(|(k, _)| *k == kind)
                .map(|(_, original)| original.clone())
                .collect();
            if !again.is_empty() {
                let _ = inner.create(&project, kind, &inner.preferences(), again, false);
            }
        }
    }

    /// Follows `project`'s originals with the sequence watch: when a
    /// sequence's files change, its renditions are withdrawn and it is
    /// identified again ([`Inner::sequences_changed`]).
    fn watch(self: &Arc<Self>, project: &str, originals: &[(String, PathBuf)], all: bool) {
        let files: Vec<PathBuf> = {
            let mut state = self.state.lock().unwrap();
            if all {
                for owners in state.watched.values_mut() {
                    owners.retain(|(p, _)| p != project);
                }
            }
            for (asset, path) in originals {
                state
                    .watched
                    .entry(path.clone())
                    .or_default()
                    .insert((project.to_owned(), asset.clone()));
            }
            state.watched.retain(|_, owners| !owners.is_empty());
            state.watched.keys().cloned().collect()
        };
        pm_engine_service::sequence_watch::global()
            .track(&format!("pro media {:p}", Arc::as_ptr(self)), files);
    }

    /// The sequence watch saw these sequences' files change: their
    /// proxies and optimized media are withdrawn now (the catalog follows),
    /// and they are identified again on the file thread, which makes the
    /// renditions again from the new files.
    fn sequences_changed(self: &Arc<Self>, changed: &[PathBuf]) {
        let mut again: BTreeMap<String, Vec<(String, PathBuf)>> = BTreeMap::new();
        {
            let mut state = self.state.lock().unwrap();
            for path in changed {
                let Some(owners) = state.watched.get(path).cloned() else {
                    continue;
                };
                state.known.remove(path);
                for (project, asset) in owners {
                    again
                        .entry(project)
                        .or_default()
                        .push((asset, path.clone()));
                }
            }
        }
        if again.is_empty() {
            return;
        }
        let _ = self.events.try_send(Event::Renditions);
        for (project, originals) in again {
            self.io(move |inner| inner.identify(&project, &originals, false));
        }
    }
}

impl ProMedia {
    pub fn new(profile: PathBuf, objects: PathBuf, interactive: Arc<AtomicBool>) -> Self {
        let (events, event_receiver) = async_channel::unbounded();
        let preferences = std::fs::read(settings_path(&profile))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let media = Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    index: load(&profile, &objects),
                    known: HashMap::new(),
                    present: HashSet::new(),
                    jobs: BTreeMap::new(),
                    waiting: BTreeMap::new(),
                    priorities: HashMap::new(),
                    preview_checked: HashSet::new(),
                    recipe_checked: HashSet::new(),
                    preview_large: HashSet::new(),
                    #[cfg(target_os = "linux")]
                    preview_deferred: HashSet::new(),
                    watched: HashMap::new(),
                }),
                profile,
                objects,
                index_write: Mutex::new(()),
                tasks: Mutex::new(BackgroundTasks::default()),
                baseline: AtomicBool::new(false),
                first_frame_ready: AtomicBool::new(true),
                storage: Mutex::new(None),
                preferences: Mutex::new(preferences),
                usage: Mutex::new(None),
                events,
                interactive,
                imported: Mutex::new(Vec::new()),
                io: Mutex::new(None),
                wake: Mutex::new(None),
            }),
            event_receiver,
        };
        let inner = Arc::downgrade(&media.inner);
        pm_engine_service::sequence_watch::global().listen(move |changed| {
            inner.upgrade().is_some_and(|inner| {
                inner.sequences_changed(changed);
                true
            })
        });
        media
    }

    /// Runs `job` on the file thread and hands its answer back.
    fn io_answer<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Arc<Inner>) -> T + Send + 'static,
    ) -> async_channel::Receiver<T> {
        let (tx, rx) = async_channel::bounded(1);
        self.inner.io(move |inner| {
            let _ = tx.try_send(job(inner));
        });
        rx
    }

    /// Settings › Media, as this Mac keeps it.
    pub fn preferences(&self) -> Preferences {
        self.inner.preferences()
    }

    /// The media cache's content-addressed objects (named by their bytes).
    pub fn objects(&self) -> &Path {
        &self.inner.objects
    }

    /// Where the media storage lives now (no file work).
    pub fn location(&self) -> PathBuf {
        storage_root(&self.inner.profile, &self.preferences())
    }

    /// Storage › Renders' folder for the disk render cache, opened (and
    /// checked) at the current location. Disk work: call off the main thread.
    pub fn render_frames(&self) -> Option<(PathBuf, u64)> {
        let prefs = self.preferences();
        self.inner.storage(&prefs).ok()?;
        let limit = u64::from(prefs.render_limit_gb) * 1_000_000_000;
        Some((self.location().join("Renders").join("frames"), limit))
    }

    /// Writes Settings › Media's row `id`: checked and applied now, saved on
    /// the file thread.
    pub fn set_preference(&self, id: &str, value: &serde_json::Value) -> Result<(), String> {
        let next = {
            let mut prefs = self.inner.preferences.lock().unwrap();
            let mut next = prefs.clone();
            next.set(id, value)?;
            *prefs = next.clone();
            next
        };
        self.inner.io(move |inner| {
            if let Ok(bytes) = serde_json::to_vec_pretty(&next) {
                let _ = write_atomic(&settings_path(&inner.profile), &bytes);
            }
        });
        Ok(())
    }

    /// Moves the media storage to `folder` (refused unless it is empty or
    /// Powermove's), on the file thread. Existing files stay where they
    /// are; the next task writes to the new place.
    pub fn set_location(&self, folder: PathBuf) -> async_channel::Receiver<Result<(), String>> {
        self.io_answer(move |inner| {
            let mut next = inner.preferences();
            next.location = Some(folder);
            inner.storage(&next)?;
            let bytes = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
            write_atomic(&settings_path(&inner.profile), &bytes)
                .map_err(|e| format!("Settings could not be saved: {e}"))?;
            *inner.preferences.lock().unwrap() = next;
            inner.measure_usage();
            Ok(())
        })
    }

    /// The last measured usage (`None` until the first measurement).
    pub fn cached_usage(&self) -> Option<Usage> {
        self.inner.usage.lock().unwrap().clone()
    }

    /// Rechecks the file index after the background cache pass.
    pub(crate) fn refresh_after_cleanup(&self) {
        self.inner.io(|inner| {
            if inner.refresh_present() {
                let _ = inner.events.try_send(Event::Renditions);
            }
            inner.measure_usage();
        });
    }

    /// Measures usage again on the file thread; `Changed` follows.
    pub fn refresh_usage(&self) {
        self.inner.io(|inner| inner.measure_usage());
    }

    /// Queue immediately on open, but give the first viewer frame the GPU
    /// before starting hardware encodes. Imports into a warm viewer proceed.
    pub(crate) fn wait_for_first_frame(&self) {
        self.inner.first_frame_ready.store(false, Ordering::Release);
    }

    pub(crate) fn first_frame_ready(&self) {
        if !self.inner.first_frame_ready.swap(true, Ordering::AcqRel) {
            let queued = self
                .inner
                .tasks
                .lock()
                .unwrap()
                .all()
                .iter()
                .any(|t| t.state == TaskState::Queued);
            if queued {
                self.inner.kick();
            }
        }
    }

    /// Reorder only queued work; running encodes keep their progress.
    pub(crate) fn prioritize(&self, project: &str, snapshot: &pm_kernel::Snapshot, time: f64) {
        let priorities = preview_priorities(snapshot, time);
        let mut tasks = self.inner.tasks.lock().unwrap();
        let mut state = self.inner.state.lock().unwrap();
        state.priorities.retain(|(owner, _), _| owner != project);
        for (asset, priority) in priorities {
            state.priorities.insert((project.into(), asset), priority);
        }
        for (id, job) in &state.jobs {
            if job.automatic
                && job.project == project
                && tasks.get(*id).is_some_and(|t| t.state == TaskState::Queued)
            {
                let p = state
                    .priorities
                    .get(&(project.into(), job.asset.clone()))
                    .copied()
                    .unwrap_or(0);
                if tasks.get(*id).is_some_and(|t| t.priority != p) {
                    let _ = tasks.priority(*id, p);
                }
            }
        }
    }

    /// Identifies `project`'s originals (asset, path) on the file thread:
    /// their content (hashing a linked file once per state), and which
    /// rendition files exist. `Renditions` follows when anything changed.
    pub fn identify(&self, project: String, originals: Vec<(String, PathBuf)>) {
        self.inner
            .io(move |inner| inner.identify(&project, &originals, true));
    }

    /// Adds `project`'s renditions to `media` from memory: proxies (an
    /// embedded proxy stays), optimized media, Always Play Original, and
    /// for `assets` whose original is offline, the renditions their last
    /// identified content has.
    pub fn decorate(&self, project: &str, media: &mut MediaCatalog, assets: &[String]) {
        let state = self.inner.state.lock().unwrap();
        let present = |f: Option<&File>| {
            f.filter(|f| state.present.contains(&f.path))
                .map(|f| f.path.clone())
        };
        for asset in assets {
            let original = media.originals.get(asset).cloned();
            let Some(content) = Inner::content_for(&state, project, asset, original.as_deref())
            else {
                continue;
            };
            let Some(r) = state.index.contents.get(&content) else {
                continue;
            };
            if state.preview_large.contains(&content) {
                media.automatic_proxies.insert(asset.clone());
            }
            if let Some(proxy) = present(r.proxy.as_ref()) {
                media.proxies.entry(asset.clone()).or_insert(proxy);
            }
            if let Some(optimized) = present(r.optimized.as_ref()) {
                media.optimized.insert(asset.clone(), optimized);
            }
        }
        media.play_original = state
            .index
            .play_original
            .get(project)
            .cloned()
            .unwrap_or_default();
    }

    /// `asset`'s rendition states for the Project panel (memory only).
    pub fn status(&self, project: &str, asset: &str, original: Option<&Path>) -> (Status, Status) {
        let tasks = self.inner.tasks.lock().unwrap();
        let state = self.inner.state.lock().unwrap();
        let mut out = [Status::Absent, Status::Absent];
        if let Some(r) = Inner::content_for(&state, project, asset, original)
            .and_then(|c| state.index.contents.get(&c))
        {
            for (i, kind) in [Rendition::Proxy, Rendition::Optimized]
                .into_iter()
                .enumerate()
            {
                if r.get(kind).is_some_and(|f| state.present.contains(&f.path)) {
                    out[i] = Status::Ready;
                }
            }
        }
        for (id, job) in &state.jobs {
            if job.project != project || job.asset != asset {
                continue;
            }
            let Some(task) = tasks.get(*id) else { continue };
            let slot = &mut out[job.kind as usize];
            *slot = match task.state {
                TaskState::Queued | TaskState::Paused | TaskState::PauseRequested => Status::Queued,
                TaskState::Running => Status::Creating {
                    percent: (task.completed * 100)
                        .checked_div(task.total)
                        .unwrap_or(0)
                        .min(100) as u8,
                },
                TaskState::Failed if *slot != Status::Ready => Status::Failed,
                _ => slot.clone(),
            };
        }
        (out[0].clone(), out[1].clone())
    }

    pub fn plays_original(&self, project: &str, asset: &str) -> bool {
        self.inner
            .state
            .lock()
            .unwrap()
            .index
            .play_original
            .get(project)
            .is_some_and(|s| s.contains(asset))
    }

    /// Always Play Original on or off for `assets` (saved on the file thread).
    pub fn set_play_original(&self, project: &str, assets: &[String], on: bool) {
        {
            let mut state = self.inner.state.lock().unwrap();
            let set = state
                .index
                .play_original
                .entry(project.to_owned())
                .or_default();
            for a in assets {
                if on {
                    set.insert(a.clone());
                } else {
                    set.remove(a);
                }
            }
            if set.is_empty() {
                state.index.play_original.remove(project);
            }
        }
        self.inner.io(|inner| inner.save());
        let _ = self.inner.events.try_send(Event::Renditions);
    }

    /// Queues one task per asset (asset id, title, original path).
    pub fn create(
        &self,
        project: &str,
        kind: Rendition,
        prefs: &Preferences,
        assets: Vec<Original>,
    ) -> Result<usize, String> {
        self.inner.create(project, kind, prefs, assets, false)
    }

    /// Forgets `kind` for `assets` (id, original path or `None` offline)
    /// on the file thread; then, for a rebuild, queues new ones.
    pub fn delete(
        &self,
        project: String,
        kind: Rendition,
        assets: Vec<(String, Option<PathBuf>)>,
        rebuild: Option<(Preferences, Vec<Original>)>,
    ) {
        self.inner.io(move |inner| {
            inner.delete(&project, kind, &assets);
            inner.save();
            let _ = inner.refresh_present();
            let _ = inner.events.try_send(Event::Renditions);
            if let Some((prefs, again)) = rebuild {
                let _ = inner.create(&project, kind, &prefs, again, false);
            }
            inner.measure_usage();
        });
    }

    /// Attaches `file` as `asset`'s proxy on the file thread, after checking
    /// it matches the original.
    pub fn attach(
        &self,
        project: String,
        asset: String,
        original: PathBuf,
        file: PathBuf,
    ) -> async_channel::Receiver<Result<(), String>> {
        self.io_answer(move |inner| {
            inner.attach(&project, &asset, &original, &file)?;
            inner.save();
            let _ = inner.events.try_send(Event::Renditions);
            Ok(())
        })
    }

    /// The small copy of the video or sound `source` a shared project sends
    /// ahead of it, made now, on this thread, or found from before. `None` for
    /// what gets none. It waits while the person plays or exports, and never
    /// for room on the disk: that may take forever, and nobody sees why.
    pub(crate) fn small_copy(
        &self,
        source: &Path,
        going: &dyn Fn(f64) -> bool,
    ) -> Result<Option<PathBuf>, String> {
        let sound = picture(source).is_none();
        if sound && is_still_image(source) {
            return Ok(None);
        }
        let inner = &self.inner;
        let (ffmpeg, ffprobe) = ffmpeg().ok_or("FFmpeg is not available")?;
        let stop = AtomicBool::new(false);
        let content = inner.content_of(source, &stop).map_err(|e| e.to_string())?;
        let hash = match content.strip_prefix("b3:").or_else(|| content.strip_prefix("seq:")) {
            Some(hash) => hash.to_owned(),
            None => hash_file(source, &stop).map_err(|e| e.to_string())?,
        };
        let storage = inner.storage(&inner.preferences())?;
        let folder = &storage.settings().locations[&StorageClass::Proxies].directory;
        let store = pm_proxy::ProxyStore::open(folder.join("store")).map_err(|e| e.to_string())?;
        let share = Mutex::new(0.);
        let on_progress = |now: f64| {
            *share.lock().unwrap() = now;
            if !going(now) {
                stop.store(true, Ordering::Release);
            }
        };
        let pause = || {
            // Asked while it waits too, so a stop is heard then.
            let now = *share.lock().unwrap();
            on_progress(now);
            inner.interactive.load(Ordering::Acquire) && !stop.load(Ordering::Acquire)
        };
        let request = pm_proxy::GenerationRequest {
            source,
            source_hash: &hash,
            format: ProxyFormat::Small,
            size: ProxySize::Small,
            ffmpeg: &ffmpeg,
            ffprobe: &ffprobe,
            store: &store,
            control: pm_proxy::GenerationControl {
                cancel: &stop,
                pause: &pause,
                on_pause: &|why| {
                    if why == Some(pm_proxy::PauseReason::LowDisk) {
                        stop.store(true, Ordering::Release);
                    }
                },
                on_progress: &on_progress,
            },
        };
        let made = match sound {
            true => pm_proxy::generate_sound(request),
            false => inner.generate_video(request, None).map(Some),
        };
        Ok(made.map_err(|e| reason(&e))?.map(|made| made.stored.path))
    }

    /// Plays `copies` (asset, file) of `project`'s footage where the original
    /// isn't here: small copies that came with a shared project. The original
    /// that comes later is another content, without them.
    pub(crate) fn take_small(&self, project: String, copies: Vec<(String, PathBuf)>) {
        self.inner.io(move |inner| {
            {
                let mut state = inner.state.lock().unwrap();
                let state = &mut *state;
                for (asset, path) in copies {
                    let content = format!("small:{}", path.display());
                    let file = File {
                        path: path.clone(),
                        attached: true,
                        sequence: 0,
                        recipe: 0,
                    };
                    state.index.put(&content, Rendition::Proxy, file);
                    state.present.insert(path);
                    let assets = state.index.assets.entry(project.clone()).or_default();
                    assets.insert(asset, content);
                }
            }
            inner.save();
            let _ = inner.events.try_send(Event::Renditions);
        });
    }
    /// The assets of `project` this Mac has only a shared project's small
    /// copy of.
    pub(crate) fn only_small(&self, project: &str) -> BTreeSet<String> {
        let state = self.inner.state.lock().unwrap();
        let assets = state.index.assets.get(project).into_iter().flatten();
        assets.filter(|(_, content)| content.starts_with("small:")).map(|(id, _)| id.clone()).collect()
    }
    /// Originals open projects name are on this Mac since.
    pub(crate) fn originals_arrived(&self) {
        let _ = self.inner.events.try_send(Event::Originals);
    }

    /// Clear… on the file thread: see `Inner::clear`. `pinned` are the open
    /// project's assets; their contents are kept.
    pub fn clear(&self, project: String, pinned: Vec<String>) -> async_channel::Receiver<u64> {
        self.io_answer(move |inner| {
            let contents: BTreeSet<String> = {
                let state = inner.state.lock().unwrap();
                let assets = state.index.assets.get(&project);
                pinned
                    .iter()
                    .filter_map(|a| assets.and_then(|m| m.get(a)).cloned())
                    .collect()
            };
            let freed = inner.clear(&contents);
            inner.save();
            let _ = inner.refresh_present();
            inner.measure_usage();
            let _ = inner.events.try_send(Event::Renditions);
            freed
        })
    }

    /// Create Proxies on import: probes `assets` (id, title, path) on the
    /// file thread and queues the ones `prefs` asks for.
    pub fn create_on_import(&self, project: String, prefs: Preferences, assets: Vec<Original>) {
        self.inner.io(move |inner| {
            // Adopt first, including automatic HD previews regardless of the
            // explicit Create Proxies preference. Start each encode immediately.
            let originals = assets
                .iter()
                .map(|(id, _, path)| (id.clone(), path.clone()))
                .collect::<Vec<_>>();
            inner.identify(&project, &originals, false);
            for original in assets {
                if picture(&original.2)
                    .is_some_and(|(w, h, depth, _)| prefs.creates_on_import(w, h, depth))
                {
                    let _ = inner.create(&project, Rendition::Proxy, &prefs, vec![original], false);
                }
            }
        });
    }

    /// Pause, resume, cancel, or set the priority of a media task.
    pub fn act(&self, id: TaskId, action: TaskAction) -> Result<(), String> {
        let mut tasks = self.inner.tasks.lock().unwrap();
        let running = tasks.get(id).is_some_and(|t| t.state == TaskState::Running);
        match action {
            TaskAction::Pause => tasks.pause(id),
            TaskAction::Resume => tasks.resume(id),
            TaskAction::Cancel => tasks.cancel(id),
            TaskAction::Priority(p) => tasks.priority(id, p),
        }
        .map_err(|e| format!("{e:?}"))?;
        if running && matches!(action, TaskAction::Pause | TaskAction::Cancel) {
            if let Some(job) = self.inner.state.lock().unwrap().jobs.get(&id) {
                job.stop.store(true, Ordering::Release);
            }
        }
        drop(tasks);
        if action == TaskAction::Resume {
            self.inner.kick();
        }
        let _ = self.inner.events.try_send(Event::Changed);
        Ok(())
    }

    /// Why a running task's encode waits, in the task's words.
    pub fn waiting(&self, id: TaskId) -> Option<String> {
        let state = self.inner.state.lock().unwrap();
        match state.waiting.get(&id) {
            Some((pm_proxy::PauseReason::LowDisk, required)) => Some(media_pause_line(
                state.jobs.get(&id).map_or(Rendition::Proxy, |j| j.kind),
                *required,
            )),
            #[cfg(target_os = "linux")]
            Some((pm_proxy::PauseReason::GettingOpenH264(percent), _)) => {
                Some(format!("Downloading OpenH264… {percent}%"))
            }
            Some((pm_proxy::PauseReason::InteractiveWork, _)) => {
                Some("Waiting while the viewer plays or an export runs".into())
            }
            _ => None,
        }
    }

    pub fn preview_pause_message(&self, project: &str) -> Option<String> {
        let state = self.inner.state.lock().unwrap();
        state.waiting.iter().find_map(|(id, (reason, required))| {
            let job = state.jobs.get(id)?;
            (*reason == pm_proxy::PauseReason::LowDisk
                && job.project == project
                && job.kind == Rendition::Proxy)
                .then(|| media_pause_line(Rendition::Proxy, *required))
        })
    }

    /// Every media task, in queue order.
    pub fn snapshot(&self) -> Vec<Task> {
        self.inner.tasks.lock().unwrap().all()
    }

    /// Assets just imported, waiting for the catalog to resolve them.
    pub fn after_import(&self, assets: Vec<String>) {
        self.inner.imported.lock().unwrap().extend(assets);
    }

    /// The imported assets `resolved` now has, taken from the waiting list.
    pub fn take_imported(&self, resolved: impl Fn(&str) -> bool) -> Vec<String> {
        let mut waiting = self.inner.imported.lock().unwrap();
        let (ready, rest): (Vec<_>, Vec<_>) = waiting.drain(..).partition(|id| resolved(id));
        *waiting = rest;
        ready
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskAction {
    Pause,
    Resume,
    Cancel,
    Priority(i32),
}

/// `{size}` as Finder writes it (decimal units).
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1e9 {
        format!("{:.1} GB", n / 1e9)
    } else if n >= 1e6 {
        format!("{:.0} MB", n / 1e6)
    } else if n >= 1e3 {
        format!("{:.0} KB", n / 1e3)
    } else {
        format!("{n} bytes")
    }
}

fn media_pause_line(kind: Rendition, required: u64) -> String {
    let label = match kind {
        Rendition::Proxy => "Previews",
        Rendition::Optimized => "Optimized media",
    };
    format!(
        "{label} paused, need {:.1} GB free",
        (required as f64 / 1e9 * 10.).ceil() / 10.
    )
}

/// Leave CPU time for the viewer during playback and cold-frame preparation.
fn preview_job_limit(interactive: bool) -> usize {
    if interactive { 1 } else { 2 }
}

/// Visible clips at the playhead precede nearby clips in the open comp;
/// unused media stays at the back. A repeated source gets its best priority.
fn preview_priorities(snapshot: &pm_kernel::Snapshot, time: f64) -> HashMap<String, i32> {
    let mut priorities = HashMap::new();
    let Some(root) = snapshot.root() else {
        return priorities;
    };
    let layers = snapshot.layers(None);
    let solo = layers.iter().any(|l| l.solo);
    for layer in &layers {
        let Some(node) = pm_kernel::model::find_layer(root, &layer.id)
            .and_then(|loc| pm_kernel::model::layer_at(root, &loc))
        else {
            continue;
        };
        let Some(asset) = node
            .get("d")
            .and_then(|d| d.get("asset"))
            .and_then(|n| pm_eval::node::string(Some(n)))
        else {
            continue;
        };
        let mut visible = layer.visible && (!solo || layer.solo);
        let mut group = layer.group.as_ref();
        let mut remaining = layers.len();
        while let Some(id) = group {
            if remaining == 0 {
                visible = false;
                break;
            }
            remaining -= 1;
            let Some(parent) = layers.iter().find(|l| &l.id == id) else {
                break;
            };
            visible &= parent.visible && time >= parent.in_time && time < parent.out_time;
            group = parent.group.as_ref();
        }
        let distance = (layer.in_time - time).max(time - layer.out_time).max(0.);
        let priority = if visible && distance == 0. {
            2_000_000
        } else {
            1_000_000 - (distance * 1000.).min(900_000.) as i32 - if visible { 0 } else { 50_000 }
        };
        priorities
            .entry(asset.to_string())
            .and_modify(|p: &mut i32| *p = (*p).max(priority))
            .or_insert(priority);
    }
    priorities
}

impl crate::session::Controller {
    /// Settings › Media, as this Mac keeps it.
    pub(crate) fn pro_media_preferences(&self) -> Preferences {
        self.pro_media.preferences()
    }

    /// The open project's asset ids.
    /// Project files that can't be played from here (the Project panel's
    /// Missing), for the status line.
    pub(crate) fn offline_count(&self) -> usize {
        let coming = matches!(self.sync.footage, crate::collab::sync::Footage::Coming(_));
        if coming || !self.builtins.media_observation_current {
            return 0;
        }
        let Some(pm_model::NodeKind::Object(assets)) = self
            .published
            .as_ref()
            .and_then(|p| p.snapshot.root())
            .and_then(|r| r.get("assets"))
            .map(|a| a.kind())
        else {
            return 0;
        };
        let small = &self.builtins.small;
        self.builtins
            .media_runtime
            .missing(assets.keys().filter_map(|k| k.as_str()).filter(|id| !small.contains(*id)))
    }
    /// The status line's offline count, pressed: the Project panel lists the
    /// missing files.
    pub(crate) fn show_offline_media(&mut self, cx: &mut gpui::Context<Self>) {
        self.host.borrow().send_command("panel:show:assets", vec![]);
        self.builtins.show_missing = true;
        self.update_builtins(cx);
    }
    pub(crate) fn project_assets(&self) -> Vec<String> {
        self.published
            .as_ref()
            .and_then(|p| p.snapshot.root())
            .and_then(|r| r.get("assets"))
            .and_then(|a| match a.kind() {
                pm_model::NodeKind::Object(map) => {
                    Some(map.keys().map(|k| k.to_string()).collect())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Asks the pro media service to identify the open project's originals
    /// (off the main thread); the catalog follows when it answers.
    pub(crate) fn identify_media(&self) {
        if let Some(project) = self.session.as_ref().map(|s| s.project.clone()) {
            let originals = self
                .media_base
                .originals
                .iter()
                .filter(|(id, _)| !self.is_still_asset(id))
                .map(|(id, path)| (id.clone(), path.clone()))
                .collect();
            if let Some(p) = &self.published {
                if !self
                    .viewer
                    .as_ref()
                    .and_then(|v| v.status().frame)
                    .is_some_and(|f| {
                        f.stamp.doc_id == p.snapshot.doc_id
                            && f.gpu_ok
                            && f.completion_host_seconds.is_some()
                    })
                {
                    self.pro_media.wait_for_first_frame();
                }
                self.pro_media
                    .prioritize(&project, &p.snapshot, self.time());
            }
            self.pro_media.identify(project, originals);
        }
    }

    /// Settings › Media's rows and storage, for the Settings panel.
    pub(crate) fn media_settings_fact(&self) -> serde_json::Value {
        let prefs = self.pro_media.preferences();
        let row = |(id, label, detail, value, options): Row| {
            serde_json::json!({"id":id,"label":label,"detail":detail,"value":value,
                "options":options.into_iter().map(|(v, label)| serde_json::json!({"v":v,"label":label})).collect::<Vec<_>>()})
        };
        let mut rows: Vec<serde_json::Value> = prefs
            .rows()
            .into_iter()
            .filter(|r| pm_panel_media::MAKES_RENDITIONS || !r.0.starts_with("media.proxy"))
            .map(row)
            .collect();
        // Background rendering stopped at its free-space floor says so
        // where it is switched on and off.
        let paused = crate::render_frames::background_paused_note();
        rows.extend(prefs.playback_rows().into_iter().map(|r| {
            let switch = r.0 == "media.backgroundRender";
            let mut r = row(r);
            if let (true, Some(note)) = (switch, &paused) {
                r["detail"] = note.as_str().into();
            }
            r["section"] = "general".into();
            r["group"] = "Playback".into();
            r["control"] = if switch { "switch" } else { "choice" }.into();
            r
        }));
        let usage = self.pro_media.cached_usage();
        serde_json::json!({
            "rows": rows,
            "location": self.pro_media.location().to_string_lossy(),
            "folders": self.waiting_folders.iter().map(|f| serde_json::json!({
                "name": f.name,
                "files": f.files,
                "refused": f.outcome == pm_first_launch::source_access::Outcome::Denied,
            })).collect::<Vec<_>>(),
            "used": usage.map(|u| serde_json::json!({
                "proxies": bytes(u.proxies),
                "optimized": bytes(u.optimized),
                "renders": bytes(u.renders),
            })),
        })
    }

    fn first_launch_config(&self) -> Option<pm_first_launch::Config> {
        Some(pm_first_launch::Config {
            electron_profile: self.electron.clone()?,
            native_profile: self.profile.clone(),
        })
    }
    /// Reads which guarded folders kept originals out (metadata only, off the
    /// main thread), for Settings › Media.
    pub(crate) fn refresh_waiting_folders(&mut self, cx: &mut gpui::Context<Self>) {
        let Some(config) = self.first_launch_config() else {
            return;
        };
        let read = cx
            .background_executor()
            .spawn(async move { pm_first_launch::waiting_folders(&config) });
        cx.spawn(async move |this, cx| {
            let folders = read.await.unwrap_or_default();
            let _ = this.update(cx, |v, cx| {
                if v.waiting_folders != folders {
                    v.waiting_folders = folders;
                    v.update_builtins(cx);
                }
            });
        })
        .detach();
    }
    /// Settings › Media › Allow Access… / Check Again…: explains macOS's prompt
    /// (or, for folders macOS refused, where to allow them) first, then opens
    /// the folders and brings their originals in. A folder allowed in System
    /// Settings since opens now; one still refused stays refused, unasked.
    fn allow_waiting_folders(&mut self, cx: &mut gpui::Context<Self>) {
        let Some(config) = self.first_launch_config() else {
            return;
        };
        let folders = self.waiting_folders.clone();
        if folders.is_empty() {
            return;
        }
        let window = self.host.borrow().window.clone();
        use crate::alert::{Alert, Button};
        let rx = Alert::new(
            if crate::panels::askable(&folders) {
                "Allow Access to Your Media"
            } else {
                "Check Folder Access Again"
            },
            crate::panels::folder_access_prompt(&folders),
            vec![
                Button::new("Continue", true).default(),
                Button::new("Not Now", false).cancel(),
            ],
        )
        .sheet(&window);
        cx.spawn(async move |this, cx| {
            if rx.recv().await != Ok(Some(true)) {
                return;
            }
            let paths: Vec<_> = folders.iter().map(|f| f.path.clone()).collect();
            let result = cx
                .background_executor()
                .spawn(async move { pm_first_launch::allow_folders(&config, &paths, |_| Ok(())) })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.message = match result {
                    Ok(pm_first_launch::Outcome::Complete { not_reached: 0, .. }) => {
                        "Your media from those folders came across.".into()
                    }
                    Ok(pm_first_launch::Outcome::Complete { not_reached, .. }) => format!(
                        "{} still couldn’t be opened.",
                        crate::panels::file_count(not_reached)
                    ),
                    Ok(_) => "Quit the original app, then try again.".into(),
                    Err(_) => "Your media couldn’t be brought in. Try again.".into(),
                };
                v.media_refresh.reset();
                v.refresh_media(cx);
                v.refresh_waiting_folders(cx);
                cx.notify();
            });
        })
        .detach();
    }
    /// A Settings › Media write or action (`media.settings`).
    pub(crate) fn media_settings(
        &mut self,
        input: &serde_json::Value,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(id) = input["write"].as_str() {
            if let Err(error) = self.pro_media.set_preference(id, &input["value"]) {
                self.message = error;
            }
            if id.starts_with("media.background") {
                self.engine
                    .render_cache()
                    .set_background(self.pro_media.preferences().background());
            }
            if id == "media.renderLimit" {
                crate::session::sync_render_storage(&self.pro_media, &self.engine);
            }
            self.update_builtins(cx);
            return;
        }
        let window = self.host.borrow().window.clone();
        match input["action"].as_str() {
            Some("media.location") => {
                let rx = crate::platform::choose_paths(&window, true, false, &[], "Use Folder");
                let pro_media = self.pro_media.clone();
                cx.spawn(async move |this, cx| {
                    let Ok(folders) = rx.recv().await else { return };
                    let Some(folder) = folders.into_iter().next() else {
                        return;
                    };
                    let result = pro_media
                        .set_location(folder)
                        .recv()
                        .await
                        .unwrap_or_else(|_| Err("The media storage could not be changed".into()));
                    let _ = this.update(cx, |v, cx| {
                        if let Err(error) = result {
                            v.message = error;
                        }
                        v.update_builtins(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            Some("media.reveal") => crate::platform::reveal(&self.pro_media.location()),
            Some("media.folders") => self.allow_waiting_folders(cx),
            Some("media.clear") => {
                use crate::alert::{Alert, Button};
                let rx = Alert::new(
                    "Clear generated media?",
                    "Proxies, optimized media and renders the open project doesn’t use are removed. Originals, attached proxies and this project’s media stay. Powermove can make them again.",
                    vec![
                        Button::new("Clear", true).default(),
                        Button::new("Cancel", false).cancel(),
                    ],
                )
                .sheet(&window);
                let pro_media = self.pro_media.clone();
                let project = self
                    .session
                    .as_ref()
                    .map(|s| s.project.clone())
                    .unwrap_or_default();
                let pinned = self.project_assets();
                cx.spawn(async move |this, cx| {
                    if rx.recv().await != Ok(Some(true)) {
                        return;
                    }
                    let freed = pro_media.clear(project, pinned).recv().await.unwrap_or(0);
                    let _ = this.update(cx, |v, cx| {
                        v.message = format!("Freed {}", bytes(freed));
                        v.update_builtins(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            _ => {}
        }
    }

    /// Whether `id` is a static image asset (`kind: "image"`). Image sequences
    /// are stored as `kind: "video"` and remain eligible for HD previews.
    fn is_still_asset(&self, id: &str) -> bool {
        self.published
            .as_ref()
            .and_then(|p| p.snapshot.root())
            .and_then(|r| r.get("assets"))
            .and_then(|a| a.get(id))
            .and_then(|a| a.get("kind"))
            .and_then(crate::node_string)
            == Some("image")
    }

    /// The asset's name, for its task's title.
    fn asset_title(&self, id: &str) -> String {
        self.published
            .as_ref()
            .and_then(|p| p.snapshot.root())
            .and_then(|r| r.get("assets"))
            .and_then(|a| a.get(id))
            .and_then(|a| a.get("name"))
            .and_then(crate::node_string)
            .unwrap_or(id)
            .to_owned()
    }

    /// A Project panel rendition command for `assets` (selected videos).
    /// Nothing here touches the disk: the pro media threads do.
    pub(crate) fn renditions(
        &mut self,
        action: pm_panel_media::RenditionAction,
        assets: Vec<String>,
        cx: &mut gpui::Context<Self>,
    ) {
        use pm_panel_media::RenditionAction as A;
        let Some(project) = self.session.as_ref().map(|s| s.project.clone()) else {
            return;
        };
        let prefs = self.pro_media_preferences();
        let online: Vec<Original> = assets
            .iter()
            .filter_map(|id| {
                let path = self.media_base.originals.get(id)?;
                Some((id.clone(), self.asset_title(id), path.clone()))
            })
            .collect();
        let all: Vec<(String, Option<PathBuf>)> = assets
            .iter()
            .map(|id| (id.clone(), self.media_base.originals.get(id).cloned()))
            .collect();
        let result = match action {
            A::CreateProxy => self
                .pro_media
                .create(&project, Rendition::Proxy, &prefs, online)
                .map(|_| ()),
            A::RebuildProxy => {
                self.pro_media
                    .delete(project, Rendition::Proxy, all, Some((prefs, online)));
                Ok(())
            }
            A::DeleteProxy => {
                self.pro_media.delete(project, Rendition::Proxy, all, None);
                Ok(())
            }
            A::CreateOptimized => self
                .pro_media
                .create(&project, Rendition::Optimized, &prefs, online)
                .map(|_| ()),
            A::DeleteOptimized => {
                self.pro_media
                    .delete(project, Rendition::Optimized, all, None);
                Ok(())
            }
            A::PlayOriginal(on) => {
                self.pro_media.set_play_original(&project, &assets, on);
                Ok(())
            }
            A::AttachProxy => {
                let Some((asset, _, original)) = online.into_iter().next() else {
                    return;
                };
                let rx = crate::platform::choose_paths(
                    &self.host.borrow().window,
                    false,
                    false,
                    &["mov", "mp4", "m4v", "mxf"],
                    "Attach",
                );
                let pro_media = self.pro_media.clone();
                cx.spawn(async move |this, cx| {
                    let Ok(files) = rx.recv().await else { return };
                    let Some(file) = files.into_iter().next() else {
                        return;
                    };
                    let result = pro_media
                        .attach(project, asset, original, file)
                        .recv()
                        .await
                        .unwrap_or_else(|_| Err("The proxy could not be attached".into()));
                    if let Err(error) = result {
                        let _ = this.update(cx, |v, cx| {
                            v.message = error;
                            cx.notify();
                        });
                    }
                })
                .detach();
                return;
            }
        };
        if let Err(error) = result {
            self.message = error;
        }
        cx.notify();
    }

    /// Create Proxies on import (Settings › Media): the new videos whose
    /// facts call for one, probed off the main thread.
    pub(crate) fn proxies_on_import(&mut self, assets: &[String]) {
        let prefs = self.pro_media_preferences();
        let Some(project) = self.session.as_ref().map(|s| s.project.clone()) else {
            return;
        };
        let candidates: Vec<Original> = assets
            .iter()
            .filter(|id| !self.is_still_asset(id))
            .filter_map(|id| {
                let path = self.media_base.originals.get(id)?;
                Some((id.clone(), self.asset_title(id), path.clone()))
            })
            .collect();
        if !candidates.is_empty() {
            self.pro_media.create_on_import(project, prefs, candidates);
        }
    }
}

mod erased {
    /// A value as its settings wire form.
    pub trait Wire {
        fn wire(&self) -> serde_json::Value;
    }
    impl<T: serde::Serialize> Wire for T {
        fn wire(&self) -> serde_json::Value {
            serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn profile_hygiene_cache_limit_persists_with_the_media_preferences() {
        let root = tempfile::tempdir().unwrap();
        let mut preferences = super::Preferences::default();
        assert_eq!(super::stored_cache_limit(root.path()), 1_000_000_000);
        preferences
            .set("media.cacheLimit", &serde_json::json!(2))
            .unwrap();
        assert!(
            preferences
                .set("media.cacheLimit", &serde_json::json!(0))
                .is_err()
        );
        super::write_atomic(
            &super::settings_path(root.path()),
            &serde_json::to_vec(&preferences).unwrap(),
        )
        .unwrap();
        assert_eq!(super::stored_cache_limit(root.path()), 2_000_000_000);
    }

    use super::*;

    fn service() -> (tempfile::TempDir, ProMedia) {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let objects = crate::media::objects_dir(&profile);
        std::fs::create_dir_all(&objects).unwrap();
        let media = ProMedia::new(profile, objects, Arc::new(AtomicBool::new(false)));
        (dir, media)
    }

    /// Waits for the file thread to finish what was queued before.
    fn settle(media: &ProMedia) {
        let rx = media.io_answer(|_| ());
        rx.recv_blocking().unwrap();
    }

    fn identify(media: &ProMedia, project: &str, originals: &[(&str, &Path)]) {
        media.identify(
            project.into(),
            originals
                .iter()
                .map(|(a, p)| (a.to_string(), p.to_path_buf()))
                .collect(),
        );
        settle(media);
    }

    fn generated(content: &str, path: &Path) -> (String, File) {
        (
            content.to_owned(),
            File {
                path: path.to_path_buf(),
                attached: false,
                sequence: 0,
                recipe: 0,
            },
        )
    }

    /// The review's blocker: byte-identical originals share one stored
    /// proxy; clearing with only the second one's project open keeps it,
    /// and a record still naming a file (attached elsewhere) keeps it too.
    /// Settings › Media › Add Imported Media to the Timeline: on by default
    /// (v1 placed what it imported), off for the Project panel only.
    #[test]
    fn importing_to_the_timeline_is_a_setting_on_by_default() {
        let mut prefs = Preferences::default();
        assert!(prefs.import_to_timeline);
        prefs.set("media.importToTimeline", &serde_json::json!(false)).unwrap();
        assert!(!prefs.import_to_timeline);
        assert!(prefs.set("media.importToTimeline", &serde_json::json!("no")).is_err());
        let kept: Preferences = serde_json::from_str(r#"{"create":"allVideo"}"#).unwrap();
        assert!(kept.import_to_timeline, "a profile without it keeps v1's behaviour");
    }
    /// Settings › Media › Still Duration: until the composition ends by
    /// default (v1, After Effects), or one of its lengths; nothing else.
    #[test]
    fn still_duration_is_a_setting_with_v1s_default() {
        let mut prefs = Preferences::default();
        assert_eq!(prefs.still(), None);
        prefs.set("media.stillDuration", &serde_json::json!(5)).unwrap();
        assert_eq!(prefs.still(), Some(5.));
        assert!(prefs.set("media.stillDuration", &serde_json::json!(7)).is_err());
        assert_eq!(prefs.still(), Some(5.));
        assert!(prefs.rows().iter().any(|r| r.0 == "media.stillDuration" && r.3 == serde_json::json!(5)));
        // A v1.2.0 profile's settings, without it, keep the default.
        let kept: Preferences = serde_json::from_str(r#"{"create":"allVideo"}"#).unwrap();
        assert_eq!(kept.still(), None);
    }
    #[test]
    fn clear_never_deletes_media_another_original_or_record_uses() {
        let (dir, media) = service();
        let (a, b) = (dir.path().join("a.mov"), dir.path().join("b.mov"));
        std::fs::write(&a, b"same bytes").unwrap();
        std::fs::write(&b, b"same bytes").unwrap();
        identify(&media, "pa", &[("x", &a)]);
        identify(&media, "pb", &[("y", &b)]);
        let content = {
            let state = media.inner.state.lock().unwrap();
            assert_eq!(state.known[&a], state.known[&b], "one content");
            state.known[&a].clone()
        };
        let proxy = dir.path().join("shared-proxy.mov");
        std::fs::write(&proxy, b"proxy").unwrap();
        let (c, f) = generated(&content, &proxy);
        media
            .inner
            .state
            .lock()
            .unwrap()
            .index
            .put(&c, Rendition::Proxy, f);
        let freed = media
            .clear("pb".into(), vec!["y".into()])
            .recv_blocking()
            .unwrap();
        assert_eq!(freed, 0);
        assert!(
            proxy.exists(),
            "the open project's identical original uses it"
        );

        // Another content's attached record names the same file: an
        // unpinned generated record of it can go, the file can't.
        let elsewhere = dir.path().join("other.mov");
        std::fs::write(&elsewhere, b"other bytes").unwrap();
        identify(&media, "pc", &[("z", &elsewhere)]);
        let other = media.inner.state.lock().unwrap().known[&elsewhere].clone();
        media.inner.state.lock().unwrap().index.put(
            &other,
            Rendition::Proxy,
            File {
                path: proxy.clone(),
                attached: true,
                sequence: 0,
                recipe: 0,
            },
        );
        media.clear("none".into(), vec![]).recv_blocking().unwrap();
        assert!(proxy.exists(), "an attached record still names it");
        let state = media.inner.state.lock().unwrap();
        assert!(
            state
                .index
                .contents
                .get(&other)
                .is_some_and(|r| r.proxy.is_some())
        );
    }

    /// Renditions follow content: a media-cache object whose modification
    /// time changes on reuse keeps them, an offline original keeps its
    /// proxy through the last identification, and Always Play Original
    /// persists per project.
    #[test]
    fn renditions_survive_touched_objects_and_offline_originals() {
        let (dir, media) = service();
        let object = media.inner.objects.join("0123abcd.mov");
        std::fs::write(&object, b"embedded bytes").unwrap();
        let proxy = dir.path().join("proxy.mov");
        std::fs::write(&proxy, b"proxy").unwrap();
        identify(&media, "p", &[("a", &object)]);
        let content = media.inner.state.lock().unwrap().known[&object].clone();
        assert_eq!(content, "obj:0123abcd.mov");
        let (c, f) = generated(&content, &proxy);
        media
            .inner
            .state
            .lock()
            .unwrap()
            .index
            .put(&c, Rendition::Proxy, f);
        identify(&media, "p", &[("a", &object)]);
        // The resolver touches reused objects.
        std::fs::File::options()
            .append(true)
            .open(&object)
            .unwrap()
            .set_modified(std::time::SystemTime::now())
            .unwrap();
        let reopened = ProMedia::new(
            media.inner.profile.clone(),
            media.inner.objects.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        identify(&reopened, "p", &[("a", &object)]);
        let mut catalog = MediaCatalog::default();
        catalog.originals.insert("a".into(), object.clone());
        reopened.decorate("p", &mut catalog, &["a".into()]);
        assert_eq!(catalog.proxies.get("a"), Some(&proxy));
        // Offline: no original in the catalog, the proxy still plays.
        let mut offline = MediaCatalog::default();
        reopened.decorate("p", &mut offline, &["a".into()]);
        assert_eq!(offline.proxies.get("a"), Some(&proxy));
        assert_eq!(reopened.status("p", "a", None).0, Status::Ready);
        // Deleting the only playable copy of an offline original is refused.
        reopened.delete("p".into(), Rendition::Proxy, vec![("a".into(), None)], None);
        settle(&reopened);
        assert!(proxy.exists());
        reopened.set_play_original("p", &["a".into()], true);
        settle(&reopened);
        let again = ProMedia::new(
            media.inner.profile.clone(),
            media.inner.objects.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(again.plays_original("p", "a") && !again.plays_original("q", "a"));
    }

    /// A generation finishing after the person attached a proxy (or deleted
    /// the rendition) leaves their choice and retires its own file;
    /// replacing a generated file retires the old one.
    #[test]
    fn a_late_generation_yields_and_replaced_files_are_retired() {
        let (dir, media) = service();
        let files: Vec<PathBuf> = (0..3)
            .map(|i| {
                let p = dir.path().join(format!("{i}.mov"));
                std::fs::write(&p, b"x").unwrap();
                p
            })
            .collect();
        let mine = File {
            path: files[0].clone(),
            attached: true,
            sequence: 0,
            recipe: 0,
        };
        let inner = &media.inner;
        inner
            .state
            .lock()
            .unwrap()
            .index
            .put("b3:c", Rendition::Proxy, mine.clone());
        let made = generated("b3:c", &files[1]).1;
        assert!(!inner.publish("b3:c", Rendition::Proxy, None, made));
        assert!(!files[1].exists(), "the late file is retired");
        assert!(files[0].exists());
        let r = inner.state.lock().unwrap().index.contents["b3:c"].clone();
        assert_eq!(r.proxy, Some(mine.clone()));
        // Unchanged since it began: published; the replaced attached file
        // stays on disk, a replaced generated one goes.
        let made = generated("b3:c", &files[1]).1;
        std::fs::write(&files[1], b"x").unwrap();
        assert!(inner.publish("b3:c", Rendition::Proxy, Some(&mine), made.clone()));
        assert!(files[0].exists());
        let newer = generated("b3:c", &files[2]).1;
        assert!(inner.publish("b3:c", Rendition::Proxy, Some(&made), newer));
        assert!(!files[1].exists(), "the replaced generated file is retired");
    }

    fn clip(dir: &Path, name: &str, args: &[&str]) -> PathBuf {
        let (ffmpeg, _) = ffmpeg().expect("FFmpeg");
        // The fixtures exercise timing, alpha, PCM and colour tags. Make
        // them lossless on Linux, where there is no VideoToolbox.
        #[cfg(target_os = "linux")]
        let (name, args) = {
            let mut out = Vec::new();
            let mut input = args.iter().copied();
            while let Some(arg) = input.next() {
                match arg {
                    "prores_videotoolbox" | "h264_videotoolbox" => out.push("ffv1"),
                    "-profile:v" => {
                        input.next();
                    }
                    "ayuv64le" => out.push("yuva444p10le"),
                    "p216le" => out.push("yuv422p10le"),
                    "nv12" => out.push("yuv420p"),
                    _ => out.push(arg),
                }
            }
            (
                if name == "opaque.mp4" {
                    "opaque.mov"
                } else {
                    name
                },
                out,
            )
        };
        let out = dir.join(name);
        let status = std::process::Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(args)
            .arg(&out)
            .status()
            .unwrap();
        assert!(status.success(), "{name}");
        out
    }

    /// Attach refuses a file that is not the same picture and sound.
    /// An image sequence read in place larger than HD gets its automatic
    /// HD preview, made from its own files, which Automatic mode plays.
    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn a_large_image_sequence_gets_its_hd_preview_from_its_files() {
        let Some((ffmpeg, _)) = ffmpeg() else {
            eprintln!("NOT RUN: no FFmpeg pair (PM_FFMPEG_DIR/bin)");
            return;
        };
        // A shared build machine's free space is not this test's subject.
        pm_proxy::set_test_disk_reserve(Some(1 << 30));
        let (dir, media) = service();
        let frames = dir.path().join("renders");
        let frames_dir = frames.clone();
        std::fs::create_dir(&frames).unwrap();
        let made = std::process::Command::new(&ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=2048x1152:rate=24",
            ])
            .args([
                "-frames:v",
                "4",
                "-start_number",
                "1",
                "-pix_fmt",
                "rgb48be",
            ])
            .arg(frames.join("shot.%04d.png"))
            .status()
            .unwrap();
        assert!(made.success());
        let sequence = pm_media::image::sequence::Manifest {
            powermove_image_sequence: 1,
            dir: frames,
            prefix: "shot.".into(),
            suffix: ".png".into(),
            padding: 4,
            first: 1,
            last: 4,
            rate: [24, 1],
        };
        // Retained as the media cache keeps an asset's original.
        let original = media.inner.objects.join("retained.png");
        std::fs::write(&original, sequence.to_bytes()).unwrap();
        // Waits for every queued task, then answers the catalog the viewer
        // reads.
        let finish = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            let tasks = loop {
                let tasks = media.inner.tasks.lock().unwrap().snapshot(WINDOW);
                if !tasks.is_empty() && tasks.iter().all(|t| t.state.terminal()) {
                    break tasks;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the HD preview never finished: {:?}, large {:?}",
                    tasks
                        .iter()
                        .map(|t| (&t.title, t.state, t.completed, t.total))
                        .collect::<Vec<_>>(),
                    media.inner.state.lock().unwrap().preview_large
                );
                std::thread::sleep(std::time::Duration::from_millis(200));
            };
            assert!(
                tasks.iter().all(|t| t.state == TaskState::Completed),
                "{:?}",
                tasks
                    .iter()
                    .map(|t| (&t.title, t.state, t.diagnostic_for_log()))
                    .collect::<Vec<_>>()
            );
            settle(&media);
            let mut catalog = MediaCatalog::default();
            catalog.originals.insert("a".into(), original.clone());
            media.decorate("p", &mut catalog, &["a".into()]);
            catalog
        };
        identify(&media, "p", &[("a", &original)]);
        let catalog = finish();
        assert!(catalog.automatic_proxies.contains("a"));
        let proxy = pm_media::probe::probe(&catalog.proxies["a"]).unwrap();
        let video = proxy.probe.video.unwrap();
        assert_eq!((video.frames, video.height), (4, 1080));
        let first = catalog.proxies["a"].clone();

        // A 3D app renders frame 2 again (a flat grey): the old preview is
        // not the sequence any more. The viewer stops using it and a new
        // one is made that shows the new frame.
        let rendered = std::process::Command::new(&ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("color=c=0x808080:size=2048x1152")
            .args(["-frames:v", "1", "-pix_fmt", "rgb48be"])
            .arg(frames_dir.join("shot.0002.png"))
            .status()
            .unwrap();
        assert!(rendered.success());
        identify(&media, "p", &[("a", &original)]);
        let catalog = finish();
        let second = catalog.proxies.get("a").cloned();
        assert!(
            second.as_ref().is_some_and(|p| *p != first),
            "the preview of the earlier frames is used: {second:?}"
        );
        let grey = std::process::Command::new(&ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(second.unwrap())
            .args(["-vf", "select=eq(n\\,1)", "-frames:v", "1"])
            .args(["-f", "rawvideo", "-pix_fmt", "gray", "-"])
            .output()
            .unwrap();
        let spread = grey
            .stdout
            .iter()
            .map(|&v| i32::from(v))
            .fold((255, 0), |(lo, hi), v| (lo.min(v), hi.max(v)));
        assert!(
            spread.0 > 110 && spread.1 < 150,
            "frame 2 of the new preview is not the grey file: {spread:?}"
        );

        // A frame deleted: no preview stands in for the sequence.
        std::fs::remove_file(frames_dir.join("shot.0003.png")).unwrap();
        identify(&media, "p", &[("a", &original)]);
        let mut catalog = MediaCatalog::default();
        catalog.originals.insert("a".into(), original.clone());
        media.decorate("p", &mut catalog, &["a".into()]);
        assert_eq!(catalog.proxies.get("a"), None);
    }

    /// Waits for every queued media task and asserts each completed.
    fn finish_tasks(media: &ProMedia) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
        loop {
            let tasks = media.inner.tasks.lock().unwrap().snapshot(WINDOW);
            if !tasks.is_empty() && tasks.iter().all(|t| t.state.terminal()) {
                assert!(
                    tasks.iter().all(|t| t.state == TaskState::Completed),
                    "{:?}",
                    tasks
                        .iter()
                        .map(|t| (&t.title, t.state, t.diagnostic_for_log()))
                        .collect::<Vec<_>>()
                );
                break;
            }
            assert!(std::time::Instant::now() < deadline, "tasks never finished");
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        settle(media);
    }

    /// Four opaque 320×180 16-bit frames numbered from 11, at 24 fps,
    /// retained as the media cache keeps an asset's original.
    fn small_sequence(objects: &Path, folder: &Path) -> PathBuf {
        std::fs::create_dir_all(folder).unwrap();
        let made = std::process::Command::new(ffmpeg().unwrap().0)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=24",
            ])
            .args([
                "-frames:v",
                "4",
                "-start_number",
                "11",
                "-pix_fmt",
                "rgb48be",
            ])
            .arg(folder.join("shot.%04d.png"))
            .status()
            .unwrap();
        assert!(made.success());
        let sequence = pm_media::image::sequence::Manifest {
            powermove_image_sequence: 1,
            dir: folder.to_path_buf(),
            prefix: "shot.".into(),
            suffix: ".png".into(),
            padding: 4,
            first: 11,
            last: 14,
            rate: [24, 1],
        };
        let original = objects.join("retained-sequence");
        std::fs::write(&original, sequence.to_bytes()).unwrap();
        original
    }

    /// A project stays open while a 3D app renders one of its sequence's
    /// frames again: with no other call (the project is not reopened, its
    /// media not refreshed), the sequence watch sees the files change, the
    /// proxy of the earlier frames is withdrawn from the catalog the viewer
    /// and draft exports read, and a new proxy is made from the new frames.
    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn an_open_project_follows_a_sequence_rendered_again() {
        if ffmpeg().is_none() {
            eprintln!("NOT RUN: no FFmpeg pair (PM_FFMPEG_DIR/bin)");
            return;
        }
        pm_proxy::set_test_disk_reserve(Some(1 << 30));
        let (dir, media) = service();
        let objects = crate::media::objects_dir(&dir.path().join("profile"));
        let folder = dir.path().join("renders");
        let original = small_sequence(&objects, &folder);
        // What the app does when it resolves the project's media.
        identify(&media, "p", &[("a", &original)]);
        let prefs = media.preferences();
        media
            .create(
                "p",
                Rendition::Proxy,
                &prefs,
                vec![("a".into(), "shot".into(), original.clone())],
            )
            .unwrap();
        finish_tasks(&media);
        let catalog = || {
            let mut catalog = MediaCatalog::default();
            catalog.originals.insert("a".into(), original.clone());
            media.decorate("p", &mut catalog, &["a".into()]);
            catalog
        };
        let first = catalog().proxies["a"].clone();
        assert_eq!(catalog().export_paths(true).paths["a"], first);

        // Frame 12 rendered again (written beside, renamed over).
        let staged = folder.join("render.tmp.png");
        let made = std::process::Command::new(ffmpeg().unwrap().0)
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x808080:size=320x180",
            ])
            .args(["-frames:v", "1", "-pix_fmt", "rgb48be"])
            .arg(&staged)
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::rename(&staged, folder.join("shot.0012.png")).unwrap();

        // Withdrawn while the new frames are identified, then made again.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut withdrawn = false;
        let second = loop {
            let now = catalog();
            match now.proxies.get("a") {
                None => withdrawn = true,
                Some(p) if *p != first && p.is_file() => break p.clone(),
                Some(_) => {}
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the proxy of the earlier frames is still used"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(
            withdrawn,
            "the earlier proxy was not withdrawn while identifying"
        );
        let draft = catalog().export_paths(true);
        assert_eq!(
            draft.paths["a"], second,
            "a draft export reads the earlier proxy"
        );
        // Its second frame is the grey file.
        let grey = std::process::Command::new(ffmpeg().unwrap().0)
            .args(["-v", "error", "-i"])
            .arg(&second)
            .args(["-vf", "select=eq(n\\,1)", "-frames:v", "1"])
            .args(["-f", "rawvideo", "-pix_fmt", "gray", "-"])
            .output()
            .unwrap();
        let (lo, hi) = grey
            .stdout
            .iter()
            .fold((255u8, 0u8), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        assert!(lo > 110 && hi < 150, "frame 2 of the new proxy: {lo}..{hi}");
    }

    /// A sequence proxy an earlier build made (before its associated alpha
    /// and PQ reference white were corrected) is never used again: the
    /// index forgets and deletes it when it loads, the same proxy is made
    /// again from the frames when the project identifies its media, and a
    /// proxy the person attached is left as it is.
    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn a_sequence_proxy_an_earlier_build_made_is_made_again() {
        if ffmpeg().is_none() {
            eprintln!("NOT RUN: no FFmpeg pair (PM_FFMPEG_DIR/bin)");
            return;
        }
        pm_proxy::set_test_disk_reserve(Some(1 << 30));
        let (dir, media) = service();
        let profile = dir.path().join("profile");
        let objects = crate::media::objects_dir(&profile);
        let original = small_sequence(&objects, &dir.path().join("renders"));
        identify(&media, "p", &[("a", &original)]);
        let prefs = media.preferences();
        media
            .create(
                "p",
                Rendition::Proxy,
                &prefs,
                vec![("a".into(), "shot".into(), original.clone())],
            )
            .unwrap();
        finish_tasks(&media);
        let catalog = |media: &ProMedia| {
            let mut catalog = MediaCatalog::default();
            catalog.originals.insert("a".into(), original.clone());
            media.decorate("p", &mut catalog, &["a".into(), "b".into()]);
            catalog
        };
        let current = catalog(&media).proxies["a"].clone();
        let content = media.inner.state.lock().unwrap().known[&original].clone();
        let hash = content.strip_prefix("seq:").unwrap().to_owned();
        drop(media);

        // The earlier build's store entry (a recipe without the sequence
        // pipeline) and its index record, as that build wrote them.
        let store =
            pm_proxy::ProxyStore::open(current.parent().unwrap().parent().unwrap()).unwrap();
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(current.with_extension("json")).unwrap())
                .unwrap();
        let recipe: pm_proxy::ProxyRecipe =
            serde_json::from_value(record["recipe"].clone()).unwrap();
        assert_eq!(recipe.sequence, Some(pm_proxy::SEQUENCE_PIPELINE));
        let earlier_recipe = pm_proxy::ProxyRecipe {
            sequence: None,
            ..recipe.clone()
        };
        let staged = tempfile::NamedTempFile::new_in(store.root()).unwrap();
        std::fs::copy(&current, staged.path()).unwrap();
        let earlier = store.commit(&hash, &earlier_recipe, staged).unwrap().path;
        store.remove(&hash, &recipe).unwrap();
        let attached = dir.path().join("mine.mov");
        std::fs::copy(&earlier, &attached).unwrap();
        let index = index_path(&profile);
        let mut saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        saved["contents"][&content]["proxy"] = serde_json::json!({"path": earlier});
        let other = format!("seq:{}", "f".repeat(64));
        saved["contents"][&other]["proxy"] =
            serde_json::json!({"path": attached, "attached": true});
        saved["assets"]["p"]["b"] = serde_json::json!(other);
        // A proxy of the current sequence pipeline made under the proxy
        // recipe before (colour tags read from the original): retired too.
        let older_recipe = dir.path().join("older-recipe.mov");
        std::fs::copy(&earlier, &older_recipe).unwrap();
        let third = format!("seq:{}", "e".repeat(64));
        saved["contents"][&third]["proxy"] = serde_json::json!({
            "path": older_recipe,
            "sequence": pm_proxy::SEQUENCE_PIPELINE,
            "recipe": pm_proxy::ProxyRecipe::VERSION - 1,
        });
        saved["assets"]["p"]["c"] = serde_json::json!(third);
        // (Hashed-file stamps hold u128 times a JSON value can't carry.)
        saved["stamps"] = serde_json::json!([]);
        std::fs::write(&index, serde_json::to_vec(&saved).unwrap()).unwrap();

        // The next launch.
        let media = ProMedia::new(profile.clone(), objects, Arc::new(AtomicBool::new(false)));
        let opened = catalog(&media);
        assert_eq!(
            opened.proxies.get("a"),
            None,
            "the earlier build's proxy is used"
        );
        assert!(!earlier.exists(), "the earlier build's proxy is kept");
        assert!(
            !older_recipe.exists(),
            "a proxy of the earlier recipe is kept"
        );
        assert!(
            media
                .inner
                .state
                .lock()
                .unwrap()
                .index
                .regenerate
                .contains(&("p".to_owned(), "c".to_owned(), Rendition::Proxy)),
            "it is not made again"
        );
        assert_eq!(
            media.inner.state.lock().unwrap().index.contents[&other]
                .proxy
                .as_ref()
                .map(|f| &f.path),
            Some(&attached),
            "an attached proxy is forgotten"
        );
        identify(&media, "p", &[("a", &original)]);
        finish_tasks(&media);
        let again = catalog(&media).proxies["a"].clone();
        assert!(again.is_file() && again != earlier);
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(again.with_extension("json")).unwrap()).unwrap();
        assert_eq!(
            record["recipe"]["sequence"],
            serde_json::json!(pm_proxy::SEQUENCE_PIPELINE)
        );
        assert!(attached.is_file());
    }

    /// Movie proxies an earlier build made (before the recipe that tags
    /// colour): the proxy of an R′G′B′ original, whose Y′CbCr matrix the
    /// earlier generator chose, is retired and made again when the project
    /// identifies its media; the proxy of a Y′CbCr original holds the
    /// original's codes, reads right as its original reads, and is kept; a
    /// proxy the person attached is never touched.
    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn a_movie_proxy_an_earlier_recipe_made_of_rgb_footage_is_made_again() {
        let Some((ffmpeg, _)) = ffmpeg() else {
            eprintln!("NOT RUN: no FFmpeg pair (PM_FFMPEG_DIR/bin)");
            return;
        };
        pm_proxy::set_test_disk_reserve(Some(1 << 30));
        let (dir, media) = service();
        let profile = dir.path().join("profile");
        let objects = crate::media::objects_dir(&profile);
        let clip = |name: &str, codec: &[&str], frames: &str| {
            let path = dir.path().join(name);
            let made = std::process::Command::new(&ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=64x36:rate=25",
                ])
                .args(["-frames:v", frames])
                .args(codec)
                .arg(&path)
                .status()
                .unwrap();
            assert!(made.success(), "ffmpeg wrote {name}");
            path
        };
        let rgb = clip("graphics.mov", &["-c:v", "qtrle", "-pix_fmt", "rgb24"], "4");
        let ycbcr = clip("camera.mkv", &["-c:v", "ffv1", "-pix_fmt", "yuv420p"], "4");
        let mine = clip("titles.mov", &["-c:v", "qtrle", "-pix_fmt", "argb"], "5");
        let assets = [
            ("r", rgb.as_path()),
            ("y", ycbcr.as_path()),
            ("m", mine.as_path()),
        ];
        identify(&media, "p", &assets);
        let prefs = media.preferences();
        media
            .create(
                "p",
                Rendition::Proxy,
                &prefs,
                vec![
                    ("r".into(), "graphics".into(), rgb.clone()),
                    ("y".into(), "camera".into(), ycbcr.clone()),
                ],
            )
            .unwrap();
        finish_tasks(&media);
        let content =
            |media: &ProMedia, path: &Path| media.inner.state.lock().unwrap().known[path].clone();
        let (r, y, m) = (
            content(&media, &rgb),
            content(&media, &ycbcr),
            content(&media, &mine),
        );
        let proxy = |media: &ProMedia, content: &str| {
            media.inner.state.lock().unwrap().index.contents[content]
                .proxy
                .clone()
                .unwrap()
        };
        let (r_proxy, y_proxy) = (proxy(&media, &r).path, proxy(&media, &y).path);
        drop(media);

        // As the earlier build recorded them: generated files with no recipe,
        // and the person's own proxy of the third clip.
        let attached = dir.path().join("mine-proxy.mov");
        std::fs::copy(&r_proxy, &attached).unwrap();
        let index = index_path(&profile);
        let mut saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        for c in [&r, &y] {
            saved["contents"][c]["proxy"]
                .as_object_mut()
                .unwrap()
                .remove("recipe");
        }
        saved["contents"][&m]["proxy"] = serde_json::json!({"path": attached, "attached": true});
        saved["stamps"] = serde_json::json!([]);
        std::fs::write(&index, serde_json::to_vec(&saved).unwrap()).unwrap();

        // The next launch identifies the project's media.
        let media = ProMedia::new(profile.clone(), objects, Arc::new(AtomicBool::new(false)));
        identify(&media, "p", &assets);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while media
            .inner
            .tasks
            .lock()
            .unwrap()
            .snapshot(WINDOW)
            .is_empty()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the R′G′B′ clip's proxy is not made again"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        finish_tasks(&media);
        let remade = proxy(&media, &r);
        assert_eq!(
            remade.recipe,
            pm_proxy::ProxyRecipe::VERSION,
            "the R′G′B′ clip's proxy is made again"
        );
        assert!(remade.path.is_file());
        let kept = proxy(&media, &y);
        assert_eq!(
            (kept.recipe, &kept.path),
            (0, &y_proxy),
            "the Y′CbCr clip's proxy is kept"
        );
        assert!(y_proxy.is_file());
        let own = proxy(&media, &m);
        assert!(own.attached && own.path == attached && attached.is_file());
        // Checked once: identifying again keeps the Y′CbCr proxy as it is.
        identify(&media, "p", &assets);
        finish_tasks(&media);
        assert_eq!(proxy(&media, &y).recipe, 0);
    }

    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn a_sequence_takes_a_proxy_of_its_frames_at_its_rate() {
        if ffmpeg().is_none() {
            eprintln!("NOT RUN: no FFmpeg pair (PM_FFMPEG_DIR/bin)");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let frames = d.join("renders");
        std::fs::create_dir(&frames).unwrap();
        // Four opaque 320×180 frames, numbered from 11.
        let made = std::process::Command::new(ffmpeg().unwrap().0)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=24",
            ])
            .args([
                "-frames:v",
                "4",
                "-start_number",
                "11",
                "-pix_fmt",
                "rgb48be",
            ])
            .arg(frames.join("shot.%04d.png"))
            .status()
            .unwrap();
        assert!(made.success());
        let sequence = pm_media::image::sequence::Manifest {
            powermove_image_sequence: 1,
            dir: frames,
            prefix: "shot.".into(),
            suffix: ".png".into(),
            padding: 4,
            first: 11,
            last: 14,
            rate: [24, 1],
        };
        let original = d.join("retained");
        std::fs::write(&original, sequence.to_bytes()).unwrap();
        let movie = |name: &str, rate: &str, frames: &str| {
            clip(
                d,
                name,
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=size=160x90:rate={rate}"),
                    "-frames:v",
                    frames,
                    "-c:v",
                    "prores_videotoolbox",
                ],
            )
        };
        attach_check(&original, &movie("proxy.mov", "24", "4")).unwrap();
        assert_eq!(
            attach_check(&original, &movie("short.mov", "24", "3")).unwrap_err(),
            "This file doesn’t match the original. Check its length."
        );
        assert_eq!(
            attach_check(&original, &movie("fast.mov", "30", "4")).unwrap_err(),
            "This file doesn’t match the original. Check its frame rate."
        );
    }

    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn attach_checks_alpha_audio_start_and_colour() {
        if ffmpeg().is_none() {
            eprintln!("NOT RUN: no FFmpeg pair (PM_FFMPEG_DIR/bin)");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let original = clip(
            d,
            "original.mov",
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=24:duration=1,format=yuva444p",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=1",
                "-c:v",
                "prores_videotoolbox",
                "-profile:v",
                "4444",
                "-pix_fmt",
                "ayuv64le",
                "-c:a",
                "pcm_s24le",
                "-shortest",
            ],
        );
        let opaque_silent = clip(
            d,
            "opaque.mp4",
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=24:duration=1",
                "-c:v",
                "h264_videotoolbox",
                "-pix_fmt",
                "nv12",
            ],
        );
        assert!(attach_check(&original, &opaque_silent).is_err());
        let matching = clip(
            d,
            "proxy.mov",
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=24:duration=1,format=yuva444p",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=1",
                "-c:v",
                "prores_videotoolbox",
                "-profile:v",
                "4444",
                "-pix_fmt",
                "ayuv64le",
                "-c:a",
                "pcm_s24le",
                "-shortest",
            ],
        );
        attach_check(&original, &matching).unwrap();
        let other_audio = clip(
            d,
            "mono.mov",
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=24:duration=1,format=yuva444p",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=44100:duration=1",
                "-c:v",
                "prores_videotoolbox",
                "-profile:v",
                "4444",
                "-pix_fmt",
                "ayuv64le",
                "-c:a",
                "pcm_s24le",
                "-shortest",
            ],
        );
        assert!(attach_check(&original, &other_audio).is_err());
        let wrong_colour = clip(
            d,
            "pq.mov",
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=24:duration=1,format=yuva444p,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=1",
                "-c:v",
                "prores_videotoolbox",
                "-profile:v",
                "4444",
                "-pix_fmt",
                "ayuv64le",
                "-c:a",
                "pcm_s24le",
                "-shortest",
            ],
        );
        assert!(attach_check(&original, &wrong_colour).is_err());
        let later = clip(
            d,
            "later.mov",
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=24:duration=1,format=yuva444p",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=1",
                "-c:v",
                "prores_videotoolbox",
                "-profile:v",
                "4444",
                "-pix_fmt",
                "ayuv64le",
                "-c:a",
                "pcm_s24le",
                "-shortest",
                "-output_ts_offset",
                "1",
            ],
        );
        assert!(attach_check(&original, &later).is_err());
    }

    /// Create Proxy Media encodes on the worker, reports frames, completes,
    /// and reaches the catalog; after a location change the next task
    /// writes into the new location.
    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn created_proxies_reach_the_catalog_and_follow_the_location() {
        if ffmpeg().is_none() {
            eprintln!("NOT RUN: no FFmpeg pair (PM_FFMPEG_DIR/bin)");
            return;
        }
        // This Mac's free space is the production guard's business, not this
        // test's: reserve 1 GiB here.
        pm_proxy::set_test_disk_reserve(Some(1 << 30));
        let (dir, media) = service();
        let make = |name: &str, size: &str| {
            clip(
                dir.path(),
                name,
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=size={size}:rate=24:duration=1"),
                    "-c:v",
                    "prores_videotoolbox",
                    "-profile:v",
                    "hq",
                    "-pix_fmt",
                    "p216le",
                ],
            )
        };
        let (one, two) = (make("one.mov", "320x180"), make("two.mov", "352x198"));
        let finished = |n: usize| {
            let started = std::time::Instant::now();
            loop {
                let tasks = media.snapshot();
                if tasks.iter().filter(|t| t.state.terminal()).count() >= n {
                    return tasks;
                }
                assert!(started.elapsed().as_secs() < 120, "the task finishes");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        };
        let prefs = Preferences::default();
        media
            .create(
                "p",
                Rendition::Proxy,
                &prefs,
                vec![("a".into(), "One".into(), one.clone())],
            )
            .unwrap();
        let task = finished(1)[0].clone();
        assert_eq!(
            task.state,
            TaskState::Completed,
            "{:?}",
            task.diagnostic_for_log()
        );
        assert_eq!(
            (task.total, task.completed),
            (24, 24),
            "progress counts frames"
        );
        identify(&media, "p", &[("a", &one), ("b", &two)]);
        let mut catalog = MediaCatalog::default();
        catalog.originals.insert("a".into(), one.clone());
        media.decorate("p", &mut catalog, &["a".into()]);
        let first = catalog
            .proxies
            .get("a")
            .expect("the proxy is in the catalog")
            .clone();
        assert!(first.starts_with(dir.path().join("profile/Media Storage")));

        let elsewhere = dir.path().join("Elsewhere");
        media
            .set_location(elsewhere.clone())
            .recv_blocking()
            .unwrap()
            .unwrap();
        media
            .create(
                "p",
                Rendition::Proxy,
                &prefs,
                vec![("b".into(), "Two".into(), two.clone())],
            )
            .unwrap();
        finished(2);
        identify(&media, "p", &[("a", &one), ("b", &two)]);
        let mut catalog = MediaCatalog::default();
        catalog.originals.insert("b".into(), two.clone());
        media.decorate("p", &mut catalog, &["b".into()]);
        let second = catalog.proxies.get("b").expect("the second proxy").clone();
        assert!(second.starts_with(&elsewhere), "{second:?}");
        assert!(first.is_file(), "existing files stay where they are");
        assert_eq!(media.location(), elsewhere);
    }

    #[test]
    fn preferences_accept_only_their_choices_and_persist() {
        let (_dir, media) = service();
        assert_eq!(media.preferences(), Preferences::default());
        media
            .set_preference("media.proxySize", &serde_json::json!("p720"))
            .unwrap();
        media
            .set_preference("media.proxyCreate", &serde_json::json!("whenNeeded"))
            .unwrap();
        assert!(
            media
                .set_preference("media.proxyFormat", &serde_json::json!("proResHq"))
                .is_err()
        );
        assert!(
            media
                .set_preference("media.proxySize", &serde_json::json!("huge"))
                .is_err()
        );
        settle(&media);
        let reopened = ProMedia::new(
            media.inner.profile.clone(),
            media.inner.objects.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        let prefs = reopened.preferences();
        assert_eq!(
            (prefs.size, prefs.create),
            (ProxySize::P720, Create::WhenNeeded)
        );
        for (_, _, _, value, options) in prefs.rows().into_iter().chain(prefs.playback_rows()) {
            assert!(options.iter().any(|(v, _)| *v == value));
        }
        assert!(prefs.creates_on_import(3840, 2160, 8));
        assert!(!prefs.creates_on_import(1920, 1080, 10));
    }
    #[test]
    fn concurrent_rendition_updates_persist_a_complete_index() {
        let (_dir, media) = service();
        std::thread::scope(|scope| {
            for worker in 0..4 {
                let inner = &media.inner;
                scope.spawn(move || {
                    for update in 0..20 {
                        inner
                            .state
                            .lock()
                            .unwrap()
                            .index
                            .assets
                            .entry("p".into())
                            .or_default()
                            .insert(
                                format!("asset-{worker}-{update}"),
                                "synthetic-content".into(),
                            );
                        inner.save();
                    }
                });
            }
        });
        let saved: Index =
            serde_json::from_slice(&std::fs::read(index_path(&media.inner.profile)).unwrap())
                .unwrap();
        assert_eq!(saved.assets["p"].len(), 80);
    }

    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn cold_open_queues_without_competing_with_the_first_frame() {
        let (dir, media) = service();
        media
            .inner
            .state
            .lock()
            .unwrap()
            .priorities
            .insert(("p".into(), "a".into()), 2_000_000);
        media.wait_for_first_frame();
        media
            .create(
                "p",
                Rendition::Proxy,
                &Preferences::default(),
                vec![("a".into(), "Test".into(), dir.path().join("offline.mov"))],
            )
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(media.snapshot()[0].state, TaskState::Queued);
        assert_eq!(
            media.snapshot()[0].priority,
            0,
            "automatic priorities do not change manual work"
        );
        let id = media.snapshot()[0].id;
        media.act(id, TaskAction::Priority(7)).unwrap();
        let empty = pm_kernel::DocumentStore::new_untitled(
            pm_model::json::parse(r#"{"id":"p","layers":[]}"#).unwrap(),
        );
        media.prioritize("p", &empty.snapshot(), 0.);
        assert_eq!(
            media.snapshot()[0].priority,
            7,
            "playhead updates preserve a manual priority"
        );
        media.first_frame_ready();
        let started = std::time::Instant::now();
        while !media.snapshot()[0].state.terminal() {
            assert!(started.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(media.snapshot()[0].state, TaskState::Failed);
    }

    #[test]
    fn preview_concurrency_reserves_playback_capacity() {
        assert_eq!(preview_job_limit(true), 1);
        assert_eq!(preview_job_limit(false), 2);
    }

    #[test]
    fn previews_follow_visible_playhead_then_nearby_clips() {
        let value = pm_model::json::parse(
            r#"{"id":"P","compId":"C","w":1080,"h":1920,"fps":30,"dur":20,"layers":[
            {"id":"now","type":"video","on":true,"from":0,"dur":2,"d":{"asset":"visible"}},
            {"id":"off","type":"video","on":false,"from":0,"dur":2,"d":{"asset":"hidden"}},
            {"id":"soon","type":"video","from":2,"dur":2,"d":{"asset":"near"}},
            {"id":"later","type":"video","from":10,"dur":2,"d":{"asset":"far"}},
            {"id":"again","type":"video","from":15,"dur":2,"d":{"asset":"visible"}}
        ]}"#,
        )
        .unwrap();
        let store = pm_kernel::DocumentStore::new_untitled(value);
        let p = preview_priorities(&store.snapshot(), 1.);
        assert!(p["visible"] > p["near"]);
        assert!(p["near"] > p["far"]);
        assert!(p["visible"] > p["hidden"]);
        let moved = preview_priorities(&store.snapshot(), 11.);
        assert!(moved["far"] > moved["near"]);
    }

    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn two_workers_keep_independent_pause_and_cancel_state() {
        if ffmpeg().is_none() {
            return;
        }
        pm_proxy::set_test_disk_reserve(Some(1 << 30));
        let (dir, media) = service();
        media.inner.interactive.store(true, Ordering::Release);
        let source = clip(
            dir.path(),
            "parallel.mov",
            &[
                "-f",
                "lavfi",
                "-i",
                "color=black:s=64x64:r=30:d=0.1",
                "-c:v",
                "prores_videotoolbox",
                "-profile:v",
                "proxy",
            ],
        );
        media
            .create(
                "p",
                Rendition::Proxy,
                &Preferences::default(),
                (0..4)
                    .map(|i| (format!("a{i}"), format!("Manual {i}"), source.clone()))
                    .collect(),
            )
            .unwrap();
        let started = std::time::Instant::now();
        loop {
            if media.inner.state.lock().unwrap().waiting.len() == 2 {
                break;
            }
            assert!(
                started.elapsed().as_secs() < 20,
                "both workers pause independently"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let tasks = media.snapshot();
        assert_eq!(
            tasks
                .iter()
                .filter(|t| t.state == TaskState::Running)
                .count(),
            2
        );
        assert_eq!(
            tasks
                .iter()
                .filter(|t| t.state == TaskState::Queued)
                .count(),
            2
        );
        let id = tasks
            .iter()
            .find(|t| t.state == TaskState::Running)
            .unwrap()
            .id;
        media.act(id, TaskAction::Cancel).unwrap();
        let state = media.inner.state.lock().unwrap();
        assert!(state.jobs[&id].stop.load(Ordering::Acquire));
        for (other, job) in &state.jobs {
            if *other != id {
                assert!(!job.stop.load(Ordering::Acquire));
            }
        }
        drop(state);
        for task in media.snapshot() {
            if !task.state.terminal() {
                let _ = media.act(task.id, TaskAction::Cancel);
            }
        }
        let started = std::time::Instant::now();
        while media.snapshot().iter().any(|t| !t.state.terminal()) {
            assert!(started.elapsed().as_secs() < 20);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn low_disk_preview_message_states_required_space() {
        let (_dir, media) = service();
        let id = TaskId(1);
        {
            let mut state = media.inner.state.lock().unwrap();
            state.jobs.insert(
                id,
                Job {
                    kind: Rendition::Proxy,
                    project: "p".into(),
                    asset: "a".into(),
                    source: PathBuf::from("source.mov"),
                    size: ProxySize::P1080,
                    format: ProxyFormat::ProResProxy,
                    stop: Arc::new(AtomicBool::new(false)),
                    automatic: true,
                },
            );
            state
                .waiting
                .insert(id, (pm_proxy::PauseReason::LowDisk, (5 << 30) + (1 << 29)));
        }
        let expected = "Previews paused, need 6.0 GB free";
        assert_eq!(media.preview_pause_message("p").as_deref(), Some(expected));
        assert_eq!(media.waiting(id).as_deref(), Some(expected));
        assert_eq!(media.preview_pause_message("another project"), None);
        media.inner.state.lock().unwrap().waiting.clear();
        assert_eq!(media.preview_pause_message("p"), None);
    }

    #[test]
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        ignore = "needs a movie encoder"
    )]
    fn reopening_identified_media_creates_its_missing_hd_preview() {
        pm_proxy::set_test_disk_reserve(Some(1 << 30));
        let (_dir, media) = service();
        std::fs::create_dir_all(media.objects()).unwrap();
        let original = clip(
            media.objects(),
            "existing.mov",
            &[
                "-f",
                "lavfi",
                "-i",
                "color=black:s=2000x1200:r=30:d=0.1",
                "-c:v",
                "prores_videotoolbox",
                "-profile:v",
                "proxy",
            ],
        );
        let content = media
            .inner
            .content_of(&original, &AtomicBool::new(false))
            .unwrap();
        media.inner.note("existing", "a", &original, &content);
        media.inner.save();
        let reopened = ProMedia::new(
            media.inner.profile.clone(),
            media.inner.objects.clone(),
            Arc::new(AtomicBool::new(true)),
        );
        {
            let state = reopened.inner.state.lock().unwrap();
            assert_eq!(
                state.index.assets.get("existing").and_then(|a| a.get("a")),
                Some(&content)
            );
            assert!(
                state.index.contents.is_empty(),
                "the persisted project has no preview yet"
            );
        }
        identify(&reopened, "existing", &[("a", &original)]);
        finish_tasks(&reopened);
        let mut catalog = MediaCatalog::default();
        catalog.originals.insert("a".into(), original);
        reopened.decorate("existing", &mut catalog, &["a".into()]);
        assert!(catalog.proxies.contains_key("a"));
        assert!(catalog.automatic_proxies.contains("a"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unavailable_encoder_leaves_no_failed_preview_or_repeated_jobs() {
        use pm_builtins::delivery::openh264;
        let (_dir, media) = service();
        let inner = &media.inner;
        inner.first_frame_ready.store(false, Ordering::Release);
        openh264::set_enabled(&inner.profile, false).unwrap();
        let originals = [
            ("a", media.objects().join("a.mov")),
            ("b", media.objects().join("b.mov")),
        ];
        for (asset, path) in &originals {
            std::fs::write(path, asset).unwrap();
            let content = inner.content_of(path, &AtomicBool::new(false)).unwrap();
            let mut state = inner.state.lock().unwrap();
            state.preview_checked.insert(content.clone());
            state.preview_large.insert(content);
        }
        let clips = [
            ("a", originals[0].1.as_path()),
            ("b", originals[1].1.as_path()),
        ];
        identify(&media, "p", &clips);
        for _ in 0..2 {
            let ticket = inner.tasks.lock().unwrap().start_next().unwrap();
            let path = inner.state.lock().unwrap().jobs[&ticket.id].source.clone();
            let content = inner.content_of(&path, &AtomicBool::new(false)).unwrap();
            inner.defer_preview(ticket, &content);
        }
        for _ in 0..3 {
            identify(&media, "p", &clips);
            assert!(inner.tasks.lock().unwrap().all().is_empty());
            assert!(inner.state.lock().unwrap().jobs.is_empty());
        }
        openh264::set_enabled(&inner.profile, true).unwrap();
        identify(&media, "p", &clips);
        assert_eq!(inner.tasks.lock().unwrap().all().len(), 2);
    }

    #[test]
    fn large_still_images_never_queue_video_previews_or_import_proxies() {
        let (dir, media) = service();
        let png = dir.path().join("screenshot@3x.png");
        let img = image::RgbaImage::from_pixel(2400, 1400, image::Rgba([249, 248, 244, 255]));
        img.save(&png).unwrap();

        assert!(is_still_image(&png));
        assert!(picture(&png).is_none());
        assert!(picture_with_alpha(&png).is_none());

        identify(&media, "p", &[("still", &png)]);
        let mut prefs = Preferences::default();
        prefs.create = Create::AllVideo;
        media.create_on_import(
            "p".into(),
            prefs,
            vec![("still".into(), "screenshot@3x.png".into(), png.clone())],
        );
        settle(&media);

        assert!(
            media.inner.tasks.lock().unwrap().snapshot(WINDOW).is_empty(),
            "still images must never queue video proxy transcodes"
        );
        assert!(media.inner.state.lock().unwrap().preview_large.is_empty());
        let mut catalog = MediaCatalog::default();
        catalog.originals.insert("still".into(), png);
        media.decorate("p", &mut catalog, &["still".into()]);
        assert!(!catalog.proxies.contains_key("still"));
        assert!(!catalog.automatic_proxies.contains("still"));
    }
}

/// Counts finished media passes; editors read the protected folders again.
#[derive(Default)]
pub(crate) struct MediaPassDone(u64);
impl gpui::Global for MediaPassDone {}
impl MediaPassDone {
    pub(crate) fn bump(cx: &mut gpui::App) {
        let n = cx.try_global::<Self>().map_or(0, |d| d.0) + 1;
        cx.set_global(Self(n));
    }
}
