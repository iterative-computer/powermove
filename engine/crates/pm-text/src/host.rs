//! Hosting the font registry for the threads that render (plan section 12,
//! RFC 16).
//!
//! The registry lives behind a [`FontService`]. On macOS AppKit requires
//! the main thread. Linux can serve from any thread. The threads that render (the viewer presenter's render
//! thread, the job engine's lanes) lay text out with level 1 layout over a
//! [`ReplayResolver`] holding the registry's answers and the **full** font
//! files (outlines for drawing), as `pm-wasm` replays them over subsets: the
//! layouts agree glyph for glyph.
//!
//! A query the replay has no answer for is asked of the main thread through a
//! [`FontBroker`]: the asking thread queues the queries, wakes the main
//! thread (the host's `pump`), and waits for the reply with a bounded
//! timeout. The main thread never waits for a render thread, so this cannot
//! deadlock; a main thread that does not answer in time (or a registry that
//! cannot be created) makes the render fail visibly ([`FontHealth`]), never
//! draw text with missing fonts.
//!
//! A project that carries its own fonts is drawn with them
//! ([`FontBroker::for_project`]): each question names the [`FontSet`] it is
//! asked with, so two open projects each get their own file of one family.
//! A set lives as long as something can still ask with it: the registry
//! forgets it, with every face and byte of it, once its project is closed
//! ([`FontBroker::set_project_fonts`]) and no layout holds it.
//!
//! Installed fonts and a project's set change the generation the broker
//! reports, and a renderer whose fonts are of an older generation installs
//! fresh ones.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crate::answers::{Answers, Query, ReplayResolver};
use crate::font::{FaceId, FaceInfo, FontBytes, FontDesc, FontResolver};
use crate::project_fonts::FontSet;

/// How long a question may wait for the service's thread to take it up. Once
/// taken it is waited for while it is being answered (a loaded machine makes
/// the first fallback manifest, about 0.6 s, take much longer): only a
/// service whose thread never reaches the question fails it.
pub const ASK_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest a question being answered is waited for.
const ANSWER_LIMIT: Duration = Duration::from_secs(600);

/// Whose fonts text is drawn with.
#[derive(Clone, Debug)]
pub enum FontsFor {
    /// An open project's, whatever they are when asked.
    Project(u64),
    /// A job's, as they were when it was made (`None`: the project carried
    /// none), whether or not its project has changed or closed since.
    Job(Option<Arc<FontSet>>),
}

/// Questions a rendering thread has for the registry.
pub struct FontAsk {
    pub queries: Vec<Query>,
    /// Faces (blob, index) whose full bytes are wanted.
    pub blobs: Vec<(String, u32)>,
    /// The project's own fonts the questions are asked with.
    pub project: Option<Arc<FontSet>>,
    reply: SyncSender<Result<FontReply, String>>,
}

/// The registry's answer: records and answers, and the full bytes of every
/// face they name (shared, never copied).
#[derive(Default)]
pub struct FontReply {
    pub generation: u64,
    pub answers: Answers,
    pub fonts: Vec<(String, u32, FontBytes)>,
    /// Where each of those fonts came from, by blob.
    pub origins: HashMap<String, FontOrigin>,
}

/// Where a face's bytes came from.
#[derive(Clone, Default)]
pub struct FontOrigin {
    /// A file in one of macOS's own folders.
    pub system: bool,
    /// The font file, when the face reads a sanitized copy of it.
    pub file: Option<FontBytes>,
}

impl std::fmt::Debug for FontReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontReply")
            .field("generation", &self.generation)
            .field("answers", &self.answers.answers.len())
            .field("faces", &self.answers.faces.len())
            .field("fonts", &self.fonts.len())
            .finish()
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// A project, the source of a model, and the text it produced.
#[cfg(target_os = "linux")]
pub type ModelText = Arc<dyn Fn(u64, &str, Option<&str>, f32, &str) + Send + Sync>;

struct Shared {
    #[cfg(target_os = "linux")]
    model_text: Mutex<Option<ModelText>>,
    asks: Mutex<VecDeque<FontAsk>>,
    wake: Mutex<Option<Wake>>,
    generation: AtomicU64,
    closed: AtomicBool,
    asked: AtomicU64,
    answered: AtomicU64,
    failed: AtomicU64,
    /// The service's turns: each takes every question queued before it.
    turns: AtomicU64,
    /// The open projects' own fonts, by [`FontBroker::for_project`]'s id.
    projects: Mutex<HashMap<u64, Arc<FontSet>>>,
    /// Those jobs draw with ([`FontBroker::holding`]).
    held: Mutex<Vec<Weak<FontSet>>>,
}

/// The rendezvous between rendering threads and the font service. A handle
/// made by [`Self::for_project`] asks as that project, with the fonts it
/// carries; any other asks with the installed fonts alone.
#[derive(Clone)]
pub struct FontBroker {
    shared: Arc<Shared>,
    project: Option<u64>,
    /// Asks with these whatever its project has now ([`Self::holding`]).
    held: Option<Arc<FontSet>>,
}

impl std::fmt::Debug for FontBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontBroker")
            .field("generation", &self.generation())
            .field("project", &self.project)
            .field("closed", &self.shared.closed.load(Ordering::Relaxed))
            .finish()
    }
}

impl Default for FontBroker {
    fn default() -> Self {
        Self::new()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `generation` of the installed fonts with a project's own fonts beside
/// them.
fn with_project(generation: u64, fonts: Option<&FontSet>) -> u64 {
    generation.wrapping_add(fonts.map_or(0, |f| f.version() << 32))
}

impl FontBroker {
    /// Whether both ask the same font service.
    pub fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    pub fn new() -> Self {
        FontBroker {
            project: None,
            held: None,
            shared: Arc::new(Shared {
            #[cfg(target_os = "linux")]
            model_text: Mutex::default(),
            asks: Mutex::new(VecDeque::new()),
            wake: Mutex::new(None),
            generation: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            asked: AtomicU64::new(0),
            answered: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            turns: AtomicU64::new(0),
            projects: Mutex::new(HashMap::new()),
            held: Mutex::default(),
        })}
    }

    /// Let the project host record families computed while a model runs.
    #[cfg(target_os = "linux")]
    pub fn set_model_text(&self, record: ModelText) {
        *lock(&self.shared.model_text) = Some(record);
    }

    #[cfg(target_os = "linux")]
    pub fn model_text(&self, source: &str, family: Option<&str>, weight: f32, words: &str) {
        if let Some(project) = self.project {
            let record = lock(&self.shared.model_text).clone();
            if let Some(record) = record {
                record(project, source, family, weight, words);
            }
        }
    }

    /// What wakes the font service's thread (the host's sink: it calls
    /// `pump`, which answers the queued asks).
    pub fn set_wake(&self, wake: Wake) {
        *self.shared.wake.lock().unwrap_or_else(|e| e.into_inner()) = Some(wake);
    }

    /// This broker, asking as `project`: the id the open document has in this
    /// process (the kernel's `doc_id`). The id saved in a project is not
    /// one: two copies of a file have the same.
    pub fn for_project(&self, project: u64) -> Self {
        FontBroker {
            shared: self.shared.clone(),
            project: Some(project),
            held: None,
        }
    }

    /// This broker, asking for no project.
    pub fn for_none(&self) -> Self {
        FontBroker {
            shared: self.shared.clone(),
            project: None,
            held: None,
        }
    }

    /// This broker, asking with `fonts` until it is dropped, whether or not
    /// the project they are of is still open.
    pub fn holding(&self, fonts: Arc<FontSet>) -> Self {
        {
            let mut held = lock(&self.shared.held);
            held.retain(|set| set.strong_count() > 0);
            if !held.iter().any(|set| set.as_ptr() == Arc::as_ptr(&fonts)) {
                held.push(Arc::downgrade(&fonts));
            }
        }
        FontBroker {
            held: Some(fonts),
            ..self.for_none()
        }
    }

    /// This broker, asking with `fonts`.
    pub fn with(&self, fonts: &FontsFor) -> Self {
        match fonts {
            FontsFor::Project(project) => self.for_project(*project),
            FontsFor::Job(Some(set)) => self.holding(set.clone()),
            FontsFor::Job(None) => self.for_none(),
        }
    }

    /// The project this handle asks as.
    pub fn project(&self) -> Option<u64> {
        self.project
    }

    /// Gives `project` its own fonts, or none: when it closes, or carries
    /// none. True when what the project draws with changed. Takes effect in
    /// every handle of the project at once, and in no other project; whoever
    /// drew with the earlier ones is told ([`crate::system_fonts::on_change`]).
    pub fn set_project_fonts(&self, project: u64, fonts: Option<Arc<FontSet>>) -> bool {
        let old = {
            let mut projects = lock(&self.shared.projects);
            let digest = |set: Option<&Arc<FontSet>>| set.map(|s| s.digest().to_owned());
            if digest(projects.get(&project)) == digest(fonts.as_ref()) {
                return false;
            }
            match fonts {
                Some(fonts) => projects.insert(project, fonts),
                None => projects.remove(&project),
            }
        };
        if old.is_some() {
            drop(old);
            self.sweep();
        }
        crate::system_fonts::tell();
        true
    }

    /// The fonts this handle's project carries.
    pub fn project_fonts(&self) -> Option<Arc<FontSet>> {
        if self.held.is_some() {
            return self.held.clone();
        }
        lock(&self.shared.projects)
            .get(&self.project?)
            .cloned()
    }

    /// Has the service drop the sets nothing holds any more
    /// ([`FontSource::use_fonts`]), by a question that asks nothing.
    fn sweep(&self) {
        let (reply, _) = sync_channel(1);
        lock(&self.shared.asks).push_back(FontAsk {
            queries: Vec::new(),
            blobs: Vec::new(),
            project: None,
            reply,
        });
        let wake = lock(&self.shared.wake).clone();
        if let Some(wake) = wake {
            wake();
        }
    }

    /// The registry generation the service last reported, moved on by every
    /// change of the installed fonts since ([`crate::system_fonts`]): a
    /// renderer's fonts are then of an older generation whether or not the
    /// service has answered anything since. With a project's own fonts it is
    /// one no other project and no earlier fonts of this one ever have.
    pub fn generation(&self) -> u64 {
        self.generation_with(self.project_fonts().as_deref())
    }

    /// Whether `generation` is what some open project or job, or none, draws
    /// with now.
    pub fn is_current(&self, generation: u64) -> bool {
        let is = |set: &FontSet| generation == self.generation_with(Some(set));
        generation == self.generation_with(None)
            || lock(&self.shared.projects).values().any(|set| is(set))
            || (lock(&self.shared.held).iter()).any(|set| set.upgrade().is_some_and(|set| is(&set)))
    }

    fn generation_with(&self, fonts: Option<&FontSet>) -> u64 {
        with_project(
            self.shared
                .generation
                .load(Ordering::Acquire)
                .wrapping_add(crate::system_fonts::epoch()),
            fonts,
        )
    }

    pub fn set_generation(&self, generation: u64) {
        self.shared.generation.store(generation, Ordering::Release);
    }

    /// `(asked, answered, failed)` asks, for status and tests.
    pub fn counts(&self) -> (u64, u64, u64) {
        (
            self.shared.asked.load(Ordering::Relaxed),
            self.shared.answered.load(Ordering::Relaxed),
            self.shared.failed.load(Ordering::Relaxed),
        )
    }

    /// Asks the registry, with the project's fonts, and waits for its answer:
    /// at most `timeout` for the service to take the question up, then while
    /// it answers it. Called on a rendering thread, never on the service's
    /// own thread.
    pub fn ask(
        &self,
        queries: Vec<Query>,
        blobs: Vec<(String, u32)>,
        timeout: Duration,
    ) -> Result<FontReply, String> {
        self.ask_with(self.project_fonts(), queries, blobs, timeout)
    }

    /// [`Self::ask`] with `project` rather than the fonts the project has
    /// now: face ids mean something only beside the set they were given with.
    fn ask_with(
        &self,
        project: Option<Arc<FontSet>>,
        queries: Vec<Query>,
        blobs: Vec<(String, u32)>,
        timeout: Duration,
    ) -> Result<FontReply, String> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Err("the engine's font service has stopped".into());
        }
        let (reply, rx) = sync_channel(1);
        // Any turn after this one has taken the question (each takes all
        // queued); read before queuing, so a turn is never missed.
        let queued_at = self.shared.turns.load(Ordering::Acquire);
        self.shared.asked.fetch_add(1, Ordering::Relaxed);
        self.shared
            .asks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(FontAsk {
                queries,
                blobs,
                project,
                reply,
            });
        let wake = self
            .shared
            .wake
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match wake {
            Some(wake) => wake(),
            None => {
                self.shared.failed.fetch_add(1, Ordering::Relaxed);
                return Err("the engine has no font service".into());
            }
        }
        let asked = std::time::Instant::now();
        let outcome = loop {
            match rx.recv_timeout(Duration::from_millis(100).min(timeout)) {
                Ok(answer) => break answer,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    break Err("the engine's font service stopped before it answered".into());
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
            let taken = self.shared.turns.load(Ordering::Acquire) != queued_at;
            if !taken && asked.elapsed() >= timeout {
                break Err(format!(
                    "the engine's font service did not take the question within {} s \
                     (the thread that answers fonts was busy)",
                    timeout.as_secs()
                ));
            }
            if taken && asked.elapsed() >= ANSWER_LIMIT {
                break Err(format!(
                    "the engine's font service was still answering after {} s",
                    ANSWER_LIMIT.as_secs()
                ));
            }
        };
        match outcome {
            Ok(reply) => {
                self.shared.answered.fetch_add(1, Ordering::Relaxed);
                Ok(reply)
            }
            Err(error) => {
                self.shared.failed.fetch_add(1, Ordering::Relaxed);
                Err(error)
            }
        }
    }

    /// The queued asks (the service's thread answers them).
    pub fn take_asks(&self) -> Vec<FontAsk> {
        let asks: Vec<FontAsk> = self
            .shared
            .asks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        if !asks.is_empty() {
            self.shared.turns.fetch_add(1, Ordering::AcqRel);
        }
        asks
    }

    /// Stops the broker: queued and later asks fail at once (a closing
    /// engine never leaves a rendering thread waiting).
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Release);
        for ask in self.take_asks() {
            let _ = ask
                .reply
                .send(Err("the engine's font service has stopped".into()));
        }
    }
}

impl FontAsk {
    /// Answers with `answer` (the service's thread).
    pub fn answer(self, answer: Result<FontReply, String>) {
        let _ = self.reply.send(answer);
    }
}

/// What a source of registry answers must do (the font service; tests use a
/// registry directly).
pub trait FontSource {
    /// The generation of the installed fonts.
    fn generation(&self) -> u64;
    /// Answers what follows with a project's own fonts beside the installed
    /// ones, or with the installed ones alone, and forgets every set nothing
    /// else holds.
    fn use_fonts(&mut self, project: Option<&Arc<FontSet>>);
    fn answer(&mut self, queries: &[Query]) -> Result<Answers, String>;
    /// The full bytes of a blob.
    fn blob(&self, key: &str) -> Option<FontBytes>;
    /// Where a blob came from.
    fn origin(&self, _key: &str) -> FontOrigin {
        FontOrigin::default()
    }
}

/// Answers every queued ask from `source` (on the service's thread).
pub fn serve(source: &mut dyn FontSource, asks: Vec<FontAsk>) {
    for ask in asks {
        source.use_fonts(ask.project.as_ref());
        let result = (|| {
            let answers = if ask.queries.is_empty() {
                Answers::default()
            } else {
                source.answer(&ask.queries)?
            };
            let mut wanted: Vec<(String, u32)> = answers
                .faces
                .iter()
                .map(|f| (f.blob.clone(), f.index))
                .chain(ask.blobs.iter().cloned())
                .collect();
            wanted.sort();
            wanted.dedup();
            let mut fonts = Vec::with_capacity(wanted.len());
            let mut origins = HashMap::new();
            for (blob, index) in wanted {
                let bytes = source
                    .blob(&blob)
                    .ok_or_else(|| format!("the registry has no font {blob}"))?;
                origins.insert(blob.clone(), source.origin(&blob));
                fonts.push((blob, index, bytes));
            }
            Ok(FontReply {
                generation: with_project(source.generation(), ask.project.as_deref()),
                answers,
                fonts,
                origins,
            })
        })();
        ask.answer(result);
    }
}

/// Whether the fonts of one renderer met a failure (a render that used them
/// must not be shown).
#[derive(Clone, Debug, Default)]
pub struct FontHealth(Arc<Mutex<Option<String>>>);

impl FontHealth {
    /// The failure since the last call, cleared.
    pub fn take_failure(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Whether a failure is recorded (later asks fail at once until it is
    /// taken: one unanswered ask must not stall a frame per glyph run).
    pub fn failed(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Records a failure (the first since the last take is kept).
    pub fn fail(&self, why: String) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(why);
        }
    }
}

/// A replay of the registry's answers over full fonts that asks the registry
/// for what it lacks.
pub struct BrokerResolver {
    inner: ReplayResolver,
    broker: FontBroker,
    /// The project's fonts when this was made: a replay is of one set.
    project: Option<Arc<FontSet>>,
    origins: HashMap<String, FontOrigin>,
    health: FontHealth,
    timeout: Duration,
}

impl BrokerResolver {
    pub fn new(broker: FontBroker, health: FontHealth) -> Self {
        BrokerResolver {
            inner: ReplayResolver::new(&Answers::default()),
            project: broker.project_fonts(),
            origins: HashMap::new(),
            broker,
            health,
            timeout: ASK_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The snapshot this replay uses, even if the open project has changed.
    #[cfg(target_os = "linux")]
    pub fn project_fonts(&self) -> Option<Arc<FontSet>> {
        self.project.clone()
    }

    /// The broker's generation this replay is of.
    pub fn generation(&self) -> u64 {
        self.broker.generation_with(self.project.as_deref())
    }

    /// Where the bytes of a face it gave came from.
    pub fn origin(&self, blob: &str) -> FontOrigin {
        self.origins.get(blob).cloned().unwrap_or_default()
    }

    /// Asks for the misses and missing bytes of the last lookup; true when
    /// the replay gained something.
    fn fill(&mut self) -> bool {
        let queries = std::mem::take(&mut self.inner.misses);
        let blobs: Vec<(String, u32)> = std::mem::take(&mut self.inner.pending_blobs)
            .into_iter()
            .collect();
        if queries.is_empty() && blobs.is_empty() {
            return false;
        }
        if self.health.failed() {
            return false;
        }
        let project = self.project.clone();
        match self.broker.ask_with(project, queries, blobs, self.timeout) {
            Ok(reply) => {
                self.inner.add_answers(&reply.answers);
                self.origins.extend(reply.origins);
                for (blob, index, bytes) in reply.fonts {
                    // Full fonts: read face `index` of the file.
                    self.inner.add_font(&blob, index, bytes, index);
                }
                true
            }
            Err(why) => {
                self.health.fail(why);
                false
            }
        }
    }

    /// Runs a lookup, filling the replay from the registry until it is
    /// answered (a query, then the bytes of the face it named).
    fn lookup<T>(&mut self, f: impl Fn(&mut ReplayResolver) -> Option<T>) -> Option<T> {
        for _ in 0..3 {
            self.inner.clear_reports();
            if let Some(found) = f(&mut self.inner) {
                return Some(found);
            }
            if !self.fill() {
                return None;
            }
        }
        self.inner.clear_reports();
        f(&mut self.inner)
    }
}

impl FontResolver for BrokerResolver {
    fn face(&self, id: FaceId) -> &FaceInfo {
        self.inner.face(id)
    }
    fn family(&mut self, family: &str, desc: &FontDesc) -> Option<FaceId> {
        self.lookup(|r| r.family(family, desc))
    }
    fn standard(&mut self, desc: &FontDesc) -> Option<FaceId> {
        self.lookup(|r| r.standard(desc))
    }
    fn fallback_for_char(
        &mut self,
        desc: &FontDesc,
        ch: u32,
        primary: FaceId,
        emoji: bool,
    ) -> Option<FaceId> {
        self.lookup(|r| r.fallback_for_char(desc, ch, primary, emoji))
    }
    fn last_resort(&mut self, desc: &FontDesc) -> Option<FaceId> {
        self.lookup(|r| r.last_resort(desc))
    }
    fn variable_face(&mut self, family: &str) -> Option<FaceId> {
        self.lookup(|r| r.variable_face(family))
    }
    fn em_advance(&mut self, face: FaceId, size: f32) -> Option<f32> {
        // `None` is a real answer here (advances follow `hmtx`), so only an
        // unanswered query is asked for.
        self.inner.clear_reports();
        let first = self.inner.em_advance(face, size);
        if first.is_some() || self.inner.misses.is_empty() {
            return first;
        }
        if !self.fill() {
            return None;
        }
        self.inner.clear_reports();
        self.inner.em_advance(face, size)
    }
    fn sbix_metric_rect(&mut self, face: FaceId, glyph: u32, size: f32) -> Option<[f64; 4]> {
        // As `em_advance`: `None` is a real answer (CoreText has a path).
        self.inner.clear_reports();
        let first = self.inner.sbix_metric_rect(face, glyph, size);
        if first.is_some() || self.inner.misses.is_empty() {
            return first;
        }
        if !self.fill() {
            return None;
        }
        self.inner.clear_reports();
        self.inner.sbix_metric_rect(face, glyph, size)
    }
}

#[cfg(all(target_os = "macos", feature = "system"))]
type Registry = crate::registry::CoreTextRegistry;
#[cfg(all(target_os = "linux", feature = "system"))]
type Registry = crate::registry::LinuxRegistry;

/// The font service of one engine launch, answering the render threads' asks ([`serve`]).
#[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "system"))]
pub struct FontService {
    layout: crate::compat::Compat<Registry>,
    /// The installed fonts new text's font was settled with
    /// ([`crate::system_fonts::epoch`]).
    settled: u64,
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "system"))]
impl FontService {
    /// Creates the registry. Only AppKit requires the main thread.
    pub fn new() -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        let mut registry = Registry::new();
        #[cfg(target_os = "macos")]
        let mut registry =
            Registry::try_new().ok_or("the font registry must be created on the main thread")?;
        let settled = crate::system_fonts::epoch();
        crate::new_text::settle(&mut registry);
        Ok(FontService {
            layout: crate::compat::Compat::new(registry),
            settled,
        })
    }

    fn registry(&mut self) -> &mut Registry {
        self.layout.resolver_mut()
    }

    /// The registry generation as the renderer sees it: the registry's own
    /// count of project font changes.
    pub fn generation(&self) -> u64 {
        self.layout.resolver().generation()
    }

    /// Numeric payload accounting; full font files can be memory mapped,
    /// so these byte lengths are not a resident-memory measurement.
    pub fn memory_usage(&self) -> crate::registry::FontMemoryUsage {
        self.layout.resolver().memory_usage()
    }
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "system"))]
impl FontSource for FontService {
    fn generation(&self) -> u64 {
        FontService::generation(self)
    }

    fn answer(&mut self, queries: &[Query]) -> Result<Answers, String> {
        self.registry().answer(queries).map_err(|e| e.to_string())
    }

    fn use_fonts(&mut self, project: Option<&Arc<FontSet>>) {
        // Fonts were installed or removed: every renderer asks again, so
        // new text's font is looked at again here.
        let installed = crate::system_fonts::epoch();
        if self.settled != installed {
            self.settled = installed;
            self.registry().use_fonts(None);
            crate::new_text::settle(self.registry());
        }
        self.registry().use_fonts(project);
    }

    fn blob(&self, key: &str) -> Option<FontBytes> {
        self.layout.resolver().blob(key)
    }

    fn origin(&self, key: &str) -> FontOrigin {
        self.layout.resolver().origin(key)
    }
}

/// Without a native registry, every request is refused.
#[cfg(not(all(any(target_os = "macos", target_os = "linux"), feature = "system")))]
pub struct FontService;

#[cfg(not(all(any(target_os = "macos", target_os = "linux"), feature = "system")))]
impl FontService {
    pub fn new() -> Result<Self, String> {
        Err("no native font registry is available in this build".into())
    }

    pub fn generation(&self) -> u64 {
        0
    }
}

#[cfg(not(all(any(target_os = "macos", target_os = "linux"), feature = "system")))]
impl FontSource for FontService {
    fn generation(&self) -> u64 {
        0
    }

    fn use_fonts(&mut self, _project: Option<&Arc<FontSet>>) {}

    fn answer(&mut self, _queries: &[Query]) -> Result<Answers, String> {
        Err("no native font registry is available in this build".into())
    }

    fn blob(&self, _key: &str) -> Option<FontBytes> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply() -> FontReply {
        FontReply::default()
    }

    /// A question the service has taken up is waited for while it is being
    /// answered, however long that takes on a loaded machine; one the
    /// service never takes up fails, saying so.
    #[test]
    fn a_question_being_answered_is_waited_for_and_one_never_taken_fails() {
        let broker = FontBroker::new();
        let service = broker.clone();
        broker.set_wake(Arc::new(|| {}));
        let answering = std::thread::spawn(move || {
            loop {
                let asks = service.take_asks();
                if let Some(ask) = asks.into_iter().next() {
                    // Taken at once, answered after four times the window.
                    std::thread::sleep(Duration::from_millis(800));
                    let _ = ask.reply.send(Ok(reply()));
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        assert!(
            broker
                .ask(Vec::new(), Vec::new(), Duration::from_millis(200))
                .is_ok()
        );
        answering.join().unwrap();

        let idle = FontBroker::new();
        idle.set_wake(Arc::new(|| {}));
        let started = std::time::Instant::now();
        let error = idle
            .ask(Vec::new(), Vec::new(), Duration::from_millis(200))
            .unwrap_err();
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert!(error.contains("did not take the question"), "{error}");
    }
}
