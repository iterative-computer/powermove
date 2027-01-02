//! On-device speech to text (S090–S092). The profile’s model store (shared
//! with Settings › Transcription), the transcribe.cpp runtime in the bundle,
//! and one worker thread that keeps the last model warm and runs one job at
//! a time, as main's transcription process does. Media audio is decoded with
//! FFmpeg and resampled to 16 kHz mono on that thread. Everything here blocks:
//! call [`transcribe`] off the main thread.
use pm_transcribe::{
    lifetime,
    pipeline::{self, Audio, Recognizer, Segment, Timing},
    priority::{self, Class, adopt},
    runtime::{Model, RunResult, Runtime},
    store::{Source, Store, catalog_with_aligner},
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
pub(crate) mod prepare;

/// Opens the profile's model store once per process and hands it to Settings.
pub fn install(profile: &Path) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let root = profile.join("models").join("transcription");
        #[allow(unused_mut, reason = "the Mac finds subjects itself")]
        let mut models = catalog_with_aligner();
        #[cfg(not(target_os = "macos"))]
        {
            models.push(pm_transcribe::store::subject());
            crate::cutout::model::install();
        }
        match Store::open(&root, models, Arc::new(pm_builtins::speech::changed)) {
            // Models Handy or Hex already downloaded are offered too.
            Ok(store) => {
                #[cfg(target_os = "linux")]
                let store = store.on_install(|file| { prepare::request(file); });
                pm_builtins::speech::install(store.finding(speech_places()));
                // Settings shows whether a cloud key is saved; the Keychain is read on a worker.
                std::thread::spawn(refresh_cloud_key);
            }
            Err(e) => eprintln!("[transcription] models unavailable: {e}"),
        }
    });
}
/// Where other apps' speech models are looked for: this user's home. A
/// development build looks only in a review's scratch home
/// (`PM_NATIVE_REVIEW_SPEECH_HOME`), never the real one: a lane app can't be
/// given another `HOME`.
fn speech_places() -> Option<pm_transcribe::found::Places> {
    if !cfg!(debug_assertions) {
        return pm_transcribe::found::Places::from_env();
    }
    let home = std::env::var_os("PM_NATIVE_REVIEW_SPEECH_HOME")?;
    pm_transcribe::found::Places::with_env(|name| (name == "HOME").then(|| home.clone()))
}
pub fn store() -> Option<&'static Store> {
    pm_builtins::speech::store()
}
/// The packaged runtime beside the other native libraries, else
/// `PM_TRANSCRIBE_RUNTIME` (development).
fn runtime_dir() -> Option<PathBuf> {
    let base = if cfg!(target_os = "linux") { "lib" } else { "Resources" };
    let bundled = std::env::current_exe()
        .ok()?
        .parent()?
        .parent()
        .map(|c| c.join(base).join("transcribe"))
        .filter(|d| d.join("contract.json").is_file());
    bundled.or_else(|| {
        std::env::var_os("PM_TRANSCRIBE_RUNTIME")
            .map(PathBuf::from)
            .filter(|d| d.join("contract.json").is_file())
    })
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub path: PathBuf,
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub language: Option<String>,
    pub word_timestamps: bool,
    /// A background job (transcribe on import): it runs at a lower QoS and
    /// its gate may hold it between audio blocks.
    pub background: Option<Gate>,
    /// The project it is for, whose workspace pays where the cloud does it.
    pub project: Option<String>,
}
/// Holds a background job between audio blocks for as long as it should
/// wait (playback, an export, a person's job first); it returns when the job
/// may go on or the cancel flag it is given is set. With it, the job whose
/// threads rise while a call waits on it.
#[derive(Clone)]
pub struct Gate(pub Arc<dyn Fn(&AtomicBool) + Send + Sync>, pub Arc<priority::Job>);
impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Gate")
    }
}
/// Main's `Transcript`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    pub duration: f64,
    pub segments: Vec<Segment>,
    pub timing: String,
    /// The second ear's words of a whole file ([`pm_transcribe::ear`]), heard
    /// on the way, so reading the dialogue doesn't hear the file again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ear: Option<Vec<pipeline::Word>>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// No model can serve the request (main's `transcription-model-missing`).
    ModelMissing(String),
    Cancelled,
    Failed(String),
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ModelMissing(m) | Self::Failed(m) => f.write_str(m),
            Self::Cancelled => f.write_str("Transcription was cancelled."),
        }
    }
}
pub const MODEL_MISSING: &str = "transcription-model-missing";

/// The tag handed to the model, or `None` to let it detect (main's
/// `decodeLanguage`).
fn decode_language(model: &pm_transcribe::store::Model, requested: Option<&str>) -> Option<String> {
    if model.languages == "en" {
        return None;
    }
    let base = requested
        .filter(|r| *r != "auto")
        .map(|r| r.split('-').next().unwrap_or("").to_lowercase())
        .unwrap_or_default();
    if !base.is_empty() && model.language_codes.contains(&base) {
        return Some(base);
    }
    if model.detects_language {
        return None;
    }
    Some(if model.language_codes.iter().any(|c| c == "en") {
        "en".into()
    } else {
        model.language_codes.first().cloned().unwrap_or_default()
    })
}
/// The language a transcript is labelled with (main's `transcriptLanguage`,
/// then the model's own detection when it lists that language).
fn label_language(
    model: &pm_transcribe::store::Model,
    requested: Option<&str>,
    setting: &str,
    detected: Option<&str>,
) -> Option<String> {
    if model.languages == "en" {
        return Some("en".into());
    }
    let supported = |tag: &str| {
        tag != "auto"
            && model
                .language_codes
                .contains(&tag.split('-').next().unwrap_or("").to_lowercase())
    };
    if let Some(r) = requested.filter(|r| supported(r)) {
        return Some(r.into());
    }
    if supported(setting) {
        return Some(setting.into());
    }
    let base = detected?.split(['-', '_']).next()?.to_lowercase();
    model.language_codes.contains(&base).then_some(base)
}

struct Job {
    request: Request,
    model: pm_transcribe::store::Model,
    file: PathBuf,
    /// The word-timing aligner's weights, when it is downloaded.
    aligner: Option<PathBuf>,
    language: Option<String>,
    cancel: Arc<AtomicBool>,
    /// Set as the worker takes the job up.
    begun: Arc<AtomicBool>,
    progress: Box<dyn FnMut(f64) + Send>,
    reply: mpsc::Sender<Result<pipeline::Heard, Failure>>,
    /// 16 kHz mono samples to hear instead of the request's file (the
    /// aligner then left to the caller).
    pcm: Option<Vec<f32>>,
}
/// Requests to the speech worker.
enum Ask {
    Job(Box<Job>),
    /// A caller borrowed the word aligner without a recognition job.
    KeepWarm,
    /// Something else needs the card's memory: retire the models now.
    #[cfg(not(target_os = "macos"))]
    Retire,
    Stop,
}
struct Loaded {
    file: PathBuf,
    cpu_only: bool,
    model: Model<'static>,
}
/// Keep both models warm between nearby requests, then give the memory
/// back to the viewer. The runtime itself stays loaded until exit.
const MODEL_IDLE: Duration = Duration::from_secs(120);
static ACTIVE: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
static WORKER: OnceLock<Mutex<mpsc::Sender<Ask>>> = OnceLock::new();
fn worker() -> &'static Mutex<mpsc::Sender<Ask>> {
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Ask>();
        std::thread::Builder::new()
            .name("pm-transcription".into())
            .spawn(move || {
                let mut loaded: Option<Loaded> = None;
                while let Some(ask) = next_request(&rx, &mut loaded) {
                    if lifetime::closing() {
                        break;
                    }
                    match ask {
                        Ask::KeepWarm => {}
                        #[cfg(not(target_os = "macos"))]
                        Ask::Retire => {}
                        Ask::Job(mut job) => {
                            *ACTIVE.lock().unwrap() = Some(job.cancel.clone());
                            job.begun.store(true, Ordering::Release);
                            let result = run(&mut loaded, &mut job);
                            *ACTIVE.lock().unwrap() = None;
                            let _ = job.reply.send(result);
                        }
                        Ask::Stop => break,
                    }
                }
                drop(loaded);
                // A concurrent load finishes under this lock. Never take it
                // on the exit thread, which has a deadline.
                *ALIGNER.lock().unwrap_or_else(|e| e.into_inner()) = None;
            })
            .expect("transcription thread");
        Mutex::new(tx)
    })
}
fn next_request(rx: &mpsc::Receiver<Ask>, loaded: &mut Option<Loaded>) -> Option<Ask> {
    loop {
        match rx.recv_timeout(MODEL_IDLE) {
            #[cfg(not(target_os = "macos"))]
            Ok(Ask::Retire) => {}
            Ok(ask) => return Some(ask),
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        // Dialogue and verification can use the aligner outside this worker.
        let Ok(mut cached) = ALIGNER.try_lock() else { continue };
        if cached.as_ref().is_some_and(|a| Arc::strong_count(&a.model) > 1) {
            continue;
        }
        // Check again under the sender lock before retiring either model.
        let Ok(sender) = worker().try_lock() else { continue };
        if let Ok(ask) = rx.try_recv() {
            return Some(ask);
        }
        let retired = (cached.take(), loaded.take());
        drop(sender);
        drop(cached);
        drop(retired);
        // No models left. Sleep until the next request.
        return rx.recv().ok();
    }
}
/// Gives back the memory of the models kept warm, once nothing runs on them.
#[cfg(not(target_os = "macos"))]
pub(crate) fn retire_models() {
    if let Some(worker) = WORKER.get() {
        let _ = worker.lock().unwrap_or_else(|e| e.into_inner()).send(Ask::Retire);
    }
}
/// Finish before native exit handlers tear down ggml’s shared state.
/// The app and headless hosts use the same deadline, even if the exit
/// handler also runs.
pub(crate) fn shutdown() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        lifetime::shutdown(Duration::from_secs(2), stop_worker);
    });
}

extern "C" fn release_at_exit() {
    shutdown();
}

fn stop_worker() {
    if let Some(cancel) = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        cancel.store(true, Ordering::Release);
    }
    if let Some(worker) = WORKER.get() {
        let _ = worker.lock().unwrap_or_else(|e| e.into_inner()).send(Ask::Stop);
    }
}
/// The model runs on the GPU here, and its helper threads only spin beside
/// it: with six, a 90 s clip took up to 13 s on a busy Mac, with one 2.4 s.
fn threads() -> usize {
    if cfg!(target_os = "macos") {
        return 1;
    }
    pm_transcribe::runtime::cpu_threads()
}
/// Backend discovery must finish once before any thread loads a model.
/// The idle probe and a real request never share a model or session.
pub(crate) fn runtime() -> Result<&'static Runtime, Failure> {
    static INSTANCE: Mutex<Option<&'static Runtime>> = Mutex::new(None);
    let mut runtime = INSTANCE.lock().unwrap();
    if runtime.is_none() {
        let dir = runtime_dir().ok_or_else(|| {
            Failure::Failed(
                "Transcription can’t start: its runtime is missing. Reinstall Powermove.".into(),
            )
        })?;
        let loaded = Runtime::load(&dir).map_err(|e| Failure::Failed(e.to_string()))?;
        *runtime = Some(Box::leak(Box::new(loaded)));
        // SAFETY: registers a plain function with no captured state.
        unsafe { libc::atexit(release_at_exit) };
    }
    Ok(runtime.expect("loaded above"))
}
fn run(
    loaded: &mut Option<Loaded>,
    job: &mut Job,
) -> Result<pipeline::Heard, Failure> {
    if lifetime::closing() || job.cancel.load(Ordering::Relaxed) {
        return Err(Failure::Cancelled);
    }
    let runtime = runtime()?;
    #[cfg(target_os = "linux")]
    let cpu_only = !prepare::request(&job.file);
    #[cfg(not(target_os = "linux"))]
    let cpu_only = false;
    if loaded.as_ref().is_none_or(|m| m.file != job.file || m.cpu_only != cpu_only) {
        *loaded = None;
        let model = match cpu_only {
            #[cfg(target_os = "linux")]
            true => runtime.cpu_model(&job.file, threads()),
            _ => runtime.model(&job.file, threads()),
        }.map_err(|_| {
            Failure::Failed("The speech model could not be loaded. Delete it in Settings › Transcription and download it again.".into())
        })?;
        *loaded = Some(Loaded { file: job.file.clone(), cpu_only, model });
    }
    let model = &mut loaded.as_mut().expect("loaded above").model;
    let tag = model.language(job.language.as_deref());
    if let Some(samples) = job.pcm.take() {
        let seconds = samples.len() as f64 / pm_transcribe::runtime::SAMPLE_RATE as f64;
        let mut recognizer = Engine {
            model,
            language: tag,
            cancel: job.cancel.clone(),
        };
        adopt(Class::Waited);
        return pipeline::transcribe_aligned(
            &mut recognizer,
            &mut Samples(Some(samples)),
            pipeline::padded_span(None, None),
            Some(seconds),
            Timing::of(&job.model.timing),
            job.model.lag,
            None,
            &job.cancel,
            &mut job.progress,
        )
        .map_err(|e| match e {
            pipeline::Failure::Cancelled => Failure::Cancelled,
            pipeline::Failure::Audio(m) | pipeline::Failure::Model(m) => Failure::Failed(m),
        });
    }
    let span = pipeline::padded_span(job.request.start, job.request.end);
    let mut audio = Decoded::open(&job.request.path, span.start).map_err(Failure::Failed)?;
    audio.gate = job
        .request
        .background
        .clone()
        .map(|gate| (gate, job.cancel.clone()));
    let _in = match &job.request.background {
        Some(gate) => Some(gate.1.enter()),
        None => {
            adopt(Class::Waited);
            None
        }
    };
    let seconds = audio
        .duration
        .map(|d| span.end.unwrap_or(d).min(d) - span.start)
        .or(span.end.map(|e| e - span.start));
    audio.end = span.end;
    let mut recognizer = Engine {
        model,
        language: tag,
        cancel: job.cancel.clone(),
    };
    let aligner = job.aligner.as_deref().and_then(aligner);
    pipeline::transcribe_aligned(
        &mut recognizer,
        &mut audio,
        span,
        seconds,
        Timing::of(&job.model.timing),
        job.model.lag,
        aligner.as_deref().map(|a| a as &dyn pipeline::Refine),
        &job.cancel,
        &mut job.progress,
    )
    .map_err(|e| match e {
        pipeline::Failure::Cancelled => Failure::Cancelled,
        pipeline::Failure::Audio(m) | pipeline::Failure::Model(m) => Failure::Failed(m),
    })
}
/// Samples already in memory, handed over in one read.
struct Samples(Option<Vec<f32>>);
impl Audio for Samples {
    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, String> {
        out.extend(self.0.take().unwrap_or_default());
        Ok(false)
    }
}
struct Alignment {
    file: PathBuf,
    cpu_only: bool,
    model: Arc<pm_transcribe::align::Aligner>,
}
static ALIGNER: Mutex<Option<Alignment>> = Mutex::new(None);
/// The aligner, loaded once for the selected device. Returns `None`
/// when its file can't be read, so words keep the model's own times.
fn aligner(file: &Path) -> Option<Arc<pm_transcribe::align::Aligner>> {
    #[cfg(target_os = "linux")]
    let cpu_only = !prepare::request(file);
    #[cfg(not(target_os = "linux"))]
    let cpu_only = false;
    let mut cached = ALIGNER.lock().unwrap_or_else(|e| e.into_inner());
    if lifetime::closing() {
        return None;
    }
    if let Some(existing) = cached.as_ref()
        && existing.file == file && existing.cpu_only == cpu_only
    {
        return Some(existing.model.clone());
    }
    *cached = None;
    match pm_transcribe::align::Aligner::load(runtime().ok()?, file, cpu_only) {
        Ok(_) if lifetime::closing() => None,
        Ok(a) => {
            let model = Arc::new(a);
            *cached = Some(Alignment { file: file.to_owned(), cpu_only, model: model.clone() });
            Some(model)
        }
        Err(e) => {
            eprintln!("[transcription] aligner unavailable: {e}");
            None
        }
    }
}
struct Engine<'a, 'r> {
    model: &'a mut Model<'r>,
    language: Option<String>,
    cancel: Arc<AtomicBool>,
}
impl Recognizer for Engine<'_, '_> {
    fn run(&mut self, samples: &[f32]) -> Result<RunResult, pm_transcribe::runtime::Error> {
        self.model
            .run(samples, self.language.as_deref(), &self.cancel)
    }
}
/// A media file's best audio stream from `start` seconds, as 16 kHz mono.
struct Decoded {
    decoder: pm_media::audio::AudioDecoder,
    resampler: pipeline::Resampler,
    rate: f64,
    /// Source seconds read so far, from the file's start.
    at: f64,
    /// Samples of silence still to give before the first decoded one: the
    /// stretch of the clip timeline before the sound begins.
    silence: u64,
    end: Option<f64>,
    duration: Option<f64>,
    gate: Option<(Gate, Arc<AtomicBool>)>,
}
impl Decoded {
    fn open(path: &Path, start: f64) -> Result<Self, String> {
        if !path.is_file() {
            return Err("The media file could not be found.".into());
        }
        let mut decoder = pm_media::audio::AudioDecoder::open(path, None).map_err(|e| {
            if e.to_string().contains("no audio stream") {
                NO_AUDIO.to_owned()
            } else {
                "This file’s audio could not be read.".to_owned()
            }
        })?;
        let info = decoder.info().clone();
        let rate = f64::from(info.sample_rate.max(1));
        // Source seconds are the clip timeline playback and export use
        // (w257: a file whose sound starts 0.138 s after its picture had
        // every word, cue and cut edge 0.138 s early): program sample 0
        // sits `lead` samples into it.
        let lead = pm_media::audio::clip_lead(&info, pm_media::clip::ClipTiming::Presentation);
        let first = (start * rate).floor() as i64;
        let program = first - lead;
        if program > 0 {
            decoder
                .seek(program as u64)
                .map_err(|_| "The audio could not be decoded.".to_owned())?;
        }
        Ok(Self {
            resampler: pipeline::Resampler::new(info.sample_rate),
            rate,
            silence: (-program).max(0) as u64,
            at: first.max(0) as f64 / rate,
            end: None,
            duration: info.duration(),
            gate: None,
            decoder,
        })
    }
}
impl Audio for Decoded {
    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, String> {
        if let Some((gate, cancel)) = &self.gate {
            (gate.0)(cancel);
        }
        let channels = self.decoder.info().channels().max(1);
        let mut block = (self.rate / 2.) as usize;
        if let Some(end) = self.end {
            block = block.min(((end - self.at) * self.rate).max(0.).ceil() as usize);
        }
        let mut planes = vec![Vec::with_capacity(block); channels];
        // The clip timeline before the sound begins: silence.
        if self.silence > 0 && block > 0 {
            let n = (self.silence as usize).min(block);
            self.silence -= n as u64;
            for plane in &mut planes {
                plane.resize(n, 0.);
            }
            self.at += n as f64 / self.rate;
            self.resampler.push(&planes, out);
            return Ok(true);
        }
        let read = if block == 0 {
            0
        } else {
            self.decoder
                .read(&mut planes, block)
                .map_err(|_| "The audio could not be decoded.".to_owned())?
        };
        self.at += read as f64 / self.rate;
        self.resampler.push(&planes, out);
        let more = read == block && block > 0;
        if !more {
            self.resampler.finish(out);
        }
        Ok(more)
    }
}

/// The model a request runs on, its folder, the language handed to it and
/// the Spoken Language setting.
pub struct Resolved {
    pub model: pm_transcribe::store::Model,
    pub dir: PathBuf,
    pub language: Option<String>,
    setting: String,
    /// The aligner re-times this model's words (it is downloaded).
    pub aligner: Option<PathBuf>,
    /// The request goes to the cloud: Powermove Cloud, or ElevenLabs with
    /// the person's own key.
    cloud: Option<Cloud>,
}
/// Where a cloud request goes.
#[derive(Clone)]
enum Cloud {
    /// Powermove Cloud on the account's session (Aerolite credits).
    Powermove,
    /// ElevenLabs with the person's key.
    Byo(String),
}
impl Resolved {
    /// What a transcript of this request is cached under: the model, and
    /// whether the aligner timed its words (so turning the aligner or the
    /// cloud on never answers with a transcript made without it).
    pub fn cache_id(&self) -> String {
        cache_name(&self.model.id, self.aligner.is_some())
    }
}
fn cache_name(model: &str, aligned: bool) -> String {
    match aligned {
        true => format!("{model}+{ALIGNED}"),
        // On the clip timeline (w257), apart from the program-sample times before.
        false => format!("{model}+clip"),
    }
}
/// What a request resolved now would be cached under ([`Resolved::cache_id`]),
/// without reading the cloud key: an agent's job of a clip is reused only
/// while the model, the aligner and the cloud choice are the same.
pub fn cache_id_now(word_timestamps: bool, project: Option<&str>) -> String {
    let Some(store) = store() else {
        return String::new();
    };
    let plan = plan_in(project);
    match pm_builtins::speech::effective(store.source(), plan) {
        Source::Byo => return cloud_model().id,
        Source::Powermove if plan.may_send() => return powermove_model().id,
        _ => {}
    }
    let model = store
        .model_for(word_timestamps)
        .map(|(m, _)| m.id)
        .unwrap_or_default();
    cache_name(&model, store.aligner_file().is_some())
}
/// The plan Powermove Cloud spends on the media of `project`, whichever others
/// are open.
fn plan_in(project: Option<&str>) -> pm_builtins::speech::Plan {
    let payer = account().map_or_else(|| Ok(Default::default()), |account| account.payer(project));
    pm_builtins::speech::own_plan().of(payer.ok().as_ref())
}
/// Whether a request could run now (without reading the Keychain): in the
/// cloud (Powermove Cloud signed in, or the person's own key saved), or on
/// this Mac's model (`word_timestamps`: one that times each word).
pub fn can_transcribe(word_timestamps: bool, project: Option<&str>) -> bool {
    let Some(store) = store() else {
        return false;
    };
    let plan = plan_in(project);
    match pm_builtins::speech::effective(store.source(), plan) {
        Source::Byo if pm_builtins::speech::cloud_key().is_some() => true,
        Source::Powermove if plan.may_send() => true,
        _ => store.model_for(word_timestamps).is_some(),
    }
}
/// The tag aligned transcripts carry beside their model id (w257: "-2"
/// since written words are read out before they are fitted, and words sit
/// on the clip timeline, the audio stream's start offset applied).
const ALIGNED: &str = "aligned-2";
/// The cloud provider as a model: timed words in every language Scribe hears.
fn cloud_model() -> pm_transcribe::store::Model {
    pm_transcribe::store::Model {
        id: "elevenlabs-scribe-v3".into(),
        name: pm_transcribe::cloud::SCRIBE_NAME.into(),
        description: "Cloud transcription with your ElevenLabs key.".into(),
        family: "cloud".into(),
        languages: "multi".into(),
        language_codes: vec![],
        detects_language: true,
        timing: "word".into(),
        speed: 1.,
        accuracy: 1.,
        recommended: false,
        featured: false,
        word_timestamps: true,
        lag: None,
        license: String::new(),
        files: vec![],
    }
}
/// Powermove Cloud as a model: Scribe v3 behind Powermove's own key.
fn powermove_model() -> pm_transcribe::store::Model {
    pm_transcribe::store::Model {
        id: "powermove-cloud-scribe-v3".into(),
        name: pm_transcribe::cloud::POWERMOVE_NAME.into(),
        description: pm_builtins::speech::CLOUD_LINE.into(),
        recommended: true,
        ..cloud_model()
    }
}
/// The Powermove account cloud transcription runs on (set once the account
/// service starts).
static ACCOUNT: Mutex<Option<Arc<dyn pm_agents::inference::PowermoveAccount>>> = Mutex::new(None);
pub fn set_account(account: Arc<dyn pm_agents::inference::PowermoveAccount>) {
    *ACCOUNT.lock().unwrap_or_else(|e| e.into_inner()) = Some(account);
}
fn account() -> Option<Arc<dyn pm_agents::inference::PowermoveAccount>> {
    ACCOUNT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
/// The ElevenLabs key's Keychain item (this build's own, as provider keys are).
fn cloud_key_service() -> String {
    let id = crate::platform::bundle_id().unwrap_or_else(|| "com.powermove.native.dev".into());
    format!("{id} ElevenLabs")
}
fn read_cloud_key() -> Option<String> {
    use pm_agents::edge::Secrets as _;
    let bytes = crate::provider_keys::Keychain
        .read(&cloud_key_service(), "api-key")
        .ok()
        .flatten()?;
    String::from_utf8(bytes).ok().filter(|k| !k.trim().is_empty())
}
/// Tells Settings whether a key is saved (masked). Worker only.
pub fn refresh_cloud_key() {
    pm_builtins::speech::set_cloud_key(read_cloud_key().map(|k| pm_agents::keys::mask(&k)));
}
/// Saves the person's ElevenLabs key. Worker only.
pub fn save_cloud_key(key: &str) -> Result<(), String> {
    use pm_agents::edge::Secrets as _;
    let key = key.trim();
    if key.len() < 8 || key.contains(char::is_whitespace) {
        return Err("That doesn’t look like an ElevenLabs API key.".into());
    }
    crate::provider_keys::Keychain.write(&cloud_key_service(), "api-key", key.as_bytes())?;
    refresh_cloud_key();
    Ok(())
}
/// Forgets the key; cloud transcription turns off with it. Worker only.
pub fn remove_cloud_key() -> Result<(), String> {
    use pm_agents::edge::Secrets as _;
    crate::provider_keys::Keychain.delete(&cloud_key_service(), "api-key")?;
    if let Some(store) = store() {
        store.set_cloud(false)?;
    }
    refresh_cloud_key();
    Ok(())
}
pub fn resolve(word_timestamps: bool, language: Option<&str>, project: Option<&str>) -> Result<Resolved, Failure> {
    let store = store()
        .ok_or_else(|| Failure::ModelMissing("Transcription isn’t available here.".into()))?;
    let cloud_language = || {
        let setting = store.language();
        let language = language
            .or(Some(&setting))
            .filter(|l| *l != "auto")
            .map(str::to_owned);
        (language, setting)
    };
    let plan = plan_in(project);
    match pm_builtins::speech::effective(store.source(), plan) {
        Source::Byo => {
            let key = read_cloud_key().ok_or_else(|| {
                Failure::ModelMissing(
                    "Add your ElevenLabs API key in Settings › Transcription, or turn Use Your Own ElevenLabs Key off.".into(),
                )
            })?;
            let (language, setting) = cloud_language();
            return Ok(Resolved {
                model: cloud_model(),
                dir: PathBuf::new(),
                language,
                setting,
                aligner: None,
                cloud: Some(Cloud::Byo(key)),
            });
        }
        // Powermove Cloud needs the account and someone who pays; without,
        // this Mac's model stands in (with a quiet note), else it says why.
        Source::Powermove if plan.may_send() => {
            let (language, setting) = cloud_language();
            return Ok(Resolved {
                model: powermove_model(),
                dir: PathBuf::new(),
                language,
                setting,
                aligner: None,
                cloud: Some(Cloud::Powermove),
            });
        }
        Source::Powermove => {
            let why = match plan.signed_in {
                true => no_plan(account().and_then(|account| account.payer(project).ok()).and_then(|payer| payer.team).as_ref()),
                false => pm_transcribe::cloud::Refusal::SignedOut.to_string(),
            };
            return resolve_local(store, word_timestamps, language)
                .inspect(|_| fell_back(&why))
                .map_err(|_| Failure::ModelMissing(format!("{why} Or download a model in Settings › Transcription to transcribe on this Mac.")));
        }
        _ => {}
    }
    resolve_local(store, word_timestamps, language)
}
/// Nobody pays: `team`, whose project it is, or the person's own plan.
fn no_plan(team: Option<&pm_agents::inference::Team>) -> String {
    let (status, code) = (402, "plan_required");
    team.and_then(|team| team.refused(status, code))
        .unwrap_or_else(|| pm_transcribe::cloud::Refusal::Billing(status, code.into()).to_string())
}
/// This Mac's model for the request.
fn resolve_local(
    store: &Store,
    word_timestamps: bool,
    language: Option<&str>,
) -> Result<Resolved, Failure> {
    let Some((model, dir)) = store.model_for(word_timestamps) else {
        let message = if word_timestamps && store.active().is_some() {
            "Captions need a speech model that times each word in the spoken language."
        } else {
            "No transcription model is installed. Download one in Settings › Transcription."
        };
        return Err(Failure::ModelMissing(message.into()));
    };
    let setting = store.language();
    let language = decode_language(&model, language.or(Some(&setting)));
    Ok(Resolved {
        model,
        dir,
        language,
        setting,
        aligner: store.aligner_file(),
        cloud: None,
    })
}
/// Powermove Cloud wasn't used and this Mac's model stood in: Settings ›
/// Transcription says so quietly, until the cloud transcribes again.
fn fell_back(why: &str) {
    eprintln!("[transcription] cloud fell back to this Mac: {why}");
    pm_builtins::speech::set_note(Some(format!("{why} The last transcription ran on this Mac.")));
}
/// A file's audio as 16 kHz mono: `spans` of source seconds (all of it when
/// empty), one after another. `None`: the file has no audio stream.
pub fn listen(path: &Path, spans: &[(f64, f64)]) -> Result<Option<Vec<f32>>, String> {
    let whole = [(0., f64::INFINITY)];
    let mut out = vec![];
    for &(start, end) in if spans.is_empty() { &whole[..] } else { spans } {
        let mut audio = match Decoded::open(path, start) {
            Ok(audio) => audio,
            Err(e) if e == NO_AUDIO => return Ok(None),
            Err(e) => return Err(e),
        };
        audio.end = end.is_finite().then_some(end);
        while audio.read(&mut out)? {}
    }
    Ok(Some(out))
}
/// The file's duration in seconds (0 when unknown), if it has an audio
/// stream.
pub fn audio_duration(path: &Path) -> Result<Option<f64>, String> {
    match Decoded::open(path, 0.) {
        Ok(audio) => Ok(Some(audio.duration.unwrap_or(0.))),
        Err(e) if e == NO_AUDIO => Ok(None),
        Err(e) => Err(e),
    }
}
const NO_AUDIO: &str = "This file has no audio to transcribe.";

/// Transcribes `request` on the worker, blocking until it ends. `progress`
/// runs on the worker with 0…1.
pub fn transcribe(
    request: Request,
    cancel: Arc<AtomicBool>,
    progress: impl FnMut(f64) + Send + 'static,
) -> Result<Transcript, Failure> {
    if !request.path.is_absolute() {
        return Err(Failure::Failed(
            "Transcription needs an absolute path to a media file.".into(),
        ));
    }
    let resolved = resolve(request.word_timestamps, request.language.as_deref(), request.project.as_deref())?;
    match resolved.cloud.clone() {
        Some(Cloud::Byo(key)) => {
            let model_id = resolved.cache_id();
            transcribe_in_cloud(request, Transport::Byo(&key), resolved.language, model_id, &cancel, progress)
                .map_err(|e| match e {
                    CloudFailure::Fallback(why) => Failure::Failed(why),
                    CloudFailure::Failure(failure) => failure,
                })
        }
        Some(Cloud::Powermove) => {
            let model_id = resolved.cache_id();
            let (language, word_timestamps, wanted) = (resolved.language, request.word_timestamps, request.language.clone());
            match transcribe_in_cloud(request.clone(), Transport::Powermove, language, model_id, &cancel, progress) {
                Ok(transcript) => {
                    pm_builtins::speech::set_note(None);
                    Ok(transcript)
                }
                // Offline, out of credits or no plan: this Mac's model, if
                // there is one, with a quiet note; else it says why.
                Err(CloudFailure::Fallback(why)) => {
                    let store = store().ok_or_else(|| Failure::Failed(why.clone()))?;
                    let local = resolve_local(store, word_timestamps, wanted.as_deref()).map_err(|_| {
                        Failure::Failed(format!("{why} Download a model in Settings › Transcription to transcribe on this Mac."))
                    })?;
                    fell_back(&why);
                    transcribe_locally(request, local, cancel, |_| {})
                }
                Err(CloudFailure::Failure(failure)) => Err(failure),
            }
        }
        None => transcribe_locally(request, resolved, cancel, progress),
    }
}
/// Transcribes `request` on this Mac's model whatever the Cloud | Local
/// choice: a second opinion (dialogue perception's re-read of a hole) that
/// never spends cloud credits. `ModelMissing` without a local model.
pub fn transcribe_on_this_mac(request: Request, cancel: Arc<AtomicBool>) -> Result<Transcript, Failure> {
    let store = store()
        .ok_or_else(|| Failure::ModelMissing("Transcription isn’t available here.".into()))?;
    let local = resolve_local(store, request.word_timestamps, request.language.as_deref())?;
    transcribe_locally(request, local, cancel, |_| {})
}
/// Runs `request` on this Mac's model (`resolved`) on the worker.
fn transcribe_locally(
    request: Request,
    resolved: Resolved,
    cancel: Arc<AtomicBool>,
    progress: impl FnMut(f64) + Send + 'static,
) -> Result<Transcript, Failure> {
    let model_id = resolved.cache_id();
    let Resolved {
        model,
        dir,
        language,
        setting,
        aligner,
        cloud: _,
    } = resolved;
    let requested = request.language.clone();
    let file = dir.join(&model.files[0].name);
    let (reply, answer) = mpsc::channel();
    worker()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(Ask::Job(Box::new(Job {
            request,
            model: model.clone(),
            file,
            aligner,
            language,
            cancel,
            begun: Arc::default(),
            progress: Box::new(progress),
            reply,
            pcm: None,
        })))
        .map_err(|_| Failure::Failed("The transcription process stopped. Try again.".into()))?;
    let heard = answer
        .recv()
        .map_err(|_| Failure::Failed("The transcription process stopped. Try again.".into()))??;
    Ok(Transcript {
        language: label_language(
            &model,
            requested.as_deref(),
            &setting,
            heard.language.as_deref(),
        ),
        model_id,
        duration: heard.duration,
        segments: heard.segments,
        timing: model.timing.clone(),
        ear: heard.ear,
    })
}

/// Hears `samples` (16 kHz mono) with the on-device word-timed model on the
/// worker, whatever the cloud setting: the speech model's own word times,
/// in seconds from the first sample, for the caller to align.
pub fn hear(samples: Vec<f32>, cancel: Arc<AtomicBool>) -> Result<Vec<pipeline::Word>, Failure> {
    let heard = ask_to_hear(samples, cancel, Arc::default())?
        .recv()
        .map_err(|_| Failure::Failed("The transcription process stopped. Try again.".into()))??;
    Ok(heard.segments.into_iter().flat_map(|s| s.words).collect())
}
/// [`hear`] for a caller others wait on: a background clip gives up the
/// worker, any other job ahead is waited for at most `turn` (then `None`),
/// and `cancel` ends the wait at once wherever the job is.
pub fn hear_in_turn(
    samples: Vec<f32>,
    cancel: &AtomicBool,
    turn: Duration,
) -> Result<Option<Vec<pipeline::Word>>, Failure> {
    let (stop, begun) = (Arc::<AtomicBool>::default(), Arc::<AtomicBool>::default());
    let answer = ask_to_hear(samples, stop.clone(), begun.clone())?;
    let heard = await_turn(&answer, &begun, cancel, turn, || {
        if let Some(transcripts) = crate::transcripts::get() {
            transcripts.yield_background();
        }
    });
    // Answered, or given up: then the worker drops the job, now or when it
    // gets to it.
    stop.store(true, Ordering::Release);
    Ok(heard?.map(|h| h.segments.into_iter().flat_map(|s| s.words).collect()))
}
/// Waits for a job's `answer` until `cancel` is set, or for `turn` if the
/// job hasn't `begun` by then (`None`); one that has takes as long as it
/// needs. `behind` is called again and again while it hasn't.
fn await_turn(
    answer: &mpsc::Receiver<Result<pipeline::Heard, Failure>>,
    begun: &AtomicBool,
    cancel: &AtomicBool,
    turn: Duration,
    behind: impl Fn(),
) -> Result<Option<pipeline::Heard>, Failure> {
    let asked = Instant::now();
    loop {
        match answer.recv_timeout(Duration::from_millis(50)) {
            Ok(heard) => return heard.map(Some),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Failure::Failed("The transcription process stopped. Try again.".into()));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if cancel.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        if !begun.load(Ordering::Acquire) {
            if asked.elapsed() >= turn {
                return Ok(None);
            }
            behind();
        }
    }
}
/// Puts `samples` on the worker for [`hear`].
fn ask_to_hear(
    samples: Vec<f32>,
    cancel: Arc<AtomicBool>,
    begun: Arc<AtomicBool>,
) -> Result<mpsc::Receiver<Result<pipeline::Heard, Failure>>, Failure> {
    let store = store()
        .ok_or_else(|| Failure::ModelMissing("Transcription isn’t available here.".into()))?;
    let (model, dir) = store.model_for(true).ok_or_else(|| {
        Failure::ModelMissing("Listening needs a speech model that times each word.".into())
    })?;
    let setting = store.language();
    let language = decode_language(&model, Some(&setting));
    let file = dir.join(&model.files[0].name);
    let (reply, answer) = mpsc::channel();
    worker()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(Ask::Job(Box::new(Job {
            request: Request {
                path: PathBuf::new(),
                start: None,
                end: None,
                language: None,
                word_timestamps: true,
                background: None,
                project: None,
            },
            model,
            file,
            aligner: None,
            language,
            cancel,
            begun,
            progress: Box::new(|_| {}),
            reply,
            pcm: Some(samples),
        })))
        .map_err(|_| Failure::Failed("The transcription process stopped. Try again.".into()))?;
    Ok(answer)
}
/// The word aligner, when it is downloaded.
pub fn word_aligner() -> Option<Arc<pm_transcribe::align::Aligner>> {
    if lifetime::closing() {
        return None;
    }
    let file = store()?.aligner_file()?;
    // Start the cache owner before loading, even for standalone use.
    let owner = worker();
    let model = aligner(&file)?;
    owner.lock().ok()?.send(Ask::KeepWarm).ok()?;
    (!lifetime::closing()).then_some(model)
}

/// How a cloud request's audio travels.
enum Transport<'a> {
    Byo(&'a str),
    Powermove,
}
/// Why a cloud request gave no transcript: the local model may stand in
/// (offline, the plan or its credits), or not (cancelled, a bad file).
enum CloudFailure {
    Fallback(String),
    Failure(Failure),
}
impl From<Failure> for CloudFailure {
    fn from(failure: Failure) -> Self {
        Self::Failure(failure)
    }
}
/// Sends the request's audio to the cloud (Powermove Cloud, or ElevenLabs
/// Scribe with the person's key) as FLAC. The span is decoded here, as for
/// a local model, and the words come back in source seconds.
fn transcribe_in_cloud(
    request: Request,
    transport: Transport,
    language: Option<String>,
    model_id: String,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f64),
) -> Result<Transcript, CloudFailure> {
    let span = pipeline::padded_span(request.start, request.end);
    let end = span.end.unwrap_or(f64::INFINITY);
    let samples = listen(&request.path, &[(span.start, end)])
        .map_err(Failure::Failed)?
        .ok_or_else(|| Failure::Failed(NO_AUDIO.into()))?;
    if cancel.load(Ordering::Relaxed) {
        return Err(Failure::Cancelled.into());
    }
    progress(0.05);
    let scratch = std::env::temp_dir().join("pm-cloud-transcription");
    let heard = match transport {
        Transport::Byo(key) => pm_transcribe::cloud::scribe(
            pm_transcribe::cloud::SCRIBE_ENDPOINT,
            key,
            &samples,
            language.as_deref(),
            &scratch,
            cancel,
        )
        .map_err(|e| {
            if cancel.load(Ordering::Relaxed) {
                Failure::Cancelled
            } else {
                Failure::Failed(e)
            }
        })?,
        Transport::Powermove => {
            use pm_transcribe::cloud::Refusal;
            let account = account();
            let session = account.as_ref().and_then(|a| a.session()).filter(|s| s.origin != "review");
            let (Some(account), Some(session)) = (&account, session) else {
                return Err(CloudFailure::Fallback(Refusal::SignedOut.to_string()));
            };
            // Of all its parts, whatever is opened meanwhile.
            let team = account.payer(request.project.as_deref()).map_err(CloudFailure::Fallback)?.team;
            let whose = pm_transcribe::cloud::Whose {
                origin: &session.origin,
                token: &session.token,
                workspace: team.as_ref().map(|team| team.id.as_str()),
            };
            match pm_transcribe::cloud::powermove(whose, &samples, language.as_deref(), &scratch, cancel) {
                Ok(heard) => heard,
                Err(Refusal::Billing(status, code)) if team.is_some() => {
                    let why = team.and_then(|team| team.refused(status, &code));
                    return Err(CloudFailure::Fallback(why.unwrap_or_else(|| Refusal::Billing(status, code).to_string())));
                }
                Err(Refusal::Cancelled) => return Err(Failure::Cancelled.into()),
                Err(refusal @ (Refusal::Unreachable(_) | Refusal::Unavailable(_) | Refusal::Billing(..))) => {
                    return Err(CloudFailure::Fallback(refusal.to_string()));
                }
                Err(Refusal::SignedOut) => {
                    account.ended_for(&session);
                    return Err(CloudFailure::Fallback(Refusal::SignedOut.to_string()));
                }
                Err(Refusal::Failed(why)) => return Err(Failure::Failed(why).into()),
            }
        }
    };
    let words: Vec<pipeline::Word> = heard
        .segments
        .into_iter()
        .flat_map(|s| s.words)
        .map(|w| pipeline::Word {
            start: w.start + span.start,
            end: w.end + span.start,
            ..w
        })
        .filter(|w| {
            let mid = (w.start + w.end) / 2.;
            mid >= span.keep_from && mid < span.keep_to
        })
        .collect();
    progress(1.);
    let seconds = samples.len() as f64 / pm_transcribe::runtime::SAMPLE_RATE as f64;
    Ok(Transcript {
        model_id,
        language: heard.language.or(language),
        duration: ((span.start + seconds).min(span.keep_to) - span.keep_from).max(0.),
        segments: pipeline::words_to_segments(words),
        timing: "word".into(),
        ear: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_transcribe::store::catalog;
    fn model(id: &str) -> pm_transcribe::store::Model {
        catalog().into_iter().find(|m| m.id == id).unwrap()
    }
    #[test]
    fn a_cancel_ends_the_wait_behind_another_job_and_during_its_own() {
        for begun in [false, true] {
            // The worker never answers.
            let (_reply, answer) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            let flag = cancel.clone();
            std::thread::spawn(move || {
                let _ = tx.send(await_turn(&answer, &AtomicBool::new(begun), &flag, Duration::from_secs(600), || {}));
            });
            assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "still waiting");
            cancel.store(true, Ordering::Release);
            assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Err(Failure::Cancelled))));
        }
    }
    #[test]
    fn only_the_wait_for_a_turn_is_limited_and_asks_the_clip_ahead_to_yield() {
        let never = AtomicBool::new(false);
        let asked = std::cell::Cell::new(0);
        let behind = || asked.set(asked.get() + 1);
        let (_reply, answer) = mpsc::channel();
        assert!(matches!(await_turn(&answer, &never, &never, Duration::from_millis(400), behind), Ok(None)));
        assert!(asked.replace(0) > 0);
        // One the worker took up runs past the limit to its answer.
        let (reply, answer) = mpsc::channel();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let _ = reply.send(Err(Failure::Failed("heard".into())));
        });
        assert!(matches!(
            await_turn(&answer, &AtomicBool::new(true), &never, Duration::from_millis(60), behind),
            Err(Failure::Failed(m)) if m == "heard"
        ));
        assert_eq!(asked.get(), 0, "nothing is ahead of a job that has begun");
    }
    #[test]
    fn a_clip_follows_who_pays_for_its_own_project() {
        use pm_agents::inference::{Payer, PowermoveAccount, Session, Team};
        #[derive(Debug)]
        struct Account;
        impl PowermoveAccount for Account {
            fn session(&self) -> Option<Session> {
                None
            }
            fn payer(&self, project: Option<&str>) -> Result<Payer, String> {
                let team = |pays| Team { id: "w".into(), name: "Harbour".into(), owner: false, pays };
                match project {
                    Some("theirs") => Ok(Payer { team: Some(team(Some(true))), could_move_to: None }),
                    Some("ended") => Ok(Payer { team: Some(team(Some(false))), could_move_to: None }),
                    Some("unread") => Err("Not read yet.".into()),
                    _ => Ok(Payer::default()),
                }
            }
        }
        set_account(Arc::new(Account));
        let own = pm_builtins::speech::own_plan().aerolite;
        // All of them are open.
        for (project, pays) in [("theirs", Some(true)), ("mine", own), ("ended", Some(false)), ("unread", None)] {
            assert_eq!(plan_in(Some(project)).aerolite, pays, "{project}");
        }
        let team = Account.payer(Some("ended")).unwrap().team;
        assert_eq!(no_plan(team.as_ref()), "Harbour has no plan with credits. Ask an owner to choose one.");
        assert_eq!(no_plan(None), "Cloud transcription needs Aerolite.");
    }
    /// An aligned transcript is named apart from the model's own, so turning
    /// the aligner on never answers with words it didn't time.
    #[test]
    fn aligned_transcripts_have_their_own_name() {
        assert_eq!(cache_name("parakeet-ultra", true), "parakeet-ultra+aligned-2");
        assert_eq!(cache_name("parakeet-ultra", false), "parakeet-ultra+clip");
    }
    #[test]
    fn decode_and_label_languages_follow_main() {
        let en = model("parakeet-unified-en-0.6b");
        assert_eq!(decode_language(&en, Some("de")), None);
        assert_eq!(
            label_language(&en, Some("de"), "auto", None).as_deref(),
            Some("en")
        );
        let multi = catalog()
            .into_iter()
            .find(|m| m.languages == "multi" && m.detects_language)
            .unwrap();
        assert_eq!(decode_language(&multi, Some("auto")), None);
        let code = multi.language_codes[0].clone();
        assert_eq!(
            decode_language(&multi, Some(&format!("{code}-XX"))),
            Some(code.clone())
        );
        assert_eq!(
            label_language(&multi, None, "auto", Some(&format!("{code}-XX"))),
            Some(code)
        );
        assert_eq!(label_language(&multi, None, "auto", Some("zz")), None);
    }
    #[test]
    fn a_relative_path_is_refused_before_any_model() {
        let request = Request {
            path: "clip.mov".into(),
            start: None,
            end: None,
            language: None,
            word_timestamps: true,
            background: None,
            project: None,
        };
        let refused = transcribe(request, Arc::default(), |_| {});
        assert!(matches!(refused, Err(Failure::Failed(_))));
    }
}
