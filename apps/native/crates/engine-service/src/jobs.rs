//! Same-executable --engine-job child. The parent and child talk in
//! [`ParentMessage`] and [`ChildMessage`] lines on inherited pipes; pixels go
//! through private files. A line either end cannot read fails the job.
use anyhow::{Result, ensure};
use pm_protocol::{
    common::{AssetId, JobId},
    error::{EngineError, ErrorCode, ErrorDetail, ErrorScope, Retry},
    priority::{JobSpec, JobState, JobStatus, PriorityClass},
};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

#[derive(Serialize, Deserialize)]
pub struct ExportRequest {
    pub job: JobId,
    pub spec: JobSpec,
    pub revision: u64,
    /// Already canonical, from the kernel's frozen snapshot.
    pub document: String,
    pub originals: std::collections::BTreeMap<String, PathBuf>,
    pub proxies: std::collections::BTreeMap<String, PathBuf>,
    /// A render cache fill draws what the viewer draws (`originals` holds
    /// the viewer's files): the original of each one that is a proxy or
    /// optimized copy.
    #[serde(default)]
    pub copies_of: std::collections::BTreeMap<String, PathBuf>,
    pub destination: PathBuf,
    /// The person said Replace (or an agent asked to): an existing file at
    /// the destination is replaced only once the whole export and its file
    /// check have succeeded, the old one kept in the export archive. Without
    /// it an existing file is never replaced and the export names it.
    #[serde(default)]
    pub replace: bool,
    #[serde(default)]
    pub saving_app_version: Option<String>,
    #[serde(default)]
    pub resources: crate::resources::ResourceSnapshot,
    /// An export stops, and removes its partial output, before the
    /// destination volume has less free space than this.
    #[serde(default = "disk_reserve")]
    pub disk_reserve: u64,
    /// A look at the project (an agent's still), not a delivery: an effect
    /// whose provider isn't installed is bypassed, as the viewer does,
    /// instead of refusing the job.
    #[serde(default)]
    pub bypass_missing_effects: bool,
    /// Offline clips draw nothing instead of refusing the job (the shipped
    /// app's agent exports never asked). A clip the export would hear still
    /// refuses it by name.
    #[serde(default)]
    pub without_offline: bool,
    /// A look at the project, not a delivery (agent stills): offline media
    /// draws the Media Offline card as in the viewer instead of refusing.
    /// Never set for an export or a
    /// delivery capture.
    #[serde(default)]
    pub preview: bool,
    /// Any look at the project (stills, sheets, Home's poster), not a video:
    /// 3D that this computer's card doesn't draw is left out and named.
    #[serde(default)]
    pub look: bool,
    /// Render these frames into the disk render cache instead of delivering
    /// a file (`crate::render_cache`).
    #[serde(default)]
    pub cache: Option<crate::render_cache::CacheFill>,
    /// Studio preset or quality patch for this export's root composition.
    /// Omitted jobs use saved composition quality (or legacy camera samples).
    #[serde(default)]
    pub studio_quality: Option<serde_json::Value>,
    /// Explicit 3D-only render fraction. Omitted is full size; never automatic.
    #[serde(default)]
    pub studio_render_scale:Option<f32>,
    /// Optional explicit list of tick timestamps to render as a PNG sequence
    /// in a single warm child process (used by multi-frame agent `render_frames`
    /// on 3D compositions to avoid cold shader/BLAS rebuilds per frame). A
    /// [`Self::preview`] without it draws its range's frames.
    #[serde(default)]
    pub still_times: Option<Vec<i64>>,
    /// The fonts the asking process resolves from. The job draws with
    /// exactly these (a font activated for the app alone included) or
    /// fails: an export is the viewer's picture, and a frame rendered into
    /// the cache is stored under a key taken from these fonts.
    #[serde(default)]
    pub fonts: Option<pm_text::system_fonts::Inventory>,
    /// The asking app's folder of translated shaders ([`set_shader_cache`]):
    /// the job reads them instead of translating every built-in program
    /// again before its first frame.
    #[serde(default)]
    pub shader_cache: Option<PathBuf>,
    /// The asking app's font registry generation when the job was asked
    /// ([`set_font_broker`]): the app compares the faces the job's fonts
    /// resolve to with its own while it is still that generation, and the
    /// job sends what its registry answered before it keeps anything drawn
    /// with it. `None`: no comparison (no app registry).
    #[serde(default)]
    pub faces_of: Option<u64>,
    /// The fonts the project carries: the job draws with exactly these
    /// beside [`Self::fonts`], or fails.
    #[serde(default)]
    pub project_fonts: Option<crate::project_fonts::JobFontSet>,
}
/// The folder of translated shaders this process's jobs are given: the
/// viewer engine's own (`EngineService::start_with_fonts`), or the profile's
/// where there is no viewer. Entries are named by their source and written
/// whole, so the app and its jobs share the folder.
static SHADER_CACHE: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The asking app's font registry ([`ExportRequest::check_faces`]): the
/// viewer engine's broker (`EngineService::start_with_fonts`).
static FONT_BROKER: Mutex<Option<pm_text::host::FontBroker>> = Mutex::new(None);
pub fn set_font_broker(broker: Option<pm_text::host::FontBroker>) {
    *FONT_BROKER.lock().unwrap_or_else(|e| e.into_inner()) = broker;
}
/// The asking app's fonts as a job of `set`'s project resolves them.
pub(crate) fn font_broker_with(
    set: Option<&crate::project_fonts::JobFontSet>,
) -> Option<pm_text::host::FontBroker> {
    let broker = font_broker()?;
    Some(match set.and_then(|fonts| fonts.set()) {
        Some(set) => broker.holding(set.clone()),
        None => broker,
    })
}
pub(crate) fn font_broker() -> Option<pm_text::host::FontBroker> {
    FONT_BROKER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}
pub fn set_shader_cache(dir: Option<PathBuf>) {
    *SHADER_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = dir;
}
pub(crate) fn shader_cache() -> Option<PathBuf> {
    SHADER_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}
/// The longest an export waits for the app to send one layer an extension
/// draws (the app itself fails a request its extensions stop progressing on).
const LAYER_WAIT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// The longest the job's own font thread may take to come round (it turns
/// every 50 ms; a loaded machine delays it, it does not stop it).
const FONT_TURN_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
/// The export stopped because the app's fonts could not be compared with the
/// export's: what did not answer, not a change of fonts.
pub(crate) fn fonts_uncompared_message(why: &str) -> String {
    format!(
        "Rendering stopped because Powermove could not check the export's fonts: {why}. Try again."
    )
}
/// A job whose process cannot draw with the fonts it was asked to
/// ([`ExportRequest::fonts`]), or whose fonts changed while it rendered.
pub const FONTS_CHANGED: &str =
    "Rendering stopped because the fonts on this Mac changed. Try again.";
/// A job that could not read the fonts the project carries.
pub const PROJECT_FONTS_LOST: &str =
    "Rendering stopped because the project's own fonts could not be read. Save the project, then try again.";
/// A job whose fonts resolved some text to another face (another file,
/// face, variation or synthesized style) than the app's do.
pub const FACES_DIFFER: &str =
    "Rendering stopped because a font resolved to another face than in the viewer.";

/// Export children running now (render cache fills not counted).
static EXPORTS_RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Whether an export (the person's, an agent's, or a still) is rendering:
/// background rendering waits for it.
pub fn exports_running() -> bool {
    EXPORTS_RUNNING.load(Ordering::Acquire) > 0
}
/// Counts an export child while its reader lives.
struct Exporting(#[allow(dead_code)] crate::memory::Busy);
impl Exporting {
    fn start() -> Self {
        EXPORTS_RUNNING.fetch_add(1, Ordering::AcqRel);
        Self(crate::memory::busy())
    }
}
impl Drop for Exporting {
    fn drop(&mut self) {
        EXPORTS_RUNNING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Every engine's viewer activity, for [`note_input`].
static ACTIVITIES: Mutex<Vec<Activity>> = Mutex::new(Vec::new());
/// The person pressed, scrolled or typed somewhere in the app: background
/// work (the background render) waits until they have been idle a while,
/// as it does after the viewer draws.
pub fn note_input() {
    noted_activity();
    for activity in ACTIVITIES.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        activity.touch();
    }
}
/// When the person or a viewer last did something, in milliseconds since
/// [`ACTIVITY_EPOCH`].
static LAST_ACTIVITY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static ACTIVITY_EPOCH: std::sync::LazyLock<std::time::Instant> =
    std::sync::LazyLock::new(std::time::Instant::now);
fn noted_activity() {
    LAST_ACTIVITY_MS.store(
        ACTIVITY_EPOCH.elapsed().as_millis() as u64,
        Ordering::Release,
    );
}
/// Whether the person has pressed, scrolled and typed nothing, and no viewer
/// has drawn or played, for `quiet`: work that can wait for them (projects
/// of tabs behind the front one) goes now.
pub fn app_quiet_for(quiet: std::time::Duration) -> bool {
    let busy = ACTIVITIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(Activity::busy);
    let since = (ACTIVITY_EPOCH.elapsed().as_millis() as u64)
        .saturating_sub(LAST_ACTIVITY_MS.load(Ordering::Acquire));
    !busy && since >= quiet.as_millis() as u64
}
pub(crate) fn watch_activity(activity: &Activity) {
    ACTIVITIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(activity.clone());
}
/// The viewer's activity, as exports and cache fills see it: whether it is
/// drawing or playing now, and an epoch that rises every time it starts, so
/// an activity shorter than any sampling interval is still seen.
#[derive(Clone, Default)]
pub struct Activity {
    busy: Arc<AtomicBool>,
    epoch: Arc<std::sync::atomic::AtomicU64>,
    /// Wakes the jobs waiting for the viewer to go quiet or to be cancelled.
    quiet: Arc<(Mutex<()>, Condvar)>,
}
impl Activity {
    pub fn set(&self, busy: bool) {
        if busy {
            // Under the lock a background grant is checked and sent with
            // (`grant_if_idle`): activity lands before it or after it.
            // Busy is stored before the epoch rises: whoever sees the new
            // epoch also sees the viewer busy.
            let _grant = self.quiet.0.lock().unwrap();
            self.busy.store(true, Ordering::Release);
            self.epoch.fetch_add(1, Ordering::AcqRel);
            noted_activity();
            return;
        }
        self.busy.store(false, Ordering::Release);
        self.wake();
    }
    /// Sends a background grant (`send`) only if the viewer is still idle
    /// as last seen (`seen`): no activity can land between this check and
    /// the send. Whether it sent.
    fn grant_if_idle(&self, seen: u64, send: impl FnOnce()) -> bool {
        let _grant = self.quiet.0.lock().unwrap();
        if self.busy() || self.epoch() != seen {
            return false;
        }
        send();
        true
    }
    fn wake(&self) {
        let _quiet = self.quiet.0.lock().unwrap();
        self.quiet.1.notify_all();
    }
    /// Waits while the viewer is busy, unless `cancel` is set (whoever sets
    /// it wakes the wait), and for at most `most`: an export the person
    /// started is never held off by a viewer that stays busy (a picture or
    /// a 3D estimate that never finishes); past it the export goes ahead in
    /// bands. Whether it waited.
    fn wait_quiet(&self, cancel: &AtomicBool, most: std::time::Duration) -> bool {
        let until = std::time::Instant::now() + most;
        let mut quiet = self.quiet.0.lock().unwrap();
        let mut waited = false;
        while self.busy() && !cancel.load(Ordering::Acquire) {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return true;
            }
            waited = true;
            quiet = self.quiet.1.wait_timeout(quiet, left).unwrap().0;
        }
        waited
    }
    /// Waits until the viewer has been inactive for `delay` (milliseconds,
    /// read live), unless `cancel` is set. `seen` and `active_at` carry the
    /// epoch last seen and when activity was last seen, across calls.
    fn wait_idle(
        &self,
        cancel: &AtomicBool,
        delay: &AtomicU64,
        seen: &mut u64,
        active_at: &mut Option<std::time::Instant>,
    ) {
        let mut quiet = self.quiet.0.lock().unwrap();
        while !cancel.load(Ordering::Acquire) {
            let (busy, epoch) = (self.busy(), self.epoch());
            if busy || epoch != *seen {
                *seen = epoch;
                *active_at = Some(std::time::Instant::now());
            }
            let delay = std::time::Duration::from_millis(delay.load(Ordering::Acquire));
            let left = active_at.map_or(std::time::Duration::ZERO, |at| {
                delay.saturating_sub(at.elapsed())
            });
            if !busy && left.is_zero() {
                return;
            }
            let poll = std::time::Duration::from_millis(100);
            let wait = if busy { poll } else { left.min(poll) };
            quiet = self.quiet.1.wait_timeout(quiet, wait).unwrap().0;
        }
    }
    /// Something the person did (a key, a press) while the viewer stays as
    /// it is: background work waits for it as for the viewer's own activity.
    pub fn touch(&self) {
        let _grant = self.quiet.0.lock().unwrap();
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }
    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
    /// The bare flag, for workers that only defer while the viewer is busy.
    pub fn flag(&self) -> Arc<AtomicBool> {
        self.busy.clone()
    }
}
/// An export frame's raster override answer from the window that has the
/// document open.
#[derive(Debug)]
pub enum CompatReply {
    /// Passed through: the export draws the layer itself.
    Native,
    /// The override returned nothing: the layer draws nothing.
    Hidden,
    /// Premultiplied RGBA8 rows with the quad's size and anchor (layer
    /// pixels) and the part of the canvas it samples.
    Raster {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        size: [f64; 2],
        anchor: [f64; 2],
        uv: [f64; 4],
    },
}
/// One layer an export frame needs an override answer for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompatJobNeed {
    pub composition: String,
    pub layer: String,
    pub seconds: f64,
    pub scale: f64,
}
/// Answers a frame's override needs, in order, on the job's reader thread,
/// for the window that has the project open. What it pinned (the frozen
/// project, an export's realm) it lets go once the job's
/// [`JobSession::cancellation`] is set. An error fails the frame (and the
/// job).
pub type OverrideAnswers =
    Box<dyn Fn(&[CompatJobNeed]) -> std::result::Result<Vec<CompatReply>, String> + Send>;
/// A job before it starts: its frozen input, what answers its raster
/// overrides, and its cancellation. Dropped unstarted, or started and then
/// ended, cancelled or dropped, the job's cancellation is set.
pub struct JobSession {
    pub request: ExportRequest,
    overrides: Option<OverrideAnswers>,
    cancel: Cancel,
    /// Background work: its GPU submissions and override answers wait until
    /// the viewer has been inactive this long (milliseconds, read live).
    idle: Option<Arc<AtomicU64>>,
}
/// Set when dropped: whatever a job pinned is let go when it ends, however
/// it ends.
struct Cancel(Arc<AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
impl JobSession {
    pub fn new(request: ExportRequest) -> Self {
        Self {
            request,
            overrides: None,
            cancel: Cancel(Arc::default()),
            idle: None,
        }
    }
    /// The job is background work: it submits GPU work and has its
    /// overrides answered only once the viewer has been inactive for
    /// `delay` milliseconds, so any interaction pauses it at once.
    pub fn in_background(&mut self, delay: Arc<AtomicU64>) {
        self.idle = Some(delay);
    }
    /// Set when the job is cancelled or over.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.cancel.0.clone()
    }
    /// The job draws its raster override layers with `answers`' answers.
    pub fn answer_overrides(&mut self, answers: OverrideAnswers) {
        let override_source = pm_protocol::snapshot::CompatSource::RasterOverride;
        if let JobSpec::Export { settings, .. } = &mut self.request.spec
            && !settings.delivery.compat.contains(&override_source)
        {
            settings.delivery.compat.push(override_source);
        }
        self.overrides = Some(answers);
    }
}
impl From<ExportRequest> for JobSession {
    fn from(request: ExportRequest) -> Self {
        Self::new(request)
    }
}
/// What the parent sends the child, one line each on its stdin.
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum ParentMessage {
    /// The job. First, and only once.
    Start(Box<ExportRequest>),
    /// The GPU submission the child asked for: the rest of its frame, or one
    /// bounded by [`Costs::bounded`].
    Grant {
        whole_frame: bool,
    },
    /// The answers to compat request `id`, one per need, or why there are none.
    Compat {
        id: u64,
        answers: std::result::Result<Vec<WireAnswer>, String>,
        /// Microseconds the answer was held for viewer activity (background
        /// work): not the frame's cost.
        #[serde(default)]
        deferred_us: u64,
    },
    QueueQos { foreground: bool },
    Cancel,
    /// A still-times job stops after the frame it is drawing and delivers
    /// the frames drawn by then (a watch cut off keeps what it saw).
    Finish,
    /// Whether the app's registry answers the questions of
    /// [`ChildMessage::Faces`] `id` with the same faces, or why not.
    Faces {
        id: u64,
        agree: std::result::Result<(), Dispute>,
    },
}
/// A row in `$PM_ENGINE_TRACE.jobs.jsonl` (diagnostics only).
fn job_diagnostic(row: serde_json::Value) {
    let Some(trace) = std::env::var_os("PM_ENGINE_TRACE") else {
        return;
    };
    let mut path = PathBuf::from(trace).into_os_string();
    path.push(".jobs.jsonl");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = writeln!(file, "{row}");
    }
}
/// Why the app did not agree with a job's faces.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "why", rename_all = "camelCase")]
enum Dispute {
    /// Its registry answered a question with another face: why, and the
    /// job's question (to name its font and text).
    Differ(String, Option<pm_text::answers::Query>),
    /// It could not compare (no registry, a question it did not answer):
    /// what did not answer.
    Moved(String),
    /// The app's fonts changed since the job was asked: the fonts on this
    /// Mac changed ([`FONTS_CHANGED`]), nothing left to compare.
    Changed,
}
/// What the child sends the parent, one line each on its stdout.
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum ChildMessage {
    Status(Box<JobStatus>),
    /// Asks for a GPU submission; the child waits for a [`ParentMessage::Grant`].
    Gpu,
    /// A frame's raster override needs, answered by a
    /// [`ParentMessage::Compat`] with the same `id`.
    Compat {
        id: u64,
        needs: Vec<CompatJobNeed>,
    },
    /// A render cache fill's frame, before the progress that counts it.
    Frame(crate::render_cache::FrameReport),
    /// Whether 3D waits for its programs, for long enough to say so
    /// ([`crate::preparing`]).
    Preparing { now: bool },
    /// What the job's font registry answered since the last such message
    /// (every face it handed out with them), to be compared with the app's
    /// answers to the same questions; the job waits for
    /// [`ParentMessage::Faces`] with the same `id` before it keeps a frame.
    Faces {
        id: u64,
        answers: pm_text::answers::Answers,
    },
}
/// One need's answer on the child's stdin.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum WireAnswer {
    Native,
    Hidden,
    /// See [`CompatReply::Raster`]; the rows are in `file`, which the child
    /// reads and removes.
    Raster {
        width: u32,
        height: u32,
        size: [f64; 2],
        anchor: [f64; 2],
        uv: [f64; 4],
        file: PathBuf,
    },
}
fn send(out: &mut impl Write, message: &impl Serialize) -> std::io::Result<()> {
    // A start message can contain an entire document. Batch its JSON
    // fragments before writing to the worker's pipe.
    let mut out = std::io::BufWriter::new(out);
    serde_json::to_writer(&mut out, message)?;
    out.write_all(b"\n")?;
    out.flush()
}
/// A compat request's answers as they cross to the child. Pixels go through
/// private files, never the pipe; their names are the job's own, so
/// simultaneous exports never share one.
fn wire_answers(
    job: &str,
    id: u64,
    answered: std::result::Result<Vec<CompatReply>, String>,
) -> std::result::Result<Vec<WireAnswer>, String> {
    let job: String = job
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut written = vec![];
    let mut wire = vec![];
    for (i, reply) in answered?.into_iter().enumerate() {
        wire.push(match reply {
            CompatReply::Native => WireAnswer::Native,
            CompatReply::Hidden => WireAnswer::Hidden,
            CompatReply::Raster {
                width,
                height,
                rgba,
                size,
                anchor,
                uv,
            } => {
                let file = std::env::temp_dir().join(format!(
                    "powermove-compat-{}-{job}-{id}-{i}.rgba",
                    std::process::id()
                ));
                if let Err(e) = std::fs::write(&file, &rgba) {
                    for file in written {
                        let _ = std::fs::remove_file(file);
                    }
                    return Err(e.to_string());
                }
                written.push(file.clone());
                WireAnswer::Raster {
                    width,
                    height,
                    size,
                    anchor,
                    uv,
                    file,
                }
            }
        });
    }
    Ok(wire)
}
/// Room left for macOS and a project save when a long export fills a disk.
pub const DISK_RESERVE: u64 = 2 << 30;
fn disk_reserve() -> u64 {
    DISK_RESERVE
}
/// Space an export may use on the volume that will hold `destination` (its
/// nearest existing ancestor: a PNG folder does not exist yet). This is the
/// figure Finder shows: free space plus what macOS purges on demand, or the
/// plain free space where there is no such figure.
pub(crate) fn free_bytes(destination: &Path) -> Result<u64> {
    let volume = destination
        .ancestors()
        .find(|p| p.exists())
        .ok_or_else(|| anyhow::anyhow!("export destination has no existing folder"))?;
    volume_free(volume)
}
#[cfg(target_os = "macos")]
fn volume_free(volume: &Path) -> Result<u64> {
    use objc2_foundation::{NSNumber, NSString, NSURL, NSURLResourceKey};
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&volume.to_string_lossy()));
        let read = |key: &NSURLResourceKey| -> Result<Option<u64>> {
            let mut value = None;
            // SAFETY: the keys below are resource keys; each value is an NSNumber.
            unsafe { url.getResourceValue_forKey_error(&mut value, key) }
                .map_err(|e| anyhow::anyhow!("{}", e.localizedDescription()))?;
            Ok(value
                .and_then(|v| v.downcast::<NSNumber>().ok())
                .map(|n| n.unsignedLongLongValue()))
        };
        // SAFETY: Foundation's own constants.
        let (purgeable, plain) = unsafe {
            (
                objc2_foundation::NSURLVolumeAvailableCapacityForImportantUsageKey,
                objc2_foundation::NSURLVolumeAvailableCapacityKey,
            )
        };
        usable_bytes(read(purgeable)?, || read(plain))?
            .ok_or_else(|| anyhow::anyhow!("the destination volume does not report free space"))
    })
}
#[cfg(not(target_os = "macos"))]
fn volume_free(volume: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(volume.as_os_str().as_bytes())?;
    // SAFETY: plain numbers; the call writes them for a valid path.
    let (status, stat) = unsafe {
        let mut stat = std::mem::zeroed::<libc::statvfs>();
        (libc::statvfs(path.as_ptr(), &mut stat), stat)
    };
    if status != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(stat.f_bavail * stat.f_frsize)
}
/// macOS answers 0 to the purgeable figure on volumes it does not purge (exFAT,
/// FAT32, a disk mounted out of Finder's sight), however much is free: the
/// plain figure decides there. A disk that is full has neither.
#[cfg(any(test, target_os = "macos"))]
fn usable_bytes(
    purgeable: Option<u64>,
    plain: impl FnOnce() -> Result<Option<u64>>,
) -> Result<Option<u64>> {
    match purgeable {
        Some(free) if free > 0 => Ok(Some(free)),
        _ => Ok(plain()?.or(purgeable)),
    }
}
/// Stops an export (through `cancel`) once `free` drops below `reserve`,
/// checking every `every` until `finished`.
fn watch_disk(
    free: impl Fn() -> Result<u64>,
    reserve: u64,
    every: std::time::Duration,
    finished: &AtomicBool,
    low_disk: &AtomicBool,
    cancel: &AtomicBool,
) {
    while !finished.load(Ordering::Acquire) {
        if free().is_ok_and(|free| free < reserve) {
            low_disk.store(true, Ordering::Release);
            cancel.store(true, Ordering::Release);
            return;
        }
        std::thread::sleep(every);
    }
}
pub(crate) const LOW_DISK: &str = "The export stopped because the destination disk is almost full. Free some space and export again.";
impl ExportRequest {
    pub fn new(
        job: JobId,
        snapshot: &crate::Snapshot,
        spec: JobSpec,
        media: crate::MediaCatalog,
        destination: PathBuf,
    ) -> Result<Self> {
        let document = snapshot
            .document
            .root()
            .ok_or_else(|| anyhow::anyhow!("missing document"))?;
        let project_fonts = crate::project_fonts::JobFontSet::of_project(snapshot.doc_id)?;
        Ok(Self {
            job,
            spec,
            revision: snapshot.revision,
            document: pm_model::json::to_canonical_string(document),
            originals: media.originals,
            proxies: media.proxies,
            copies_of: Default::default(),
            destination,
            replace: false,
            saving_app_version: snapshot.document.saving_app_version().map(str::to_owned),
            resources: Default::default(),
            disk_reserve: DISK_RESERVE,
            bypass_missing_effects: false,
            without_offline: false,
            preview: false,
            look: false,
            cache: None,
            fonts: Some({
                // A font file rewritten under this process is read again
                // first: the list names the fonts the viewer draws with.
                pm_text::system_fonts::refresh();
                pm_text::system_fonts::Inventory::current()
            }),
            shader_cache: shader_cache(),
            faces_of: font_broker_with(project_fonts.as_ref()).map(|b| b.generation()),
            project_fonts,
            studio_quality: None,
            studio_render_scale: None,
            still_times: None,
        })
    }
    /// What the job draws with, for whatever else draws for it.
    pub fn fonts_for(&self) -> pm_text::host::FontsFor {
        let set = self.project_fonts.as_ref().and_then(|fonts| fonts.set());
        pm_text::host::FontsFor::Job(set.cloned())
    }
    /// The project's fonts as they were frozen, instead of the open ones.
    pub fn use_fonts(&mut self, fonts: Option<crate::project_fonts::JobFontSet>) {
        self.faces_of = font_broker_with(fonts.as_ref()).map(|b| b.generation());
        self.project_fonts = fonts;
    }
}
fn status(
    id: &JobId,
    state: JobState,
    progress: f64,
    path: Option<String>,
    error: Option<String>,
) -> JobStatus {
    JobStatus {
        job: id.clone(),
        class: PriorityClass::UserJob,
        state,
        progress,
        path,
        error: error.map(|e| {
            EngineError::new(
                ErrorCode::ExportFailed,
                ErrorScope::Job { job: id.clone() },
                e,
            )
        }),
        preview: None,
        checking: None,
        notes: vec![],
    }
}
/// A job's renderer. What it draws stands for the project (a delivery, a
/// stored frame, an agent's look): a program that runs away or whose
/// compiler dies stops the job by name and is never left out of a frame.
fn job_renderer() -> std::result::Result<pm_render::Renderer, pm_render::RenderError> {
    let mut renderer = pm_render::Renderer::headless()?;
    // A card that may not draw it says so itself (`pm_studio3d_engine::allowed`).
    #[cfg(not(target_os = "macos"))]
    {
        renderer.set_draws_3d(true);
        renderer.set_plain_sources(true);
    }
    renderer
        .effects_mut()
        .watchdog
        .set_policy(pm_render::effects::watchdog::Policy::Job);
    Ok(renderer)
}
/// A file missing from an image sequence read in place stops the export
/// in the person's words, naming the file: it is the media's state, not
/// something the engine cannot draw. So does a card that may not draw 3D.
fn missing_frame(error: pm_export::render::JobError) -> anyhow::Error {
    const MISSING: &str = " of the image sequence is missing: ";
    if let pm_export::render::JobError::Unsupported(items) = &error
        && let Some(why) = items.iter().find_map(|i| pm_studio3d_engine::allowed::refusal(&i.text))
    {
        return anyhow::anyhow!("{why}.");
    }
    if let pm_export::render::JobError::Unsupported(items) = &error
        && let Some(item) = items.iter().map(|i| &i.text).find(|t| t.contains(MISSING))
        && let Some(at) = item.rfind(": frame ")
    {
        let (frame, file) = item[at + 2..].split_once(MISSING).unwrap_or_default();
        let mut frame = frame.to_owned();
        frame[..1].make_ascii_uppercase();
        return anyhow::anyhow!(
            "{frame} of an image sequence is missing: {file}. Render it into the sequence’s folder, or relink the sequence."
        );
    }
    error.into()
}
/// An export refused because clips it draws are offline (audio it would
/// hear still fails by name, even without offline clips). Its status error
/// is [`ErrorCode::MediaOffline`] with the clips' assets, on which the Export
/// sheet offers Export Without Them.
#[derive(Debug)]
struct OfflineRefusal(Vec<pm_export::render::OfflineClip>);
impl std::fmt::Display for OfflineRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<_> = self.0.iter().take(3).map(|c| c.name.as_str()).collect();
        match self.0.len() {
            1 => write!(f, "1 clip is offline: ")?,
            n => write!(f, "{n} clips are offline: ")?,
        }
        write!(f, "{}", names.join(", "))?;
        if let n @ 1.. = self.0.len().saturating_sub(3) {
            write!(f, " and {n} more")?;
        }
        write!(f, ". Relink the originals, or export without them.")
    }
}
impl std::error::Error for OfflineRefusal {}
/// The note an export made without its offline clips carries: which it left out.
fn left_out_note(clips: &[pm_export::render::OfflineClip]) -> String {
    let names: Vec<_> = clips.iter().take(3).map(|c| c.name.as_str()).collect();
    let more = match clips.len().saturating_sub(3) {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    match clips.len() {
        1 => format!("Exported without 1 offline clip: {}.", names.join(", ")),
        n => format!(
            "Exported without {n} offline clips: {}{more}.",
            names.join(", ")
        ),
    }
}
/// The offline clips a finished job left out, by name, when its `notes` say so.
pub fn left_out(notes: &[String]) -> Option<&str> {
    let said = notes.iter().find_map(|note| note.strip_prefix("Exported without ")?.split_once(": "))?;
    said.1.strip_suffix('.')
}
impl OfflineRefusal {
    fn error(&self, job: &JobId) -> EngineError {
        let assets = self.0.iter().map(|c| AssetId::new(&c.asset)).collect();
        EngineError::new(
            ErrorCode::MediaOffline,
            ErrorScope::Job { job: job.clone() },
            self.to_string(),
        )
        .with_retry(Retry::AfterUserAction)
        .with_detail(ErrorDetail::Offline { assets })
    }
}
/// Stops a running job from any thread: its cancellation is set, a wait for
/// the viewer wakes, and the child is told.
#[derive(Clone)]
pub struct JobControl {
    cancel: Arc<AtomicBool>,
    input: Arc<Mutex<ChildStdin>>,
    interactive: Activity,
}
impl JobControl {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
        self.interactive.wake();
        // A child that no longer reads its stdin has stopped already.
        let _ = send(&mut *self.input.lock().unwrap(), &ParentMessage::Cancel);
    }
    /// A still-times job ends early, with the frames it drew (`Finish`).
    pub fn finish(&self) {
        self.interactive.wake();
        let _ = send(&mut *self.input.lock().unwrap(), &ParentMessage::Finish);
    }
}
/// A job's latest status; waiters wake when it changes.
struct Reported {
    now: Mutex<JobStatus>,
    changed: Condvar,
}
impl Reported {
    fn set(&self, mut status: JobStatus) {
        let mut now = self.now.lock().unwrap();
        // A running job's preview stands until a newer one comes: the child
        // sends each once.
        if status.preview.is_none() && status.state == JobState::Running {
            status.preview = now.preview.take();
        }
        *now = status;
        drop(now);
        self.changed.notify_all();
    }
}
pub struct ExportHandle {
    child: Option<Child>,
    control: JobControl,
    status: Arc<Reported>,
    /// Ends with the child's output; true if it stopped at a line it could
    /// not use, with the child still running.
    reader: Option<std::thread::JoinHandle<bool>>,
    submissions: Arc<std::sync::atomic::AtomicU64>,
    asks: Arc<std::sync::atomic::AtomicU64>,
    /// A render cache fill's frame reports not taken yet.
    frames: Arc<Mutex<Vec<crate::render_cache::FrameReport>>>,
    preparing: Arc<AtomicBool>,
}
impl ExportHandle {
    /// Only queue callers opt into live app foreground QoS; ordinary exports
    /// retain their scheduling and quality settings.
    pub fn queue_foreground(&self, foreground: bool) {
        let _ = send(&mut *self.control.input.lock().unwrap(), &ParentMessage::QueueQos { foreground });
    }

    /// Call from a job worker: process spawn and snapshot serialization are
    /// deliberately excluded from the UI event path.
    pub fn start(executable: &Path, session: impl Into<JobSession>) -> Result<Self> {
        Self::start_scheduled(executable, session, Activity::default())
    }
    /// Interactive service activity takes precedence at every submission:
    /// none is granted while the viewer is busy; within [`QUIET`] of its
    /// last activity a grant admits work bounded by [`BAND_BUDGET_US`] (see
    /// [`ChildGate`]); after that, whole frames. One already admitted
    /// submission cannot be preempted by Metal.
    pub fn start_scheduled(
        executable: &Path,
        session: impl Into<JobSession>,
        interactive: Activity,
    ) -> Result<Self> {
        let JobSession {
            request,
            overrides,
            cancel: release,
            idle,
        } = session.into();
        request.resources.validate()?;
        ensure!(
            matches!(request.spec, JobSpec::Export { .. }),
            "expected export job"
        );
        let still = matches!(
            &request.spec,
            JobSpec::Export { settings, .. } if matches!(settings.format, pm_protocol::priority::ExportFormat::PngSequence { .. })
        );
        let ready = still.then(|| take_ready(executable)).flatten();
        let mut child = match ready {
            Some(ready) => ready,
            None => spawn_job(executable, false)?,
        };
        let mut input = child.stdin.take().unwrap();
        let id = request.job.clone();
        let faces_of = request.faces_of;
        let app_fonts = font_broker_with(request.project_fonts.as_ref());
        let exporting = request.cache.is_none().then(Exporting::start);
        if let Err(e) = send(&mut input, &ParentMessage::Start(Box::new(request))) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.into());
        }
        let control = JobControl {
            cancel: release.0.clone(),
            input: Arc::new(Mutex::new(input)),
            interactive: interactive.clone(),
        };
        let (child_input, cancel) = (control.input.clone(), control.cancel.clone());
        let output = child.stdout.take().unwrap();
        let reported = Arc::new(Reported {
            now: Mutex::new(status(&id, JobState::Queued, 0., None, None)),
            changed: Condvar::new(),
        });
        let events = reported.clone();
        let submissions = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let granted = submissions.clone();
        let asks = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let asked = asks.clone();
        let frames: Arc<Mutex<Vec<crate::render_cache::FrameReport>>> = Arc::default();
        let reports = frames.clone();
        let preparing = Arc::new(AtomicBool::new(false));
        let prepares = preparing.clone();
        let reader = std::thread::spawn(move || {
            // Dropped with the reader: the job is over, and what its
            // overrides pinned goes.
            let _release = release;
            let _exporting = exporting;
            // The viewer's activity epoch at the last grant, and when it was
            // last seen to move (an epoch moved since counts as now).
            let mut seen = interactive.epoch();
            let mut active_at: Option<std::time::Instant> = None;
            // A child that stopped reading its stdin has exited or is
            // exiting: its last lines still say how it ended.
            let reply = |message: &ParentMessage| {
                let _ = send(&mut *child_input.lock().unwrap(), message);
            };
            let mut lines = std::io::BufReader::new(output).lines();
            let broken = loop {
                let message = match lines.next() {
                    None => break None,
                    Some(Err(e)) => break Some(format!("Powermove lost the export engine: {e}")),
                    Some(Ok(line)) => serde_json::from_str::<ChildMessage>(&line),
                };
                match message {
                    Err(e) => {
                        break Some(format!("The export engine sent an invalid message: {e}"));
                    }
                    Ok(ChildMessage::Status(s)) if s.job != id => {
                        break Some(format!(
                            "The export engine reported on another job, {}",
                            s.job.as_str()
                        ));
                    }
                    Ok(ChildMessage::Status(s)) => events.set(*s),
                    Ok(ChildMessage::Frame(report)) => reports.lock().unwrap().push(report),
                    Ok(ChildMessage::Preparing { now }) => prepares.store(now, Ordering::Release),
                    Ok(ChildMessage::Faces { id: ask, answers }) => {
                        let agree = faces_agree(&answers, app_fonts.as_ref(), faces_of);
                        if let Err(why) = &agree {
                            eprintln!("job {}: {why:?}", id.as_str());
                        }
                        reply(&ParentMessage::Faces { id: ask, agree });
                    }
                    Ok(ChildMessage::Compat { id: ask, needs }) => {
                        // Background work runs extensions only while the
                        // person is away, as it renders.
                        let held = std::time::Instant::now();
                        if let Some(delay) = &idle {
                            interactive.wait_idle(&cancel, delay, &mut seen, &mut active_at);
                        }
                        let deferred_us = held.elapsed().as_micros() as u64;
                        let answered = match &overrides {
                            Some(answer) => answer(&needs),
                            None => Err("No window has this project's extensions open".into()),
                        };
                        let answers = wire_answers(id.as_str(), ask, answered);
                        reply(&ParentMessage::Compat {
                            id: ask,
                            answers,
                            deferred_us,
                        });
                    }
                    Ok(ChildMessage::Gpu) => {
                        asked.fetch_add(1, Ordering::Release);
                        if let Some(delay) = &idle {
                            // Background work: granted only while the viewer
                            // is still idle, checked and sent under one lock;
                            // an activity in between waits for idle again. A
                            // whole frame: bands of a frame with effects that
                            // reach across them are not bit-equal to the frame
                            // an export renders whole, and cached frames are
                            // the export's. A play that starts waits behind
                            // that one frame at most.
                            while !cancel.load(Ordering::Acquire) {
                                interactive.wait_idle(&cancel, delay, &mut seen, &mut active_at);
                                if cancel.load(Ordering::Acquire) {
                                    break;
                                }
                                let grant = background_grant();
                                if interactive.grant_if_idle(seen, || reply(&grant)) {
                                    granted.fetch_add(1, Ordering::Relaxed);
                                    break;
                                }
                            }
                            continue;
                        } else if interactive.wait_quiet(&cancel, QUIET) {
                            active_at = Some(std::time::Instant::now());
                        }
                        if !cancel.load(Ordering::Acquire) {
                            let epoch = interactive.epoch();
                            if epoch != seen {
                                seen = epoch;
                                active_at = Some(std::time::Instant::now());
                            }
                            let whole_frame = grants_whole_frames(active_at);
                            reply(&ParentMessage::Grant { whole_frame });
                            granted.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            };
            let last = events.now.lock().unwrap().clone();
            if !last.state.is_terminal() {
                let error = broken
                    .clone()
                    .unwrap_or_else(|| "engine job child exited without a terminal status".into());
                events.set(status(
                    &id,
                    JobState::Failed,
                    last.progress,
                    None,
                    Some(error),
                ));
            }
            broken.is_some()
        });
        Ok(Self {
            child: Some(child),
            control,
            status: reported,
            reader: Some(reader),
            submissions,
            asks,
            frames,
            preparing,
        })
    }
    /// A render cache fill's frame reports since the last call, in order.
    pub fn take_frames(&self) -> Vec<crate::render_cache::FrameReport> {
        std::mem::take(&mut *self.frames.lock().unwrap())
    }
    pub fn status(&self) -> JobStatus {
        self.status.now.lock().unwrap().clone()
    }
    /// Whether its 3D waits for the card's driver ([`crate::preparing`]).
    pub fn preparing(&self) -> bool {
        self.preparing.load(Ordering::Acquire)
    }
    /// The first status that differs from `seen`, waited for.
    pub fn next_status(&self, seen: &JobStatus) -> JobStatus {
        let mut now = self.status.now.lock().unwrap();
        while *now == *seen {
            now = self.status.changed.wait(now).unwrap();
        }
        now.clone()
    }
    /// GPU submissions granted so far: one per frame while the viewer is
    /// quiet, one per band of a frame after viewer activity.
    pub fn submissions(&self) -> u64 {
        self.submissions.load(Ordering::Relaxed)
    }
    /// GPU submissions the child has asked for, granted or still waiting.
    pub fn gpu_requests(&self) -> u64 {
        self.asks.load(Ordering::Acquire)
    }
    pub fn cancel(&self) {
        self.control.cancel();
    }
    pub fn finish(&self) {
        self.control.finish();
    }
    /// Cancels this job from another thread.
    pub fn control(&self) -> JobControl {
        self.control.clone()
    }
    /// Worker-only wait. Drop also reaps the child (never a detached export).
    pub fn wait(mut self) -> Result<JobStatus> {
        let broken = match self.reader.take() {
            Some(reader) => reader
                .join()
                .map_err(|_| anyhow::anyhow!("export status reader panicked"))?,
            None => false,
        };
        if let Some(mut child) = self.child.take() {
            if broken {
                child.kill()?;
            }
            child.wait()?;
        }
        Ok(self.status())
    }
}
impl Drop for ExportHandle {
    fn drop(&mut self) {
        self.control.cancel();
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(r) = self.reader.take() {
            // A descendant may retain the pipe even after the child exits.
            // Detach a stuck reader rather than holding application shutdown.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while !r.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if r.is_finished() {
                let _ = r.join();
            }
        }
    }
}
/// Host binary calls this before initializing GPUI if --engine-job is present.
/// No window, Node, file transport or mutable kernel authority is created.
/// A job ends when the app that started it is gone (a quit, a crash, a
/// signal): it is reparented, and nothing would read what it renders. The
/// quit's own teardown runs no drops, so it cannot stop a job itself.
fn end_with_parent() {
    // SAFETY: getppid has no preconditions.
    let parent = unsafe { libc::getppid() };
    let _ = std::thread::Builder::new()
        .name("pm-job-parent".into())
        .spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(250));
                // SAFETY: as above.
                if unsafe { libc::getppid() } != parent {
                    // The messages ended with it, which cancels the job: it
                    // takes its unfinished file away and goes by itself.
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    leave(0);
                }
            }
        });
}
/// Ends a job's process. Its renderer may still be drawing on a thread of its
/// own, and off the Mac the exit handlers take the graphics driver down under
/// it, which crashes: there they don't run.
fn leave(status: i32) -> ! {
    #[cfg(target_os = "macos")]
    std::process::exit(status);
    // SAFETY: a plain process call; every message was flushed as it was sent.
    #[cfg(not(target_os = "macos"))]
    unsafe {
        libc::_exit(status)
    }
}
/// Set for a job process started before its request ([`keep_ready`]).
const READY_ENV: &str = "PM_JOB_READY";
fn spawn_job(executable: &Path, ready: bool) -> std::io::Result<Child> {
    let mut command = Command::new(executable);
    if let Some(ledger) = export_ledger() {
        // The job records its temporaries there (PM-478).
        command.env(EXPORT_LEDGER_ENV, ledger);
    }
    if ready {
        command.env(READY_ENV, "1");
    }
    command
        .arg("--engine-job")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
}
/// A job process started ahead of the next look. A look (a still an agent
/// asks for) draws in milliseconds once its process has its GPU pipelines,
/// and making those took most of a second, every look. It takes one job, as
/// any other does, and reads nothing of the project or the fonts before it.
struct Ready {
    child: Option<Child>,
    executable: PathBuf,
    since: std::time::Instant,
}
impl Drop for Ready {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
static READY: Mutex<Option<Ready>> = Mutex::new(None);
/// How long one is kept without a look.
const READY_FOR: std::time::Duration = std::time::Duration::from_secs(90);
fn take_ready(executable: &Path) -> Option<Child> {
    let mut ready = READY.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    let waits =
        ready.executable == executable && matches!(ready.child.as_mut()?.try_wait(), Ok(None));
    waits.then(|| ready.child.take()).flatten()
}
/// Starts a job process for the next look, unless one waits already: called
/// as each look starts, since another often follows it.
pub fn keep_ready(executable: &Path) {
    let mut ready = READY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(waiting) = ready.as_mut().filter(|r| r.executable == executable) {
        waiting.since = std::time::Instant::now();
        return;
    }
    let Ok(child) = spawn_job(executable, true) else {
        return;
    };
    *ready = Some(Ready {
        child: Some(child),
        executable: executable.to_owned(),
        since: std::time::Instant::now(),
    });
    drop(ready);
    static WATCHED: AtomicBool = AtomicBool::new(false);
    if WATCHED.swap(true, Ordering::AcqRel) {
        return;
    }
    let watcher = std::thread::Builder::new().name("pm-job-ready".into());
    let _ = watcher.spawn(|| {
        loop {
            std::thread::sleep(READY_FOR / 6);
            let mut ready = READY.lock().unwrap_or_else(|e| e.into_inner());
            if ready.as_ref().is_none_or(|r| r.since.elapsed() > READY_FOR) {
                *ready = None;
                WATCHED.store(false, Ordering::Release);
                return;
            }
        }
    });
}
/// The variable an export job reads its ledger folder from.
pub const EXPORT_LEDGER_ENV: &str = "PM_EXPORT_LEDGER";
static EXPORT_LEDGER: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);
fn export_ledger() -> Option<std::path::PathBuf> {
    EXPORT_LEDGER.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
/// At launch, before any export: removes the export temporaries an earlier
/// session ended by force left, as its ledger in `dir` names them (and
/// nothing else), then records every new one there, in this process and in
/// each export job (PM-478). Returns what it removed.
pub fn adopt_export_ledger(dir: std::path::PathBuf) -> Vec<std::path::PathBuf> {
    let removed = pm_export::atomic::clean_ledger(&dir);
    pm_export::atomic::set_ledger(Some(dir.clone()));
    *EXPORT_LEDGER.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
    removed
}
/// Draws a frame of a tiny video, so the decoder, the pipelines and the
/// readback a look needs are made before it is asked for: 0.4 s of its 0.45.
/// No text: fonts wait for the request.
fn warm(renderer: &mut pm_render::Renderer) -> Result<()> {
    use pm_protocol::color::Precision;
    use pm_protocol::common::{Size, Ticks};
    renderer.prewarm(&pm_model::Document::new(None, 0));
    struct Clip(PathBuf);
    impl Drop for Clip {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let clip = Clip(std::env::temp_dir().join(format!("pm-warm-{}.mp4", std::process::id())));
    std::fs::write(&clip.0, include_bytes!("warm.mp4"))?;
    let size = Size::new(64, 64);
    let still = |v: f64| serde_json::json!({"v": v, "kf": [], "expr": null});
    let document = pm_model::Document::new(
        Some(pm_model::json::parse(&serde_json::json!({
            "id": "warm", "name": "warm", "w": 64, "h": 64, "fps": 30, "dur": 0.1, "bg": "#000000",
            "compId": "warm-root", "compName": "warm", "revision": 0, "comps": {},
            "layers": [{
                "id": "clip", "type": "video", "name": "clip", "from": 0, "dur": 0.1, "on": true,
                "p": {"position.x": still(32.), "position.y": still(32.), "scale.x": still(100.), "scale.y": still(100.), "opacity": still(100.)},
                "d": {"asset": "clip", "fit": "stretch", "w": 64, "h": 64, "trim": 0, "speed": 1}
            }],
            "assets": {"clip": {"id": "clip", "name": "clip", "kind": "video", "format": "mp4", "w": 64, "h": 64, "dur": 0.1, "fps": 30, "persisted": true}}
        }).to_string())?),
        0,
    );
    let mut media = pm_export::render::MediaPaths::default();
    media.insert("clip", clip.0.clone());
    let request = pm_render::RenderRequest {
        export: true,
        ..pm_render::RenderRequest::sized(size, Precision::Float16)
    };
    let drawn = pm_export::render::render_frame_reusing(
        renderer,
        &document,
        "warm-root",
        Ticks::new(0)?,
        &request,
        &media,
        &pm_export::render::Unrestricted,
        pm_export::render::pass_key(0, size),
        &AtomicBool::new(false),
    )?;
    ensure!(drawn.failures.is_empty(), "{:?}", drawn.failures);
    Ok(())
}
/// The app supplies the profile and downloader. The standalone engine
/// doesn't install codecs.
pub type PrepareEncoder =
    Box<dyn Fn(&AtomicBool, &dyn Fn(u64)) -> Result<(), pm_export::Error> + Send + Sync>;

pub fn run_child() -> Result<()> {
    run_child_with_encoder(None)
}

pub fn run_child_with_encoder(prepare: Option<PrepareEncoder>) -> Result<()> {
    let ended = child(prepare);
    #[cfg(not(target_os = "macos"))]
    leave(match ended {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Error: {e:?}");
            1
        }
    });
    #[cfg(target_os = "macos")]
    ended
}
fn child(_prepare: Option<PrepareEncoder>) -> Result<()> {
    end_with_parent();
    let _busy = crate::memory::busy();
    crate::preparing::watch(None);
    pm_studio3d_engine::allowed::ask_first();
    if let Some(ledger) = std::env::var_os(EXPORT_LEDGER_ENV) {
        pm_export::atomic::set_ledger(Some(ledger.into()));
    }
    // The renderer is made while the request is read. A process kept ready
    // has time to draw a first frame too ([`warm`]), and for CoreText's first
    // look at the installed fonts: only its cost is kept, the request's fonts
    // are looked at again below.
    let ready = std::env::var_os(READY_ENV).is_some();
    // One thread makes the renderer, draws with it and drops it: what wgpu
    // and the export keep per thread goes in the order it came.
    type Drawn = Result<(PathBuf, Vec<String>)>;
    type Draw = Box<dyn FnOnce(pm_render::Renderer) -> Drawn + Send>;
    let (draw, drawing) = std::sync::mpsc::channel::<Draw>();
    let worker = std::thread::spawn(move || -> Drawn {
        let mut renderer = job_renderer();
        if ready && let Ok(renderer) = &mut renderer {
            // It draws the same without, later.
            let _ = warm(renderer);
        }
        // Ended without one: there is no request to answer.
        let draw = drawing.recv()?;
        draw(renderer?)
    });
    if ready {
        pm_text::system_fonts::watch();
        let _ = pm_text::system_fonts::Inventory::current();
    }
    let mut lines = std::io::BufReader::new(std::io::stdin()).lines();
    let Some(first) = lines.next().transpose()? else {
        // Kept ready, and not needed.
        return Ok(());
    };
    let asked_at = std::time::Instant::now();
    let ParentMessage::Start(request) = serde_json::from_str(&first)? else {
        anyhow::bail!("the export request did not come first");
    };
    let mut request = *request;
    let cancel = Arc::new(AtomicBool::new(false));
    let finish = Arc::new(AtomicBool::new(false));
    let finishing = finish.clone();
    request.resources.validate()?;
    let (grant, permits) = std::sync::mpsc::channel();
    let queue_qos = Arc::new(AtomicU64::new(0));
    let received_qos = queue_qos.clone();
    let stopped = cancel.clone();
    let rasters = Arc::new(JobRasters {
        stop: cancel.clone(),
        ..JobRasters::default()
    });
    let replies = rasters.clone();
    let override_error = rasters.clone();
    // Why the parent's messages stopped making sense, if they did.
    let broken: Arc<Mutex<Option<String>>> = Arc::default();
    let unreadable = broken.clone();
    let face_replies: FaceReplies = Arc::default();
    let agreed = face_replies.clone();
    std::thread::spawn(move || {
        // A read error is the parent's end, as its EOF is.
        for line in lines.map_while(Result::ok) {
            let failure = match serde_json::from_str(&line) {
                Ok(ParentMessage::Grant { whole_frame }) => {
                    let _ = grant.send(whole_frame);
                    continue;
                }
                Ok(ParentMessage::Compat {
                    id,
                    answers,
                    deferred_us,
                }) => {
                    replies.deferred_us.fetch_add(deferred_us, Ordering::AcqRel);
                    match replies.reply(id, answers) {
                        Ok(()) => continue,
                        Err(e) => e,
                    }
                }
                Ok(ParentMessage::Faces { id, agree }) => match agreed.lock().unwrap().waiting.take() {
                    Some((asked, answer)) if asked == id => {
                        let _ = answer.send(agree);
                        continue;
                    }
                    _ => format!("an answer to a face check never asked ({id})"),
                },
                Ok(ParentMessage::QueueQos { foreground }) => {
                    received_qos.store(if foreground { 1 } else { 2 }, Ordering::Release);
                    continue;
                }
                Ok(ParentMessage::Cancel) => break,
                Ok(ParentMessage::Finish) => {
                    finishing.store(true, Ordering::Release);
                    continue;
                }
                Ok(ParentMessage::Start(_)) => "a second export request".to_owned(),
                Err(e) => e.to_string(),
            };
            *unreadable.lock().unwrap() = Some(failure);
            break;
        }
        stopped.store(true, Ordering::Release);
        // A stopped job ends now, not after waiting its answer out.
        agreed.lock().unwrap().end();
    });
    let emit = |s: JobStatus| -> Result<()> {
        send(
            &mut std::io::stdout().lock(),
            &ChildMessage::Status(Box::new(s)),
        )?;
        Ok(())
    };
    emit(status(&request.job, JobState::Running, 0., None, None))?;
    #[cfg(target_os = "linux")]
    if let Some(prepare) = _prepare {
        let job = request.job.clone();
        let cancelled = cancel.clone();
        let JobSpec::Export { settings, .. } = &request.spec;
        pm_export::movie::prepare_openh264(settings, move || {
            prepare(&cancelled, &|percent| {
                // No frames have been rendered yet. Keep the frame count
                // at zero while reporting download progress to the sheet.
                let mut update = status(&job, JobState::Running, 0., None, None);
                update.notes.push(format!("Downloading the H.264 encoder · {percent}%"));
                let _ = emit(update);
            })
        });
    }
    // This windowless host serves the broker below when an ask wakes it. A
    // registered wake admits requests; without it layout fails immediately
    // and can lose text glyphs.
    let (wake, woken) = std::sync::mpsc::sync_channel(1);
    // Before the registry looks: fonts the app activated for itself. Then
    // the fence stands: this process's fonts are the ones asked for (its
    // own registrations delivered, the list looked at once more), and
    // whatever the job draws is kept only while they still are.
    pm_text::system_fonts::watch();
    pm_text::system_fonts::pump();
    // Everything this process's registry answers, as it answers it.
    let resolved: Arc<Mutex<pm_text::answers::Answers>> = Arc::default();
    let check_faces = request.faces_of.is_some();
    let job_fonts = request.fonts.take().map(|asked| {
        asked.adopt()?;
        pm_text::system_fonts::pump();
        let fence = pm_text::system_fonts::Fence::new(&asked);
        asked.verify()?;
        Ok::<_, String>(Arc::new(JobFonts {
            fence,
            wake: wake.clone(),
            turns: Arc::default(),
            changed: AtomicBool::new(false),
            faces: check_faces.then(|| Faces {
                resolved: resolved.clone(),
                agreed: Mutex::default(),
                replies: face_replies.clone(),
                next: AtomicU64::new(1),
                differ: AtomicBool::new(false),
                uncompared: Mutex::default(),
                disputed: Mutex::default(),
            }),
        }))
    });
    let job_fonts = match job_fonts.transpose() {
        Ok(fonts) => fonts,
        Err(why) => {
            eprintln!("the job's fonts differ from the app's: {why}");
            emit(status(
                &request.job,
                JobState::Failed,
                0.,
                None,
                Some(FONTS_CHANGED.into()),
            ))?;
            return Ok(());
        }
    };
    let fenced = job_fonts.clone();
    let turns = job_fonts.as_ref().map(|fonts| fonts.turns.clone());
    // CoreText registry stays on main; rendering waits only on this serviced
    // broker, never on GPUI or a Node event loop.
    let mut font_service = pm_text::host::FontService::new().map_err(anyhow::Error::msg)?;
    let broker = pm_text::host::FontBroker::new();
    let asked = wake.clone();
    broker.set_wake(Arc::new(move || {
        let _ = asked.try_send(());
    }));
    broker.set_generation(font_service.generation());
    // Read from the files, checked against their hashes, before the first
    // frame: a job without them would draw another font.
    let project_fonts = request.project_fonts.take().map(|fonts| fonts.load());
    let asking = match project_fonts.transpose() {
        Ok(set) => set.flatten().map(|set| broker.holding(set)),
        Err(why) => {
            eprintln!("the project's fonts could not be used: {why}");
            emit(status(
                &request.job,
                JobState::Failed,
                0.,
                None,
                Some(PROJECT_FONTS_LOST.into()),
            ))?;
            return Ok(());
        }
    };
    let fonts = pm_render::text::host::RenderFonts::new(asking.unwrap_or_else(|| broker.clone()));
    let job_id = request.job.clone();
    // A failure names the text layers it is about.
    let document = request.document.clone();
    // Low disk: refuse to start, then watch the volume while frames land.
    let reserve = request.disk_reserve;
    if free_bytes(&request.destination)? < reserve {
        emit(status(
            &job_id,
            JobState::Failed,
            0.,
            None,
            Some(LOW_DISK.into()),
        ))?;
        return Ok(());
    }
    let low_disk = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    {
        let (low_disk, finished, cancel) = (low_disk.clone(), finished.clone(), cancel.clone());
        let destination = request.destination.clone();
        std::thread::spawn(move || {
            watch_disk(
                || free_bytes(&destination),
                reserve,
                std::time::Duration::from_millis(250),
                &finished,
                &low_disk,
                &cancel,
            )
        });
    }
    let worker_cancel = cancel.clone();
    let worker_finish = finish.clone();
    let done = Finished(finished.clone(), wake);
    let work: Draw = Box::new(move |mut renderer| {
        let _done = done;
        let cancel = worker_cancel;
        let finish = worker_finish;
        let mut gate = ChildGate::new(permits);
        gate.queue_qos = queue_qos;
        let fill = request.cache;
        let still_times = request.still_times;
        let JobSpec::Export {
            composition,
            settings,
            ..
        } = request.spec;
        use pm_protocol::validate::Validate;
        settings.validate().map_err(|e| anyhow::anyhow!("{e:?}"))?;
        ensure!(
            settings
                .delivery
                .compat
                .iter()
                .all(|s| *s == pm_protocol::snapshot::CompatSource::RasterOverride),
            "this export needs an extension's WebGL context, which the app does not host"
        );
        let overriding = !settings.delivery.compat.is_empty();
        let catalog = crate::MediaCatalog {
            originals: request.originals,
            proxies: request.proxies,
            ..Default::default()
        };
        let mut media = catalog.export_paths(settings.draft_from_proxies);
        media.originals.extend(request.copies_of);
        let mut doc = pm_model::Document::new(
            Some(pm_model::json::parse(&request.document)?),
            request.revision,
        );
        doc.set_saving_app_version(request.saving_app_version);
        // An output without audio doesn't need an offline audio clip.
        let offline = pm_export::render::offline_media_with_audio(
            &doc,
            composition.as_str(),
            &media,
            settings.audio,
        );
        // Going without offline clips never drops sound: a clip the export
        // would hear stops it by name, as the shipped app's exports did. It is
        // checked before the offline refusal so Export Without Them is never
        // offered for a retry that can't succeed.
        let tick = |t: pm_protocol::common::Ticks| {
            t.get() as f64 / pm_protocol::common::TICKS_PER_SECOND as f64
        };
        if !request.preview && settings.audio && !settings.format.is_image() {
            let range = (tick(settings.range.start), tick(settings.range.end));
            if let Some(clip) =
                pm_export::render::offline_audible_media(&doc, composition.as_str(), &media, range)
                    .first()
            {
                anyhow::bail!(
                    "Audio media is missing for “{}”. Relink or import it again before exporting.",
                    clip.name
                );
            }
        }
        // A preview (an agent's still) draws offline media as the Media
        // Offline card instead.
        if !offline.is_empty() && !request.without_offline && !request.preview {
            return Err(OfflineRefusal(offline).into());
        }
        // Going without them is said with the file.
        let left_out = (!offline.is_empty() && !request.preview).then(|| left_out_note(&offline));
        if cancel.load(Ordering::Acquire) {
            anyhow::bail!("cancelled");
        }
        let starting = std::time::Instant::now();
        // The app's translated shaders. `PM_JOB_SHADER_CACHE=0` leaves the
        // folder unused (to measure what it saves; never set otherwise).
        let shaders = request
            .shader_cache
            .clone()
            .filter(|_| std::env::var("PM_JOB_SHADER_CACHE").as_deref() != Ok("0"));
        renderer.set_program_cache_dir(shaders.clone());
        // What the driver compiles for it, for the next one.
        #[cfg(not(target_os = "macos"))]
        let _kept = shaders
            .as_deref()
            .and_then(|dir| crate::pipelines::Kept::open_for_job(renderer.device(), dir));
        // Previews isolate failing layers, as the viewer: the card draws.
        // So does any look at 3D on a card that draws none.
        #[cfg(not(target_os = "macos"))]
        let isolates = request.preview
            || request.look
                && pm_studio3d_engine::allowed::card(renderer.device()).is_err()
                && crate::draws_studio(&doc, composition.as_str());
        #[cfg(target_os = "macos")]
        let isolates = request.preview;
        renderer.set_isolate_layers(isolates);
        if overriding {
            renderer.set_compat_rasters(Some(rasters.clone()));
        }
        // An export never ships silently without an effect the project uses.
        let failures = renderer
            .set_document_effects(&doc, &request.resources.definitions)
            .map_err(anyhow::Error::msg)?;
        // What a job's start cost (diagnostics only).
        job_diagnostic(serde_json::json!({
            "job_start": if fill.is_some() { "fill" } else { "export" },
            "asked_ms": (starting - asked_at).as_secs_f64() * 1e3,
            "effects_ms": starting.elapsed().as_secs_f64() * 1e3,
            "shader_cache": shaders.is_some(),
            "definitions": request.resources.definitions.len(),
        }));
        // What a look at the project leaves out, said with it.
        let mut undrawn = Vec::new();
        // Only what this export draws: enabled effects in its composition.
        let uninstalled = renderer.missing_effects_in(&doc, composition.as_str());
        if request.bypass_missing_effects {
            renderer.set_bypass_missing_effects(true);
            undrawn.extend(uninstalled.iter().map(|missing| {
                let why = match &missing.revision {
                    Some(revision) => {
                        format!("version {revision} was saved by a newer Powermove")
                    }
                    None => "it isn't installed".to_owned(),
                };
                format!("the effect {}: {why}", missing.effect)
            }));
        } else if let Some(missing) = uninstalled.first() {
            let uses = match missing.layers {
                1 => "1 layer uses it".to_owned(),
                n => format!("{n} layers use it"),
            };
            let others = match uninstalled.len() - 1 {
                0 => String::new(),
                n => format!("; {n} more effects are missing too"),
            };
            match &missing.revision {
                Some(revision) => anyhow::bail!(
                    "{} version {revision} was saved by a newer Powermove ({uses}{others}). Export it there, or turn the effect off, then export again.",
                    missing.effect
                ),
                // The app waits for extensions before it starts a delivery;
                // one sent early is never told an effect is missing.
                None if request.resources.pending => anyhow::bail!(
                    "{} is still loading ({uses}{others}). Try again once the project's extensions have loaded.",
                    missing.effect
                ),
                None => match request.resources.unavailable_owner(&missing.effect) {
                    Some(owner) => anyhow::bail!(
                        "{} {}, so {} can't be drawn ({uses}{others}). Check it in Settings ▸ Extensions, or turn the effect off, then export again.",
                        owner.name,
                        owner.why,
                        missing.effect
                    ),
                    None => {
                        let provider = match crate::resources::named_extension(&missing.effect) {
                            Some(id) => format!("the extension “{id}” that provides it"),
                            None => "the extension that provides it".to_owned(),
                        };
                        anyhow::bail!(
                            "{} isn't installed ({uses}{others}). Install {provider}, or turn the effect off, then export again.",
                            missing.effect
                        )
                    }
                },
            }
        }
        // A viewer still already isolates failing layers below. Definition
        // validation must not reject the whole project before that isolation
        // can draw its healthy layers. Deliveries continue to refuse it.
        if !request.preview
            && let Some(failure) = failures.iter().find(|failure| {
                matches!(&failure.scope, pm_protocol::error::ErrorScope::Definition { definition }
                    if request.document.contains(&format!("\"{}\"", definition.as_str())))
            })
        {
            anyhow::bail!("{}", failure.message);
        }
        #[cfg(feature = "kernel")]
        let is_video_sequence =
            !request.preview && still_times.is_none() && crate::studio::is_sequence(&settings);
        #[cfg(feature = "kernel")]
        // A cache is filled in whatever order its frames are missing.
        let frames = (is_video_sequence && fill.is_none())
            .then(|| crate::studio::frames(&settings))
            .flatten();
        #[cfg(feature = "kernel")]
        crate::studio::attach_frames(
            &mut renderer,Arc::new(doc.clone()),&media,composition.as_str(),
            request.studio_quality,request.studio_render_scale.unwrap_or(1.),Some((&fonts).into()),
            is_video_sequence,frames,
        ).map_err(anyhow::Error::msg)?;
        fonts.sync(&mut renderer, &mut None);
        if let Some(fill) = fill {
            let job = request.job.clone();
            return fill_cache(
                &mut renderer,
                Arc::new(doc),
                composition.as_str(),
                media,
                &fill,
                &gate,
                &cancel,
                &mut |fraction| {
                    let _ = emit(status(&job, JobState::Running, fraction, None, None));
                },
                &mut |frame| {
                    let _ = send(&mut std::io::stdout().lock(), &ChildMessage::Frame(frame));
                },
                job_fonts.as_deref(),
                &rasters.deferred_us,
                // Stored frames are exported ones: the export's request.
                &pm_export::render::frame_request(
                    &settings,
                    pm_export::settings::AlphaOutput::None,
                    None,
                ),
            )
            .map(|path| (path, vec![]));
        }
        if still_times.is_some() || isolates {
            let job = pm_export::render::ExportJob {
                document: Arc::new(doc),
                composition: composition.as_str().to_owned(),
                settings,
                media: Arc::new(media),
                destination: request.destination,
                overwrite: if request.replace {
                    pm_export::settings::Overwrite::Replace
                } else {
                    pm_export::settings::Overwrite::Fail
                },
                mode: Some(0o600),
                seed: 1,
            };
            let plan = pm_export::render::plan_export_for(&job, &renderer)?;
            let pass = pm_export::render::pass_key(2, job.settings.size);
            let still_times = still_times.unwrap_or_else(|| {
                (0..plan.spec.frames).map(|n| plan.timeline.tick(n).get()).collect()
            });
            let total = still_times.len().max(1);
            // Drawn first and written after, so a job told to finish early
            // writes the frames it drew as a shorter sequence.
            let mut drawn = Vec::with_capacity(still_times.len());
            for (idx, ticks) in still_times.into_iter().enumerate() {
                if cancel.load(Ordering::Acquire) {
                    anyhow::bail!("cancelled");
                }
                if idx > 0 && finish.load(Ordering::Acquire) {
                    break;
                }
                let time = pm_protocol::common::Ticks::new(ticks)?;
                let read = pm_export::render::render_frame_reusing(
                    &mut renderer,
                    &plan.document,
                    &job.composition,
                    time,
                    &plan.request,
                    &job.media,
                    &gate,
                    pass,
                    &cancel,
                )
                .map_err(missing_frame)?;
                for failure in &read.failures {
                    let what = format!(
                        "layer {} in {}: {}",
                        failure.layer, failure.composition, failure.message
                    );
                    ensure!(isolates, "{what}");
                    if !undrawn.contains(&what) {
                        undrawn.push(what);
                    }
                }
                drawn.push(read);
                job_diagnostic(serde_json::json!({
                    "still": idx,
                    "asked_ms": asked_at.elapsed().as_secs_f64() * 1e3,
                }));
                let _ = emit(status(
                    &request.job,
                    JobState::Running,
                    (idx + 1) as f64 / total as f64,
                    None,
                    None,
                ));
            }
            let mut spec = plan.spec.clone();
            spec.frames = drawn.len() as u64;
            let sink = FencedSink {
                inner: pm_export::OutputSink::new(&spec).map_err(|e| anyhow::anyhow!("{e}"))?,
                fonts: job_fonts.clone(),
            };
            let mut pipeline =
                pm_export::Pipeline::new(spec, sink).map_err(|e| anyhow::anyhow!("{e}"))?;
            for read in &drawn {
                let working = pm_export::WorkingFrame {
                    width: read.width,
                    height: read.height,
                    rgba: &read.rgba,
                };
                pipeline
                    .push_frame(&working)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
            }
            let delivered = pipeline
                .finish_with_cancel(&cancel)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let notes = left_out
                .into_iter()
                .chain(undrawn)
                .chain(delivered.report.notes)
                .collect();
            return Ok((delivered.path, notes));
        }
        let job = pm_export::render::ExportJob {
            document: Arc::new(doc),
            composition: composition.as_str().to_owned(),
            settings,
            media: Arc::new(media),
            destination: request.destination,
            overwrite: if request.replace {
                pm_export::settings::Overwrite::Replace
            } else {
                pm_export::settings::Overwrite::Fail
            },
            mode: Some(0o600),
            seed: 1,
        };
        let delivered = pm_export::render::with_encoder_retry(&cancel, |pacing| {
            if pacing == pm_export::render::EncoderPacing::Backpressure {
                let _ = emit(status(&request.job, JobState::Running, 0., None, None));
            }
            let plan = pm_export::render::plan_export_for(&job, &renderer)?;
            let sink = FencedSink {
                inner: pm_export::render::sink_for_with_pacing(&plan, pacing)?,
                fonts: job_fonts.clone(),
            };
            pm_export::render::run_export_into(
                &mut renderer,
                &job,
                plan,
                sink,
                &gate,
                &cancel,
                &mut |p| {
                    let _ = emit(JobStatus {
                        checking: p
                            .checked
                            .map(|c| (c as f64 / p.frames.max(1) as f64).min(1.0)),
                        // Only when a new one was made (at most every 250 ms):
                        // the parent keeps the last one between them.
                        preview: p
                            .preview
                            .as_ref()
                            .map(|frame| pm_protocol::priority::JobPreview {
                                frame: u32::try_from(frame.frame).unwrap_or(u32::MAX),
                                width: frame.width,
                                height: frame.height,
                                jpeg: pm_protocol::common::Bytes(frame.jpeg.clone()),
                            }),
                        ..status(&request.job, JobState::Running, p.fraction(), None, None)
                    });
                },
            )
        })
        .map_err(missing_frame)?;
        // What the person is told with the file: sound over full scale,
        // then what the file check noted.
        let report = delivered.report;
        let notes = left_out
            .into_iter()
            .chain(undrawn)
            .chain(report.mix.and_then(|mix| mix.warning()))
            .chain(report.notes)
            .collect();
        Ok((delivered.path, notes))
    });
    // A drawing thread that is gone drops the work, which ends the wait.
    let _ = draw.send(work);
    let mut preparing = false;
    while !finished.load(Ordering::Acquire) {
        // A turn at least every 50 ms: CoreText posts its font change
        // notification on this thread's run loop, which nothing else runs.
        if woken.recv_timeout(std::time::Duration::from_millis(50))
            == Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        {
            break;
        }
        if preparing != crate::preparing::is_long() {
            preparing = !preparing;
            let told = ChildMessage::Preparing { now: preparing };
            let _ = send(&mut std::io::stdout().lock(), &told);
        }
        pm_text::system_fonts::pump();
        if let Some(turns) = &turns {
            turns.fetch_add(1, Ordering::AcqRel);
        }
        pm_text::host::serve(
            &mut Recorded {
                inner: &mut font_service,
                answers: &resolved,
            },
            broker.take_asks(),
        );
    }
    let result = worker
        .join()
        .unwrap_or_else(|panic| match crate::settle::panic_message(&*panic) {
            why if why == crate::settle::RAN_OUT => Err(anyhow::anyhow!(why)),
            _ => Err(anyhow::anyhow!("export worker panicked")),
        });
    match result {
        // The worker's output was dropped unpublished: its temporary is gone.
        Err(_) if low_disk.load(Ordering::Acquire) => emit(status(
            &job_id,
            JobState::Failed,
            0.,
            None,
            Some(LOW_DISK.into()),
        ))?,
        Ok((path, notes)) => emit(JobStatus {
            notes,
            ..status(
                &job_id,
                JobState::Done,
                1.,
                Some(path.to_string_lossy().into()),
                None,
            )
        })?,
        Err(_) if let Some(error) = broken.lock().unwrap().take() => emit(status(
            &job_id,
            JobState::Failed,
            0.,
            None,
            Some(format!("The export engine got an invalid message: {error}")),
        ))?,
        Err(_) if cancel.load(Ordering::Acquire) => {
            emit(status(&job_id, JobState::Cancelled, 0., None, None))?
        }
        // Its output was dropped unpublished, as for any failure.
        Err(_)
            if fenced
                .as_ref()
                .is_some_and(|fonts| fonts.changed.load(Ordering::Acquire)) =>
        {
            let differ = fenced.as_ref().and_then(|fonts| fonts.faces.as_ref());
            let uncompared = differ.and_then(|faces| faces.uncompared.lock().unwrap().clone());
            let why = match differ.filter(|faces| faces.differ.load(Ordering::Acquire)) {
                Some(faces) => faces_differ_message(
                    faces.disputed.lock().unwrap().as_ref(),
                    &faces.resolved.lock().unwrap(),
                    &document,
                ),
                None => match uncompared {
                    Some(why) => fonts_uncompared_message(&why),
                    None => FONTS_CHANGED.into(),
                },
            };
            emit(status(&job_id, JobState::Failed, 0., None, Some(why)))?
        }
        Err(ref e) if let Some(refusal) = e.downcast_ref::<OfflineRefusal>() => emit(JobStatus {
            error: Some(refusal.error(&job_id)),
            ..status(&job_id, JobState::Failed, 0., None, None)
        })?,
        Err(e) => {
            // A layer an extension draws failed the frame: say why.
            let message = match override_error.error.lock().unwrap().take() {
                Some(error) => format!("An extension could not draw a layer: {error}"),
                None => e.to_string(),
            };
            emit(status(&job_id, JobState::Failed, 0., None, Some(message)))?
        }
    }
    Ok(())
}

/// A job's fonts held to the ones it was asked to draw with
/// ([`pm_text::system_fonts::Fence`]), asked from the job's worker thread.
/// CoreText's change notifications arrive on the main thread, which is
/// asked to deliver what is pending before the fence is looked at.
struct JobFonts {
    fence: pm_text::system_fonts::Fence,
    wake: std::sync::mpsc::SyncSender<()>,
    /// The main thread's turns of its run loop so far.
    turns: Arc<AtomicU64>,
    /// The fence did not hold: why the job failed.
    changed: AtomicBool,
    /// The faces its registry answered, compared with the app's.
    faces: Option<Faces>,
}
/// Where the child waits for the app's [`ParentMessage::Faces`].
type FaceReplies = Arc<Mutex<FaceReply>>;
type FaceAnswer = std::result::Result<(), Dispute>;
#[derive(Default)]
struct FaceReply {
    waiting: Option<(u64, std::sync::mpsc::SyncSender<FaceAnswer>)>,
    /// Nobody reads the app's messages any more (the job was stopped, or
    /// the app is gone): no answer can come.
    over: bool,
}
impl FaceReply {
    /// Where the answer to question `id` arrives; at once disconnected when
    /// none can.
    fn wait_for(&mut self, id: u64) -> std::sync::mpsc::Receiver<FaceAnswer> {
        let (answer, answered) = std::sync::mpsc::sync_channel(1);
        self.waiting = (!self.over).then_some((id, answer));
        answered
    }
    /// Lets go of whoever waits, and of whoever would ask next.
    fn end(&mut self) {
        self.over = true;
        self.waiting = None;
    }
}
/// A job's registry answers and the part of them the app agreed with.
///
/// An interim proof: the job still resolves fonts with a registry of its
/// own, and the app checks every answer (family, style, fallback, last
/// resort, variable source, advances) against its registry before the job
/// keeps a frame. What it leaves: the job's text is laid out with the
/// job's answers, so a difference costs the job (it fails, keeps nothing)
/// instead of being impossible; the app must still be of the fonts the job
/// was asked with (a job whose app changed fonts since keeps nothing); and
/// the sealed system fonts the fence lets through unlisted are compared by
/// name and face, not by bytes. The complete fix sends the app's answers
/// and font bytes to the job, which replays them (`ReplayResolver`, as the
/// viewer's renderers do) and never resolves a font itself.
struct Faces {
    resolved: Arc<Mutex<pm_text::answers::Answers>>,
    agreed: Mutex<pm_text::answers::Answers>,
    replies: FaceReplies,
    next: AtomicU64,
    /// The app's registry answered something else.
    differ: AtomicBool,
    /// The job's question it answered otherwise.
    disputed: Mutex<Option<pm_text::answers::Query>>,
    /// Why the app could not compare at all (its font service did not
    /// answer): what the failure says, never that the fonts changed.
    uncompared: Mutex<Option<String>>,
}
impl Faces {
    /// Whether the app's registry answers everything this job's answered
    /// so far with the same faces: what it answered since the last look is
    /// sent to the app, and waited for.
    fn agree(&self) -> std::result::Result<(), String> {
        let mut agreed = self.agreed.lock().unwrap();
        let ask = {
            let resolved = self.resolved.lock().unwrap();
            let new: Vec<pm_text::answers::Answer> = resolved
                .answers
                .iter()
                .filter(|a| !agreed.answers.contains(a))
                .cloned()
                .collect();
            if new.is_empty() {
                return Ok(());
            }
            pm_text::answers::Answers {
                faces: resolved.faces.clone(),
                answers: with_resolving(new, &agreed.answers),
            }
        };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let answered = self.replies.lock().unwrap().wait_for(id);
        let message = ChildMessage::Faces {
            id,
            answers: ask.clone(),
        };
        let asked = std::time::Instant::now();
        send(&mut std::io::stdout().lock(), &message).map_err(|e| e.to_string())?;
        // Longer than the app waits for its own font service to take the
        // question up (`pm_text::host::ASK_TIMEOUT`): its answer, or why not.
        let answer = answered.recv_timeout(pm_text::host::ASK_TIMEOUT * 2);
        job_diagnostic(serde_json::json!({
            "faces_compared": ask.answers.len(),
            "faces": ask.faces.len(),
            "ms": asked.elapsed().as_secs_f64() * 1e3,
            "agreed": matches!(answer, Ok(Ok(()))),
        }));
        match answer {
            Ok(Ok(())) => {
                agreed.merge(&ask);
                Ok(())
            }
            Ok(Err(Dispute::Differ(why, query))) => {
                self.differ.store(true, Ordering::Release);
                *self.disputed.lock().unwrap() = query;
                Err(why)
            }
            Ok(Err(Dispute::Moved(why))) => {
                *self.uncompared.lock().unwrap() = Some(why.clone());
                Err(why)
            }
            // Said as the fonts on this Mac changing (`FONTS_CHANGED`).
            Ok(Err(Dispute::Changed)) => {
                Err("the app's fonts changed since the job was asked".into())
            }
            Err(_) => {
                let why = "the app did not answer the export's font check".to_owned();
                *self.uncompared.lock().unwrap() = Some(why.clone());
                Err(why)
            }
        }
    }
}
/// [`FACES_DIFFER`], naming the font, the character and the text layers of
/// `document` (canonical JSON) it is in: what a person can change or install.
pub(crate) fn faces_differ_message(
    query: Option<&pm_text::answers::Query>,
    answers: &pm_text::answers::Answers,
    document: &str,
) -> String {
    use pm_text::answers::Query;
    let Some(query) = query else {
        return FACES_DIFFER.into();
    };
    // A face by the family the job asked for it by, else its own name.
    let family_of = |id: pm_text::font::FaceId| {
        answers
            .answers
            .iter()
            .find_map(|a| match &a.query {
                Query::Family { name, .. } if a.face == Some(id) => Some(name.clone()),
                _ => None,
            })
            .or_else(|| face_name(answers, id).map(|f| f.5))
    };
    let (font, ch) = match query {
        Query::Family { name, .. } | Query::Variable { family: name } => (Some(name.clone()), None),
        Query::Fallback { primary, ch, .. } => (family_of(*primary), char::from_u32(*ch)),
        Query::EmAdvance { face, .. } | Query::SbixMetric { face, .. } => (family_of(*face), None),
        Query::Standard { .. } | Query::LastResort { .. } => (None, None),
    };
    let layers = serde_json::from_str::<serde_json::Value>(document)
        .map(|doc| text_layers_with(&doc, font.as_deref(), ch))
        .unwrap_or_default();
    let mut what = match (ch, &font) {
        (Some(c), Some(f)) => format!("\u{201c}{c}\u{201d} in {f}"),
        (Some(c), None) => format!("\u{201c}{c}\u{201d}"),
        (None, Some(f)) => f.clone(),
        (None, None) => "the default font".into(),
    };
    match layers.as_slice() {
        [] => {}
        [one] => what += &format!(" (layer \u{201c}{one}\u{201d})"),
        [first, rest @ ..] => {
            what += &format!(" (layer \u{201c}{first}\u{201d} and {} more)", rest.len())
        }
    }
    format!("{}: {what}.", FACES_DIFFER.trim_end_matches('.'))
}
/// The names of the text layers in `doc` set in `font` (when known) whose
/// text has `ch` (when asked), in document order.
fn text_layers_with(doc: &serde_json::Value, font: Option<&str>, ch: Option<char>) -> Vec<String> {
    fn text_of(v: Option<&serde_json::Value>) -> String {
        match v {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(serde_json::Value::Object(o)) => text_of(o.get("v")),
            _ => String::new(),
        }
    }
    fn walk(v: &serde_json::Value, font: Option<&str>, ch: Option<char>, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(o) => {
                if o.get("type").and_then(|t| t.as_str()) == Some("text")
                    && let Some(d) = o.get("d")
                {
                    let in_font = font.is_none_or(|f| text_of(d.get("font")) == f);
                    let has = ch.is_none_or(|c| text_of(d.get("text")).contains(c));
                    // A character's own layer even if its font is another
                    // (the fallback came after the family's face).
                    let named = o.get("name").and_then(|n| n.as_str()).unwrap_or("Text");
                    if has && (in_font || ch.is_some()) && !out.iter().any(|n| n == named) {
                        out.push(named.to_owned());
                    }
                }
                o.values().for_each(|v| walk(v, font, ch, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, font, ch, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(doc, font, ch, &mut out);
    out
}
/// The face a question is asked about (a fallback after it, its advance).
fn asked_about(query: &pm_text::answers::Query) -> Option<pm_text::font::FaceId> {
    use pm_text::answers::Query;
    match query {
        Query::Fallback { primary, .. } => Some(*primary),
        Query::EmAdvance { face, .. } | Query::SbixMetric { face, .. } => Some(*face),
        _ => None,
    }
}
/// `new` answers with the already agreed ones that resolved the faces they
/// are asked about, and theirs in turn: the app matches a question about a
/// face only after it matched that face, and a comparison starts afresh
/// (a fallback after a face resolved in an earlier frame's comparison was
/// "a face the app never resolved").
fn with_resolving(
    mut new: Vec<pm_text::answers::Answer>,
    agreed: &[pm_text::answers::Answer],
) -> Vec<pm_text::answers::Answer> {
    let mut i = 0;
    while i < new.len() {
        if let Some(face) = asked_about(&new[i].query)
            && !new
                .iter()
                .any(|a| a.face == Some(face) && asked_about(&a.query) != Some(face))
            && let Some(resolving) = agreed.iter().find(|a| a.face == Some(face))
        {
            new.push(resolving.clone());
        }
        i += 1;
    }
    new
}
/// A registry whose answers are kept as it gives them.
struct Recorded<'a, S> {
    inner: &'a mut S,
    answers: &'a Mutex<pm_text::answers::Answers>,
}
impl<S: pm_text::host::FontSource> pm_text::host::FontSource for Recorded<'_, S> {
    fn generation(&self) -> u64 {
        self.inner.generation()
    }
    fn answer(
        &mut self,
        queries: &[pm_text::answers::Query],
    ) -> std::result::Result<pm_text::answers::Answers, String> {
        let answers = self.inner.answer(queries)?;
        self.answers.lock().unwrap().merge(&answers);
        Ok(answers)
    }
    fn use_fonts(&mut self, project: Option<&Arc<pm_text::project_fonts::FontSet>>) {
        self.inner.use_fonts(project);
    }
    fn blob(&self, key: &str) -> Option<pm_text::font::FontBytes> {
        self.inner.blob(key)
    }
    fn origin(&self, key: &str) -> pm_text::host::FontOrigin {
        self.inner.origin(key)
    }
}
/// A face as two registries can both name it: its file (the registry's
/// blob key) and face index, variation coordinates (bits), synthesized
/// bold and italic, PostScript name.
type FaceName = (String, u32, Vec<(u32, u32)>, bool, bool, String);
fn face_name(answers: &pm_text::answers::Answers, id: pm_text::font::FaceId) -> Option<FaceName> {
    let f = answers.faces.iter().find(|f| f.id == id)?;
    Some((
        f.blob.clone(),
        f.index,
        f.coords
            .iter()
            .map(|(tag, v)| (*tag, v.to_bits()))
            .collect(),
        f.synthetic_bold,
        f.synthetic_italic,
        f.postscript_name.clone(),
    ))
}
/// A question about the child's face asked about the app's face that
/// matched it; `None` while that face is not matched yet.
fn in_app_terms(
    query: &pm_text::answers::Query,
    ours: &std::collections::HashMap<pm_text::font::FaceId, pm_text::font::FaceId>,
) -> Option<pm_text::answers::Query> {
    use pm_text::answers::Query;
    let mapped = |id| ours.get(&id).copied();
    Some(match query.clone() {
        Query::Fallback {
            weight,
            italic,
            size,
            ch,
            primary,
            emoji,
        } => Query::Fallback {
            weight,
            italic,
            size,
            ch,
            primary: mapped(primary)?,
            emoji,
        },
        Query::EmAdvance { face, size } => Query::EmAdvance {
            face: mapped(face)?,
            size,
        },
        Query::SbixMetric { face, glyph, size } => Query::SbixMetric {
            face: mapped(face)?,
            glyph,
            size,
        },
        other => other,
    })
}
/// The app's verdict on a job's registry answers: compared with its own
/// registry's while that is still of `faces_of`, the generation the job's
/// fonts were taken at (before and after the comparison).
fn faces_agree(
    child: &pm_text::answers::Answers,
    broker: Option<&pm_text::host::FontBroker>,
    faces_of: Option<u64>,
) -> std::result::Result<(), Dispute> {
    let broker = broker
        .ok_or_else(|| Dispute::Moved("the app has no font registry to compare with".into()))?;
    let moved = || (Some(broker.generation()) != faces_of).then_some(Dispute::Changed);
    if let Some(moved) = moved() {
        return Err(moved);
    }
    let same = same_faces(child, broker);
    if let Some(moved) = moved() {
        return Err(moved);
    }
    same
}
/// Whether `broker`'s registry (the app's) answers `child`'s questions with
/// the same faces ([`FaceName`]) and the same advances and emoji metrics.
/// Questions about a face (a fallback after it, its advance) are asked
/// about the app's face that matched it. `Err`: the first difference.
///
/// This proves the answers the job's text was laid out with, not the
/// bytes it drew with: the files are the fence's
/// (`pm_text::system_fonts::Fence`).
fn same_faces(
    child: &pm_text::answers::Answers,
    broker: &pm_text::host::FontBroker,
) -> std::result::Result<(), Dispute> {
    use pm_text::answers::Answer;
    let mut ours = std::collections::HashMap::new();
    let mut left: Vec<&Answer> = child.answers.iter().collect();
    while !left.is_empty() {
        let (asked, later): (Vec<_>, Vec<_>) = left
            .into_iter()
            .map(|answer| (answer, in_app_terms(&answer.query, &ours)))
            .partition(|(_, query)| query.is_some());
        if asked.is_empty() {
            return Err(Dispute::Differ(
                format!(
                    "the job asked about a face the app never resolved: {:?}",
                    later[0].0.query
                ),
                Some(later[0].0.query.clone()),
            ));
        }
        let queries = asked.iter().filter_map(|(_, q)| q.clone()).collect();
        let reply = broker
            .ask(queries, Vec::new(), pm_text::host::ASK_TIMEOUT)
            .map_err(|why| Dispute::Moved(format!("the app's registry did not answer: {why}")))?;
        for (theirs, query) in &asked {
            let query = query.as_ref().expect("partitioned");
            let Some(mine) = reply.answers.answers.iter().find(|a| a.query == *query) else {
                return Err(Dispute::Moved(format!("the app did not answer {query:?}")));
            };
            let same_face = match (theirs.face, mine.face) {
                (Some(t), Some(m)) => {
                    let name = face_name(child, t);
                    let same = name.is_some() && name == face_name(&reply.answers, m);
                    if same {
                        ours.insert(t, m);
                    }
                    same
                }
                (None, None) => true,
                _ => false,
            };
            let same = same_face
                && theirs.advance.map(f32::to_bits) == mine.advance.map(f32::to_bits)
                && theirs.rect.map(|r| r.map(f64::to_bits))
                    == mine.rect.map(|r| r.map(f64::to_bits));
            if !same {
                let named = |answers, id: Option<pm_text::font::FaceId>| {
                    id.and_then(|id| face_name(answers, id))
                        .map(|f| format!("{} (face {} of {})", f.5, f.1, f.0))
                        .unwrap_or_else(|| "nothing".into())
                };
                return Err(Dispute::Differ(
                    format!(
                        "{:?}: the job's font registry answered {}, the app's {}",
                        theirs.query,
                        named(child, theirs.face),
                        named(&reply.answers, mine.face),
                    ),
                    Some(theirs.query.clone()),
                ));
            }
        }
        left = later.into_iter().map(|(answer, _)| answer).collect();
    }
    Ok(())
}
impl JobFonts {
    /// Whether what was drawn until now was drawn with the fonts asked
    /// for: after each rendered unit, before it is kept (a frame stored in
    /// the render cache, a frame handed to an export's sink, the export
    /// published). One look per font file the job has read, however many
    /// are installed.
    fn hold(&self) -> Result<(), String> {
        // Two turns: the second began after this was asked.
        let turn = self.turns.load(Ordering::Acquire) + 2;
        let asked = std::time::Instant::now();
        while self.turns.load(Ordering::Acquire) < turn {
            let _ = self.wake.try_send(());
            if asked.elapsed() > FONT_TURN_WAIT {
                self.changed.store(true, Ordering::Release);
                return Err(format!(
                    "the export's font thread did not come round in {} s",
                    FONT_TURN_WAIT.as_secs()
                ));
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        self.fence.hold().inspect_err(|why| {
            eprintln!("the job's fonts changed while it rendered: {why}");
            self.changed.store(true, Ordering::Release);
        })?;
        // The same files, and the same faces of them as the app's.
        match &self.faces {
            Some(faces) => faces.agree().inspect_err(|why| {
                eprintln!("the job's faces are not the app's, or cannot be compared: {why}");
                self.changed.store(true, Ordering::Release);
            }),
            None => Ok(()),
        }
    }
}

/// An export's sink behind the job's font fence: a frame reaches the
/// encoder, and the output is published, only while the fonts are the ones
/// the export was asked to draw with. (A frame arrives here after its
/// render; a change during the render of the frames after it is met at
/// theirs, and at the end.)
struct FencedSink<S> {
    inner: S,
    fonts: Option<Arc<JobFonts>>,
}
impl<S> FencedSink<S> {
    fn hold(&self) -> std::result::Result<(), pm_export::Error> {
        match self.fonts.as_ref().map(|fonts| fonts.hold()) {
            Some(Err(_)) => Err(pm_export::Error::InvalidFrame(FONTS_CHANGED.into())),
            _ => Ok(()),
        }
    }
}
impl<S: pm_export::Sink> pm_export::Sink for FencedSink<S> {
    type Output = S::Output;
    fn video(
        &mut self,
        index: u64,
        input: &pm_export::EncoderInput,
    ) -> std::result::Result<(), pm_export::Error> {
        self.hold()?;
        self.inner.video(index, input)
    }
    fn video_owned(
        &mut self,
        index: u64,
        input: pm_export::EncoderInput,
    ) -> std::result::Result<(), pm_export::Error> {
        self.hold()?;
        self.inner.video_owned(index, input)
    }
    #[cfg(target_os = "linux")]
    fn compact_readback(&self) -> bool {
        self.inner.compact_readback()
    }
    #[cfg(target_os = "macos")]
    fn pixel_buffer_pool(&self) -> Option<pm_export::mac::pixbuf::PoolHandle> {
        self.inner.pixel_buffer_pool()
    }
    #[cfg(target_os = "macos")]
    fn video_pixel_buffer(
        &mut self,
        index: u64,
        buffer: pm_export::mac::pixbuf::PixelBuffer,
        light: Option<pm_export::convert::FrameLight>,
    ) -> std::result::Result<(), pm_export::Error> {
        self.hold()?;
        self.inner.video_pixel_buffer(index, buffer, light)
    }
    fn audio(&mut self, interleaved: &[f32]) -> std::result::Result<(), pm_export::Error> {
        self.inner.audio(interleaved)
    }
    fn idle(&mut self) -> std::result::Result<(), pm_export::Error> {
        self.inner.idle()
    }
    fn count_checked(&mut self, checked: Arc<std::sync::atomic::AtomicU64>) {
        self.inner.count_checked(checked);
    }
    fn with_mix(output: S::Output, mix: Option<pm_export::verify::MixLevels>) -> S::Output {
        S::with_mix(output, mix)
    }
    fn finish(self) -> std::result::Result<Self::Output, pm_export::Error> {
        self.hold()?;
        self.inner.finish()
    }
    fn finish_with_cancel(
        self,
        cancel: &AtomicBool,
    ) -> std::result::Result<Self::Output, pm_export::Error> {
        self.hold()?;
        self.inner.finish_with_cancel(cancel)
    }
}

/// Set when the export worker ends, however it ends: the disk watch stops,
/// and the font service's thread wakes to see it.
struct Finished(Arc<AtomicBool>, std::sync::mpsc::SyncSender<()>);
impl Drop for Finished {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
        let _ = self.1.try_send(());
    }
}
/// An export's raster override layers, asked of the parent (which asks the
/// window's extensions) as the frame reaches each one; the frame waits (an
/// export has no per-frame deadline). A need with no answer fails the frame.
/// Asking a frame's layers in one batch measured slower: the realm's work
/// then runs ahead of, not between, the frame's GPU work.
#[derive(Default)]
struct JobRasters {
    /// Cancellation or the parent's end: a frame waiting on an answer stops.
    stop: Arc<AtomicBool>,
    /// Why the last need went unanswered, for the export's failure.
    error: Mutex<Option<String>>,
    next: std::sync::atomic::AtomicU64,
    waiting: Mutex<std::collections::HashMap<u64, std::sync::mpsc::Sender<Answers>>>,
    answered: Mutex<JobAnswers>,
    /// Microseconds the parent held answers for viewer activity, so far.
    deferred_us: AtomicU64,
}
type Answers = std::result::Result<Vec<WireAnswer>, String>;
type JobKey = (String, String, u64, u64);
#[derive(Default)]
struct JobAnswers {
    map: std::collections::HashMap<JobKey, pm_render::compat::CompatAnswer>,
    time: u64,
}
impl JobRasters {
    /// The parent's answers to request `id`. One for a request whose frame
    /// stopped waiting is dropped; one for a request never made is an error.
    fn reply(&self, id: u64, answers: Answers) -> std::result::Result<(), String> {
        if id >= self.next.load(Ordering::Acquire) {
            return Err(format!(
                "an answer to compat request {id}, which was never made"
            ));
        }
        if let Some(tx) = self.waiting.lock().unwrap().remove(&id) {
            let _ = tx.send(answers);
        }
        Ok(())
    }
    fn raster(answer: WireAnswer) -> std::result::Result<pm_render::compat::CompatAnswer, String> {
        use pm_render::compat::CompatAnswer;
        let WireAnswer::Raster {
            width,
            height,
            size,
            anchor,
            uv,
            file,
        } = answer
        else {
            return Ok(match answer {
                WireAnswer::Hidden => crate::compat::hidden_raster(),
                _ => CompatAnswer::Native,
            });
        };
        let data = std::fs::read(&file);
        let _ = std::fs::remove_file(&file);
        let data = data.map_err(|e| e.to_string())?;
        if data.len() as u64 != u64::from(width) * u64::from(height) * 4 {
            return Err(format!(
                "The extension's {width}×{height} layer arrived with {} bytes",
                data.len()
            ));
        }
        Ok(crate::compat::override_raster(
            width, height, data, size, anchor, uv,
        ))
    }
    /// The parent's reply, waited for until it comes, the export is
    /// cancelled or the parent ends. A busy machine makes it slow, never a
    /// failure: the app answers with an error itself when the export's
    /// extensions stop making progress, so this only guards against an app
    /// that is alive but never answers at all.
    fn wait(&self, rx: &std::sync::mpsc::Receiver<Answers>) -> Option<Answers> {
        let deadline = std::time::Instant::now() + LAYER_WAIT;
        while std::time::Instant::now() < deadline {
            if self.stop.load(Ordering::Acquire) {
                return None;
            }
            match rx.recv_timeout(std::time::Duration::from_millis(50)) {
                Ok(answers) => return Some(answers),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
        *self.error.lock().unwrap() = Some(format!(
            "the app did not send the layer within {} min (it answers the export's extension layers)",
            LAYER_WAIT.as_secs() / 60
        ));
        None
    }
}
impl pm_render::compat::CompatRasters for JobRasters {
    fn producing(&self, source: pm_protocol::snapshot::CompatSource) -> bool {
        source == pm_protocol::snapshot::CompatSource::RasterOverride
    }
    fn answer(
        &self,
        composition: &str,
        layer: &str,
        time: f64,
        scale: f64,
        source: pm_protocol::snapshot::CompatSource,
        _crop: Option<pm_protocol::common::PixelRect>,
    ) -> pm_render::compat::CompatAnswer {
        use pm_render::compat::CompatAnswer;
        if source != pm_protocol::snapshot::CompatSource::RasterOverride {
            return CompatAnswer::Native;
        }
        let key = (
            composition.to_owned(),
            layer.to_owned(),
            time.to_bits(),
            scale.to_bits(),
        );
        let needs = {
            let mut answered = self.answered.lock().unwrap();
            if let Some(answer) = answered.map.get(&key) {
                return answer.clone();
            }
            // A new frame: only its answers are kept (an export never comes back).
            if answered.time != key.2 {
                answered.map.clear();
                answered.time = key.2;
            }
            let needs = vec![CompatJobNeed {
                composition: composition.to_owned(),
                layer: layer.to_owned(),
                seconds: time,
                scale,
            }];
            needs
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let id = {
            let mut waiting = self.waiting.lock().unwrap();
            let id = self.next.fetch_add(1, Ordering::AcqRel);
            waiting.insert(id, tx);
            id
        };
        let asked = send(
            &mut std::io::stdout().lock(),
            &ChildMessage::Compat {
                id,
                needs: needs.clone(),
            },
        );
        let answers = asked.ok().and_then(|()| self.wait(&rx));
        self.waiting.lock().unwrap().remove(&id);
        let items = match answers {
            None => return CompatAnswer::Missing,
            Some(Err(error)) => {
                *self.error.lock().unwrap() = Some(error);
                return CompatAnswer::Missing;
            }
            Some(Ok(items)) if items.len() != needs.len() => {
                *self.error.lock().unwrap() = Some(format!(
                    "The app answered {} layers for {}",
                    items.len(),
                    needs.len()
                ));
                return CompatAnswer::Missing;
            }
            Some(Ok(items)) => items,
        };
        let mut answered = self.answered.lock().unwrap();
        let mut mine = CompatAnswer::Missing;
        for (need, item) in needs.iter().zip(items) {
            let answer = match Self::raster(item) {
                Ok(answer) => answer,
                Err(error) => {
                    *self.error.lock().unwrap() = Some(error);
                    continue;
                }
            };
            let k = (
                need.composition.clone(),
                need.layer.clone(),
                key.2,
                need.scale.to_bits(),
            );
            if k == key {
                mine = answer.clone();
            }
            answered.map.insert(k, answer);
        }
        mine
    }
}
/// Renders `fill`'s frames as the export draws them (its request, opaque, at
/// the composition's size and the project's motion blur, RGBA16F) into the
/// render cache folder
/// captured when the fill started, stopping before the volume or the Render
/// Files Limit is full (`crate::render_cache`).
///
/// With a budget (background rendering), each chunk's probe frames come
/// first, drawn as playback draws them and measured (GPU time, warm): a
/// chunk renders and stores all its frames, exactly, only when a probe
/// costs the budget or more, and is left alone otherwise, so ranges that
/// play in real time take no disk. A frame that can't be drawn exactly (a
/// layer failed) is never stored.
#[allow(clippy::too_many_arguments)]
fn fill_cache(
    renderer: &mut pm_render::Renderer,
    doc: Arc<pm_model::Document>,
    composition: &str,
    media: pm_export::render::MediaPaths,
    fill: &crate::render_cache::CacheFill,
    gate: &ChildGate,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
    report: &mut dyn FnMut(crate::render_cache::FrameReport),
    fonts: Option<&JobFonts>,
    deferred: &AtomicU64,
    export_request: &pm_render::RenderRequest,
) -> Result<PathBuf> {
    use crate::render_cache::{DISK_FULL, FrameReport, LIMIT_FULL};
    // A background fill runs at the job process's utility class, not the
    // background band: that band starved it on a busy machine (a tenth of
    // the frames while the person was idle). It gives way to the person
    // through the viewer's activity instead: a frame is granted the GPU only
    // once they have stopped playing, drawing, pressing and typing for a
    // while (the parent's grant loop), and a Play waits behind one frame.
    let cache = pm_promedia::cache::RenderCache::open(&fill.dir, fill.quota)?;
    let scene = crate::render::Scene {
        doc: doc.clone(),
        comp: composition.to_owned(),
        media: Arc::new(media),
        content: 0,
    };
    let size = pm_protocol::common::Size::new(fill.width, fill.height);
    let output = crate::policy::Output {
        width: size.width,
        height: size.height,
        display: 0,
        headroom: 1.,
        crop: None,
    };
    let pass = pm_export::render::pass_key(2, size);
    isolate_for_fill(renderer);
    // One frame drawn as `spec` asks, with its GPU time, or `None` when it
    // can't be drawn exactly (a layer failed): it is left out and the fill
    // goes on. An error (often passing: an override answer that didn't
    // come) stops the fill.
    let render_as = |renderer: &mut pm_render::Renderer,
                     frame: &crate::render_cache::CacheFrame,
                     spec: crate::render::FrameSpec,
                     request: Option<&pm_render::RenderRequest>|
     -> Result<Option<(pm_export::render::ReadFrame, Sample)>> {
        if cancel.load(Ordering::Acquire) {
            anyhow::bail!("cancelled");
        }
        let time = pm_protocol::common::Ticks::new(frame.ticks)?;
        let request = match request {
            Some(request) => request.clone(),
            None => spec.request(&scene)?,
        };
        gate.take_measured();
        gate.take_waited();
        let deferred_before = deferred.load(Ordering::Acquire);
        let (started, cpu) = (std::time::Instant::now(), crate::trace::thread_cpu_ms());
        let read = match pm_export::render::render_frame_reusing(
            renderer,
            &doc,
            composition,
            time,
            &request,
            &scene.media,
            gate,
            pass,
            cancel,
        ) {
            Ok(read) => read,
            Err(pm_export::render::JobError::Cancelled) => anyhow::bail!("cancelled"),
            Err(e) => anyhow::bail!("{e}"),
        };
        let (gpu_us, submissions, untimed) = gate.take_measured();
        let cost = Sample {
            gpu_us,
            wall_us: own_time(
                started.elapsed().as_secs_f64() * 1e6,
                gate.take_waited(),
                deferred.load(Ordering::Acquire) - deferred_before,
            ),
            cpu_us: (crate::trace::thread_cpu_ms() - cpu) * 1e3,
            submissions,
            untimed,
        };
        Ok(read.failures.is_empty().then_some((read, cost)))
    };
    let time_of = |frame: &crate::render_cache::CacheFrame| {
        pm_protocol::common::Ticks::new(frame.ticks).map_err(anyhow::Error::from)
    };
    // The exported frame (the export's own request), coded for the cache.
    let draw = |renderer: &mut pm_render::Renderer,
                frame: &crate::render_cache::CacheFrame|
     -> Result<Option<Vec<u8>>> {
        let spec = crate::render::FrameSpec::exact(time_of(frame)?, output);
        Ok(
            render_as(renderer, frame, spec, Some(export_request))?.map(|(read, _)| {
                // The export's values as the viewer's surface holds them.
                let bytes: Vec<u8> = read
                    .rgba
                    .iter()
                    .flat_map(|v| half::f16::from_f32(*v).to_le_bytes())
                    .collect();
                crate::frame_codec::encode(&bytes, fill.width, fill.height)
            }),
        )
    };
    // What the frame costs as playback draws it (its motion samples and
    // resampler), at the composition's size: whether it plays in real time.
    let measure = |renderer: &mut pm_render::Renderer,
                   frame: &crate::render_cache::CacheFrame|
     -> Result<Option<Sample>> {
        let spec = crate::render::FrameSpec {
            moment: crate::policy::Moment::Playing,
            exact: false,
            scale: fill.probe_scale,
            ..crate::render::FrameSpec::exact(time_of(frame)?, output)
        };
        Ok(render_as(renderer, frame, spec, None)?.map(|(_, cost)| cost))
    };
    // A probe as playback meets it: the frame before it drawn first, so
    // programs, decoders and caches are warm, then the probe measured.
    let probe = |renderer: &mut pm_render::Renderer,
                 frame: &crate::render_cache::CacheFrame|
     -> Result<Option<(Sample, Sample)>> {
        let Some(cold) = measure(renderer, frame)? else {
            return Ok(None);
        };
        let before = crate::render_cache::CacheFrame {
            ticks: (frame.ticks - fill.frame_ticks).max(0),
            ..frame.clone()
        };
        if fill.frame_ticks > 0 && before.ticks != frame.ticks {
            measure(renderer, &before)?;
        }
        Ok(measure(renderer, frame)?.map(|warm| (cold, warm)))
    };
    let diagnostics = std::env::var_os("PM_ENGINE_TRACE").map(|t| {
        let mut path = std::path::PathBuf::from(t).into_os_string();
        path.push(".fill.jsonl");
        path
    });
    let store = |frame: &crate::render_cache::CacheFrame, bytes: &[u8]| -> Result<()> {
        if free_bytes(&fill.dir)? < DISK_RESERVE + bytes.len() as u64 {
            anyhow::bail!(DISK_FULL);
        }
        // The frame's key was taken from the fonts asked for: drawn while
        // a font was installed, removed or rewritten, it is not that key's
        // picture.
        if let Some(Err(_)) = fonts.map(|fonts| fonts.hold()) {
            anyhow::bail!(FONTS_CHANGED);
        }
        cache
            .put(&frame.key, bytes)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::StorageFull {
                    anyhow::anyhow!(DISK_FULL)
                } else if e.to_string().contains("quota") {
                    anyhow::anyhow!(LIMIT_FULL)
                } else {
                    anyhow::Error::from(e)
                }
            })
            .inspect(|()| {
                // Which file holds which time (diagnostics only).
                if let Some(path) = &diagnostics
                    && let Ok(file) = frame.key.digest()
                {
                    let line = serde_json::json!({"stored": frame.ticks, "file": file});
                    let _ = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .and_then(|mut f| writeln!(f, "{line}"));
                }
            })
    };
    let frames = &fill.frames;
    let total = frames.len().max(1) as f64;
    let mut at = 0;
    while at < frames.len() {
        let (first, chunk) = (at, frames[at].chunk);
        let end = at + frames[at..].iter().take_while(|f| f.chunk == chunk).count();
        // Probes first: measured as playback draws them, never stored.
        let mut probes = Vec::new();
        while at < end && frames[at].probe {
            let frame = &frames[at];
            match probe(renderer, frame)? {
                Some((cold, warm)) => {
                    if let Some(path) = &diagnostics {
                        let line = serde_json::json!({"ticks": frame.ticks, "cold": cold, "warm": warm,
                            "budget_us": fill.budget_us});
                        let _ = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(path)
                            .and_then(|mut f| writeln!(f, "{line}"));
                    }
                    probes.push((at, Some(warm.cost_us())));
                }
                None => probes.push((at, None)),
            }
            at += 1;
            progress(at as f64 / total);
        }
        // Heavy when every measured probe is at the budget or over (the
        // parent's rule, `render_cache::Known::need`).
        let heavy = match fill.budget_us {
            None => true,
            Some(budget) => {
                let measured: Vec<f64> = probes.iter().filter_map(|p| p.1).collect();
                probes.is_empty() || (!measured.is_empty() && measured.iter().all(|c| *c >= budget))
            }
        };
        let refused = |i: usize| probes.iter().any(|p| p.0 == i && p.1.is_none());
        for &(i, cost) in &probes {
            report(FrameReport {
                at: i as u32,
                cost_us: cost,
                stored: false,
                refused: cost.is_none(),
                proved: false,
            });
        }
        if !heavy {
            at = end;
            progress(at as f64 / total);
            continue;
        }
        // Every frame of a chunk that can't play, its probes too, exactly.
        for (i, frame) in frames.iter().enumerate().take(end).skip(first) {
            if refused(i) {
                continue;
            }
            // Every file the frame looks at, in every band of it.
            pm_render::media::note_reads();
            let drawn = draw(renderer, frame);
            let reads = pm_render::media::take_reads();
            let drawn = drawn?;
            if let Some(bytes) = &drawn {
                // The frame's key was taken from its media as the app saw
                // them: drawn from any other version of a file (saved again
                // since, or while it rendered), it is not that key's
                // picture and is not stored.
                if let Err(path) = crate::render_cache::reads_are(
                    &reads,
                    &fill.media,
                    fill.content_named.as_deref(),
                ) {
                    eprintln!("a fill read another version of {}", path.display());
                    anyhow::bail!(crate::render_cache::MEDIA_CHANGED);
                }
                store(frame, bytes)?;
            }
            report(FrameReport {
                at: i as u32,
                cost_us: None,
                stored: drawn.is_some(),
                refused: drawn.is_none(),
                // Stored past both checks: the font files read were the
                // ones asked for (`store`: the fence). Its media are proved
                // when every file read is one the key names.
                proved: drawn.is_some() && crate::render_cache::reads_listed(&reads, &fill.media),
            });
            if i >= at {
                at = i + 1;
                progress(at as f64 / total);
            }
        }
        at = end;
    }
    renderer.release_frame_reuse();
    Ok(fill.dir.clone())
}

/// A probe's own time in microseconds: its whole draw (`wall_us`) less the
/// time it waited for GPU grants and for override answers the parent held
/// for viewer activity: deferral for the person is never a frame's cost.
fn own_time(wall_us: f64, waited_us: f64, deferred_us: u64) -> f64 {
    (wall_us - waited_us - deferred_us as f64).max(0.)
}

/// Background work's GPU grant: a whole frame (see where it is sent).
fn background_grant() -> ParentMessage {
    ParentMessage::Grant { whole_frame: true }
}

/// Whether an export's GPU grant admits the rest of a frame: once the
/// viewer has been quiet for [`QUIET`]. (Background work is granted whole
/// frames, and only while the viewer is idle: `Activity::grant_if_idle`.)
fn grants_whole_frames(active_at: Option<std::time::Instant>) -> bool {
    active_at.is_none_or(|t| t.elapsed() >= QUIET)
}

/// A fill's renderer: a layer that fails is reported, not drawn into a
/// frame the cache would keep (the frame is refused), and a missing effect
/// is never bypassed, though isolation turns bypassing on for the viewer.
fn isolate_for_fill(renderer: &mut pm_render::Renderer) {
    renderer.set_isolate_layers(true);
    renderer.set_bypass_missing_effects(false);
}

/// How long the viewer stays quiet before an export submits whole frames
/// again; until then submissions are bounded by [`BAND_BUDGET_US`].
const QUIET: std::time::Duration = std::time::Duration::from_secs(1);
/// GPU time one submission may take within [`QUIET`] of viewer activity
/// (half a 60 Hz frame): a scrub or play that resumes waits behind at most
/// this, or one indivisible unit (Metal cannot preempt a submission).
pub(crate) const BAND_BUDGET_US: f64 = 8_000.;

/// What a job's submissions measured: per unit, and per whole frame.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct Costs {
    /// Units in a whole frame (the most a frame's first admission asked).
    pub(crate) frame_units: u32,
    pub(crate) whole_us: Option<f64>,
    unit_us: Option<f64>,
    /// Bands cost about a whole frame (a precomp or a multi-pass effect
    /// renders whole for any region): splitting buys no latency.
    pub(crate) indivisible: bool,
    /// One unit already costs the budget: [`SCALING_UNITS`] units were
    /// asked once, to see whether cost grows with the band at all.
    tested: bool,
}
/// Units of a scaling test: as many bands as this costing under twice one
/// band means bands cost a frame each.
const SCALING_UNITS: u32 = 4;
impl Costs {
    pub(crate) fn record(&mut self, units: u32, us: f64) {
        if units == 0 || !us.is_finite() {
            return;
        }
        if units >= self.frame_units {
            self.whole_us = Some(us);
        } else if self.whole_us.is_some_and(|whole| us >= 0.75 * whole)
            || (units >= SCALING_UNITS && self.unit_us.is_some_and(|unit| us < 2. * unit))
        {
            self.indivisible = true;
        }
        self.unit_us = Some(us / f64::from(units));
    }
    /// Units of `remaining` to submit within the budget: one unit to probe
    /// a job not measured yet, as many as fit otherwise, and the rest of the
    /// frame when bands cost a whole frame anyway. Where one unit already
    /// costs the budget and no whole frame was measured (background work
    /// never gets one), a few units are asked once to find out.
    pub(crate) fn bounded(&mut self, remaining: u32) -> u32 {
        if self.indivisible {
            return remaining;
        }
        match self.unit_us {
            None => 1,
            Some(unit) if unit >= BAND_BUDGET_US && self.whole_us.is_none() && !self.tested => {
                self.tested = true;
                SCALING_UNITS.min(remaining)
            }
            Some(unit) => ((BAND_BUDGET_US / unit.max(1.)).floor() as u32).clamp(1, remaining),
        }
    }
}

/// What drawing one probe frame took.
#[derive(Clone, Copy, Debug, Serialize)]
struct Sample {
    /// GPU time the gate measured (span timestamps, or wall time from
    /// submission to completion for `untimed` submissions).
    gpu_us: f64,
    /// The whole draw, CPU and GPU.
    wall_us: f64,
    /// This thread's CPU time in the draw.
    cpu_us: f64,
    submissions: u32,
    untimed: u32,
}
impl Sample {
    /// The whole draw (with what it waits on: override answers, exact
    /// video frames, other threads), less the part playback overlaps with
    /// the frame before (this frame's CPU work runs during the last one's
    /// GPU work). Calibrated on Paper against the frames live playback
    /// dropped: GPU or CPU time alone missed the override waits.
    fn cost_us(&self) -> f64 {
        self.wall_us - self.gpu_us.min(self.cpu_us)
    }
}
/// Inherited-pipe admission: a whole-frame grant admits the rest of the frame
/// (the viewer has been quiet for [`QUIET`]), any other a submission bounded
/// by [`Costs::bounded`]. Cancellation and parent EOF interrupt a deferred job.
struct ChildGate {
    queue_qos: Arc<AtomicU64>,
    permits: Mutex<std::sync::mpsc::Receiver<bool>>,
    costs: Mutex<Costs>,
    /// Microseconds measured since [`ChildGate::take_measured`] last ran,
    /// the submissions they came from, and how many had no GPU timestamps.
    measured: Mutex<(f64, u32, u32)>,
    /// Microseconds spent waiting for grants (the viewer's turn) since
    /// [`ChildGate::take_waited`] last ran: not a frame's own time.
    waited_us: Mutex<f64>,
}
impl ChildGate {
    fn new(permits: std::sync::mpsc::Receiver<bool>) -> Self {
        Self {
            queue_qos: Arc::new(AtomicU64::new(0)),
            permits: Mutex::new(permits),
            costs: Mutex::default(),
            measured: Mutex::default(),
            waited_us: Mutex::default(),
        }
    }
    /// Microseconds waited for grants since the last call.
    fn take_waited(&self) -> f64 {
        std::mem::take(&mut *self.waited_us.lock().unwrap())
    }
    /// The measured time of the submissions finished since the last call
    /// (one frame's GPU time when taken around it), their count, and how
    /// many were wall time for want of GPU timestamps.
    fn take_measured(&self) -> (f64, u32, u32) {
        std::mem::take(&mut *self.measured.lock().unwrap())
    }
}
impl pm_export::render::GpuGate for ChildGate {
    fn admit(&self, _: u64, units: u32, cancel: &AtomicBool) -> Option<u32> {
        match self.queue_qos.load(Ordering::Acquire) {
            1 => { let _ = crate::qos::set_job_qos(crate::qos::JobQos::Default); }
            2 => { let _ = crate::qos::set_job_qos(crate::qos::JobQos::Utility); }
            _ => {}
        }
        {
            let mut costs = self.costs.lock().unwrap();
            costs.frame_units = costs.frame_units.max(units);
        }
        send(&mut std::io::stdout().lock(), &ChildMessage::Gpu).ok()?;
        let asked = std::time::Instant::now();
        let permits = self.permits.lock().unwrap();
        let admitted = || {
            *self.waited_us.lock().unwrap() += asked.elapsed().as_secs_f64() * 1e6;
        };
        while !cancel.load(Ordering::Acquire) {
            match permits.recv_timeout(std::time::Duration::from_millis(5)) {
                Ok(true) => {
                    admitted();
                    return Some(units);
                }
                Ok(false) => {
                    admitted();
                    return Some(self.costs.lock().unwrap().bounded(units));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return None,
            }
        }
        None
    }
    fn finished(&self, _: u64, units: u32, measured_us: f64) {
        self.finished_timed(0, units, measured_us, true);
    }
    fn finished_timed(&self, _: u64, units: u32, measured_us: f64, gpu_timed: bool) {
        self.costs.lock().unwrap().record(units, measured_us);
        let mut measured = self.measured.lock().unwrap();
        measured.0 += measured_us;
        measured.1 += 1;
        measured.2 += u32::from(!gpu_timed);
    }
    fn abandoned(&self, _: u64) {}
    /// Whole frames (a quiet viewer) overlap: the next frame's CPU work runs
    /// during this one's GPU work. A banded frame waits for the one before.
    fn overlaps(&self) -> bool {
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_kept_ready_draws_its_first_frame() {
        let mut renderer = pm_render::Renderer::headless().unwrap();
        warm(&mut renderer).unwrap();
        let clip = std::env::temp_dir().join(format!("pm-warm-{}.mp4", std::process::id()));
        assert!(!clip.exists());
    }

    fn answer(query: pm_text::answers::Query, face: Option<u32>) -> pm_text::answers::Answer {
        pm_text::answers::Answer {
            query,
            face,
            advance: None,
            rect: None,
        }
    }
    fn family(name: &str) -> pm_text::answers::Query {
        pm_text::answers::Query::Family {
            name: name.into(),
            weight: 400,
            italic: false,
            size: 21,
        }
    }
    fn fallback(ch: char, primary: u32) -> pm_text::answers::Query {
        pm_text::answers::Query::Fallback {
            weight: 400,
            italic: false,
            size: 21,
            ch: ch as u32,
            primary,
            emoji: false,
        }
    }

    #[test]
    fn a_jobs_renderer_stops_on_a_runaway_program_and_never_leaves_it_out() {
        let renderer = job_renderer().unwrap();
        assert_eq!(
            renderer.effects().watchdog.policy(),
            pm_render::effects::watchdog::Policy::Job
        );
    }
    /// A later frame's fallback after a face an earlier frame's comparison
    /// already matched is compared with the answer that resolved that face
    /// (and the one before it, for a fallback after a fallback): the app
    /// matches the face first. Without it the app was asked about a face it
    /// "never resolved", and an export of a project whose text first meets
    /// a symbol late failed.
    #[test]
    fn a_comparison_carries_the_answers_that_resolved_the_faces_it_asks_about() {
        let agreed = vec![
            answer(family("SF Pro Text"), Some(1)),
            answer(fallback('\u{2318}', 1), Some(2)),
            answer(family("Unrelated"), Some(3)),
        ];
        let new = vec![answer(fallback('\u{21e7}', 2), Some(4))];
        let sent = with_resolving(new.clone(), &agreed);
        assert_eq!(sent[0], new[0]);
        assert!(sent.contains(&agreed[1]), "the face it falls back after");
        assert!(
            sent.contains(&agreed[0]),
            "and the face that one fell back after"
        );
        assert!(!sent.contains(&agreed[2]), "nothing else");
        // Already in the batch: not sent twice.
        let both = vec![agreed[0].clone(), answer(fallback('\u{21e7}', 1), Some(4))];
        assert_eq!(with_resolving(both.clone(), &agreed), both);
    }

    /// A picture nobody wants any more was stopped just before it compared
    /// its faces: it waited minutes for an answer nobody read, and every
    /// picture behind it waited too.
    #[test]
    fn a_stopped_job_waits_for_no_answer_about_its_faces() {
        use std::sync::mpsc::RecvTimeoutError::Disconnected;
        let long = std::time::Duration::from_secs(60);
        let mut reply = FaceReply::default();
        let asked = reply.wait_for(1);
        reply.waiting.take().unwrap().1.send(Ok(())).unwrap();
        assert!(matches!(asked.recv_timeout(long), Ok(Ok(()))));
        let before = reply.wait_for(2);
        reply.end();
        assert!(matches!(before.recv_timeout(long), Err(Disconnected)));
        let after = reply.wait_for(3);
        assert!(matches!(after.recv_timeout(long), Err(Disconnected)));
    }

    /// A real mismatch names the character, the font and the text layer.
    #[test]
    fn a_face_mismatch_names_the_font_the_character_and_the_layer() {
        let answers = pm_text::answers::Answers {
            faces: Vec::new(),
            answers: vec![answer(family("SF Pro Text"), Some(1))],
        };
        let doc = serde_json::json!({"document":{"comps":[{"layers":[
            {"type":"text","name":"Title","d":{"text":"Hello","font":"SF Pro Text"}},
            {"type":"text","name":"Shortcut \u{21e7} A","d":{"text":{"v":"\u{21e7} A"},"font":"SF Pro Text"}},
            {"type":"shape","name":"Box \u{21e7}","d":{"text":"\u{21e7}"}}
        ]}]}})
        .to_string();
        assert_eq!(
            faces_differ_message(Some(&fallback('\u{21e7}', 1)), &answers, &doc),
            "Rendering stopped because a font resolved to another face than in the viewer: \u{201c}\u{21e7}\u{201d} in SF Pro Text (layer \u{201c}Shortcut \u{21e7} A\u{201d})."
        );
        assert_eq!(
            faces_differ_message(Some(&family("SF Pro Text")), &answers, &doc),
            "Rendering stopped because a font resolved to another face than in the viewer: SF Pro Text (layer \u{201c}Title\u{201d} and 1 more)."
        );
        assert_eq!(faces_differ_message(None, &answers, &doc), FACES_DIFFER);
    }

    /// Within the quiet period a submission fits the budget, or is one
    /// unit; bands that cost a whole frame give way to whole frames.
    #[test]
    fn bounded_admission_fits_the_budget_unless_bands_cost_a_frame() {
        let mut costs = Costs {
            frame_units: 68,
            ..Costs::default()
        };
        assert_eq!(costs.bounded(68), 1, "an unmeasured job probes one unit");
        costs.record(68, 34_000.);
        assert_eq!(costs.bounded(68), 16, "0.5 ms units: 16 fit 8 ms");
        costs.record(1, 30_000.);
        assert!(costs.indivisible);
        assert_eq!(costs.bounded(67), 67, "a band costing a frame: no split");
        let mut cheap = Costs {
            frame_units: 12,
            ..Costs::default()
        };
        cheap.record(12, 1_200.);
        assert_eq!(cheap.bounded(12), 12, "a cheap frame fits whole");
    }
    /// Without a whole-frame measurement (background work), a band costing
    /// the budget asks a few bands once: when they cost about one band,
    /// bands cost a frame each and frames go whole; when cost grows with
    /// the band, bands stay bounded.
    #[test]
    fn bands_that_cost_a_frame_are_found_without_a_whole_frame() {
        let mut heavy = Costs {
            frame_units: 68,
            ..Costs::default()
        };
        heavy.record(1, 40_000.);
        assert_eq!(heavy.bounded(67), SCALING_UNITS);
        heavy.record(SCALING_UNITS, 42_000.);
        assert_eq!(heavy.bounded(63), 63, "bands cost a frame: whole");
        let mut divisible = Costs {
            frame_units: 68,
            ..Costs::default()
        };
        divisible.record(1, 10_000.);
        assert_eq!(divisible.bounded(67), SCALING_UNITS);
        divisible.record(SCALING_UNITS, 40_000.);
        assert_eq!(divisible.bounded(63), 1, "cost grows with the band");
        assert_eq!(divisible.bounded(62), 1, "tested once");
    }
    /// A draw that waited for its grant (the viewer's turn), or for override
    /// answers held for the person, doesn't count that wait as its own time.
    #[test]
    fn a_probe_never_counts_its_wait_for_the_viewer() {
        let (permit, permits) = std::sync::mpsc::channel();
        let gate = ChildGate::new(permits);
        let late = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            permit.send(true).unwrap();
        });
        use pm_export::render::GpuGate;
        assert_eq!(gate.admit(0, 4, &AtomicBool::new(false)), Some(4));
        late.join().unwrap();
        let waited = gate.take_waited();
        assert!(waited >= 290_000., "{waited}");
        assert_eq!(gate.take_waited(), 0.);
        // A 450 ms draw that waited 300 ms for its grant and had 100 ms of
        // answers held: 50 ms of its own.
        assert_eq!(own_time(450_000., 300_000., 100_000), 50_000.);
    }
    /// A fill never draws a layer without an effect it can't find: the
    /// frame fails or reports the layer, so the cache refuses it.
    #[test]
    fn a_fill_never_bypasses_a_missing_effect() {
        let mut project: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/shapes.json")).unwrap();
        project["layers"][0]["fx"] = serde_json::json!([{"id": "fx-gone", "type": "not-installed.effect", "on": true, "p": {}}]);
        let doc = pm_model::Document::new(
            Some(pm_model::canonical::canonical_project(
                pm_model::json::parse(&project.to_string()).unwrap(),
            )),
            1,
        );
        // Set up as the fill child sets its renderer up.
        let mut renderer = pm_render::Renderer::headless().unwrap();
        let _ = renderer.set_document_effects(&doc, &[]);
        isolate_for_fill(&mut renderer);
        let size = pm_protocol::common::Size::new(640, 360);
        let request = pm_render::RenderRequest::sized(size, pm_protocol::color::Precision::Float16);
        let time = pm_protocol::common::Ticks::new(0).unwrap();
        let read = pm_export::render::render_frame_reusing(
            &mut renderer,
            &doc,
            "Pshapes-primitives-root",
            time,
            &request,
            &Default::default(),
            &pm_export::render::Unrestricted,
            1,
            &AtomicBool::new(false),
        );
        assert!(
            read.is_err() || read.is_ok_and(|r| !r.failures.is_empty()),
            "the layer drew without its effect"
        );
    }
    /// An activity that lands while a background grant is being checked
    /// and sent waits for it; one that landed first stops it, so nothing
    /// is sent once the person has acted.
    #[test]
    fn no_background_grant_is_sent_after_an_activity() {
        let activity = Activity::default();
        let seen = activity.epoch();
        // Play lands first: nothing is sent.
        activity.set(true);
        activity.set(false);
        let mut sent = false;
        assert!(!activity.grant_if_idle(seen, || sent = true));
        assert!(!sent);
        // Play lands during the send: it takes effect after it.
        let seen = activity.epoch();
        let player = activity.clone();
        let mut epoch_during_send = 0;
        assert!(activity.grant_if_idle(seen, || {
            let play = std::thread::spawn(move || player.set(true));
            std::thread::sleep(std::time::Duration::from_millis(50));
            epoch_during_send = activity.epoch();
            drop(play);
        }));
        assert_eq!(
            epoch_during_send, seen,
            "no activity landed inside the grant"
        );
        let start = std::time::Instant::now();
        while activity.epoch() == seen {
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
            std::thread::yield_now();
        }
        assert!(activity.busy());
    }
    /// Background work renders whole frames, as an export does: a frame's
    /// bands with effects that reach across them (Paper's Deep Glow) are
    /// not bit-equal to the whole frame, and cached frames are the export's.
    #[test]
    fn background_grants_admit_whole_frames() {
        assert!(matches!(
            background_grant(),
            ParentMessage::Grant { whole_frame: true }
        ));
    }
    /// An export is granted whole frames once the viewer is quiet, bounded
    /// submissions within the quiet period.
    #[test]
    fn export_grants_are_whole_once_the_viewer_is_quiet() {
        let long_ago = std::time::Instant::now() - 2 * QUIET;
        assert!(grants_whole_frames(None));
        assert!(grants_whole_frames(Some(long_ago)));
        assert!(!grants_whole_frames(Some(std::time::Instant::now())));
    }
    /// A job waiting for the viewer wakes when it goes quiet, or when the job
    /// is cancelled while it is still busy.
    #[test]
    fn a_waiting_job_wakes_when_the_viewer_goes_quiet_or_it_is_cancelled() {
        let activity = Activity::default();
        activity.set(true);
        let cancel = Arc::new(AtomicBool::new(false));
        let waiting = |activity: &Activity, cancel: &Arc<AtomicBool>| {
            let (activity, cancel) = (activity.clone(), cancel.clone());
            std::thread::spawn(move || {
                activity.wait_quiet(&cancel, std::time::Duration::from_secs(60))
            })
        };
        let quiet = waiting(&activity, &cancel);
        std::thread::sleep(std::time::Duration::from_millis(20));
        activity.set(false);
        assert!(quiet.join().unwrap(), "it waited for the viewer");
        activity.set(true);
        let cancelled = waiting(&activity, &cancel);
        std::thread::sleep(std::time::Duration::from_millis(20));
        cancel.store(true, Ordering::Release);
        activity.wake();
        assert!(cancelled.join().unwrap());
        assert!(activity.busy());
    }
    /// A viewer that never goes quiet (a 3D estimate stuck waiting for its
    /// renderer, a picture that never lands) holds an export back for at most
    /// the quiet period per grant: the export goes ahead, in bands.
    #[test]
    fn a_viewer_that_stays_busy_never_holds_an_export_back() {
        let activity = Activity::default();
        activity.set(true);
        let cancel = AtomicBool::new(false);
        let started = std::time::Instant::now();
        for _ in 0..3 {
            assert!(activity.wait_quiet(&cancel, std::time::Duration::from_millis(50)));
        }
        assert!(activity.busy(), "the viewer stayed busy");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "three grants in {:?}",
            started.elapsed()
        );
        // Granted right after viewer activity: bands, not whole frames.
        assert!(!grants_whole_frames(Some(std::time::Instant::now())));
    }
    /// An offline refusal names the first three clips and counts the rest.
    #[test]
    fn an_offline_refusal_names_three_clips_and_counts_the_rest() {
        let clips = |n: usize| {
            OfflineRefusal(
                (0..n)
                    .map(|i| pm_export::render::OfflineClip {
                        asset: format!("A{i}"),
                        name: format!("take {i}.mov"),
                    })
                    .collect(),
            )
        };
        assert_eq!(
            clips(5).to_string(),
            "5 clips are offline: take 0.mov, take 1.mov, take 2.mov and 2 more. \
             Relink the originals, or export without them."
        );
        assert_eq!(
            clips(2).to_string(),
            "2 clips are offline: take 0.mov, take 1.mov. Relink the originals, or export without them."
        );
        // Exported without them, the file's notes say which were left out.
        assert_eq!(
            left_out_note(&clips(5).0),
            "Exported without 5 offline clips: take 0.mov, take 1.mov, take 2.mov and 2 more."
        );
        assert_eq!(
            left_out_note(&clips(1).0),
            "Exported without 1 offline clip: take 0.mov."
        );
    }
    /// A font check the app could not answer says what did not answer, not
    /// that the fonts on this Mac changed.
    #[test]
    fn an_unanswered_font_check_names_what_did_not_answer() {
        let message = fonts_uncompared_message(
            "the app's registry did not answer: \
             the engine's font service did not take the question within 60 s",
        );
        assert!(
            message.contains("font service did not take the question"),
            "{message}"
        );
        assert_ne!(message, FONTS_CHANGED);
    }
    /// A disk that fills during an export stops it; a finished export is
    /// left alone.
    #[test]
    fn a_disk_filling_mid_export_stops_it() {
        let left = std::sync::atomic::AtomicU64::new(DISK_RESERVE + (64 << 20));
        let (finished, low, cancel) = (
            AtomicBool::new(false),
            AtomicBool::default(),
            AtomicBool::default(),
        );
        let tick = std::time::Duration::from_millis(1);
        watch_disk(
            || Ok(left.fetch_sub(16 << 20, Ordering::AcqRel)),
            DISK_RESERVE,
            tick,
            &finished,
            &low,
            &cancel,
        );
        assert!(low.load(Ordering::Acquire) && cancel.load(Ordering::Acquire));
        assert!(left.load(Ordering::Acquire) < DISK_RESERVE);
        let (finished, low, cancel) = (
            AtomicBool::new(true),
            AtomicBool::default(),
            AtomicBool::default(),
        );
        watch_disk(|| Ok(0), DISK_RESERVE, tick, &finished, &low, &cancel);
        assert!(!cancel.load(Ordering::Acquire) && !low.load(Ordering::Acquire));
    }
    #[test]
    fn free_space_is_read_for_a_folder_that_does_not_exist_yet() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_bytes(&dir.path().join("frames/not-yet")).unwrap() > 0);
    }
    #[test]
    fn a_volume_without_a_purgeable_figure_is_judged_by_its_plain_free_space() {
        let plain = |free| move || Ok(free);
        // exFAT and FAT32 answer 0 with gigabytes free.
        assert_eq!(usable_bytes(Some(0), plain(Some(9))).unwrap(), Some(9));
        assert_eq!(usable_bytes(None, plain(Some(9))).unwrap(), Some(9));
        // A full disk stays full, and a volume that says nothing is unknown.
        assert_eq!(usable_bytes(Some(0), plain(Some(0))).unwrap(), Some(0));
        assert_eq!(usable_bytes(Some(0), plain(None)).unwrap(), Some(0));
        assert_eq!(usable_bytes(None, plain(None)).unwrap(), None);
        // Where macOS has the figure, it stands and nothing else is read.
        let unread = || -> Result<Option<u64>> { panic!("read the plain figure") };
        assert_eq!(usable_bytes(Some(5), unread).unwrap(), Some(5));
    }
    #[test]
    fn simultaneous_exports_never_share_a_pixel_file() {
        let answer = |job: &str| {
            let raster = CompatReply::Raster {
                width: 1,
                height: 1,
                rgba: job.as_bytes()[..4].to_vec(),
                size: [1., 1.],
                anchor: [0., 0.],
                uv: [0., 0., 1., 1.],
            };
            wire_answers(job, 0, Ok(vec![raster])).unwrap().remove(0)
        };
        let (a, b) = (answer("export-aaaa"), answer("export-bbbb"));
        let file = |a: &WireAnswer| match a {
            WireAnswer::Raster { file, .. } => file.clone(),
            other => panic!("{other:?}"),
        };
        assert_ne!(file(&a), file(&b));
        for item in [a, b] {
            match JobRasters::raster(item).unwrap() {
                pm_render::compat::CompatAnswer::Raster(r) => assert_eq!(&r.data[..], b"expo"),
                other => panic!("{other:?}"),
            }
        }
    }
    /// A key or a press somewhere in the app is activity for background
    /// work (it waits as after the viewer draws), without making the viewer
    /// busy: playback's own waits do not hold on it.
    #[test]
    fn input_is_activity_for_background_work() {
        let activity = Activity::default();
        watch_activity(&activity);
        let seen = activity.epoch();
        note_input();
        assert!(activity.epoch() > seen, "the scheduler sees new activity");
        assert!(!activity.busy(), "the viewer is not made busy");
    }
    #[test]
    fn a_cancelled_export_stops_waiting_for_an_extension() {
        let rasters = JobRasters::default();
        let (_tx, rx) = std::sync::mpsc::channel();
        rasters.stop.store(true, Ordering::Release);
        let started = std::time::Instant::now();
        assert!(rasters.wait(&rx).is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(matches!(
            JobRasters::raster(WireAnswer::Hidden),
            Ok(pm_render::compat::CompatAnswer::Raster(_))
        ));
    }
    /// An answer to a request the child never made is the parent's mistake;
    /// one to a request whose frame stopped waiting is late, and dropped.
    #[test]
    fn an_answer_to_a_request_never_made_fails_the_job() {
        let rasters = JobRasters::default();
        assert!(rasters.reply(0, Ok(vec![])).is_err());
        rasters.next.store(1, Ordering::Release);
        assert_eq!(rasters.reply(0, Ok(vec![])), Ok(()));
        assert!(rasters.reply(7, Ok(vec![])).is_err());
    }
    /// A layer answered with the wrong number of answers, or pixels that
    /// don't fill it, fails with the reason instead of drawing.
    #[test]
    fn a_short_answer_fails_the_layer() {
        use pm_protocol::snapshot::CompatSource;
        use pm_render::compat::{CompatAnswer, CompatRasters};
        let rasters = Arc::new(JobRasters::default());
        let parent = rasters.clone();
        let replied = std::thread::spawn(move || {
            while parent.waiting.lock().unwrap().is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            parent.reply(0, Ok(vec![])).unwrap();
        });
        let answer = rasters.answer("c", "l", 1., 1., CompatSource::RasterOverride, None);
        replied.join().unwrap();
        assert!(matches!(answer, CompatAnswer::Missing));
        let error = rasters.error.lock().unwrap().take();
        assert_eq!(error.as_deref(), Some("The app answered 0 layers for 1"));
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), [0; 3]).unwrap();
        let short = WireAnswer::Raster {
            width: 1,
            height: 1,
            size: [1., 1.],
            anchor: [0., 0.],
            uv: [0., 0., 1., 1.],
            file: file.path().to_owned(),
        };
        assert!(JobRasters::raster(short).is_err());
    }
}
