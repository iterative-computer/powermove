//! The agent's speech tools (today's `transcribe_media` and `generate_captions`
//! bodies): transcription jobs on this Mac that outlive one tool call. A call
//! waits a while for its job, then answers with progress; calling again with
//! the same arguments (or the caption job's id) keeps waiting. Transcripts
//! are kept for paging; caption results become one `add_captions` command
//! that the session applies inside the run's own transaction.
use crate::{
    captions_generate::{self, Outcome},
    transcription::{self, Failure, MODEL_MISSING, Transcript},
};
use pm_captions::generate::ClipTiming;
use pm_kernel::{KernelHandle, Published};
use pm_mcp::{Error, Result, services::FrozenProject};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

const TRANSCRIBE_WAIT: Duration = Duration::from_secs(80);
const CAPTIONS_WAIT: Duration = Duration::from_secs(60);
const PAGE_CHARS: usize = 12_000;

/// One background job and its eventual answer.
struct Job<T> {
    cancel: Arc<AtomicBool>,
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
            progress: AtomicU64::new(0f64.to_bits()),
            answer: Mutex::new(None),
            ready: Condvar::new(),
            owner,
        });
        let running = job.clone();
        std::thread::Builder::new()
            .name("pm-agent-speech".into())
            .spawn(move || {
                let answer = work(&running);
                *running.answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
                running.ready.notify_all();
            })
            .expect("speech job thread");
        job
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
}
fn model_required(what: &str) -> Error {
    Error {
        code: MODEL_MISSING.into(),
        message: format!(
            "No speech model that can {what} is downloaded yet. Tell the user to download one in Settings › Transcription, and call again once the download finishes. Do not retry before then."
        ),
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

/// The level of what the clip of `asset` plays, by source second.
fn voice_envelope(
    published: &Published,
    asset: &str,
    path: &std::path::Path,
) -> Option<(Vec<f64>, f64)> {
    let record = published.snapshot.root()?.get("assets")?.get(asset);
    let streams = pm_audio::graph::selected_streams(record);
    let (envelope, rate) = pm_audio::waveform::clip_envelope(
        path,
        &streams,
        pm_audio::graph::clip_timing(record),
        100.,
    )
    .ok()?;
    Some((envelope.into_iter().map(f64::from).collect(), rate))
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
/// Words people say while thinking, as transcripts write them.
const FILLERS: &[&str] = &[
    "um", "umm", "uh", "uhh", "uhm", "er", "erm", "ah", "ahh", "eh", "hmm", "hm", "mm", "mmm",
];
/// A transcript word without case or punctuation.
fn bare(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
/// The filler words of `transcript`, in source seconds.
pub fn filler_words(transcript: &Transcript) -> Vec<(String, f64, f64)> {
    transcript
        .segments
        .iter()
        .flat_map(|s| &s.words)
        .filter(|w| FILLERS.contains(&bare(&w.text).as_str()))
        .map(|w| (w.text.trim().to_owned(), w.start, w.end))
        .collect()
}
/// Spans of `range` (source seconds) where the voice is up but no word of
/// the transcript falls: hesitations a model leaves out of its text. Voice
/// is any level within 30 dB of the span's peak, with breaks under 120 ms
/// bridged; each span runs 0.2–2.5 s after taking out the words, padded
/// by 80 ms each side. `envelope[i]` is the level at source second
/// `i / rate`.
pub fn unworded_voice(
    envelope: &[f64],
    rate: f64,
    words: &[(f64, f64)],
    range: (f64, f64),
) -> Vec<(f64, f64)> {
    let at = |t: f64| ((t * rate).max(0.) as usize).min(envelope.len());
    let (first, last) = (at(range.0), at(range.1));
    if last <= first {
        return vec![];
    }
    let span = &envelope[first..last];
    let peak = span.iter().copied().fold(0., f64::max);
    if peak <= 0. {
        return vec![];
    }
    let floor = (peak * 10f64.powf(-30. / 20.)).max(10f64.powf(-60. / 20.));
    let mut voiced: Vec<(f64, f64)> = vec![];
    for (i, level) in span.iter().enumerate() {
        if *level < floor {
            continue;
        }
        let t = (first + i) as f64 / rate;
        match voiced.last_mut() {
            Some(last) if t - last.1 < 0.12 => last.1 = t + 1. / rate,
            _ => voiced.push((t, t + 1. / rate)),
        }
    }
    let mut out = vec![];
    for (a, b) in voiced {
        let mut pieces = vec![(a, b)];
        for &(w0, w1) in words {
            let (w0, w1) = (w0 - 0.08, w1 + 0.08);
            pieces = pieces
                .into_iter()
                .flat_map(|(x, y)| [(x, y.min(w0)), (x.max(w1), y)])
                .filter(|(x, y)| y > x)
                .collect();
        }
        out.extend(
            pieces
                .into_iter()
                .filter(|(x, y)| (0.2..=2.5).contains(&(y - x))),
        );
    }
    out
}
pub struct AgentSpeech {
    kernel: KernelHandle,
    profile: PathBuf,
    /// By file, span, language and timing: identical calls share one job,
    /// and a finished transcript answers the next page and keeps cuts off
    /// its words.
    transcripts: Mutex<Vec<Heard>>,
    captions: Mutex<HashMap<String, Arc<CaptionJob>>>,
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
    fn ready(words: bool) -> bool {
        transcription::store()
            .and_then(|s| s.model_for(words))
            .is_some()
    }
}
impl pm_mcp::services::Speech for AgentSpeech {
    fn transcribe(&self, frozen: &FrozenProject, args: &Value) -> Result<Value> {
        let window = source_window(args)?;
        if !Self::ready(false) {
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
        let path = captions_generate::originals(&published, &self.profile)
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
        // Cut work (fillers, word times) runs on a model that times each word
        // when one is installed, whatever model is active.
        let fillers = args["fillers"] == true;
        let word_timed = (fillers || args["format"] == "words") && Self::ready(true);
        let model = transcription::store()
            .and_then(|s| s.model_for(word_timed))
            .map(|(m, _)| m.id)
            .unwrap_or_default();
        let key = format!("{}|{start:?}|{end:?}|{language:?}|{model}", path.display());
        let job = {
            let mut jobs = self.transcripts.lock().unwrap_or_else(|e| e.into_inner());
            let found = jobs.iter().find(|h| h.key == key).map(|h| h.job.clone());
            found.unwrap_or_else(|| {
                let request = transcription::Request {
                    path: path.clone(),
                    start,
                    end,
                    language,
                    word_timestamps: word_timed,
                };
                let job = Job::start(0, move |job| {
                    let progress = job.clone();
                    transcription::transcribe(request, job.cancel.clone(), move |p| {
                        progress.report(p)
                    })
                });
                jobs.push(Heard {
                    key: key.clone(),
                    path: path.clone(),
                    start,
                    end,
                    job: job.clone(),
                });
                if jobs.len() > 8 {
                    jobs.remove(0);
                }
                job
            })
        };
        let header = json!({"asset":{"id":asset,"name":name},"layer":layer});
        match job.wait(TRANSCRIBE_WAIT) {
            None => Ok(
                json!({"status":"transcribing","asset":{"id":asset},"progress":job.progress(),
                "note":"Transcription is still running in Powermove. Call transcribe_media again with the same arguments to get the transcript; it keeps going in the meantime."}),
            ),
            Some(Ok(transcript)) => {
                if args["output"] == true {
                    return write(&transcript, clip.as_ref(), args, header);
                }
                let mut out = page(&transcript, clip.as_ref(), args, header);
                if fillers {
                    let map = |a: f64, b: f64| match &clip {
                        Some(clip) => to_composition(clip, a, b),
                        None => Some((round(a), round(b))),
                    };
                    let mut found: Vec<(String, f64, f64)> = filler_words(&transcript)
                        .into_iter()
                        .filter_map(|(text, a, b)| map(a, b).map(|(a, b)| (text, a, b)))
                        .collect();
                    let words: Vec<(f64, f64)> = transcript
                        .segments
                        .iter()
                        .flat_map(|s| &s.words)
                        .filter(|w| !FILLERS.contains(&bare(&w.text).as_str()))
                        .map(|w| (w.start, w.end))
                        .collect();
                    let range = match &clip {
                        Some(clip) => {
                            let [a, b] = clip.visible_source_range();
                            (a, b)
                        }
                        None => (start.unwrap_or(0.), end.unwrap_or(transcript.duration)),
                    };
                    match voice_envelope(&published, &asset, &path) {
                        Some((envelope, rate)) => {
                            found.extend(
                                unworded_voice(&envelope, rate, &words, range)
                                    .into_iter()
                                    .filter_map(|(a, b)| {
                                        map(a, b).map(|(a, b)| ("(voice)".to_owned(), a, b))
                                    }),
                            );
                            found.sort_by(|x, y| x.1.total_cmp(&y.1));
                        }
                        None => {
                            out["fillersNote"] = json!(
                                "The clip's audio couldn't be read, so only filler words from the transcript are listed."
                            );
                        }
                    }
                    if transcript.timing != "word" {
                        out["fillersNote"] = json!(
                            "The speech model in use does not time each word, so filler times are estimates. A word-timed model (Settings › Transcription) gives exact ones."
                        );
                    }
                    out["fillers"] = json!(
                        found
                            .iter()
                            .map(|(t, a, b)| json!([t, a, b]))
                            .collect::<Vec<_>>()
                    );
                }
                Ok(out)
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
        let path = captions_generate::originals(&published, &self.profile).remove(&target.asset)?;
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
    fn captions(&self, frozen: &FrozenProject, args: &Value, owner: u32) -> Result<Value> {
        let wait = |id: &str, job: &Arc<CaptionJob>| -> Result<Value> {
            match job.wait(CAPTIONS_WAIT) {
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
                            if let Some(style) = args["style"].as_str() {
                                command["style"] = json!({"preset":style});
                            }
                            Ok(
                                json!({"status":"done","command":command,"cues":count,"language":language}),
                            )
                        }
                    }
                }
            }
        };
        if let Some(id) = args["jobId"].as_str().filter(|s| !s.is_empty()) {
            let job = self
                .captions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .filter(|j| j.owner == owner)
                .cloned()
                .ok_or_else(|| {
                    Error::invalid(format!(
                        "Unknown caption job {id}. Start one with generate_captions {{ layerIds }}."
                    ))
                })?;
            return wait(id, &job);
        }
        if let Some((id, _)) = self
            .captions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(_, j)| j.owner == owner)
        {
            return Err(Error::invalid(format!(
                "Captions are already being generated (jobId {id}). Call generate_captions with {{ \"jobId\": \"{id}\" }} to keep waiting."
            )));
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
        if !Self::ready(true) {
            return Err(model_required("time each word"));
        }
        let profile = self.profile.clone();
        let job = Job::start(owner, move |job| {
            let progress = job.clone();
            captions_generate::generate(
                &published,
                &targets,
                &profile,
                &job.cancel,
                Arc::new(move |p| progress.report(p)),
            )
        });
        let id = pm_kernel::new_id("captions");
        self.captions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), job.clone());
        wait(&id, &job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_transcribe::pipeline::{Segment, Word};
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

    /// A reversed or impossible source window is refused before any work,
    /// and the voice scan of an empty window finds nothing (w177 review 11).
    #[test]
    fn a_reversed_window_is_refused_and_never_sliced() {
        assert!(source_window(&json!({"start":5,"end":1})).is_err());
        assert!(source_window(&json!({"start":-1})).is_err());
        assert_eq!(
            source_window(&json!({"start":1,"end":5})).unwrap(),
            (Some(1.), Some(5.))
        );
        assert_eq!(unworded_voice(&[0.5; 800], 100., &[], (5., 1.)), vec![]);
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

    /// Filler words come from the transcript whatever their case or
    /// punctuation; "uh-huh" and real words are not fillers.
    #[test]
    fn filler_words_are_found_in_the_transcript() {
        let w = |t: &str, s: f64| Word {
            text: t.into(),
            start: s,
            end: s + 0.3,
            confidence: None,
        };
        let mut t = transcript();
        t.segments[0].words = vec![
            w("Um,", 1.),
            w("so", 1.4),
            w("uh...", 2.),
            w("ERM", 3.),
            w("uh-huh", 4.),
            w("umbrella", 5.),
        ];
        let found: Vec<_> = filler_words(&t)
            .into_iter()
            .map(|(t, s, _)| (t, s))
            .collect();
        assert_eq!(
            found,
            vec![("Um,".into(), 1.), ("uh...".into(), 2.), ("ERM".into(), 3.)]
        );
    }

    /// The probe (2026-11-30): Parakeet Unified EN on two minutes of a real,
    /// unscripted press briefing writes no filler word at all in 349 words,
    /// so filler words alone find nothing there; the hesitations come from
    /// the waveform (voice with no word in it), below.
    #[test]
    fn parakeet_writes_no_fillers_on_the_probe_clip() {
        let probe: Value =
            serde_json::from_str(include_str!("fixtures/parakeet-briefing-words.json")).unwrap();
        let words: Vec<Word> = probe["words"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| Word {
                text: w[0].as_str().unwrap().into(),
                start: w[1].as_f64().unwrap(),
                end: w[2].as_f64().unwrap(),
                confidence: None,
            })
            .collect();
        assert_eq!(words.len(), 349);
        let mut t = transcript();
        t.segments = vec![Segment {
            text: String::new(),
            start: 0.,
            end: 120.,
            words,
        }];
        assert_eq!(filler_words(&t), vec![]);
    }

    /// Voice with no word in it is a hesitation the model left out; a word,
    /// a breath far under the speech, and a long passage are not.
    #[test]
    fn voice_without_words_is_found_in_the_envelope() {
        let rate = 100.;
        let mut envelope = vec![0.001; 800];
        let mut fill = |a: f64, b: f64, level: f64| {
            for slot in &mut envelope[(a * rate) as usize..(b * rate) as usize] {
                *slot = level;
            }
        };
        fill(1.0, 1.5, 0.5); // a word
        fill(2.0, 2.4, 0.3); // "mm", untranscribed
        fill(3.0, 3.5, 0.01); // a breath, 34 dB under the speech
        fill(4.0, 7.5, 0.4); // a long unworded passage (music, crosstalk)
        let found = unworded_voice(&envelope, rate, &[(1.0, 1.5)], (0., 8.));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            (found[0].0 - 2.0).abs() < 0.02 && (found[0].1 - 2.4).abs() < 0.02,
            "{found:?}"
        );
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
}
