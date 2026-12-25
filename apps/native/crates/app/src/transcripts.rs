//! Transcripts kept with the media they came from, and made ahead of time:
//! clips with speech are transcribed in the background when they are
//! imported, so an agent's `transcribe_media` / `pm.media.understand()` and
//! Generate Captions answer from the cache at once.
//!
//! - **Key.** A transcript is named by its media's content, never its path:
//!   a media-cache object by its own (content-addressed) name; a linked file
//!   by a BLAKE3 of its size, its modification time (whole seconds) and its
//!   bytes (all of a small file; the first and last 4 MiB and 32 slices of
//!   64 KiB in between of a large one), then the model id and the language
//!   handed to the model (and the source span for a call that asked for one
//!   only). A moved or renamed file keeps its transcripts; a replaced,
//!   re-encoded or edited file, a relinked other file or another model gets
//!   a new one. Transcripts of other models stay.
//! - **Where.** `<profile>/transcription-cache/<content>/<model>.<language>.json`,
//!   beside a `heard.json` voice-check verdict. The project file is never
//!   written: a copied project on this Mac finds its transcripts by its
//!   media's content.
//! - **One job per clip.** A call that finds a job of its clip running
//!   waits for that job; a person's call (an agent, Generate Captions) goes
//!   before the background queue, which yields and starts the clip again
//!   later.
//! - **Polite.** The queue runs one clip at a time, in import order, at
//!   utility QoS (background class on battery, at half speed): it waits
//!   while the viewer plays or draws and while anything exports, holding
//!   its clip between audio blocks; clips the voice check hears no speech
//!   in are skipped. Nothing runs while Settings › Transcription › Transcribe
//!   Speech on Import is off or no model is installed.
use crate::transcription::{self, Failure, Gate, Request, Transcript};
use pm_transcribe::{
    priority::{Class, Job},
    vad::Verdict,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// The cache's folder in the profile.
pub const FOLDER: &str = "transcription-cache";
/// Bump when the voice check changes: earlier verdicts are heard again.
const VAD_VERSION: u32 = 1;
/// A file up to this size is hashed whole.
const HASH_WHOLE: u64 = 12 << 20;

/// What the background queue knows of an imported clip (the Project
/// panel's quiet meta text shows the first two).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Waiting,
    Transcribing(u8),
    Ready,
    /// No audio, silence, or sound without speech.
    NoSpeech,
    Failed,
}

/// The model a request for a project would run on and the language handed to it.
type Resolve = dyn Fn(bool, Option<&str>, Option<&str>) -> Result<(String, String), Failure> + Send + Sync;
type Progress = Box<dyn FnMut(f64) + Send>;
type Run = dyn Fn(Request, Arc<AtomicBool>, Progress) -> Result<Transcript, Failure> + Send + Sync;
/// The voice check of a file; `None`: no audio stream.
type Hear = dyn Fn(&Path) -> Result<Option<Verdict>, String> + Send + Sync;
/// What the service runs on (the real model and media in the app; fakes in
/// tests).
pub struct Hooks {
    pub resolve: Box<Resolve>,
    pub run: Box<Run>,
    pub hear: Box<Hear>,
    /// The viewer plays or draws, or something exports.
    pub busy: Box<dyn Fn() -> bool + Send + Sync>,
    /// Transcribe Speech on Import is on and something can do it for this
    /// project.
    pub enabled: Box<dyn Fn(&str) -> bool + Send + Sync>,
    pub on_battery: Box<dyn Fn() -> bool + Send + Sync>,
}

/// One transcription of one key, which every caller asking for it waits on.
struct Flight {
    answer: Mutex<Option<Result<Transcript, Failure>>>,
    ready: Condvar,
    progress: AtomicU64,
    cancel: Arc<AtomicBool>,
    /// Calls waiting on it: a background flight with waiters is never
    /// held or yielded.
    waiters: AtomicUsize,
    /// Cancelled to let a person's job go first: queued again.
    yielded: AtomicBool,
    /// Its threads: quiet until a call waits on it.
    job: Arc<Job>,
}
impl Flight {
    fn new(cancel: Arc<AtomicBool>) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(None),
            ready: Condvar::new(),
            progress: AtomicU64::new(0f64.to_bits()),
            cancel,
            waiters: AtomicUsize::new(0),
            yielded: AtomicBool::new(false),
            job: Job::new(Class::Utility),
        })
    }
    fn settle(&self, answer: Result<Transcript, Failure>) {
        *self.answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
        self.ready.notify_all();
    }
    fn progress(&self) -> f64 {
        f64::from_bits(self.progress.load(Ordering::Relaxed))
    }
    /// Waits for the answer, or until `cancel` is set, passing on progress.
    fn wait(
        &self,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f64),
    ) -> Result<Transcript, Failure> {
        let mut answer = self.answer.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(answer) = answer.as_ref() {
                return answer.clone();
            }
            if cancel.load(Ordering::Acquire) {
                return Err(Failure::Cancelled);
            }
            self.job.set(Class::Waited);
            progress(self.progress());
            answer = self
                .ready
                .wait_timeout(answer, Duration::from_millis(200))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Imported {
    project: String,
    asset: String,
    path: PathBuf,
}
/// A file at one state, as the content memo knows it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Stamp {
    path: PathBuf,
    len: u64,
    modified_ns: i128,
    inode: u64,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Imported>,
    status: HashMap<(String, String), Status>,
    /// Each project's media as last observed: (asset, original).
    seen: HashMap<String, HashSet<(String, PathBuf)>>,
    flights: HashMap<String, Arc<Flight>>,
    /// The background flight running now, by key.
    background: Option<(String, Arc<Flight>)>,
    /// A person's jobs running now: the queue waits for them.
    foreground: usize,
    memo: HashMap<Stamp, String>,
}

impl State {
    /// The background clip yields to a person's job (unless a call waits on
    /// it): it is cancelled and queued again.
    fn yield_background(&self) {
        if let Some((_, f)) = &self.background
            && f.waiters.load(Ordering::Acquire) == 0
        {
            f.yielded.store(true, Ordering::Release);
            f.cancel.store(true, Ordering::Release);
        }
    }
}

pub struct Transcripts {
    root: PathBuf,
    objects: PathBuf,
    hooks: Hooks,
    state: Mutex<State>,
    wake: Condvar,
    listeners: Mutex<Vec<async_channel::Sender<()>>>,
}

/// See [`Transcripts::ahead`].
pub struct Ahead(Arc<Transcripts>);
impl Drop for Ahead {
    fn drop(&mut self) {
        self.0.state().foreground -= 1;
        self.0.wake.notify_all();
    }
}

static SHARED: OnceLock<Arc<Transcripts>> = OnceLock::new();

/// Starts the app's service: transcripts under `profile`, the background
/// queue held while `busy` says so.
pub fn install(profile: &Path, busy: Box<dyn Fn() -> bool + Send + Sync>) -> Arc<Transcripts> {
    SHARED
        .get_or_init(|| Transcripts::start(profile, real_hooks(busy)))
        .clone()
}
/// The app's service, started for `profile` if no window started it (a
/// headless MCP host has no viewer to wait for).
pub fn shared(profile: &Path) -> Arc<Transcripts> {
    install(profile, Box::new(|| false))
}
pub fn get() -> Option<Arc<Transcripts>> {
    SHARED.get().cloned()
}

fn real_hooks(busy: Box<dyn Fn() -> bool + Send + Sync>) -> Hooks {
    Hooks {
        resolve: Box::new(|words, language, project| {
            let r = transcription::resolve(words, language, project)?;
            Ok((r.cache_id(), r.language.unwrap_or_else(|| "auto".into())))
        }),
        run: Box::new(|request, cancel, progress| {
            transcription::transcribe(request, cancel, progress)
        }),
        hear: Box::new(hear),
        // The aligner a new model brings is worth waiting for: a transcript
        // made before it lands would be made again with it.
        busy: Box::new(move || {
            busy() || transcription::store().is_some_and(|s| s.aligner_arriving())
        }),
        enabled: Box::new(|project| {
            transcription::store()
                .is_some_and(|s| s.transcribes_on_import() && transcription::can_transcribe(true, Some(project)))
        }),
        on_battery: Box::new(on_battery),
    }
}

/// The voice check: the whole file up to six minutes of audio, else 24
/// slices of 15 s spread across it.
fn hear(path: &Path) -> Result<Option<Verdict>, String> {
    let Some(duration) = transcription::audio_duration(path)? else {
        return Ok(None);
    };
    let spans: Vec<(f64, f64)> = match duration {
        d if d > 360. => (0..24)
            .map(|i| {
                let at = (d - 15.) * f64::from(i) / 23.;
                (at, at + 15.)
            })
            .collect(),
        _ => vec![],
    };
    Ok(transcription::listen(path, &spans)?.map(|samples| pm_transcribe::vad::classify(&samples)))
}

/// Running on battery power now.
pub fn on_battery() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "IOKit", kind = "framework")]
        unsafe extern "C" {
            fn IOPSCopyPowerSourcesInfo() -> *const std::ffi::c_void;
            fn IOPSGetProvidingPowerSourceType(
                snapshot: *const std::ffi::c_void,
            ) -> *const std::ffi::c_void;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFRelease(cf: *const std::ffi::c_void);
            fn CFStringGetCString(
                s: *const std::ffi::c_void,
                buf: *mut std::ffi::c_char,
                len: isize,
                encoding: u32,
            ) -> u8;
        }
        // SAFETY: the snapshot is released after its (non-owned) type string
        // is copied out.
        unsafe {
            let snapshot = IOPSCopyPowerSourcesInfo();
            if snapshot.is_null() {
                return false;
            }
            let kind = IOPSGetProvidingPowerSourceType(snapshot);
            let mut buf = [0 as std::ffi::c_char; 64];
            let ok =
                !kind.is_null() && CFStringGetCString(kind, buf.as_mut_ptr(), 64, 0x0800_0100) != 0;
            CFRelease(snapshot);
            ok && std::ffi::CStr::from_ptr(buf.as_ptr()).to_bytes() == b"Battery Power"
        }
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// A file name part made only of safe characters.
fn safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_start_matches('.')
        .to_owned()
}
fn stamp(path: &Path) -> std::io::Result<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a file"));
    }
    Ok(Stamp {
        path: path.to_owned(),
        len: meta.len(),
        modified_ns: i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
        inode: meta.ino(),
    })
}
/// The sampled content hash of a linked file (see the module notes).
fn fingerprint(path: &Path, stamp: &Stamp) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = blake3::Hasher::new_derive_key("powermove transcript content v1");
    hash.update(&stamp.len.to_le_bytes());
    hash.update(&(stamp.modified_ns.div_euclid(1_000_000_000) as i64).to_le_bytes());
    let mut read_at = |at: u64, len: u64, hash: &mut blake3::Hasher| -> std::io::Result<()> {
        file.seek(SeekFrom::Start(at))?;
        let mut buf = vec![0; len as usize];
        file.read_exact(&mut buf)?;
        hash.update(&buf);
        Ok(())
    };
    if stamp.len <= HASH_WHOLE {
        read_at(0, stamp.len, &mut hash)?;
    } else {
        const EDGE: u64 = 4 << 20;
        const SLICE: u64 = 64 << 10;
        read_at(0, EDGE, &mut hash)?;
        let middle = stamp.len - 2 * EDGE - SLICE;
        for i in 0..32u64 {
            read_at(EDGE + middle * i / 31, SLICE, &mut hash)?;
        }
        read_at(stamp.len - EDGE, EDGE, &mut hash)?;
    }
    Ok(format!("fp-{}", &hash.finalize().to_hex()[..40]))
}
/// A transcript's language part: the language handed to the model.
fn key(content: &str, model: &str, language: &str, span: Option<(f64, f64)>) -> String {
    let base = format!("{content}/{}.{}", safe(model), safe(language));
    match span {
        None => base,
        Some((start, end)) => format!(
            "{base}.{}-{}",
            (start * 1000.).round() as i64,
            if end.is_finite() {
                (end * 1000.).round().to_string()
            } else {
                "end".into()
            }
        ),
    }
}
/// The segments and words of `transcript` within source seconds
/// `start`–`end`: a whole-file transcript serving a call for one span.
fn within(transcript: &Transcript, start: f64, end: f64) -> Transcript {
    let middle = |a: f64, b: f64| {
        let m = (a + b) / 2.;
        m >= start && m < end
    };
    let segments = transcript
        .segments
        .iter()
        .filter(|s| s.end > start && s.start < end)
        .filter_map(|s| {
            let mut s = s.clone();
            if !s.words.is_empty() {
                s.words.retain(|w| middle(w.start, w.end));
                if s.words.is_empty() {
                    return None;
                }
                s.text = s
                    .words
                    .iter()
                    .map(|w| w.text.trim())
                    .collect::<Vec<_>>()
                    .join(" ");
                s.start = s.words[0].start;
                s.end = s.words[s.words.len() - 1].end;
            } else if !middle(s.start, s.end) {
                return None;
            }
            Some(s)
        })
        .collect();
    Transcript {
        duration: (end.min(transcript.duration) - start).max(0.),
        segments,
        ear: None,
        ..transcript.clone()
    }
}

impl Transcripts {
    pub fn start(profile: &Path, hooks: Hooks) -> Arc<Self> {
        let service = Arc::new(Self {
            root: profile.join(FOLDER),
            objects: crate::media::objects_dir(profile),
            hooks,
            state: Mutex::default(),
            wake: Condvar::new(),
            listeners: Mutex::default(),
        });
        let queue = Arc::downgrade(&service);
        std::thread::Builder::new()
            .name("pm-transcripts".into())
            .spawn(move || {
                set_thread_qos();
                while let Some(service) = queue.upgrade() {
                    let Some(next) = service.next() else { return };
                    service.work(next);
                }
            })
            .expect("transcripts thread");
        service
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Wakes the Project panels: a clip's status changed.
    fn changed(&self) {
        self.listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|tx| !tx.is_closed() && !matches!(tx.try_send(()), Err(e) if e.is_closed()));
    }
    /// Told (at most once per wake) whenever a clip's status changes.
    pub fn subscribe(&self) -> async_channel::Receiver<()> {
        let (tx, rx) = async_channel::bounded(1);
        self.listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tx);
        rx
    }
    fn set_status(&self, item: &Imported, status: Status) {
        let before = self
            .state()
            .status
            .insert((item.project.clone(), item.asset.clone()), status);
        if before != Some(status) {
            crate::diag::line(
                serde_json::json!({"transcript":format!("{status:?}"),"asset":item.asset}),
            );
            self.changed();
        }
    }
    /// The queue's status of a project's clip, if it was imported here.
    pub fn status(&self, project: &str, asset: &str) -> Option<Status> {
        self.state()
            .status
            .get(&(project.to_owned(), asset.to_owned()))
            .copied()
    }

    /// The project's audio and video media now (asset, kind, original).
    /// The first look at a project only notes what it has; later looks
    /// queue each clip that is new or whose original changed (an import by
    /// any route: the Project panel, a drop, an agent, a linked folder; a
    /// replace or relink). Not those that are `brought`, which others have in
    /// the shared project: they imported them, and everyone reading them again
    /// would have the team pay for each. Returns all that are new.
    pub fn observe(
        &self,
        project: &str,
        media: Vec<(String, String, PathBuf)>,
        brought: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let now: HashSet<(String, PathBuf)> = media
            .into_iter()
            .filter(|(_, kind, _)| matches!(kind.as_str(), "video" | "audio"))
            .map(|(asset, _, path)| (asset, path))
            .collect();
        let mut state = self.state();
        let Some(before) = state.seen.insert(project.to_owned(), now.clone()) else {
            return vec![];
        };
        let mut added: Vec<_> = now.difference(&before).cloned().collect();
        added.sort();
        let new = added.iter().map(|(asset, _)| asset.clone()).collect();
        if added.is_empty() || !(self.hooks.enabled)(project) {
            return new;
        }
        added.retain(|(asset, _)| !brought(asset));
        for (asset, path) in added {
            let item = Imported {
                project: project.to_owned(),
                asset,
                path,
            };
            if !state.queue.contains(&item) {
                state.queue.push_back(item.clone());
                state
                    .status
                    .insert((item.project, item.asset), Status::Waiting);
            }
        }
        drop(state);
        self.changed();
        self.wake.notify_all();
        new
    }
    /// The viewer plays or draws, or something exports.
    pub(crate) fn busy(&self) -> bool {
        (self.hooks.busy)()
    }

    /// The content name of the file at `path` (see the module notes).
    pub(crate) fn content(&self, path: &Path) -> std::io::Result<String> {
        if path.parent() == Some(self.objects.as_path())
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
        {
            std::fs::metadata(path)?;
            return Ok(format!("obj-{}", safe(name)));
        }
        let stamp = stamp(path)?;
        if let Some(content) = self.state().memo.get(&stamp) {
            return Ok(content.clone());
        }
        let content = fingerprint(path, &stamp)?;
        // Changed while it was read: not remembered.
        if self::stamp(path).ok().as_ref() == Some(&stamp) {
            let mut state = self.state();
            if state.memo.len() > 50_000 {
                state.memo.clear();
            }
            state.memo.insert(stamp, content.clone());
        }
        Ok(content)
    }
    fn file(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.json"))
    }
    fn load(&self, key: &str) -> Option<Transcript> {
        let bytes = std::fs::read(self.file(key)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
    fn store(&self, key: &str, transcript: &Transcript) {
        let file = self.file(key);
        let Some(dir) = file.parent() else { return };
        let staged = dir.join(format!(".{}.tmp", std::process::id()));
        let saved = std::fs::create_dir_all(dir)
            .and_then(|()| std::fs::write(&staged, serde_json::to_vec(transcript)?))
            .and_then(|()| std::fs::rename(&staged, &file));
        if let Err(e) = saved {
            let _ = std::fs::remove_file(&staged);
            eprintln!("[transcripts] not kept: {e}");
        }
    }
    /// The voice check's verdict for `content`, if it was heard before.
    fn heard(&self, content: &str) -> Option<&'static str> {
        let bytes = std::fs::read(self.root.join(content).join("heard.json")).ok()?;
        let heard: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        if heard["version"] != VAD_VERSION {
            return None;
        }
        match heard["verdict"].as_str()? {
            "speech" => Some("speech"),
            "no-speech" => Some("no-speech"),
            "silent" => Some("silent"),
            "no-audio" => Some("no-audio"),
            _ => None,
        }
    }
    fn note_heard(&self, content: &str, verdict: &str) {
        let dir = self.root.join(content);
        let body = serde_json::json!({"version":VAD_VERSION,"verdict":verdict});
        let _ = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(dir.join("heard.json"), body.to_string()));
    }

    /// `request`'s transcript: from the cache, from a job of the same clip
    /// that is running, else transcribed now, ahead of the background queue.
    /// Blocking: call it off the main thread.
    pub fn transcribe(
        &self,
        request: Request,
        cancel: Arc<AtomicBool>,
        mut progress: impl FnMut(f64) + Send + 'static,
    ) -> Result<Transcript, Failure> {
        let (model, language) =
            (self.hooks.resolve)(request.word_timestamps, request.language.as_deref(), request.project.as_deref())?;
        let Ok(content) = self.content(&request.path) else {
            return (self.hooks.run)(request, cancel, Box::new(progress));
        };
        let whole = key(&content, &model, &language, None);
        let span = (request.start.is_some() || request.end.is_some()).then(|| {
            (
                request.start.unwrap_or(0.),
                request.end.unwrap_or(f64::INFINITY),
            )
        });
        let clip = |t: Transcript| match span {
            Some((start, end)) => within(&t, start, end),
            None => t,
        };
        // A span that is most of its file: the whole file is transcribed, once
        // for the span, the import's own job and every later call.
        let whole_file = span.is_none_or(|(start, end)| {
            transcription::audio_duration(&request.path)
                .ok()
                .flatten()
                .is_some_and(|d| d > 0. && end.min(d) - start.max(0.) >= d / 2.)
        });
        if let Some(t) = self.load(&whole) {
            crate::diag::line(serde_json::json!({"transcript":"cached","key":whole}));
            return Ok(clip(t));
        }
        let own = match span {
            Some(span) if !whole_file => key(&content, &model, &language, Some(span)),
            _ => whole.clone(),
        };
        if own != whole
            && let Some(t) = self.load(&own)
        {
            return Ok(t);
        }
        let (flight, started) = {
            let mut state = self.state();
            let running = state
                .flights
                .get(&whole)
                .map(|f| (f.clone(), true))
                .or_else(|| state.flights.get(&own).map(|f| (f.clone(), false)));
            match running {
                Some((flight, is_whole)) => {
                    flight.waiters.fetch_add(1, Ordering::AcqRel);
                    (Some((flight, is_whole)), None)
                }
                None => {
                    state.yield_background();
                    // Its caller's Cancel cancels it.
                    let flight = Flight::new(cancel.clone());
                    state.flights.insert(own.clone(), flight.clone());
                    state.foreground += 1;
                    (None, Some(flight))
                }
            }
        };
        if let Some((flight, is_whole)) = flight {
            self.wake.notify_all();
            let answer = flight.wait(&cancel, &mut progress);
            flight.waiters.fetch_sub(1, Ordering::AcqRel);
            return answer.map(|t| if is_whole { clip(t) } else { t });
        }
        let flight = started.expect("started above");
        let report = flight.clone();
        let answer = (self.hooks.run)(
            Request {
                background: None,
                start: request.start.filter(|_| !whole_file),
                end: request.end.filter(|_| !whole_file),
                ..request
            },
            cancel,
            Box::new(move |p| {
                report.progress.store(p.to_bits(), Ordering::Relaxed);
                progress(p);
            }),
        );
        if let Ok(t) = &answer {
            self.store(&own, t);
        }
        {
            let mut state = self.state();
            state.flights.remove(&own);
            state.foreground -= 1;
        }
        flight.settle(answer.clone());
        self.wake.notify_all();
        answer.map(|t| if whole_file { clip(t) } else { t })
    }

    /// Keeps the background queue off the transcription worker while the
    /// guard lives, for a job in more than one step.
    pub fn ahead(self: &Arc<Self>) -> Ahead {
        let mut state = self.state();
        state.foreground += 1;
        state.yield_background();
        Ahead(self.clone())
    }

    /// Frees the transcription worker of the background clip for a job that
    /// was put on it directly. A clip held while something exports would
    /// otherwise keep the worker from the export's own check of its file.
    pub fn yield_background(&self) {
        self.state().yield_background();
    }

    /// The next queued clip, once the queue may run: blocks until then.
    /// `None` when the service is gone.
    fn next(self: &Arc<Self>) -> Option<Imported> {
        let mut state = self.state();
        loop {
            if state.foreground == 0
                && !(self.hooks.busy)()
                && let Some(at) = state.queue.iter().position(|item| (self.hooks.enabled)(&item.project))
            {
                return state.queue.remove(at);
            }
            // Polled: playback, exports and the setting don't call in.
            state = self
                .wake
                .wait_timeout(state, Duration::from_millis(500))
                .unwrap_or_else(|e| e.into_inner())
                .0;
            if Arc::strong_count(self) <= 1 {
                return None;
            }
        }
    }

    /// Holds a background clip between audio blocks while the viewer is
    /// busy or anything exports, and on battery runs it at half speed. Once a
    /// call waits on it, it runs on as that call's own job would.
    fn gate(self: &Arc<Self>, flight: &Arc<Flight>) -> Gate {
        let service = Arc::downgrade(self);
        let job = flight.job.clone();
        let flight = Arc::downgrade(flight);
        let worked_since = Mutex::new(Instant::now());
        Gate(Arc::new(move |cancel: &AtomicBool| {
            let (Some(service), Some(flight)) = (service.upgrade(), flight.upgrade()) else {
                return;
            };
            let worked = worked_since.lock().map(|t| t.elapsed()).unwrap_or_default();
            if (service.hooks.on_battery)() && flight.waiters.load(Ordering::Acquire) == 0 {
                std::thread::sleep(worked.min(Duration::from_secs(2)));
            }
            let mut held = false;
            while !cancel.load(Ordering::Acquire)
                && flight.waiters.load(Ordering::Acquire) == 0
                && (service.hooks.busy)()
            {
                if !held {
                    held = true;
                    crate::diag::line(serde_json::json!({"transcript":"held"}));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if held {
                crate::diag::line(serde_json::json!({"transcript":"resumed"}));
            }
            flight.job.set(match flight.waiters.load(Ordering::Acquire) {
                0 if (service.hooks.on_battery)() => Class::Background,
                0 => Class::Utility,
                _ => Class::Waited,
            });
            if let Ok(mut t) = worked_since.lock() {
                *t = Instant::now();
            }
        }), job)
    }

    /// One queued clip: from the cache, skipped when no one speaks in it,
    /// else transcribed.
    fn work(self: &Arc<Self>, item: Imported) {
        let Ok(content) = self.content(&item.path) else {
            return self.set_status(&item, Status::Failed);
        };
        let (model, language) = match (self.hooks.resolve)(false, None, Some(&item.project)) {
            Ok(found) => found,
            Err(_) => return self.set_status(&item, Status::Failed),
        };
        let whole = key(&content, &model, &language, None);
        if self.file(&whole).is_file() {
            return self.set_status(&item, Status::Ready);
        }
        let verdict = match self.heard(&content) {
            Some(verdict) => verdict,
            None => {
                self.set_status(&item, Status::Transcribing(0));
                let verdict = match (self.hooks.hear)(&item.path) {
                    Ok(None) => "no-audio",
                    Ok(Some(Verdict::Silent)) => "silent",
                    Ok(Some(Verdict::NoSpeech)) => "no-speech",
                    Ok(Some(Verdict::Speech)) => "speech",
                    Err(_) => return self.set_status(&item, Status::Failed),
                };
                self.note_heard(&content, verdict);
                verdict
            }
        };
        if verdict != "speech" {
            return self.set_status(&item, Status::NoSpeech);
        }
        let flight = {
            let mut state = self.state();
            if let Some(running) = state.flights.get(&whole).cloned() {
                // A person's job of this clip is running: it fills the cache.
                drop(state);
                self.set_status(&item, Status::Transcribing(0));
                let done = running.wait(&AtomicBool::new(false), &mut |_| {});
                let status = if done.is_ok() {
                    Status::Ready
                } else {
                    Status::Failed
                };
                return self.set_status(&item, status);
            }
            let flight = Flight::new(Arc::default());
            state.flights.insert(whole.clone(), flight.clone());
            state.background = Some((whole.clone(), flight.clone()));
            flight
        };
        let _in = flight.job.enter();
        self.set_status(&item, Status::Transcribing(0));
        let shown = AtomicU64::new(0);
        let (service, report, seen) = (Arc::downgrade(self), flight.clone(), item.clone());
        let answer = (self.hooks.run)(
            Request {
                path: item.path.clone(),
                start: None,
                end: None,
                language: None,
                word_timestamps: false,
                background: Some(self.gate(&flight)),
                project: Some(item.project.clone()),
            },
            flight.cancel.clone(),
            Box::new(move |p| {
                report.progress.store(p.to_bits(), Ordering::Relaxed);
                // In tens: each step republishes the panels (main-thread work).
                let percent = (p.clamp(0., 1.) * 10.).floor() as u64 * 10;
                if percent > shown.swap(percent, Ordering::Relaxed)
                    && let Some(service) = service.upgrade()
                {
                    service.set_status(&seen, Status::Transcribing(percent.min(90) as u8));
                }
            }),
        );
        if let Ok(t) = &answer {
            self.store(&whole, t);
            // Dialogue perception is read now too, so agents' reads of this
            // clip answer from its cache (a word-timed transcript only).
            if t.timing == "word"
                && let Some(profile) = self.root.parent()
            {
                let gate = self.gate(&flight);
                (gate.0)(&flight.cancel);
                let _ = crate::dialogue::reading(
                    &item.path,
                    profile,
                    t,
                    None,
                    flight.cancel.clone(),
                    Some(gate),
                );
            }
        }
        let yielded =
            matches!(answer, Err(Failure::Cancelled)) && flight.yielded.load(Ordering::Acquire);
        {
            let mut state = self.state();
            state.flights.remove(&whole);
            state.background = None;
            if yielded {
                state.queue.push_front(item.clone());
            }
        }
        flight.settle(answer.clone());
        self.set_status(
            &item,
            match answer {
                Ok(_) => Status::Ready,
                Err(_) if yielded => Status::Waiting,
                Err(_) => Status::Failed,
            },
        );
    }
}

/// A background queue's own thread runs at utility QoS.
pub(crate) fn set_thread_qos() {
    #[cfg(target_os = "macos")]
    // SAFETY: sets the calling thread's QoS class; no pointers involved.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

#[cfg(test)]
#[path = "transcripts_tests.rs"]
mod tests;
