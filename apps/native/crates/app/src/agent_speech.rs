//! The agent's speech tools (today's `transcribe_media` and `generate_captions`
//! bodies): transcription jobs on this Mac that outlive one tool call. A call
//! waits a while for its job, then answers with progress; calling again with
//! the same arguments (or the caption job's id) keeps waiting. Transcripts
//! are kept for paging; caption results become one `add_captions` command
//! that the session applies inside the run's own transaction.
use pm_environment::words::HERE;
use crate::{
    captions_generate::{self, Outcome},
    transcription::{self, Failure, MODEL_MISSING, Transcript},
};
use pm_captions::generate::ClipTiming;
use pm_kernel::{KernelHandle, Published};
use pm_mcp::{Error, Result, media_tools::Stop, services::FrozenProject};
use pm_transcribe::priority::{Class, adopt};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// The fade (seconds, half each side) across a join whose edge sits among
/// words said over another voice, and how near (seconds) such a word counts.
const OVERLAP_FADE: f64 = 0.03;
const OVERLAP_NEAR: f64 = 0.06;
/// A join in noise overlaps its two sides with equal power by up to this
/// (seconds, centred on the join), and by at least `BLEND_MIN` (w249).
const BLEND: f64 = 0.04;
const BLEND_MIN: f64 = 0.01;
const TRANSCRIBE_WAIT: Duration = Duration::from_secs(80);
const CAPTIONS_WAIT: Duration = Duration::from_secs(60);
const PAGE_CHARS: usize = 12_000;
/// How long a call waits for its job. A script's call (`_waitMs`, set by the
/// session, never by the agent) waits less, so Stop and the script's time
/// limit reach the script between its calls.
fn wait_limit(args: &Value, most: Duration) -> Duration {
    args["_waitMs"]
        .as_u64()
        .map_or(most, |ms| Duration::from_millis(ms).min(most))
}

/// Agent transcriptions that run at once (each a whole model run: more at
/// once only slows them all); the others wait their turn, cancellable.
const RUNNING_MAX: usize = 2;
/// The agent jobs kept for sharing and paging. A running job is always kept
/// (an identical call joins it); past this, finished ones go, oldest first.
const KEPT_JOBS: usize = 8;
fn turns() -> &'static (Mutex<usize>, Condvar) {
    static TURNS: std::sync::OnceLock<(Mutex<usize>, Condvar)> = std::sync::OnceLock::new();
    TURNS.get_or_init(Default::default)
}
/// A transcription's turn to run, given back when dropped.
struct Turn;
impl Turn {
    /// Waits for a turn; none when `cancel` is set while it waits.
    #[cfg(test)]
    fn take(cancel: &AtomicBool) -> Option<Self> {
        Self::take_unless(|| cancel.load(Ordering::Acquire))
    }
    /// Waits for a turn; none once `gone` says nobody wants it any more
    /// (asked without holding the turns).
    fn take_unless(gone: impl Fn() -> bool) -> Option<Self> {
        let (running, freed) = turns();
        loop {
            if gone() {
                return None;
            }
            let mut running = running.lock().unwrap_or_else(|e| e.into_inner());
            if *running < RUNNING_MAX {
                *running += 1;
                return Some(Self);
            }
            drop(freed.wait_timeout(running, Duration::from_millis(250)));
        }
    }
}
impl Drop for Turn {
    fn drop(&mut self) {
        let (running, freed) = turns();
        let mut running = running.lock().unwrap_or_else(|e| e.into_inner());
        *running = running.saturating_sub(1);
        freed.notify_one();
    }
}
/// Keeps at most [`KEPT_JOBS`]: finished jobs go first, oldest first; a
/// running one stays.
fn evict(jobs: &mut Vec<Heard>) {
    while jobs.len() > KEPT_JOBS {
        let Some(done) = jobs.iter().position(|h| h.job.done()) else {
            break;
        };
        jobs.remove(done);
    }
}
/// Whether another job may start: at most [`KEPT_JOBS`] wait or run at
/// once (each waits on a thread of its own), so the jobs kept never grow
/// past that either.
fn room_for_another(jobs: &[Heard]) -> bool {
    jobs.iter().filter(|h| !h.job.done()).count() < KEPT_JOBS
}

/// Who asked for a job: the runs that can be stopped, each by its Stop,
/// and whether a call that can't be stopped did.
#[derive(Default)]
struct Askers {
    runs: Vec<Stop>,
    anyone: bool,
}

/// One background job and its eventual answer.
struct Job<T> {
    cancel: Arc<AtomicBool>,
    askers: Mutex<Askers>,
    progress: AtomicU64,
    answer: Mutex<Option<std::result::Result<T, Failure>>>,
    ready: Condvar,
    owner: u32,
}
impl<T: Clone + Send + 'static> Job<T> {
    fn start(
        owner: u32,
        work: impl FnOnce(&Arc<Self>) -> std::result::Result<T, Failure> + Send + 'static,
    ) -> Arc<Self> {
        let job = Arc::new(Self {
            cancel: Arc::default(),
            askers: Mutex::default(),
            progress: AtomicU64::new(0f64.to_bits()),
            answer: Mutex::new(None),
            ready: Condvar::new(),
            owner,
        });
        let running = job.clone();
        std::thread::Builder::new()
            .name("pm-agent-speech".into())
            .spawn(move || {
                adopt(Class::Waited);
                // A job that panics still answers, with a failure: nobody
                // waits for it for good, and the next call starts it again.
                let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&running)))
                    .unwrap_or_else(|_| Err(Failure::Failed("This speech job stopped unexpectedly. Call again to start it over.".into())));
                *running.answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
                running.ready.notify_all();
            })
            .expect("speech job thread");
        job
    }
    /// A call asks for the job: for a run that can be stopped (`stopped`,
    /// its Stop), or for one that can't (a Stop that never says so), which
    /// keeps the job for good.
    fn ask(&self, stopped: &Stop) {
        let mut askers = self.askers.lock().unwrap_or_else(|e| e.into_inner());
        if askers.anyone {
            return;
        }
        if stopped.never() {
            *askers = Askers { runs: vec![], anyone: true };
        } else {
            askers.runs.retain(|run| !run.now());
            askers.runs.push(stopped.clone());
        }
    }
    /// Nobody wants the job any more: it was cancelled, or every run that
    /// asked for it has stopped and no call that can't be stopped did. An
    /// ordinary timeout of a call isn't that: the job keeps its place.
    fn gone(&self) -> bool {
        if self.cancel.load(Ordering::Acquire) {
            return true;
        }
        let askers = self.askers.lock().unwrap_or_else(|e| e.into_inner());
        !askers.anyone && !askers.runs.is_empty() && askers.runs.iter().all(Stop::now)
    }
    /// Whether it has its answer.
    fn done(&self) -> bool {
        self.answer.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }
    /// Whether it ended cancelled: nobody wanted it any more.
    fn cancelled(&self) -> bool {
        matches!(*self.answer.lock().unwrap_or_else(|e| e.into_inner()), Some(Err(Failure::Cancelled)))
    }
    fn report(&self, progress: f64) {
        self.progress
            .store(progress.clamp(0., 1.).to_bits(), Ordering::Relaxed);
    }
    fn progress(&self) -> f64 {
        (f64::from_bits(self.progress.load(Ordering::Relaxed)) * 100.).round() / 100.
    }
    fn wait(&self, limit: Duration) -> Option<std::result::Result<T, Failure>> {
        let answer = self.answer.lock().unwrap_or_else(|e| e.into_inner());
        let (answer, _) = self
            .ready
            .wait_timeout_while(answer, limit, |a| a.is_none())
            .unwrap_or_else(|e| e.into_inner());
        answer.clone()
    }
    /// [`Self::wait`], ending at once (none) when `stopped` says so.
    fn wait_unless(&self, limit: Duration, stopped: &Stop) -> Option<std::result::Result<T, Failure>> {
        if stopped.never() {
            return self.wait(limit);
        }
        let until = Instant::now() + limit;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let answer = self.wait(left.min(Duration::from_millis(100)));
            if answer.is_some() || left.is_zero() || stopped.now() {
                return answer;
            }
        }
    }
}
/// No model can serve the call. The text starts with `{"status":"model-required"`
/// whichever harness relays it (Aero, Codex, Claude Code), so the agent panel
/// marks the step and puts an Open Transcription Settings button on it.
fn model_required(what: &str) -> Error {
    let message = format!(
        "No speech model that can {what} is on {HERE} yet. Tell the user plainly that you need one: the Open Transcription Settings button on this step opens Settings › Transcription, where they can download it (or use a copy another app already has). Ask them to tell you when it is ready, then call again. Do not retry before then."
    );
    Error {
        code: MODEL_MISSING.into(),
        message: json!({"status":"model-required","message":message}).to_string(),
        backing: None,
    }
}
fn failed(failure: Failure, what: &str) -> Error {
    match failure {
        Failure::ModelMissing(_) => model_required(what),
        Failure::Cancelled => Error::invalid("The transcription was cancelled."),
        Failure::Failed(message) => Error::invalid(message),
    }
}
fn clock(seconds: f64) -> String {
    let s = seconds.max(0.);
    format!("{}:{:05.2}", (s / 60.).floor() as u64, s % 60.)
}
fn round(v: f64) -> f64 {
    (v * 100.).round() / 100.
}
/// Source seconds to the first composition time the clip shows them.
fn to_composition(clip: &ClipTiming, start: f64, end: f64) -> Option<(f64, f64)> {
    let word = pm_captions::CaptionWord {
        text: "x".into(),
        start,
        end,
    };
    pm_captions::generate::map_words_to_composition(&[word], clip)
        .first()
        .map(|w| (round(w.start), round(w.end)))
}
/// Today's transcript page: timestamped lines, or segments with their words.
pub fn page(
    transcript: &Transcript,
    clip: Option<&ClipTiming>,
    args: &Value,
    mut header: Value,
) -> Value {
    let map = |start: f64, end: f64| match clip {
        Some(clip) => to_composition(clip, start, end),
        None => Some((round(start), round(end))),
    };
    let mut segments: Vec<_> = transcript
        .segments
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .filter_map(|s| Some((s, map(s.start, s.end)?)))
        .collect();
    let total = segments.len();
    // A query keeps the matching segments and `context` on each side; a
    // gap between kept runs reads as a "…" line.
    let mut gaps = std::collections::HashSet::new();
    if let Some(query) = args["query"].as_str().map(str::to_lowercase) {
        let context = args["context"].as_u64().unwrap_or(1).min(5) as usize;
        let hits: Vec<usize> = (0..total)
            .filter(|&i| segments[i].0.text.to_lowercase().contains(&query))
            .collect();
        let keep: std::collections::BTreeSet<usize> = hits
            .iter()
            .flat_map(|&i| i.saturating_sub(context)..=(i + context).min(total.saturating_sub(1)))
            .collect();
        let mut last = None;
        let mut kept = vec![];
        for i in keep {
            if last.is_some_and(|l: usize| i > l + 1) {
                gaps.insert(kept.len());
            }
            kept.push(segments[i]);
            last = Some(i);
        }
        segments = kept;
        header["matchCount"] = json!(hits.len());
        if hits.is_empty() {
            header["note"] = json!("No segment contains the query.");
        }
    }
    let cursor = args["cursor"].as_u64().unwrap_or(0) as usize;
    let mut out = header;
    out["timeBase"] = json!(if clip.is_some() {
        "composition"
    } else {
        "source"
    });
    out["modelId"] = json!(transcript.model_id);
    out["language"] = json!(transcript.language);
    out["segmentCount"] = json!(total);
    out["cursor"] = json!(cursor);
    let words = args["format"] == "words";
    if words && transcript.timing != "word" {
        out["wordTiming"] = json!("estimated");
        out["wordTimingNote"] = json!(
            "The speech model in use does not time each word: word times are spread over each phrase. Cut on segment times, or ask the user to download a word-timed model in Settings › Transcription for exact word times."
        );
    }
    if segments.is_empty() {
        out[if words { "segments" } else { "text" }] = if words { json!([]) } else { json!("") };
        if out["note"].is_null() {
            out["note"] = json!("No speech detected.");
        }
        return out;
    }
    let mut used = 0;
    let mut index = cursor;
    if words {
        let mut page = vec![];
        while let Some((segment, (start, end))) = segments.get(index) {
            let words: Vec<Value> = segment
                .words
                .iter()
                .filter_map(|w| {
                    let (a, b) = map(w.start, w.end)?;
                    Some(json!([w.text.trim(), a, b]))
                })
                .collect();
            let entry = json!({"start":start,"end":end,"text":segment.text.trim(),"words":words});
            let size = entry.to_string().len();
            if !page.is_empty() && used + size > PAGE_CHARS {
                break;
            }
            page.push(entry);
            used += size;
            index += 1;
        }
        out["wordFormat"] = json!("[text, start, end]");
        out["segments"] = json!(page);
    } else {
        let mut lines: Vec<String> = vec![];
        while let Some((segment, (start, end))) = segments.get(index) {
            let line = format!(
                "{}[{}–{}] {}",
                if gaps.contains(&index) { "…\n" } else { "" },
                clock(*start),
                clock(*end),
                segment.text.trim()
            );
            if !lines.is_empty() && used + line.len() + 1 > PAGE_CHARS {
                break;
            }
            used += line.len() + 1;
            lines.push(line);
            index += 1;
        }
        out["text"] = json!(lines.join("\n"));
    }
    if index < segments.len() {
        out["nextCursor"] = json!(index);
    }
    out
}

/// `transcribe_media` output:true: the whole transcript with word times, as
/// JSON in the session's workspace (`_outputDir`, which the session sets);
/// the reply names the file and counts what it holds.
fn write(
    transcript: &Transcript,
    clip: Option<&ClipTiming>,
    args: &Value,
    header: Value,
) -> Result<Value> {
    let dir = args["_outputDir"].as_str().map(PathBuf::from).ok_or_else(|| {
        Error::invalid(
            "This connection has no workspace to write a transcript to. Call without output, or use query.",
        )
    })?;
    let map = |start: f64, end: f64| match clip {
        Some(clip) => to_composition(clip, start, end),
        None => Some((round(start), round(end))),
    };
    let mut words = 0;
    let segments: Vec<Value> = transcript
        .segments
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .filter_map(|s| {
            let (start, end) = map(s.start, s.end)?;
            let list: Vec<Value> = s
                .words
                .iter()
                .filter_map(|w| {
                    let (a, b) = map(w.start, w.end)?;
                    Some(json!([w.text.trim(), a, b]))
                })
                .collect();
            words += list.len();
            Some(json!({"start":start,"end":end,"text":s.text.trim(),"words":list}))
        })
        .collect();
    let time_base = if clip.is_some() {
        "composition"
    } else {
        "source"
    };
    let timing = if transcript.timing == "word" {
        "word"
    } else {
        "estimated"
    };
    let name: String = header["layer"]
        .as_str()
        .or(header["asset"]["id"].as_str())
        .unwrap_or("media")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    let body = json!({"timeBase":time_base,"modelId":transcript.model_id,"language":transcript.language,
        "wordTiming":timing,"wordFormat":"[text, start, end]","segments":segments});
    let path = create_new(
        &dir,
        &format!("transcript-{name}"),
        body.to_string().as_bytes(),
    )?;
    let mut out = header;
    out["path"] = json!(path);
    out["timeBase"] = json!(time_base);
    out["wordTiming"] = json!(timing);
    out["segmentCount"] = json!(segments.len());
    out["wordCount"] = json!(words);
    out["note"] =
        json!("The file is JSON: segments of {start, end, text, words: [text, start, end]}.");
    Ok(out)
}

/// `transcribe_media`'s source window for an asset (`start`/`end`, source
/// seconds), checked once: finite, not negative, and in order.
fn source_window(args: &Value) -> Result<(Option<f64>, Option<f64>)> {
    let bound = |key: &str| match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|t| t.is_finite() && *t >= 0.)
            .map(Some)
            .ok_or_else(|| Error::invalid(format!("{key} must be a time of 0 seconds or more."))),
    };
    let (start, end) = (bound("start")?, bound("end")?);
    if let (Some(a), Some(b)) = (start, end)
        && b <= a
    {
        return Err(Error::invalid("end must come after start."));
    }
    Ok((start, end))
}
/// Writes `bytes` to a new file `<stem>.json` in `dir` (or `<stem>-2.json`
/// and on when taken), never through a link and never over a file that is
/// there: the file is created, not opened.
fn create_new(dir: &std::path::Path, stem: &str, bytes: &[u8]) -> Result<PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::create_dir_all(dir)?;
    for n in 1..1000 {
        let name = if n == 1 {
            format!("{stem}.json")
        } else {
            format!("{stem}-{n}.json")
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::invalid(
        "The workspace already holds too many transcripts of this media.",
    ))
}

type TranscriptJob = Job<Transcript>;
type CaptionJob = Job<Outcome>;
/// A transcription job of `path`'s source seconds `start`–`end` (None: the
/// file's own start or end).
struct Heard {
    key: String,
    path: PathBuf,
    start: Option<f64>,
    end: Option<f64>,
    job: Arc<TranscriptJob>,
}
pub struct AgentSpeech {
    kernel: KernelHandle,
    profile: PathBuf,
    /// By file, span, language and timing: identical calls share one job,
    /// and a finished transcript answers the next page and keeps cuts off
    /// its words.
    transcripts: Mutex<Vec<Heard>>,
    /// Each caption job with the call that started it: a later call with
    /// only `{jobId}` (as the tool tells agents to make) finishes it with
    /// the style, label and composition it was asked for.
    captions: Mutex<HashMap<String, (Arc<CaptionJob>, Value)>>,
}
impl AgentSpeech {
    pub fn new(kernel: KernelHandle, profile: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            kernel,
            profile,
            transcripts: Mutex::default(),
            captions: Mutex::default(),
        })
    }
    fn published(&self, frozen: &FrozenProject) -> Result<Arc<Published>> {
        self.kernel
            .published(&frozen.project_id)
            .filter(|p| p.snapshot.doc_id == frozen.document_id)
            .ok_or_else(|| {
                Error::conflict("The project changed. Read get_project_state before retrying.")
            })
    }
    fn ready(words: bool, frozen: &FrozenProject) -> bool {
        transcription::can_transcribe(words, Some(&frozen.project_id))
    }
    /// The transcription job of `path`'s source `start`–`end`: one already
    /// asked for with the same file, span, language and model, else a new
    /// one (when fewer than [`KEPT_JOBS`] wait or run), asked for by a run
    /// that `stopped` says has stopped (or by a call that can't be). A
    /// word-timed transcript of the whole file is completed by dialogue
    /// perception (its holes read again) before it answers.
    fn job(
        &self,
        project: &str,
        path: &std::path::Path,
        start: Option<f64>,
        end: Option<f64>,
        language: Option<String>,
        word_timed: bool,
        stopped: &Stop,
    ) -> Result<(String, Arc<TranscriptJob>)> {
        // The model as the cache names it: once the aligner lands, a job of
        // the model's own times is not reused.
        let model = transcription::cache_id_now(word_timed, Some(project));
        let key = format!("{}|{start:?}|{end:?}|{language:?}|{model}", path.display());
        let mut jobs = self.transcripts.lock().unwrap_or_else(|e| e.into_inner());
        // One dropped because the runs that asked for it stopped starts again.
        jobs.retain(|h| h.key != key || !h.job.cancelled());
        if let Some(found) = jobs.iter().find(|h| h.key == key) {
            found.job.ask(stopped);
            return Ok((key, found.job.clone()));
        }
        if !room_for_another(&jobs) {
            return Err(Error::invalid(format!(
                "{KEPT_JOBS} transcriptions for agents already wait or run in Powermove. Call again once one finishes."
            )));
        }
        let request = transcription::Request {
            path: path.to_path_buf(),
            start,
            end,
            language: language.clone(),
            word_timestamps: word_timed,
            background: None,
            project: Some(project.to_owned()),
        };
        let (file, profile) = (path.to_path_buf(), self.profile.clone());
        let whole = word_timed && start.is_none() && end.is_none();
        // From the clip's cached transcript when it has one, or the job of
        // it already running (transcribe on import).
        let transcripts = crate::transcripts::shared(&self.profile);
        let job = Job::start(0, move |job| {
            let Some(_turn) = Turn::take_unless(|| job.gone()) else {
                return Err(Failure::Cancelled);
            };
            let progress = job.clone();
            let transcript =
                transcripts.transcribe(request, job.cancel.clone(), move |p| progress.report(p))?;
            Ok(if whole {
                crate::dialogue::complete(&file, &profile, transcript, language, job.cancel.clone())
            } else {
                transcript
            })
        });
        job.ask(stopped);
        jobs.push(Heard {
            key: key.clone(),
            path: path.to_path_buf(),
            start,
            end,
            job: job.clone(),
        });
        evict(&mut jobs);
        Ok((key, job))
    }
}
type FileReading = (Arc<crate::dialogue::Reading>, Arc<crate::dialogue::Sound>);
/// A clip's gain in dB as the mix plays it at composition time `t`: an
/// audio clip's `gain` or a video clip's `audioGain`, static or keyed
/// (layer-local key times), muted as very quiet.
fn clip_gain_db(layer: &Value, t: f64) -> f64 {
    let d = &layer["d"];
    if d["audioMuted"] == true || d["muted"] == true {
        return -60.;
    }
    let prop = if layer["type"] == "audio" { &d["gain"] } else { &d["audioGain"] };
    let local = t - layer["from"].as_f64().unwrap_or(0.);
    let linear = match prop {
        Value::Number(n) => n.as_f64().unwrap_or(1.),
        Value::Object(o) => {
            let keys: Vec<(f64, f64)> = o
                .get("kf")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|k| Some((k["t"].as_f64()?, k["v"].as_f64()?)))
                .collect();
            match keys.as_slice() {
                [] => o.get("v").and_then(Value::as_f64).unwrap_or(1.),
                [(_, v)] => *v,
                _ => {
                    let i = keys.partition_point(|(kt, _)| *kt <= local);
                    match (i.checked_sub(1).map(|j| keys[j]), keys.get(i)) {
                        (Some((t0, v0)), Some(&(t1, v1))) if t1 > t0 => {
                            v0 + (v1 - v0) * (local - t0) / (t1 - t0)
                        }
                        (Some((_, v)), _) | (None, Some(&(_, v))) => v,
                        (None, None) => 1.,
                    }
                }
            }
        }
        _ => 1.,
    };
    20. * linear.max(1e-3).log10()
}
/// One side of a join: the file's words and sound at `edge` (source seconds).
fn side<'a>(
    readings: &'a HashMap<PathBuf, FileReading>,
    words: &'a [pm_transcribe::pipeline::Word],
    path: &PathBuf,
    rate: f64,
    edge: f64,
) -> pm_transcribe::perception::Side<'a> {
    let (_, sound) = &readings[path];
    pm_transcribe::perception::Side {
        words,
        levels: &sound.levels,
        room: &sound.room,
        quiet: &sound.quiet,
        edge,
        rate,
    }
}
/// Dialogue perception: `transcribe_media` with `perceive` and the cut gate.
impl AgentSpeech {
    /// The words of a finished, word-timed transcript of the whole file, or
    /// `transcribing` while it runs (it starts if nobody asked for it yet).
    fn heard_whole(
        &self,
        project: &str,
        path: &std::path::Path,
        language: Option<String>,
        args: &Value,
    ) -> Result<std::result::Result<Arc<crate::dialogue::Reading>, Value>> {
        let (key, job) = self.job(project, path, None, None, language.clone(), true, &Stop::default())?;
        match job.wait(wait_limit(args, TRANSCRIBE_WAIT)) {
            None => Ok(Err(
                json!({"status":"transcribing","progress":job.progress(),
                "note":"Transcription is still running in Powermove. Call again with the same arguments; it keeps going in the meantime."}),
            )),
            Some(Err(failure)) => {
                self.transcripts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|h| h.key != key);
                Err(failed(failure, "read the dialogue"))
            }
            Some(Ok(transcript)) => crate::dialogue::reading(
                path,
                &self.profile,
                &transcript,
                language,
                Arc::default(),
                None,
            )
            .map(Ok)
            .map_err(Error::invalid),
        }
    }
    /// `perceive: "dialogue"`: what an asset's (or a clip's) recording holds
    /// around its words.
    /// Where word `word` of an asset's dialogue read sounds
    /// (`pm.media.locate`): its onset and offset by the sound (a filler's
    /// held hum, else the sound over its time), with a confidence, whether
    /// it is a hesitation written as a word, and the boundary by sound
    /// with the words either side when they run together. Source seconds.
    fn locate(&self, frozen: &FrozenProject, args: &Value) -> Result<Value> {
        use pm_transcribe::{locate as loc, pipeline::Word};
        if !Self::ready(true, frozen) {
            return Err(model_required("read the dialogue"));
        }
        let published = self.published(frozen)?;
        let asset = args["assetId"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| Error::invalid("Supply assetId."))?;
        let i = args["word"].as_u64().ok_or_else(|| Error::invalid("Supply word: an index into the dialogue read's words."))? as usize;
        let path = crate::media::sources(&published, &self.profile).unwrap_or_default()
            .remove(asset)
            .ok_or_else(|| Error::invalid("This media's original is offline. Relink it first."))?;
        let reading = match self.heard_whole(&frozen.project_id, &path, args["language"].as_str().map(str::to_owned), args)? {
            Ok(r) => r,
            Err(waiting) => return Ok(waiting),
        };
        let words = &reading.words;
        let w = words.get(i).ok_or_else(|| Error::invalid(format!("No word {i}: the dialogue read has {} words.", words.len())))?;
        // The sound around it, read now; times shifted to its start.
        let a = (w.start - 2.).max(0.);
        let pcm = crate::dialogue::pcm(&path, a, w.end + 2.).ok_or_else(|| Error::invalid("This media has no audio to read."))?;
        let near: Vec<Word> = words.iter().map(|x| Word { start: x.start - a, end: x.end - a, ..x.clone() }).collect();
        let l = loc::locate(&near, i, &pcm, 16_000.).ok_or_else(|| Error::invalid("No sound to read there."))?;
        let r3 = |v: f64| (v * 1000.).round() / 1000.;
        let mut out = json!({
            "asset": asset, "word": i, "text": l.text,
            "start": r3(l.start + a), "end": r3(l.end + a), "confidence": l.confidence, "by": l.by,
            "read": [r3(w.start), r3(w.end)], "note": l.note,
        });
        if let Some(h) = &l.hum {
            out["hum"] = json!({"hz": h.hz, "wander": h.wander, "glide": h.glide, "nasal": h.nasal, "likeness": h.likeness()});
        }
        // The read already moved it (a relocated filler): where the transcript had it.
        if let Some(r) = reading.value["relocated"].as_array().into_iter().flatten().find(|r| r["word"].as_u64() == Some(i as u64)) {
            out["transcript"] = r["was"].clone();
            out["relocated"] = json!(true);
        }
        if let Some(f) = reading.value["fillers"].as_array().into_iter().flatten().find(|f| f["word"].as_u64() == Some(i as u64) && f["note"].is_string()) {
            out["heardAsFiller"] = f["note"].clone();
        }
        // Where it meets the words either side when there is no quiet between.
        let edge = |at: f64| loc::boundary(&pcm, 16_000., at - a, 0.06).map(|b| json!({"at": r3(b.at + a), "by": b.by, "strength": b.strength}));
        let quiet_between = |x: f64, y: f64| crate::dialogue::sound(&path, &self.profile).ok().is_some_and(|s| {
            let (p, q) = (s.levels.index(x.min(y)), s.levels.index(x.max(y)));
            (p..=q).any(|k| s.quiet.get(k).copied().unwrap_or(false))
        });
        for (side, other) in [("before", i.checked_sub(1)), ("after", Some(i + 1))] {
            let Some(o) = other.and_then(|k| words.get(k)) else { continue };
            let (x, y) = if side == "before" { (o.end, l.start + a) } else { (l.end + a, o.start) };
            out[side] = if quiet_between(x - 0.01, y + 0.01) {
                json!({"word": o.text.trim(), "joined": false})
            } else if y - x > 0.08 {
                // Apart, but no quiet between them (a noisy room, w247): the
                // gap and where the spectrum turns in it, for a cut there
                // that listening must pass.
                let turns: Vec<Value> = loc::spectral_turns(&pcm, 16_000., x - a, y - a, 3)
                    .into_iter()
                    .map(|b| json!({"at": r3(b.at + a), "by": b.by, "strength": b.strength}))
                    .collect();
                json!({"word": o.text.trim(), "joined": false, "gap": [r3(x), r3(y)], "turns": turns,
                    "note": "apart but with no quiet between them: gap is the sound between them, turns where its spectrum turns"})
            } else {
                // Over a noisy room there may be no dip and no hiss (w247:
                // "uh, most", "Like I'm" over street noise): where the
                // spectrum turns most between them, for a crossfaded cut
                // listening must pass.
                let (lo, hi) = (x.min(y) - 0.08, x.max(y) + 0.08);
                let turns: Vec<Value> = loc::spectral_turns(&pcm, 16_000., lo - a, hi - a, 3)
                    .into_iter()
                    .map(|b| json!({"at": r3(b.at + a), "by": b.by, "strength": b.strength}))
                    .collect();
                json!({"word": o.text.trim(), "joined": true, "boundary": edge((x + y) / 2.), "spectral": turns.first(), "turns": turns,
                    "note": "said in one breath: boundary is where the sound changes between them (a dip, or voicing into a hiss), null when it runs straight through; spectral is where the spectrum's shape turns most between them (over room noise too), null when it never turns; turns are the strongest few such turns, strongest first"})
            };
        }
        Ok(out)
    }
    fn dialogue(&self, frozen: &FrozenProject, args: &Value) -> Result<Value> {
        if !Self::ready(true, frozen) {
            return Err(model_required("read the dialogue"));
        }
        let started = std::time::Instant::now();
        let published = self.published(frozen)?;
        let (asset, clip, layer) = match args["layerId"].as_str().filter(|s| !s.is_empty()) {
            Some(id) => {
                let (_, comp) =
                    captions_generate::composition(&published, args["compositionId"].as_str())
                        .ok_or_else(|| Error::invalid("No such composition."))?;
                let target = captions_generate::targets(&comp, &[id.into()])
                    .pop()
                    .ok_or_else(|| {
                        Error::invalid(
                            "Choose an audio or video layer with media from get_project_state.",
                        )
                    })?;
                let (trim, speed) = target.linear.ok_or_else(|| {
                    Error::invalid("This clip's timing is remapped or animated: read its asset instead (times are then source seconds).")
                })?;
                let clip = crate::dialogue::Linear {
                    from: target.from,
                    dur: target.dur,
                    trim,
                    speed,
                };
                (target.asset, Some(clip), Some(id.to_owned()))
            }
            None => (
                args["assetId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::invalid("Supply assetId or layerId."))?
                    .to_owned(),
                None,
                None,
            ),
        };
        let path = crate::media::sources(&published, &self.profile).unwrap_or_default()
            .remove(&asset)
            .ok_or_else(|| Error::invalid("This media's original is offline. Relink it first."))?;
        let language = args["language"].as_str().map(str::to_owned);
        let reading = match self.heard_whole(&frozen.project_id, &path, language, args)? {
            Ok(r) => r,
            Err(waiting) => return Ok(waiting),
        };
        // Who says what, as corrected in this project (pm.media.assignSpeaker).
        let mut value = reading.value.clone();
        crate::dialogue::assign_speakers(&mut value, &frozen.project["assets"][asset.as_str()]["speakers"]);
        let mut out = match clip {
            Some(c) => crate::dialogue::in_composition(&value, c),
            None => value,
        };
        out["asset"] = json!({"id": asset});
        out["layer"] = json!(layer);
        out["timeBase"] = json!(if clip.is_some() {
            "composition"
        } else {
            "source"
        });
        out["readMs"] = json!(started.elapsed().as_millis() as u64);
        Ok(out)
    }
    /// `perceive: "joins"`: every join of a composition's clips, as heard.
    fn joins(&self, frozen: &FrozenProject, args: &Value) -> Result<Value> {
        use pm_transcribe::perception as p;
        if !Self::ready(true, frozen) {
            return Err(model_required("read the joins"));
        }
        let started = std::time::Instant::now();
        let published = self.published(frozen)?;
        let (comp_id, comp) =
            captions_generate::composition(&published, args["compositionId"].as_str())
                .ok_or_else(|| Error::invalid("No such composition."))?;
        let fps = comp["fps"].as_f64().filter(|f| *f > 0.).unwrap_or(30.);
        let layers = comp["layers"].as_array().cloned().unwrap_or_default();
        // Only what plays sound: a muted overlay's words are never at a
        // dialogue join (w261).
        let ids: Vec<String> = layers
            .iter()
            .filter(|l| crate::intent::audible(l))
            .filter_map(|l| l["id"].as_str().map(str::to_owned))
            .collect();
        let sources = crate::media::sources(&published, &self.profile).unwrap_or_default();
        let pieces: Vec<_> = captions_generate::targets(&comp, &ids)
            .into_iter()
            .filter_map(|t| {
                let (trim, speed) = t.linear?;
                let path = sources.get(&t.asset)?.clone();
                let layer = &layers[t.index];
                Some((
                    layer["id"].as_str().unwrap_or_default().to_owned(),
                    layer["type"] == "video",
                    crate::dialogue::Linear {
                        from: t.from,
                        dur: t.dur,
                        trim,
                        speed,
                    },
                    path,
                ))
            })
            .collect();
        // Where one clip ends and another begins (within half a frame); a
        // linked picture and sound cut together count once.
        let mut pairs = vec![];
        let mut seen = std::collections::HashSet::new();
        for a in &pieces {
            for b in &pieces {
                let end = a.2.from + a.2.dur;
                if a.0 == b.0 || (b.2.from - end).abs() > 0.5 / fps {
                    continue;
                }
                // A through-edit (the same media carrying on, nothing
                // removed, as a restored cut leaves) is not a join.
                if a.3 == b.3 && (a.2.source(end) - b.2.trim).abs() <= 0.5 * a.2.speed / fps {
                    continue;
                }
                let key = (
                    (end * fps).round() as i64,
                    a.3.clone(),
                    b.3.clone(),
                    (a.2.source(end) * 100.).round() as i64,
                    (b.2.trim * 100.).round() as i64,
                );
                if seen.insert(key) {
                    pairs.push((a, b));
                }
            }
        }
        pairs.sort_by(|x, y| x.1.2.from.total_cmp(&y.1.2.from));
        let mut readings: HashMap<PathBuf, FileReading> = HashMap::new();
        for (a, b) in &pairs {
            for path in [&a.3, &b.3] {
                if readings.contains_key(path) {
                    continue;
                }
                let language = args["language"].as_str().map(str::to_owned);
                let reading = match self.heard_whole(&frozen.project_id, path, language, args)? {
                    Ok(r) => r,
                    Err(waiting) => return Ok(waiting),
                };
                let sound = crate::dialogue::sound(path, &self.profile).map_err(Error::invalid)?;
                readings.insert(path.clone(), (reading, sound));
            }
        }
        // What each recorded cut means to remove, and keep (w261): the
        // joins are judged against it, not against where the edges landed.
        let intent = {
            let reads: HashMap<PathBuf, Arc<crate::dialogue::Reading>> = readings.iter().map(|(path, (r, _))| (path.clone(), r.clone())).collect();
            crate::intent::of(&comp, &sources, &reads)
        };
        // Each side hears only what its piece plays (a word cut before or
        // after the piece is not at the join).
        let played = |path: &PathBuf, l: &crate::dialogue::Linear| -> Vec<pm_transcribe::pipeline::Word> {
            let (lo, hi) = (l.trim, l.source(l.from + l.dur));
            readings[path].0.words.iter().filter(|w| w.end > lo + 1e-3 && w.start < hi - 1e-3).cloned().collect()
        };
        // The words heard in playback order (composition seconds), each once
        // (a linked picture and sound play the same words).
        let mut heard: Vec<(f64, f64, String)> = vec![];
        for (_, _, l, path) in &pieces {
            let Some((reading, _)) = readings.get(path) else { continue };
            let (lo, hi) = (l.trim, l.source(l.from + l.dur));
            for w in reading.words.iter().filter(|w| p::spoken(w)) {
                let mid = (w.start + w.end) / 2.;
                let (x, y) = (l.composition(w.start), l.composition(w.end));
                if mid > lo && mid < hi && !intent.removes(path, w) && !heard.iter().any(|h| (h.0 - x).abs() < 1e-3 && h.2 == w.text.trim()) {
                    heard.push((x, y, w.text.trim().to_owned()));
                }
            }
        }
        heard.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut joins: Vec<Value> = pairs
            .iter()
            .map(|(a, b)| {
                let at = a.2.from + a.2.dur;
                let gain = |id: &str, t: f64| {
                    layers
                        .iter()
                        .find(|l| l["id"] == id)
                        .map_or(0., |l| clip_gain_db(l, t))
                };
                let (wa, wb) = (played(&a.3, &a.2), played(&b.3, &b.2));
                let mut join = p::join_in_mix(
                    &side(&readings, &wa, &a.3, a.2.speed, a.2.source(at)),
                    &side(&readings, &wb, &b.3, b.2.speed, b.2.trim),
                    [gain(&a.0, at), gain(&b.0, at)],
                );
                // The words heard either side of the join, across pieces.
                let mid = |h: &(f64, f64, String)| (h.0 + h.1) / 2.;
                let before: Vec<&str> = heard.iter().filter(|h| mid(h) < at).map(|h| h.2.as_str()).collect();
                let after: Vec<&str> = heard.iter().filter(|h| mid(h) > at).map(|h| h.2.as_str()).take(3).collect();
                join["outWords"] = json!(before[before.len().saturating_sub(3)..].join(" "));
                join["inWords"] = json!(after.join(" "));
                join["at"] = json!(round(at));
                join["outLayer"] = json!(a.0);
                join["inLayer"] = json!(b.0);
                join["outSource"] = json!(round(a.2.source(at)));
                join["inSource"] = json!(round(b.2.trim));
                // The words the cut removes (the same media skipped forward):
                // listening flags one that still plays (w244). A recorded
                // cut's are the words it names; the words inside its span it
                // doesn't name are owed: the edit keeps them (w261). A skip
                // with no record means what it took.
                if a.3 == b.3 && b.2.trim > a.2.source(at) + 1e-3 {
                    let (x, y) = (a.2.source(at), b.2.trim);
                    match intent.at(&a.3, at, 1. / fps) {
                        Some(c) => {
                            join["gone"] = json!(c.removes.iter().map(|w| w.text.trim().to_owned()).collect::<Vec<_>>());
                            join["owed"] = json!(c.owed.iter().map(|w| w.text.trim().to_owned()).collect::<Vec<_>>());
                            join["cutId"] = json!(c.id);
                        }
                        None => {
                            join["gone"] = json!(readings[&a.3].0.words.iter()
                                .filter(|w| p::spoken(w) && (w.start + w.end) / 2. > x && (w.start + w.end) / 2. < y)
                                .map(|w| w.text.trim().to_owned()).collect::<Vec<_>>());
                        }
                    }
                }
                if !b.1 {
                    join["voiceIn"] = Value::Null;
                }
                tight_join(&mut join, &layers, &a.0, &b.0);
                join
            })
            .collect();
        // Only the joins at these composition times (`at`), when asked:
        // tighten listens to its same-word joins before keeping them (w227).
        if let Some(want) = args["at"].as_array() {
            let want: Vec<f64> = want.iter().filter_map(Value::as_f64).collect();
            joins.retain(|j| {
                j["at"]
                    .as_f64()
                    .is_some_and(|at| want.iter().any(|t| (at - t).abs() < 0.02))
            });
        }
        // Listening: the mix around each join heard again (`listen: true`).
        let listened = (args["listen"] == true).then(|| {
            let words: HashMap<PathBuf, Arc<crate::dialogue::Reading>> = readings
                .iter()
                .map(|(path, (reading, _))| (path.clone(), reading.clone()))
                .collect();
            let listened_pieces: Vec<crate::listen::Piece> = pieces
                .iter()
                .map(|x| crate::listen::Piece {
                    path: &x.3,
                    clip: x.2,
                })
                .collect();
            let duration = comp["dur"].as_f64().unwrap_or(f64::INFINITY);
            crate::listen::joins(
                &published,
                &self.profile,
                &comp_id,
                duration,
                &listened_pieces,
                &words,
                &intent,
                &mut joins,
            )
        });
        let problems = joins
            .iter()
            .filter(|j| j["problems"].as_array().is_some_and(|p| !p.is_empty()))
            .count();
        let mut out = json!({"composition": comp_id, "joins": joins,
            "summary": format!("{} joins, {problems} with a problem", joins.len()),
            "readMs": started.elapsed().as_millis() as u64});
        if let Some(l) = listened {
            out["listened"] = l;
        }
        Ok(out)
    }
    /// The cut gate (`Speech::gate_cut`).
    fn gate(&self, frozen: &FrozenProject, args: &Value) -> Option<Value> {
        use pm_transcribe::{perception as p, pipeline::Word};
        let published = self.published(frozen).ok()?;
        let (_, comp) = captions_generate::composition(&published, args["compositionId"].as_str())?;
        let layer = args["layerId"].as_str()?;
        let target = captions_generate::targets(&comp, &[layer.into()]).pop()?;
        let (trim, speed) = target.linear?;
        let clip = crate::dialogue::Linear {
            from: target.from,
            dur: target.dur,
            trim,
            speed,
        };
        let path = crate::media::sources(&published, &self.profile).unwrap_or_default().remove(&target.asset)?;
        // [text, start, end] or [start, end], composition seconds.
        let given: Vec<Word> = args["words"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| {
                let w = w.as_array()?;
                let at = w.len().checked_sub(2)?;
                let (a, b) = (w.get(at)?.as_f64()?, w.get(at + 1)?.as_f64()?);
                Some(Word {
                    text: w.first().and_then(Value::as_str).unwrap_or("word").into(),
                    start: clip.source(a),
                    end: clip.source(b),
                    confidence: None,
                })
            })
            .collect();
        let words = if !given.is_empty() {
            given
        } else if let Some(r) = crate::dialogue::kept_reading(&path, &self.profile) {
            r.words.clone()
        } else {
            pm_mcp::services::Speech::words(self, frozen, args["compositionId"].as_str(), layer)?
                .into_iter()
                .map(|(a, b)| Word {
                    text: "word".into(),
                    start: clip.source(a),
                    end: clip.source(b),
                    confidence: None,
                })
                .collect()
        };
        if words.is_empty() {
            return None;
        }
        let sound = crate::dialogue::sound(&path, &self.profile).ok()?;
        // Words said over another voice (source seconds): an edge among them
        // gets a short fade (`OVERLAP_FADE`).
        let reading = crate::dialogue::kept_reading(&path, &self.profile);
        let quiet = crate::dialogue::cut_quiet(&sound, reading.as_deref());
        let overlapped: Vec<(f64, f64)> = reading
            .as_ref()
            .map(|r| {
                r.value["overlapped"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|i| {
                        let w = r.value["words"].get(i.as_u64()? as usize)?;
                        Some((w.get(1)?.as_f64()?, w.get(2)?.as_f64()?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let fps = comp["fps"].as_f64().filter(|f| *f > 0.).unwrap_or(30.);
        let source = |t: f64| clip.source(t);
        let pcm = |a: f64, b: f64| crate::dialogue::pcm(&path, a, b);
        let gate = p::Clip {
            words: &words,
            levels: &sound.levels,
            quiet: &quiet,
            sound_db: sound.room.sound_db,
            source: &source,
            from: clip.from,
            end: clip.from + clip.dur,
            fps,
            pcm: Some(&pcm),
        };
        // One range placed on the sound (`note`: its kind, named words, kept
        // words, air, breaths, sameWord, and for a restart's dip candidate
        // `dipJoin`): where its edges landed and what moved them, or why it
        // is held.
        let exact_all = args["exact"] == true;
        let place = |a: f64, b: f64, note: &Value| -> Placement {
            let mut out = Placement {
                range: [a, b],
                snapped: vec![],
                tight: vec![],
                edges: vec![],
                hold: None,
                same: None,
            };
            let (snapped, tight) = (&mut out.snapped, &mut out.tight);
            let mut range = [a, b];
            // A pinned edge stays exactly where asked (pm.cuts.adjust moving
            // the other edge of a cut: the one not asked about never moves).
            let pin = [note["pin"][0] == true, note["pin"][1] == true];
            // An exact range is cut where asked; the level at each edge
            // says what the agent chose to cut through.
            if exact_all || note["exact"] == true || pin == [true, true] {
                for (side, at) in [("start", a), ("end", b)] {
                    let s = clip.source(at);
                    out.edges.push(json!({"range":[round(a), round(b)],"edge":side,"at":round(at),
                        "db":(sound.levels.db_at_time(s) * 10.).round() / 10.,"quiet":gate.quiet_at(s),
                        "sounding":gate.sounding(s)}));
                }
                // A held filler cut where it runs into a word kept (w241:
                // "Like I'm", no dip): a short crossfade across the join, and
                // the levels and the ear still judge it.
                if let Some(fade) = note["fade"].as_f64().filter(|f| *f > 0.) {
                    let at = if note["fadeEdge"] == "start" { a } else { b };
                    out.tight.push(json!({"at":at,"crossfade":fade.min(0.05),"dipDb":null,"belowDb":null,"overlap":true,"runIn":true}));
                }
                return out;
            }
            let mut hold = None;
            // Where the words this range names begin and end (composition
            // seconds): its edges never move past them into the words.
            let named = note["named"].as_array().map(|n| {
                (n.first().and_then(Value::as_f64), n.get(1).and_then(Value::as_f64))
            });
            // The kept words either side (where the one before ends, the one
            // after starts): no edge moves into them.
            let keep = &note["keep"];
            let mut tight_edge = [false; 2];
            for (side, at) in [("start", a), ("end", b)] {
                if pin[usize::from(side == "end")] {
                    let s = clip.source(at);
                    out.edges.push(json!({"range":[round(a), round(b)],"edge":side,"at":round(at),
                        "db":(sound.levels.db_at_time(s) * 10.).round() / 10.,"quiet":gate.quiet_at(s),
                        "sounding":gate.sounding(s),"pinned":true}));
                }
            }
            // A restart's dip candidate (w229): the edge into the second
            // delivery goes to the deepest point anywhere between the two
            // deliveries, crossfaded, when it sits far enough under the
            // speech; else the candidate is held.
            if let Some(span) = note["dipJoin"].as_array() {
                let (Some(lo), Some(hi)) = (span.first().and_then(Value::as_f64), span.get(1).and_then(Value::as_f64)) else {
                    out.hold = Some(json!({"range":[round(a), round(b)],"edge":"end","at":round(b),"sounding":null,"db":null,"quietBefore":null,"quietAfter":null,
                        "note":"No span between the deliveries to search for a dip."}));
                    return out;
                };
                match p::best_dip_between(&gate, clip.source(lo), clip.source(hi)) {
                    Some((to, dip_db, below_db)) if below_db >= p::RESTART_DIP_BELOW_DB && to > range[0] + 1. / fps => {
                        let fade = 2. * p::JOIN_FADE;
                        snapped.push(json!({"range":[round(a), round(b)],"edge":"end","from":round(range[1]),"to":round(to),
                            "crossfade":fade,"dipDb":dip_db,"belowDb":below_db,
                            "note":format!("end moved to the deepest point between the deliveries ({dip_db:.1} dBFS, {below_db:.1} dB under the speech either side), on a zero crossing, with a {:.0} ms crossfade", fade * 1000.)}));
                        tight.push(json!({"at":to,"crossfade":fade,"dipDb":dip_db,"belowDb":below_db}));
                        range[1] = to;
                        tight_edge[1] = true;
                    }
                    found => {
                        let note = match found {
                            Some((to, dip_db, below_db)) => format!("The deepest point between the deliveries ({:.3} s, {dip_db:.1} dBFS) is only {below_db:.1} dB under the speech either side; a join there wants {:.0} dB or more.", to, p::RESTART_DIP_BELOW_DB),
                            None => "There is no sound to measure a dip between the deliveries.".to_owned(),
                        };
                        out.hold = Some(json!({"range":[round(a), round(b)],"edge":"end","at":round(b),"sounding":null,"db":null,"quietBefore":null,"quietAfter":null,
                            "dip":found.map(|(t, d, below)| json!({"at":round(t),"db":d,"belowDb":below})),"note":note}));
                        return out;
                    }
                }
            }
            for (side, edge) in [("start", 0), ("end", 1)] {
                if tight_edge[edge] || pin[edge] {
                    continue;
                }
                let limit = named.and_then(|n| if edge == 0 { n.0 } else { n.1 });
                match p::place_edge_within(&gate, range[edge], edge == 0, limit, keep[edge].as_f64()) {
                    p::Placed::Kept => {}
                    p::Placed::Tight {
                        to,
                        word,
                        dip_db,
                        below_db,
                    } => {
                        let fade = 2. * p::JOIN_FADE;
                        snapped.push(json!({"range":[round(a), round(b)],"edge":side,"from":round(range[edge]),"to":to,
                            "crossfade":fade,"dipDb":dip_db,"belowDb":below_db,
                            "note":format!("{side} moved {:.3} s to {word} ({dip_db:.1} dBFS, {below_db:.1} dB under the speech either side), on a zero crossing, with a {:.0} ms crossfade", (to - range[edge]).abs(), fade * 1000.)}));
                        tight.push(json!({"at":to,"crossfade":fade,"dipDb":dip_db,"belowDb":below_db}));
                        range[edge] = to;
                        tight_edge[edge] = true;
                    }
                    p::Placed::Snapped { to, word } => {
                        snapped.push(json!({"range":[round(a), round(b)],"edge":side,"from":round(range[edge]),"to":to,
                            "note":if word.starts_with("the dip") { format!("{side} moved {:.2} s to {word}", (to - range[edge]).abs()) } else { format!("{side} moved {:.2} s onto quiet, off {word}", (to - range[edge]).abs()) }}));
                        range[edge] = to;
                    }
                    // A restart's dip candidate takes the dip at its other
                    // edge too, at the same depth (w229: "mean the the only"
                    // ran together at the start).
                    p::Placed::Held { dip: Some((to, dip_db, below_db)), .. }
                        if note["dipJoin"].is_array() && below_db >= p::RESTART_DIP_BELOW_DB && (to - range[1 - edge]).abs() > 1. / fps =>
                    {
                        let fade = 2. * p::JOIN_FADE;
                        snapped.push(json!({"range":[round(a), round(b)],"edge":side,"from":round(range[edge]),"to":to,
                            "crossfade":fade,"dipDb":dip_db,"belowDb":below_db,
                            "note":format!("{side} moved {:.3} s to the lowest point where the words run together ({dip_db:.1} dBFS, {below_db:.1} dB under the speech either side), with a {:.0} ms crossfade", (to - range[edge]).abs(), fade * 1000.)}));
                        tight.push(json!({"at":to,"crossfade":fade,"dipDb":dip_db,"belowDb":below_db}));
                        range[edge] = to;
                        tight_edge[edge] = true;
                    }
                    p::Placed::Held {
                        word,
                        db,
                        quiet_before,
                        quiet_after,
                        dip,
                    } => {
                        // The lowest point where the words run together, with
                        // its measurement: a cut there (exact) is the agent's call.
                        let dip = dip.map(|(t, d, below)| json!({"at":round(t),"db":d,"belowDb":below,
                            "note":format!("the lowest point by the edge: {d:.1} dBFS, {below:.1} dB under the speech either side (a clean tight join wants {:.0} dB or more)", p::DIP_BELOW_DB)}));
                        // Where the sound changes between the cut's word and
                        // the word it runs into (w244): a dip, or voicing into
                        // a hiss. None when it runs straight through ("but
                        // um"): no edge keeps one word whole without the other.
                        let s = clip.source(range[edge]);
                        let boundary = crate::dialogue::pcm(&path, (s - 0.12).max(0.), s + 0.12).and_then(|x| {
                            let lead = s - (s - 0.12).max(0.);
                            pm_transcribe::locate::boundary(&x, 16_000., lead, 0.06).map(|b| {
                                json!({"at": round(clip.composition(b.at - lead + s)), "by": b.by, "strength": b.strength})
                            })
                        });
                        hold = Some(
                            json!({"range":[round(a), round(b)],"edge":side,"at":round(range[edge]),
                            "sounding":word,"db":db,"quietBefore":quiet_before,"quietAfter":quiet_after,"dip":dip,"boundary":boundary,
                            "note":format!("The {side} edge at {:.3} s would cut into {word} ({db:.1} dBFS) and no quiet is within 0.12 s. Move it to the quiet before or after, or keep this range.", range[edge])}),
                        );
                        break;
                    }
                }
            }
            // A dip-joined edge stays where the dip is.
            // A pinned edge (pm.cuts.adjust's edge not asked about) too.
            let fixed = [pin[0], note["dipJoin"].is_array() || pin[1]];
            // Between the cut's words and a kept word close beside them, an
            // edge on sound goes to the lowest point between them (w227: "um
            // today" cut into "today", whose transcript start is late).
            let mut dipped = [false; 2];
            if hold.is_none() {
                for (side, edge) in [("start", 0), ("end", 1)] {
                    if fixed[edge] {
                        continue;
                    }
                    let limit = named.and_then(|n| if edge == 0 { n.0 } else { n.1 });
                    if let Some((to, here, low)) = p::onto_dip(&gate, range[edge], edge == 0, limit, keep[edge].as_f64()) {
                        // A tight join's crossfade goes with its edge (round
                        // 4: the dip search put it at 17.20, in the "t" of
                        // "today", 9 dB over the low at 17.17).
                        if tight_edge[edge]
                            && let Some(t) = tight.iter_mut().rev().find(|t| t["at"].as_f64().is_some_and(|x| (x - range[edge]).abs() < 1e-6))
                        {
                            t["at"] = json!(to);
                        }
                        snapped.push(json!({"range":[round(a), round(b)],"edge":side,"from":round(range[edge]),"to":round(to),
                            "note":format!("{side} moved {:.3} s to the lowest point between the cut's words and the word kept beside them ({low:.1} dBFS; it sat on {here:.1})", (to - range[edge]).abs())}));
                        range[edge] = to;
                        dipped[edge] = true;
                    }
                }
            }
            // A join takes a breath whole or leaves it whole, never half.
            let mode = note["breaths"].as_str().filter(|m| *m == "take" || *m == "keep");
            let mut breathed = [false; 2];
            // The words this range takes don't cover a breath (w230: a
            // breath under a cut filler's timing read as a word here and as
            // a breath in the join audit, so take left it split).
            let taken = (
                named.and_then(|n| n.0).map_or(a, |n| n.min(a)),
                named.and_then(|n| n.1).map_or(b, |n| n.max(b)),
            );
            let (ta, tb) = (clip.source(taken.0), clip.source(taken.1));
            let breath_words: Vec<Word> = words
                .iter()
                .filter(|w| {
                    let m = (w.start + w.end) / 2.;
                    !(m > ta && m < tb)
                })
                .cloned()
                .collect();
            if hold.is_none()
                && let Some(mode) = mode
            {
                let frame = 1. / fps;
                let on_frame = |t: f64, up: bool| {
                    let k = (t - clip.from) * fps;
                    let k = if (k - k.round()).abs() < 1e-6 { k.round() } else if up { k.ceil() } else { k.floor() };
                    clip.from + k * frame
                };
                for edge in [0, 1] {
                    if tight_edge[edge] || dipped[edge] || fixed[edge] {
                        continue;
                    }
                    let s = clip.source(range[edge]);
                    let Some((x, y)) = p::breath_around(&sound.levels, &sound.room, &breath_words, s) else {
                        continue;
                    };
                    // Out edge (a kept piece ends): take moves it to the
                    // breath's start, keep past its end; the in edge the
                    // other way round.
                    let to_end = (edge == 0) == (mode == "keep");
                    let to = if to_end { on_frame(clip.composition(y), true) } else { on_frame(clip.composition(x), false) };
                    let next = if edge == 0 { [to, range[1]] } else { [range[0], to] };
                    let clean = gate.sounding(clip.source(to)).is_none();
                    if next[1] - next[0] >= frame - 1e-6 && clean && (to - range[edge]).abs() > 1e-6 {
                        let side = if edge == 0 { "start" } else { "end" };
                        snapped.push(json!({"range":[round(a), round(b)],"edge":side,"from":round(range[edge]),"to":round(to),
                            "breath":[round(x), round(y)],
                            "note":format!("{side} moved {:.2} s to {} the {:.2} s breath whole", (to - range[edge]).abs(), if mode == "take" { "take" } else { "keep" }, y - x)}));
                        range[edge] = to;
                        breathed[edge] = true;
                    }
                }
            }
            // The air asked is a minimum (w227: pauses trimmed to 0.06 / 0.10 s
            // came out "left 0.00" after quiet snaps and breath moves): an edge
            // closer to its kept word than that goes back out to it, unless
            // that is at speaking level (a word's own sound) or past the cut's
            // words. A dip edge between close words keeps its place.
            if hold.is_none() {
                let air = &note["air"];
                for (side, edge) in [("start", 0), ("end", 1)] {
                    let (Some(k), Some(min)) = (keep[edge].as_f64(), air[edge].as_f64()) else {
                        continue;
                    };
                    // A breath taken or kept whole is not split again for air.
                    if dipped[edge] || fixed[edge] || breathed[edge] || min <= 0. {
                        continue;
                    }
                    let target = if edge == 0 { k + min } else { k - min };
                    let short = if edge == 0 { range[edge] < target - 1e-3 } else { range[edge] > target + 1e-3 };
                    if !short {
                        continue;
                    }
                    let limit = named.and_then(|n| if edge == 0 { n.0 } else { n.1 });
                    let past_words = limit.is_some_and(|n| if edge == 0 { target > n } else { target < n });
                    let other = range[1 - edge];
                    let too_short = if edge == 0 { other - target } else { target - other } < 2. / fps;
                    if past_words || too_short || sound.levels.db_at_time(clip.source(target)) >= sound.room.sound_db {
                        continue;
                    }
                    // Air never puts an edge back into a breath a take removes.
                    if mode == Some("take") && p::breath_around(&sound.levels, &sound.room, &breath_words, clip.source(target)).is_some() {
                        continue;
                    }
                    snapped.push(json!({"range":[round(a), round(b)],"edge":side,"from":round(range[edge]),"to":round(target),
                        "note":format!("{side} moved {:.3} s to keep the {min:.2} s of air asked beside the kept word", (target - range[edge]).abs())}));
                    range[edge] = target;
                }
            }
            // Every applied edge is checked once more where it landed: inside
            // a sounding word that the range doesn't take whole, it is held.
            if hold.is_none() {
                // The words the range names count as taken (one kept past an
                // edge through sound under speaking level is `keptWords`).
                let (sa, sb) = (
                    named.and_then(|n| n.0).map_or(clip.source(range[0]), |n| clip.source(n).min(clip.source(range[0]))),
                    named.and_then(|n| n.1).map_or(clip.source(range[1]), |n| clip.source(n).max(clip.source(range[1]))),
                );
                for (side, edge) in [("start", 0), ("end", 1)] {
                    // A tight join's dip was measured against speaking level
                    // already; a pinned edge is the agent's call.
                    if tight_edge[edge] || pin[edge] {
                        continue;
                    }
                    let x = clip.source(range[edge]);
                    if let Some(w) = p::splits_word(&gate, x, (sa, sb)) {
                        let db = (sound.levels.db_at_time(x) * 10.).round() / 10.;
                        hold = Some(json!({"range":[round(a), round(b)],"edge":side,"at":round(range[edge]),
                            "sounding":format!("“{}”", w.text.trim()),"db":db,"quietBefore":null,"quietAfter":null,
                            "note":format!("The {side} edge would land at {:.3} s inside “{}” while it sounds ({db:.1} dBFS). Keep this range, or cut it exactly where you choose.", range[edge], w.text.trim())}));
                        break;
                    }
                }
            }
            // Held where the speaker said the next kept word twice with no
            // quiet or dip to cut in ("that that", "what I, what I"): a cut
            // from the first delivery's onset to the matching onset of the
            // second plays the word once, whole (`sameWord: false` holds).
            if let Some(h) = hold.as_mut()
                && note["sameWord"] != false
            {
                let span = (
                    named.and_then(|n| n.0).map_or(clip.source(a), |n| clip.source(n)),
                    named.and_then(|n| n.1).map_or(clip.source(b), |n| clip.source(n)),
                );
                match same_word_join(&gate, &clip, &words, span) {
                    Some(Ok((x, y, found))) => {
                        tight.clear();
                        snapped.clear();
                        let fade = 2. * p::JOIN_FADE;
                        tight.push(json!({"at":y,"crossfade":fade,"dipDb":null,"belowDb":null,"sameWord":found}));
                        out.same = Some(json!({"range":[round(a), round(b)],"to":[round(x), round(y)],"crossfade":fade,
                            "word":found["word"],"r":found["r"],"offset":found["offset"],
                            "note":format!("Joined on the same word: “{}” said twice with no quiet between; cut from the first delivery's onset to the matching onset of the second ({:.3} s later, r {}), so it plays once, whole, crossfaded {:.0} ms.",
                                found["word"].as_str().unwrap_or(""), found["offset"].as_f64().unwrap_or(0.), found["r"], fade * 1000.)}));
                        range = [x, y];
                        hold = None;
                    }
                    Some(Err(miss)) => h["sameWord"] = miss,
                    None => {}
                }
            }
            if hold.is_none() && range[1] - range[0] < 1. / fps - 1e-6 {
                // The edges met: nothing would be cut. Said, never dropped.
                hold = Some(json!({"range":[round(a), round(b)],"edge":"both","at":round(range[0]),
                    "sounding":null,"db":null,"quietBefore":null,"quietAfter":null,
                    "note":format!("The edges met at {:.3} s once placed on the sound, so nothing would be cut (the words are shorter than the quiet around them, or timed off their sound). Cut it exactly where you hear it, or keep it.", range[0])}));
            }
            // An edge among words said over another voice (w237: one frame
            // clipped "decisions." and the next let the other voice's "Lord"
            // in): a short fade across the join instead of one frame deciding.
            if hold.is_none() {
                for edge in [0, 1] {
                    let x = clip.source(range[edge]);
                    if !tight_edge[edge] && overlapped.iter().any(|&(s, e)| x > s - OVERLAP_NEAR && x < e + OVERLAP_NEAR) {
                        tight.push(json!({"at":range[edge],"crossfade":OVERLAP_FADE,"dipDb":null,"belowDb":null,"overlap":true}));
                        break;
                    }
                }
            }
            // A join in the recording's noise (w249: a street at speaking
            // level, a room-tone step): where the sound at an edge is noise
            // (no voice, over the room's quiet), the two sides overlap with
            // equal power instead of meeting hard, so the noise carries
            // across. Each side runs on into the cut only while that stays
            // noise, up to half of `BLEND`.
            if hold.is_none() && tight.is_empty() {
                let step = sound.levels.step;
                let cut_quiet = |s: f64| quiet.get(sound.levels.index(s.max(0.))).copied().unwrap_or(false);
                let noise = |s: f64| cut_quiet(s) && !sound.quiet.get(sound.levels.index(s.max(0.))).copied().unwrap_or(true);
                let (s0, s1) = (clip.source(range[0]), clip.source(range[1]));
                let room = |s: f64, dir: f64| {
                    let mut h = 0.;
                    while h < BLEND / 2. - 1e-9 && cut_quiet(s + dir * (h + step / 4.)) {
                        h = (h + step / 4.).min(BLEND / 2.);
                    }
                    h
                };
                let h = room(s0, 1.).min(room(s1, -1.)).min((s1 - s0) / 2.);
                if (noise(s0 + step / 4.) || noise(s1 - step / 4.)) && 2. * h >= BLEND_MIN - 1e-9 {
                    tight.push(json!({"at":range[1],"crossfade":(2. * h * 1000.).round() / 1000.,"dipDb":null,"belowDb":null,"blend":true}));
                }
            }
            out.range = range;
            out.hold = hold;
            out
        };
        // The note a kept range is recorded with: the asked one, or the
        // winning candidate's (its words, kind and reason), without the
        // candidate list.
        let bare = |n: &Value| {
            let mut n = n.clone();
            if let Some(o) = n.as_object_mut() {
                o.remove("alternatives");
                o.remove("dipJoin");
            }
            n
        };
        let (mut kept, mut snapped, mut held, mut tight, mut edges, mut same_word, mut notes, mut alternatives) =
            (vec![], vec![], vec![], vec![], vec![], vec![], vec![], vec![]);
        for (i, r) in args["ranges"].as_array().into_iter().flatten().enumerate() {
            let Some(r) = r.as_array() else { continue };
            let at = r.len().saturating_sub(2);
            let (Some(a), Some(b)) = (
                r.get(at).and_then(Value::as_f64),
                r.get(at + 1).and_then(Value::as_f64),
            ) else {
                continue;
            };
            let note = &args["notes"][i];
            // A restart's other ways to cut (w229), in order: each is placed
            // the same way; the first that places safely is cut, and every
            // one's verdict is reported (`alternatives`).
            let mut outcomes = vec![(note["alt"].clone(), place(a, b, note), bare(note), [a, b])];
            for alt in note["alternatives"].as_array().into_iter().flatten() {
                let (Some(x), Some(y)) = (alt["range"][0].as_f64(), alt["range"][1].as_f64()) else {
                    continue;
                };
                let mut n = bare(note);
                for (k, v) in alt.as_object().into_iter().flatten() {
                    if k != "range" {
                        n[k] = v.clone();
                    }
                }
                outcomes.push((alt["alt"].clone(), place(x, y, &n), bare(&n), [x, y]));
            }
            let win = outcomes.iter().position(|o| o.1.hold.is_none());
            let mut listed = None;
            if outcomes.len() > 1 {
                let mut tried = vec![];
                for (alt, o, _, r) in &outcomes {
                    // The asked range tries the same-word join itself when it is held.
                    let joined = o.same.is_some();
                    tried.push(json!({"alt": if joined { json!("a") } else { alt.clone() }, "range":[round(r[0]), round(r[1])],
                        "placed": o.hold.is_none().then(|| json!([o.range[0], o.range[1]])),
                        "why": o.hold.as_ref().map(|h| h["note"].clone()).unwrap_or(Value::Null),
                        "dip": o.hold.as_ref().map(|h| h["dip"].clone()).unwrap_or(Value::Null)}));
                    if let Some(miss) = o.hold.as_ref().map(|h| &h["sameWord"]).filter(|m| m.is_object()) {
                        tried.push(json!({"alt":"a","range":[round(r[0]), round(r[1])],"placed":null,"why":miss["note"],"sameWord":miss}));
                    }
                }
                listed = Some(Value::Array(tried.clone()));
                alternatives.push(json!({"range":[a, b],"won": win.map(|k| tried_alt(&outcomes[k])),"tried":tried}));
            }
            match win {
                Some(k) => {
                    let (_, o, n, _) = outcomes.swap_remove(k);
                    snapped.extend(o.snapped);
                    tight.extend(o.tight);
                    edges.extend(o.edges);
                    same_word.extend(o.same);
                    kept.push(json!([o.range[0], o.range[1]]));
                    notes.push(n);
                }
                None => {
                    let (_, o, _, _) = outcomes.swap_remove(0);
                    let mut h = o.hold.unwrap_or(Value::Null);
                    if let Some(list) = listed {
                        h["alternatives"] = list;
                    }
                    held.push(h);
                }
            }
        }
        Some(
            json!({"ranges": kept, "snapped": snapped, "held": held, "tight": tight, "edges": edges, "sameWord": same_word,
                "notes": notes, "alternatives": alternatives}),
        )
    }
}
/// The candidate a placement won as (the same-word join when the asked
/// range made one).
fn tried_alt(o: &(Value, Placement, Value, [f64; 2])) -> Value {
    if o.1.same.is_some() { json!("a") } else { o.0.clone() }
}
/// One range as the cut gate placed it.
struct Placement {
    range: [f64; 2],
    snapped: Vec<Value>,
    tight: Vec<Value>,
    edges: Vec<Value>,
    hold: Option<Value>,
    same: Option<Value>,
}
/// A range that removes the first of two deliveries of one word (or the
/// first saying of a phrase that starts on it) and keeps the second, joined
/// on that word: `span` is what the range names (source seconds). The
/// range [the first delivery's onset on a frame, the matching moment of the
/// second on a zero crossing] in composition seconds, with what was matched;
/// Err with the measurement when the deliveries don't match on their sound;
/// None when the range isn't such a cut or there is no sound to read.
fn same_word_join(
    gate: &pm_transcribe::perception::Clip,
    clip: &crate::dialogue::Linear,
    words: &[pm_transcribe::pipeline::Word],
    span: (f64, f64),
) -> Option<std::result::Result<(f64, f64, Value), Value>> {
    use pm_transcribe::perception as p;
    let read = gate.pcm?;
    let mut spoken: Vec<&pm_transcribe::pipeline::Word> = words.iter().filter(|w| p::spoken(w)).collect();
    spoken.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mid = |w: &pm_transcribe::pipeline::Word| (w.start + w.end) / 2.;
    let first = *spoken.iter().find(|w| mid(w) > span.0 - 0.02 && mid(w) < span.1 + 0.02)?;
    let second = *spoken.iter().find(|w| mid(w) > span.1 + 0.02 && mid(w) > mid(first))?;
    let key = |w: &pm_transcribe::pipeline::Word| p::uncontract(&p::token(&w.text)).to_owned();
    if key(first).is_empty() || key(first) != key(second) {
        return None;
    }
    let m = p::same_word(read, first, second)?;
    let found = json!({"word": second.text.trim(), "r": m.r, "offset": m.lag,
        "first": [round(first.start), round(first.end)], "second": [round(second.start), round(second.end)]});
    if !m.matched() {
        let mut miss = found;
        miss["note"] = json!(format!("“{}” is said twice, but the two deliveries don't match on their sound (r {} under {}), so no same-word join was made.",
            second.text.trim(), m.r, p::SAME_WORD_R));
        return Some(Err(miss));
    }
    // The first delivery's onset on the nearest frame (the piece before
    // ends on one): later would skip the start of both deliveries.
    let k = ((clip.composition(m.first) - clip.from) * gate.fps).round();
    let x = clip.from + k / gate.fps;
    // The matching moment of the second, never past its own onset: when the
    // frame put the start a little into the first delivery, those few ms
    // play twice rather than the start of the word being skipped (a soft
    // "th" went short and the join read clipped, w226 snaptik 244.9).
    let y_source = p::zero_crossing(read, (clip.source(x) + m.lag).min(m.second));
    let y = clip.composition(y_source);
    let ok = x >= gate.from - 1e-6
        && y <= gate.end + 1e-6
        && clip.source(x) < mid(first)
        && y_source < mid(second)
        && y - x >= 1. / gate.fps - 1e-6;
    if ok {
        return Some(Ok((x, y, found)));
    }
    let mut miss = found;
    miss["note"] = json!(format!("“{}” is said twice and the deliveries match (r {}), but the matched onsets don't fit a cut here (on the frame grid they would skip into the second delivery or reach past the clip).",
        second.text.trim(), m.r));
    Some(Err(miss))
}
/// A join the cut gate put at the lowest point between words said in one
/// breath, faded either side: reported as a crossfaded tight join with its
/// dip depth, and its edge in the run-together words is not a problem.
fn tight_join(join: &mut Value, layers: &[Value], out: &str, into: &str) {
    let layer = |id: &str| layers.iter().find(|l| l["id"] == id);
    let fade = |l: &Value, edge: &str| {
        let key = match (l["type"] == "audio", edge) {
            (true, "in") => "fadeIn",
            (true, _) => "fadeOut",
            (false, "in") => "audioFadeIn",
            (false, _) => "audioFadeOut",
        };
        let v = &l["d"][key];
        v.as_f64().or_else(|| v["v"].as_f64()).filter(|f| *f > 0.)
    };
    let (Some(a), Some(b)) = (layer(out), layer(into)) else {
        return;
    };
    let (Some(fade_out), Some(fade_in)) = (fade(a, "out"), fade(b, "in")) else {
        return;
    };
    let record = |l: &Value, edge: &str| {
        l["cuts"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .find(|r| r["edge"] == edge && r["tight"].is_object())
            .map(|r| r["tight"].clone())
    };
    let measured = record(b, "in").or_else(|| record(a, "out"));
    let crossfade = fade_out + fade_in;
    if let Some(same) = measured.as_ref().map(|m| &m["sameWord"]).filter(|s| s.is_object()) {
        join["tight"] = json!({
            "crossfade": (crossfade * 1000.).round() / 1000.,
            "sameWord": same,
            "note": format!("Joined on the same word “{}”: cut from the first delivery's onset to the matching onset of the second (r {}), crossfaded {:.0} ms.",
                same["word"].as_str().unwrap_or(""), same["r"], crossfade * 1000.),
        });
        join["sameWord"] = same.clone();
        if let Some(problems) = join["problems"].as_array_mut() {
            problems.retain(|p| {
                let p = p.as_str().unwrap_or("");
                !p.contains("edge cuts into") && p != "sound stops abruptly at the cut"
            });
        }
        return;
    }
    // A fade across a join among words said over another voice: no dip,
    // so the edge's problems stand.
    if let Some(m) = measured.as_ref().filter(|m| m["overlap"] == true) {
        let run_in = m["runIn"] == true;
        join["tight"] = json!({
            "crossfade": (crossfade * 1000.).round() / 1000.,
            "overlap": true,
            "note": if run_in {
                format!("Faded {:.0} ms across the join: a filler cut where it runs into a word kept, with no quiet between them.", crossfade * 1000.)
            } else {
                format!("Faded {:.0} ms across the join: its edge sits among words said over another voice.", crossfade * 1000.)
            },
        });
        if run_in {
            join["tight"]["runIn"] = json!(true);
            // A filler cut where it runs into a kept word ends in sound by
            // design, faded: no dead stop (w261: settle put back run-in cuts
            // both ears heard clean, for an abrupt stop the fade is not).
            // The ears judge it; a cut into the kept word stays clipped.
            if let Some(problems) = join["problems"].as_array_mut() {
                problems.retain(|p| p.as_str() != Some("sound stops abruptly at the cut"));
            }
        }
        return;
    }
    join["tight"] = json!({
        "crossfade": (crossfade * 1000.).round() / 1000.,
        "dipDb": measured.as_ref().map(|m| m["dipDb"].clone()),
        "belowDb": measured.as_ref().map(|m| m["belowDb"].clone()),
        "note": format!("Cut at the lowest point between words said in one breath{}, crossfaded {:.0} ms.",
            measured.as_ref().and_then(|m| m["belowDb"].as_f64()).map(|d| format!(", {d:.1} dB under the speech either side")).unwrap_or_default(),
            crossfade * 1000.),
    });
    if let Some(problems) = join["problems"].as_array_mut() {
        problems.retain(|p| {
            let p = p.as_str().unwrap_or("");
            !p.contains("edge cuts into") && p != "sound stops abruptly at the cut"
        });
    }
}
impl pm_mcp::services::Speech for AgentSpeech {
    fn transcribe(&self, frozen: &FrozenProject, args: &Value) -> Result<Value> {
        self.transcribe_for_run(frozen, args, &Stop::default())
    }
    fn transcribe_for_run(&self, frozen: &FrozenProject, args: &Value, stopped: &Stop) -> Result<Value> {
        match args["perceive"].as_str() {
            Some("dialogue") => return self.dialogue(frozen, args),
            Some("joins") => return self.joins(frozen, args),
            Some("locate") => return self.locate(frozen, args),
            Some(other) => {
                return Err(Error::invalid(format!(
                    "perceive is dialogue, joins or locate, not {other}."
                )));
            }
            None => {}
        }
        let window = source_window(args)?;
        if !Self::ready(false, frozen) {
            return Err(model_required("transcribe speech"));
        }
        let published = self.published(frozen)?;
        let (_, comp) = captions_generate::open_comp(&published)
            .ok_or_else(|| Error::invalid("Open a composition first."))?;
        let layer = args["layerId"].as_str().filter(|s| !s.is_empty());
        let (asset, clip, name) = match layer {
            Some(id) => {
                let target = captions_generate::targets(&comp, &[id.into()])
                    .pop()
                    .ok_or_else(|| {
                        Error::invalid(
                            "Choose an audio or video layer with media from get_project_state.",
                        )
                    })?;
                if args["assetId"].as_str().is_some_and(|a| a != target.asset) {
                    return Err(Error::invalid(
                        "The selected layer plays a different asset. Pass one or the other.",
                    ));
                }
                let clip = captions_generate::clip_timing(&published, &target)
                    .map_err(|e| failed(e, "transcribe speech"))?;
                (target.asset.clone(), Some(clip), target.name)
            }
            None => {
                let asset = args["assetId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::invalid("Supply assetId or layerId."))?;
                let name = published
                    .snapshot
                    .root()
                    .and_then(|r| r.get("assets")?.get(asset)?.get("name"))
                    .and_then(crate::node_string)
                    .unwrap_or(asset)
                    .to_owned();
                (asset.to_owned(), None, name)
            }
        };
        // The media the caller froze is the media read: one relinked since
        // (a watch that began before it) would read other footage.
        let record = published.snapshot.root().and_then(|r| r.get("assets")?.get(&asset));
        let field = |key: &str| record.and_then(|n| n.get(key)).and_then(crate::node_string).map(str::to_owned);
        if field("fingerprint").or_else(|| field("sourcePath"))
            != pm_mcp::watch::media_identity(&frozen.project["assets"][asset.as_str()])
        {
            return Err(Error::conflict(
                "This media was relinked or removed after the project was read. Read it again before transcribing.",
            ));
        }
        let path = crate::media::sources(&published, &self.profile).unwrap_or_default()
            .remove(&asset)
            .ok_or_else(|| Error::invalid("This media's original is offline. Relink it first."))?;
        let (start, end) = match &clip {
            Some(clip) => {
                let [a, b] = clip.visible_source_range();
                (Some(a).filter(|a| *a > 0.), Some(b).filter(|b| *b > a))
            }
            None => window,
        };
        let language = args["language"].as_str().map(str::to_owned);
        // Word times run on a model that times each word when one is
        // installed, whatever model is active.
        let word_timed = args["format"] == "words" && Self::ready(true, frozen);
        let (key, job) = self.job(&frozen.project_id, &path, start, end, language, word_timed, stopped)?;
        let header = json!({"asset":{"id":asset,"name":name},"layer":layer});
        match job.wait_unless(wait_limit(args, TRANSCRIBE_WAIT), stopped) {
            None => Ok(
                json!({"status":"transcribing","asset":{"id":asset},"progress":job.progress(),
                "note":"Transcription is still running in Powermove. Call transcribe_media again with the same arguments to get the transcript; it keeps going in the meantime."}),
            ),
            Some(Ok(transcript)) => {
                if args["output"] == true {
                    return write(&transcript, clip.as_ref(), args, header);
                }
                Ok(page(&transcript, clip.as_ref(), args, header))
            }
            Some(Err(failure)) => {
                self.transcripts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|h| h.key != key);
                Err(failed(failure, "transcribe speech"))
            }
        }
    }
    fn words(
        &self,
        frozen: &FrozenProject,
        composition: Option<&str>,
        layer: &str,
    ) -> Option<Vec<(f64, f64)>> {
        let published = self.published(frozen).ok()?;
        let (id, comp) = captions_generate::composition(&published, composition)?;
        let mut target = captions_generate::targets(&comp, &[layer.into()]).pop()?;
        target.comp = Some(id);
        let clip = captions_generate::clip_timing(&published, &target).ok()?;
        let path = crate::media::sources(&published, &self.profile).unwrap_or_default().remove(&target.asset)?;
        let [a, b] = clip.visible_source_range();
        let heard: Vec<_> = self
            .transcripts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .filter(|h| {
                h.path == path
                    && h.start.unwrap_or(0.) <= a + 1e-3
                    && h.end.is_none_or(|end| end >= b - 1e-3)
            })
            .map(|h| h.job.clone())
            .collect();
        let transcript = heard
            .into_iter()
            .filter_map(|job| job.wait(Duration::ZERO)?.ok())
            .find(|t| t.timing == "word")?;
        Some(
            transcript
                .segments
                .iter()
                .flat_map(|s| &s.words)
                .filter_map(|w| to_composition(&clip, w.start, w.end))
                .collect(),
        )
    }
    fn gate_cut(&self, frozen: &FrozenProject, args: &Value) -> Option<Value> {
        self.gate(frozen, args)
    }
    fn captions(&self, frozen: &FrozenProject, args: &Value, owner: u32) -> Result<Value> {
        let wait = |id: &str, job: &Arc<CaptionJob>, started: &Value| -> Result<Value> {
            match job.wait(wait_limit(args, CAPTIONS_WAIT)) {
                None => Ok(
                    json!({"jobId":id,"status":"running","progress":job.progress(),
                    "message":"Still transcribing. Call generate_captions with this jobId to keep waiting; do not start another generation."}),
                ),
                Some(answer) => {
                    self.captions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(id);
                    match answer.map_err(|e| failed(e, "time each word"))? {
                        Outcome::Empty => {
                            Err(Error::invalid("No speech was found in the selected clips."))
                        }
                        Outcome::Captions {
                            cues,
                            count,
                            language,
                            name,
                        } => {
                            let mut command = json!({"type":"add_captions","id":pm_kernel::new_id("L"),
                                "name":name,"from":0,"cues":cues});
                            if let Some(language) = &language {
                                command["language"] = json!(language);
                            }
                            if let Some(style) = started["style"].as_str() {
                                command["style"] = json!({"preset":style});
                            } else if started["style"].is_object() {
                                command["style"] = started["style"].clone();
                            }
                            let mut done = json!({"status":"done","command":command,"cues":count,"language":language});
                            for key in ["label", "compositionId"] {
                                if let Some(value) = started.get(key) {
                                    done[key] = value.clone();
                                }
                            }
                            Ok(done)
                        }
                    }
                }
            }
        };
        if let Some(id) = args["jobId"].as_str().filter(|s| !s.is_empty()) {
            let (job, started) = self
                .captions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .filter(|(j, _)| j.owner == owner)
                .cloned()
                .ok_or_else(|| {
                    Error::invalid(format!(
                        "Unknown caption job {id}. Start one with generate_captions {{ layerIds }}."
                    ))
                })?;
            return wait(id, &job, &started);
        }
        if let Some((id, _)) = self
            .captions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(_, (j, _))| j.owner == owner)
        {
            return Err(Error::invalid(format!(
                "Captions are already being generated (jobId {id}). Call generate_captions with {{ \"jobId\": \"{id}\" }} to keep waiting."
            )));
        }
        // Reels read 1–4 words at a time: the pop style shows three unless
        // asked otherwise.
        // The preset, given by name or as a style object's `preset`.
        let preset = args["style"]
            .as_str()
            .or_else(|| args["style"]["preset"].as_str());
        let max_words = match args["maxWords"].as_u64() {
            Some(n) => n as usize,
            None if preset == Some("pop") => 3,
            None => 0,
        };
        let wording = captions_generate::Wording {
            max_words,
            replace: args["replace"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(heard, said)| Some((heard.clone(), said.as_str()?.to_owned())))
                .collect(),
        };
        // fromEdit: the words the edit plays, from each piece's dialogue
        // read; nothing to transcribe or remap after cuts.
        if args["fromEdit"] == true {
            let published = self.published(frozen)?;
            let (id, comp) = captions_generate::composition(&published, args["compositionId"].as_str())
                .ok_or_else(|| Error::invalid("Choose a composition from get_project_state."))?;
            return match captions_generate::from_edit(&published, &comp, &id, &self.profile, &wording)
                .map_err(|e| failed(e, "caption the edit"))?
            {
                Outcome::Empty => Err(Error::invalid("No words play in this composition.")),
                Outcome::Captions { cues, count, name, .. } => {
                    let mut command = json!({"type":"add_captions","id":pm_kernel::new_id("L"),"name":name,"from":0,"cues":cues});
                    if let Some(style) = args["style"].as_str() {
                        command["style"] = json!({"preset":style});
                    }
                    let mut done = json!({"status":"done","command":command,"cues":count,"language":null,"fromEdit":true});
                    for key in ["label", "compositionId"] {
                        if let Some(value) = args.get(key).filter(|v| !v.is_null()) {
                            done[key] = value.clone();
                        }
                    }
                    Ok(done)
                }
            };
        }
        let ids: Vec<String> = args["layerIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let published = self.published(frozen)?;
        let (id, comp) = captions_generate::composition(&published, args["compositionId"].as_str())
            .ok_or_else(|| Error::invalid("Choose a composition from get_project_state."))?;
        let mut targets = captions_generate::targets(&comp, &ids);
        for target in &mut targets {
            target.comp = Some(id.clone());
        }
        if ids.is_empty() || targets.len() != ids.len() {
            return Err(Error::invalid(
                "generate_captions needs audio or video layer IDs with media, from get_project_state.",
            ));
        }
        if !Self::ready(true, frozen) {
            return Err(model_required("time each word"));
        }
        let profile = self.profile.clone();
        let mut started = json!({});
        for key in ["style", "label", "compositionId"] {
            if let Some(value) = args.get(key).filter(|v| !v.is_null()) {
                started[key] = value.clone();
            }
        }
        let job = Job::start(owner, move |job| {
            let progress = job.clone();
            captions_generate::generate(
                &published,
                &targets,
                &profile,
                &job.cancel,
                Arc::new(move |p| progress.report(p)),
                &wording,
            )
        });
        let id = pm_kernel::new_id("captions");
        self.captions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), (job.clone(), started.clone()));
        wait(&id, &job, &started)
    }
}

#[cfg(test)]
mod tests {
    /// A caption job that outlasts its first call is finished by a call with
    /// only `{jobId}`, as the tool says to make it, and still gets the style,
    /// label and composition its first call asked for (w188: `boxed` came
    /// back `classic`).
    #[test]
    fn a_caption_job_finished_by_its_job_id_keeps_what_it_was_asked_for() {
        use pm_mcp::services::Speech;
        let actor = pm_kernel::KernelActor::spawn(Default::default());
        let speech = AgentSpeech::new(actor.handle(), std::path::PathBuf::new());
        let job = Job::start(7, |_| {
            Ok(captions_generate::Outcome::Captions {
                cues: json!([{"start":0.5,"end":1.5,"text":"Hello there."}]),
                count: 1,
                language: Some("en".into()),
                name: "talk.mp4 Captions".into(),
            })
        });
        let started = json!({"style":"boxed","label":"Captions","compositionId":"cutdown"});
        speech
            .captions
            .lock()
            .unwrap()
            .insert("captions1".into(), (job, started));
        let frozen = FrozenProject {
            project_id: "p".into(),
            document_id: 0,
            revision: 0,
            project: std::sync::Arc::new(json!({})),
        };
        let done = speech
            .captions(&frozen, &json!({"jobId":"captions1"}), 7)
            .unwrap();
        assert_eq!(done["status"], "done");
        assert_eq!(done["command"]["style"], json!({"preset":"boxed"}));
        assert_eq!(done["label"], "Captions");
        assert_eq!(done["compositionId"], "cutdown");
        actor.shutdown();
    }
    #[test]
    fn a_scripts_call_waits_at_most_what_the_session_gives_it() {
        let most = Duration::from_secs(80);
        assert_eq!(super::wait_limit(&json!({}), most), most);
        assert_eq!(
            super::wait_limit(&json!({"_waitMs": 1500}), most),
            Duration::from_millis(1500)
        );
        assert_eq!(super::wait_limit(&json!({"_waitMs": 900_000}), most), most);
    }

    use super::*;
    use pm_transcribe::pipeline::{Segment, Word};

    /// At most two agent transcriptions run at once; the rest wait their
    /// turn, and one cancelled while it waits never runs.
    /// The tests that take the app's transcription turns run one at a time.
    fn turn_test() -> std::sync::MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        ONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn agent_transcriptions_take_turns() {
        let _one = turn_test();
        let peak = Arc::new((Mutex::new((0usize, 0usize)), Condvar::new()));
        let workers: Vec<_> = (0..6)
            .map(|_| {
                let peak = peak.clone();
                std::thread::spawn(move || {
                    let _turn = Turn::take(&AtomicBool::new(false)).unwrap();
                    {
                        let mut at = peak.0.lock().unwrap();
                        at.0 += 1;
                        at.1 = at.1.max(at.0);
                    }
                    std::thread::sleep(Duration::from_millis(60));
                    peak.0.lock().unwrap().0 -= 1;
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
        assert_eq!(peak.0.lock().unwrap().1, RUNNING_MAX);
        let held: Vec<_> = (0..RUNNING_MAX).map(|_| Turn::take(&AtomicBool::new(false)).unwrap()).collect();
        let cancel = Arc::new(AtomicBool::new(false));
        let waiting = {
            let cancel = cancel.clone();
            std::thread::spawn(move || Turn::take(&cancel).is_some())
        };
        std::thread::sleep(Duration::from_millis(100));
        cancel.store(true, Ordering::Release);
        assert!(!waiting.join().unwrap(), "cancelled while it waited");
        drop(held);
    }

    /// A running job is never dropped from the jobs an identical call
    /// joins: past eight, finished ones go first.
    #[test]
    fn running_jobs_stay_shared() {
        let gate = Arc::new(AtomicBool::new(false));
        let heard = |n: usize, running: bool| {
            let gate = gate.clone();
            let job: Arc<TranscriptJob> = Job::start(0, move |_| {
                while running && !gate.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(Failure::Cancelled)
            });
            if !running {
                job.wait(Duration::from_secs(5)).unwrap().unwrap_err();
            }
            Heard { key: format!("{n}"), path: PathBuf::new(), start: None, end: None, job }
        };
        let mut jobs: Vec<Heard> = (0..9).map(|n| heard(n, true)).collect();
        evict(&mut jobs);
        assert_eq!(jobs.len(), 9, "all nine run: none is dropped");
        jobs.push(heard(9, false));
        jobs.push(heard(10, true));
        evict(&mut jobs);
        let kept: Vec<&str> = jobs.iter().map(|h| h.key.as_str()).collect();
        assert_eq!(kept, ["0", "1", "2", "3", "4", "5", "6", "7", "8", "10"], "the finished one went");
        gate.store(true, Ordering::Release);
        for h in &jobs {
            h.job.wait(Duration::from_secs(5)).unwrap().unwrap_err();
        }
        evict(&mut jobs);
        assert_eq!(jobs.len(), KEPT_JOBS);
        assert_eq!(jobs[0].key, "2", "then the oldest finished");
    }

    /// At most eight agent transcriptions wait or run at once: with eight
    /// unfinished, another isn't started until one of them finishes.
    #[test]
    fn at_most_eight_transcriptions_wait_or_run() {
        let gates: Vec<Arc<AtomicBool>> = (0..KEPT_JOBS).map(|_| Arc::default()).collect();
        let heard = |n: usize| {
            let gate = gates[n].clone();
            let job: Arc<TranscriptJob> = Job::start(0, move |_| {
                while !gate.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(Failure::Cancelled)
            });
            Heard { key: format!("{n}"), path: PathBuf::new(), start: None, end: None, job }
        };
        let mut jobs: Vec<Heard> = (0..KEPT_JOBS - 1).map(heard).collect();
        assert!(room_for_another(&jobs));
        jobs.push(heard(KEPT_JOBS - 1));
        assert!(!room_for_another(&jobs), "eight unfinished: no room");
        gates[0].store(true, Ordering::Release);
        jobs[0].job.wait(Duration::from_secs(5)).unwrap().unwrap_err();
        assert!(room_for_another(&jobs), "one finished: room for one more");
        for gate in &gates {
            gate.store(true, Ordering::Release);
        }
    }
    /// The no-model answer, as every harness relays it (bare, or after an
    /// `Error: ` prefix), is what the panel turns into its Settings button.
    #[test]
    fn no_model_reads_as_needs_model_in_the_panel() {
        use pm_panel_agentpanel::activity::media_outcome;
        let error = model_required("time each word");
        assert_eq!(error.code, MODEL_MISSING);
        let answer: Value = serde_json::from_str(&error.message).unwrap();
        assert!(
            answer["message"]
                .as_str()
                .unwrap()
                .contains("Open Transcription Settings")
        );
        for tool in ["transcribe_media", "mcp__powermove__generate_captions"] {
            for text in [error.message.clone(), format!("Error: {}", error.message)] {
                assert_eq!(
                    media_outcome(tool, &json!(text)),
                    Some(json!({"state":"needs-model"})),
                    "{tool}: {text}"
                );
            }
        }
    }
    fn transcript() -> Transcript {
        let w = |t: &str, s: f64, e: f64| Word {
            text: t.into(),
            start: s,
            end: e,
            confidence: None,
        };
        Transcript {
            model_id: "m".into(),
            language: Some("en".into()),
            duration: 10.,
            segments: vec![
                Segment {
                    text: "Hello there.".into(),
                    start: 4.,
                    end: 5.,
                    words: vec![w("Hello", 4., 4.4), w("there.", 4.5, 5.)],
                },
                Segment {
                    text: "Later".into(),
                    start: 9.,
                    end: 9.5,
                    words: vec![w("Later", 9., 9.5)],
                },
            ],
            timing: "word".into(),
            ear: None,
        }
    }
    #[test]
    fn pages_read_in_source_or_composition_time() {
        let t = transcript();
        let text = page(&t, None, &json!({}), json!({}));
        assert_eq!(text["timeBase"], "source");
        assert_eq!(
            text["text"],
            "[0:04.00–0:05.00] Hello there.\n[0:09.00–0:09.50] Later"
        );
        // A clip from 2 s showing source 3–6 s: the second segment isn't shown.
        let clip = ClipTiming::linear(2., 3., 3., 1.);
        let words = page(&t, Some(&clip), &json!({"format":"words"}), json!({}));
        assert_eq!(words["timeBase"], "composition");
        assert_eq!(words["segmentCount"], 1);
        assert_eq!(words["segments"][0]["start"], 3.);
        assert_eq!(words["segments"][0]["words"][1], json!(["there.", 3.5, 4.]));
        let rest = page(&t, None, &json!({"cursor":1}), json!({}));
        assert_eq!(rest["text"], "[0:09.00–0:09.50] Later");
    }
    /// query keeps the matching segments and `context` around each, with
    /// "…" where kept runs are apart; the default page is unchanged.
    #[test]
    fn a_query_returns_only_matching_segments() {
        let mut t = transcript();
        t.segments.push(Segment {
            text: "And finally.".into(),
            start: 12.,
            end: 13.,
            words: vec![],
        });
        let only = page(&t, None, &json!({"query":"LATER","context":0}), json!({}));
        assert_eq!(only["matchCount"], 1);
        assert_eq!(only["segmentCount"], 3);
        assert_eq!(only["text"], "[0:09.00–0:09.50] Later");
        let around = page(&t, None, &json!({"query":"hello","context":1}), json!({}));
        assert_eq!(
            around["text"],
            "[0:04.00–0:05.00] Hello there.\n[0:09.00–0:09.50] Later"
        );
        let apart = page(&t, None, &json!({"query":".","context":0}), json!({}));
        assert_eq!(apart["matchCount"], 2, "{apart}");
        assert_eq!(
            apart["text"],
            "[0:04.00–0:05.00] Hello there.\n…\n[0:12.00–0:13.00] And finally."
        );
        let none = page(&t, None, &json!({"query":"zebra"}), json!({}));
        assert_eq!(
            (&none["matchCount"], &none["text"]),
            (&json!(0), &json!(""))
        );
        assert_eq!(none["note"], "No segment contains the query.");
    }

    /// output:true writes every segment with its word times to the
    /// session's workspace and answers with the path and counts only.
    #[test]
    fn output_writes_the_transcript_to_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let args = json!({"output":true,"_outputDir":dir.path()});
        let out = write(
            &transcript(),
            None,
            &args,
            json!({"asset":{"id":"a1"},"layer":null}),
        )
        .unwrap();
        assert_eq!(
            (&out["segmentCount"], &out["wordCount"]),
            (&json!(2), &json!(3))
        );
        assert!(out.get("text").is_none() && out.get("segments").is_none());
        let file: Value =
            serde_json::from_slice(&std::fs::read(out["path"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(file["segments"][0]["words"][1], json!(["there.", 4.5, 5.]));
        assert!(write(&transcript(), None, &json!({"output":true}), json!({})).is_err());
    }

    /// A reversed or impossible source window is refused before any work
    /// (w177 review 11).
    #[test]
    fn a_reversed_window_is_refused() {
        assert!(source_window(&json!({"start":5,"end":1})).is_err());
        assert!(source_window(&json!({"start":-1})).is_err());
        assert_eq!(
            source_window(&json!({"start":1,"end":5})).unwrap(),
            (Some(1.), Some(5.))
        );
    }

    /// output never writes through a link planted at its file name, never
    /// replaces an earlier transcript, and stays in the workspace (w177
    /// review 4).
    #[test]
    fn output_creates_new_files_and_never_follows_links() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        let workspace = dir.path().join("artifacts");
        std::fs::create_dir_all(&workspace).unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("transcript-a1.json")).unwrap();
        let args = json!({"output":true,"_outputDir":workspace});
        let header = json!({"asset":{"id":"a1"},"layer":null});
        let first = write(&transcript(), None, &args, header.clone()).unwrap();
        let second = write(&transcript(), None, &args, header).unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        let (first, second) = (
            first["path"].as_str().unwrap(),
            second["path"].as_str().unwrap(),
        );
        assert_ne!(first, second);
        for path in [first, second] {
            let path = std::path::Path::new(path);
            assert_eq!(path.parent().unwrap(), workspace);
            assert!(
                !std::fs::symlink_metadata(path)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
    }

    #[test]
    fn a_job_answers_waiters_once_done() {
        let job = Job::start(7, |job| {
            job.report(0.5);
            std::thread::sleep(Duration::from_millis(50));
            Ok(3)
        });
        assert_eq!(job.wait(Duration::from_secs(5)).unwrap().unwrap(), 3);
        assert_eq!(job.owner, 7);
        let slow: Arc<Job<u8>> = Job::start(0, |_| {
            std::thread::sleep(Duration::from_millis(300));
            Err(Failure::Cancelled)
        });
        assert!(slow.wait(Duration::from_millis(10)).is_none());
        assert!(matches!(
            slow.wait(Duration::from_secs(5)),
            Some(Err(Failure::Cancelled))
        ));
    }

    /// A transcription waiting its turn behind two running ones is dropped
    /// once every run that asked for it has stopped. An ordinary timeout of
    /// its call keeps it waiting, and a call that can't be stopped keeps it
    /// for good: it runs when a turn frees.
    #[test]
    fn a_queued_job_goes_when_the_last_run_that_asked_for_it_stops() {
        let _one = turn_test();
        let held: Vec<_> = (0..RUNNING_MAX).map(|_| Turn::take(&AtomicBool::new(false)).unwrap()).collect();
        let ran = Arc::new(AtomicU64::new(0));
        let queued = |n: u64| -> Arc<Job<u64>> {
            let ran = ran.clone();
            Job::start(0, move |job| {
                let Some(_turn) = Turn::take_unless(|| job.gone()) else {
                    return Err(Failure::Cancelled);
                };
                ran.fetch_add(n, Ordering::AcqRel);
                Ok(n)
            })
        };
        let run = |stopped: &Arc<AtomicBool>| {
            let stopped = stopped.clone();
            Stop::new(move || stopped.load(Ordering::Acquire))
        };
        let (a, b) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let job = queued(1);
        job.ask(&run(&a));
        job.ask(&run(&b));
        assert!(job.wait(Duration::from_millis(400)).is_none(), "a timeout keeps it waiting");
        a.store(true, Ordering::Release);
        assert!(job.wait(Duration::from_millis(600)).is_none(), "another run still wants it");
        b.store(true, Ordering::Release);
        assert!(matches!(job.wait(Duration::from_secs(3)), Some(Err(Failure::Cancelled))));
        let kept = queued(2);
        kept.ask(&Stop::default());
        kept.ask(&run(&a));
        assert!(kept.wait(Duration::from_millis(600)).is_none(), "a call that can't be stopped keeps it");
        drop(held);
        assert!(matches!(kept.wait(Duration::from_secs(3)), Some(Ok(2))));
        assert_eq!(ran.load(Ordering::Acquire), 2, "only the kept one ran");
    }

    /// A call waiting for a job ends as soon as its run stops, not when its
    /// wait runs out; the job goes on.
    #[test]
    fn a_wait_ends_when_its_run_stops() {
        let gate = Arc::new(AtomicBool::new(false));
        let open = gate.clone();
        let job: Arc<Job<u8>> = Job::start(0, move |_| {
            while !open.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(1)
        });
        let stopped = Arc::new(AtomicBool::new(true));
        let flag = stopped.clone();
        let started = Instant::now();
        assert!(job.wait_unless(Duration::from_secs(20), &Stop::new(move || flag.load(Ordering::Acquire))).is_none());
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        gate.store(true, Ordering::Release);
        assert!(matches!(job.wait(Duration::from_secs(5)), Some(Ok(1))));
    }

    /// A job whose work panics answers with a failure instead of staying
    /// pending, so a kept job is never waited for forever.
    #[test]
    fn a_job_that_panics_answers_with_a_failure() {
        let job: Arc<Job<u8>> = Job::start(0, |_| panic!("the model crashed"));
        assert!(matches!(job.wait(Duration::from_secs(5)), Some(Err(Failure::Failed(_)))));
    }
}
