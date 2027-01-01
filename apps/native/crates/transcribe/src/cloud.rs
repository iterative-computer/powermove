//! Cloud transcription with ElevenLabs Scribe v3, two ways: Powermove Cloud
//! (`POST /v2/transcribe` on the person's Powermove session, billed to their
//! Aerolite credits) or the person's own ElevenLabs key (`POST
//! /v1/speech-to-text`). Either way the audio goes up compressed, as 16 kHz
//! mono FLAC (never video), and comes back verbatim (fillers, false starts
//! and sounds kept) with a time for each word. Long audio goes in parts.
//! The requests run the system curl, as model downloads do; the key or
//! session reaches curl on its standard input, never on its command line,
//! and is never logged or written to disk.
use crate::pipeline::{Segment, Word, words_to_segments};
use serde_json::Value;
use std::{
    io::Write,
    path::Path,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub const SCRIBE_ENDPOINT: &str = "https://api.elevenlabs.io/v1/speech-to-text";
/// Powermove Cloud's route, under the account's origin.
pub const POWERMOVE_PATH: &str = "/v2/transcribe";
/// What Settings names Powermove's own cloud transcription.
pub const POWERMOVE_NAME: &str = "Powermove Cloud";
/// The longest audio one upload carries; longer audio goes in parts.
pub const PART_SECONDS: f64 = 30. * 60.;
pub const SCRIBE_MODEL: &str = "scribe_v3";
/// What Settings names the provider.
pub const SCRIBE_NAME: &str = "ElevenLabs Scribe v3";

/// What a cloud run heard, in seconds from the first sample sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub language: Option<String>,
    pub segments: Vec<Segment>,
}

/// Scribe's JSON answer → words in seconds (only spoken words; spacing and
/// sound tags such as `(laughter)` are left out of the transcript's words).
pub fn parse_scribe(body: &Value) -> Result<Heard, String> {
    let words = body["words"]
        .as_array()
        .ok_or_else(|| scribe_error(body))?
        .iter()
        .filter(|w| w["type"] == "word")
        .filter_map(|w| {
            let text = w["text"].as_str()?.trim();
            let (start, end) = (w["start"].as_f64()?, w["end"].as_f64()?);
            (!text.is_empty()).then(|| Word {
                text: text.to_owned(),
                start,
                end,
                confidence: w["logprob"].as_f64().map(f64::exp),
            })
        })
        .collect();
    Ok(Heard {
        language: body["language_code"].as_str().map(str::to_owned),
        segments: words_to_segments(words),
    })
}
fn scribe_error(body: &Value) -> String {
    let detail = body["detail"]["message"]
        .as_str()
        .or_else(|| body["detail"].as_str())
        .unwrap_or("ElevenLabs answered without a transcript.");
    format!("ElevenLabs: {detail}")
}

/// Sends `samples` (16 kHz mono) to Scribe at `endpoint` with the person's
/// `key`, as FLAC. `scratch` is a private folder for the upload while it runs.
pub fn scribe(
    endpoint: &str,
    key: &str,
    samples: &[f32],
    language: Option<&str>,
    scratch: &Path,
    cancel: &AtomicBool,
) -> Result<Heard, String> {
    if key.trim().is_empty() || key.contains(['\n', '\r', '"', '\\']) {
        return Err("Add your ElevenLabs API key in Settings › Transcription.".into());
    }
    in_parts(samples, |part| {
        let upload = Upload::write(scratch, part)?;
        let mut args: Vec<String> = [
            format!("model_id={SCRIBE_MODEL}"),
            "timestamps_granularity=word".into(),
            "no_verbatim=false".into(),
            "tag_audio_events=true".into(),
            "diarize=false".into(),
        ]
        .into_iter()
        .flat_map(|field| ["--form-string".to_owned(), field])
        .collect();
        if let Some(language) = language.filter(|l| !l.is_empty() && *l != "auto") {
            args.extend(["--form-string".into(), format!("language_code={language}")]);
        }
        args.extend([
            "--form".into(),
            format!("file=@{};type=audio/flac", upload.path.display()),
        ]);
        let line = format!("header = \"xi-api-key: {}\"\n", key.trim());
        let (code, body, problem) = curl(endpoint, &args, &line, cancel)?;
        match code {
            200 => serde_json::from_slice::<Value>(&body)
                .map_err(|_| "ElevenLabs answered with something that isn’t a transcript.".to_owned())
                .and_then(|v| parse_scribe(&v)),
            0 => Err(format!(
                "ElevenLabs couldn’t be reached{}",
                if problem.is_empty() { ".".into() } else { format!(": {problem}") }
            )),
            401 | 403 => {
                Err("ElevenLabs refused the API key. Check it in Settings › Transcription.".into())
            }
            _ => Err(serde_json::from_slice::<Value>(&body)
                .map(|v| scribe_error(&v))
                .unwrap_or_else(|_| format!("ElevenLabs answered {code}."))),
        }
    })
}

/// Why Powermove Cloud gave no transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// Not reached (offline, or the service is down): the local model may
    /// stand in.
    Unreachable(String),
    /// Reached, and it can't transcribe now: its speech service refused or
    /// failed (`transcription_unavailable`, `upstream_error`), or too many
    /// requests (`rate_limited`). The local model may stand in.
    Unavailable(String),
    /// The account can't pay for it: `plan_required`, `credits_exhausted`,
    /// `payment_failed`, `extra_usage_paused` or `account_review`.
    Billing(u16, String),
    /// Powermove refused the session (401): signed out.
    SignedOut,
    Cancelled,
    /// Anything else, in words.
    Failed(String),
}
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(why) => write!(f, "Powermove Cloud couldn’t be reached: {why}"),
            Self::Unavailable(code) => match code.as_str() {
                "rate_limited" | "too_many_calls" => {
                    f.write_str("Powermove Cloud is transcribing too much at once. Try again in a minute.")
                }
                _ => write!(
                    f,
                    "Powermove Cloud answered but couldn’t transcribe right now ({}). The problem is on Powermove’s side, not your connection.",
                    code.replace('_', " ")
                ),
            },
            Self::Billing(_, code) => f.write_str(match code.as_str() {
                "plan_required" => "Cloud transcription needs Aerolite.",
                "payment_failed" => "Cloud transcription is paused: your Aerolite payment failed.",
                "extra_usage_paused" | "credits_exhausted" => "You’re out of Aerolite credits this month.",
                "account_review" => "Cloud transcription is paused while we review your account.",
                _ => "Cloud transcription isn’t available on this account.",
            }),
            Self::SignedOut => f.write_str("Sign in to Powermove to transcribe in the cloud."),
            Self::Cancelled => f.write_str("Transcription was cancelled."),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// The session a transcription is asked for on, and the workspace whose
/// credits pay: the account's own when none is named.
#[derive(Clone, Copy)]
pub struct Whose<'a> {
    pub origin: &'a str,
    pub token: &'a str,
    pub workspace: Option<&'a str>,
}
/// Sends `samples` (16 kHz mono) to Powermove Cloud on that session, as
/// FLAC, each part under its own request id.
pub fn powermove(
    Whose { origin, token, workspace }: Whose,
    samples: &[f32],
    language: Option<&str>,
    scratch: &Path,
    cancel: &AtomicBool,
) -> Result<Heard, Refusal> {
    if token.is_empty() || token.contains(['\n', '\r', '"', '\\']) {
        return Err(Refusal::SignedOut);
    }
    let endpoint = format!("{}{POWERMOVE_PATH}", origin.trim_end_matches('/'));
    in_parts(samples, |part| {
        let upload = Upload::write(scratch, part).map_err(Refusal::Failed)?;
        let mut args = vec![
            "--header".to_owned(),
            "Content-Type: audio/flac".into(),
            "--header".into(),
            format!("X-Powermove-Request-Id: {}", request_id()),
            "--data-binary".into(),
            format!("@{}", upload.path.display()),
        ];
        if let Some(language) = language.filter(|l| {
            !l.is_empty() && *l != "auto" && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }) {
            args.extend(["--header".into(), format!("X-Powermove-Language: {language}")]);
        }
        if let Some(workspace) = workspace {
            args.extend(["--header".into(), format!("X-Powermove-Workspace: {workspace}")]);
        }
        let line = format!("header = \"Authorization: Bearer {token}\"\n");
        let (code, body, problem) = curl(&endpoint, &args, &line, cancel).map_err(|e| {
            if cancel.load(Ordering::Relaxed) { Refusal::Cancelled } else { Refusal::Failed(e) }
        })?;
        let error_code = || {
            serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|v| v["error"]["code"].as_str().map(str::to_owned))
                .unwrap_or_default()
        };
        match code {
            200 => serde_json::from_slice::<Value>(&body)
                .map_err(|_| Refusal::Failed("Powermove Cloud answered without a transcript.".into()))
                .and_then(|v| parse_scribe(&v).map_err(|_| Refusal::Failed("Powermove Cloud answered without a transcript.".into()))),
            0 => Err(Refusal::Unreachable(if problem.is_empty() { "no answer".into() } else { problem })),
            401 => Err(Refusal::SignedOut),
            402 | 403 => Err(Refusal::Billing(code, error_code())),
            // Not in the workspace that was to pay.
            404 if workspace.is_some() => Err(Refusal::Billing(code, error_code())),
            // It answered: whatever stopped it is on its side.
            429 | 502 | 503 | 504 | 500 => Err(Refusal::Unavailable(match error_code().as_str() {
                "" => format!("it answered {code}"),
                c => c.to_owned(),
            })),
            _ => Err(Refusal::Failed(format!(
                "Powermove Cloud couldn’t transcribe this audio ({}).",
                match error_code().as_str() { "" => code.to_string(), c => c.replace('_', " ") }
            ))),
        }
    })
}

/// A request id the cloud's ledger keys the part on (8–128 of `A-Za-z0-9._:-`).
fn request_id() -> String {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("pm-transcribe-{}-{now:x}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Transcribes `samples` in parts of at most [`PART_SECONDS`], each by
/// `part`, the words put back in seconds from the first sample.
fn in_parts<E>(samples: &[f32], mut part: impl FnMut(&[f32]) -> Result<Heard, E>) -> Result<Heard, E> {
    let size = (PART_SECONDS * crate::runtime::SAMPLE_RATE as f64) as usize;
    if samples.len() <= size {
        return part(samples);
    }
    let mut words = vec![];
    let mut language = None;
    for (index, chunk) in samples.chunks(size).enumerate() {
        let offset = (index * size) as f64 / crate::runtime::SAMPLE_RATE as f64;
        let heard = part(chunk)?;
        language = language.or(heard.language);
        words.extend(heard.segments.into_iter().flat_map(|s| s.words).map(|w| Word {
            start: w.start + offset,
            end: w.end + offset,
            ..w
        }));
    }
    Ok(Heard {
        language,
        segments: words_to_segments(words),
    })
}

/// A part's FLAC in the scratch folder (private), gone when dropped.
struct Upload {
    path: std::path::PathBuf,
}
impl Upload {
    fn write(scratch: &Path, samples: &[f32]) -> Result<Self, String> {
        std::fs::create_dir_all(scratch).map_err(|e| e.to_string())?;
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = scratch.join(format!(
            "scribe-{}-{}.flac",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        write_private(&path, &crate::flac::encode(samples))?;
        Ok(Self { path })
    }
}
impl Drop for Upload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("The audio couldn’t be prepared for upload: {e}"))
}
/// One curl request to `endpoint`: `args`, then `config` (a header with the
/// secret) on its standard input. The status (0 when nothing answered), the
/// body and curl's own complaint.
fn curl(
    endpoint: &str,
    args: &[String],
    config: &str,
    cancel: &AtomicBool,
) -> Result<(u16, Vec<u8>, String), String> {
    let mut command = pm_environment::curl().map_err(|e| e.to_string())?;
    command
        .args(["--silent", "--show-error", "--max-time", "3600", "--config", "-"])
        .args(["--write-out", "\n%{http_code}"])
        .args(args)
        .arg(endpoint)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("The upload couldn’t start: {e}"))?;
    {
        let mut stdin = child.stdin.take().expect("piped");
        stdin
            .write_all(config.as_bytes())
            .map_err(|e| format!("The upload couldn’t start: {e}"))?;
    }
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    let out = std::thread::spawn(move || read_all(stdout));
    let err = std::thread::spawn(move || read_all(stderr));
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Transcription was cancelled.".into());
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let body = out.join().unwrap_or_default();
    let problem = String::from_utf8_lossy(&err.join().unwrap_or_default()).trim().to_owned();
    let cut = body.iter().rposition(|b| *b == b'\n').unwrap_or(0);
    let code: u16 = String::from_utf8_lossy(&body[cut..]).trim().parse().unwrap_or(0);
    Ok((code, body[..cut].to_vec(), problem))
}
fn read_all(mut r: impl std::io::Read) -> Vec<u8> {
    let mut v = vec![];
    let _ = r.read_to_end(&mut v);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read},
        net::TcpListener,
        sync::mpsc,
    };
    /// One HTTP exchange: hands back what arrived, answers `status` + `body`.
    fn serve(status: u16, body: &'static str) -> (String, mpsc::Receiver<(String, Vec<u8>)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/speech-to-text", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                if line.to_lowercase().starts_with("expect:") {
                    let mut s = stream.try_clone().unwrap();
                    std::io::Write::write_all(&mut s, b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut received = vec![0; length];
            reader.read_exact(&mut received).unwrap();
            let mut s = stream;
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            std::io::Write::write_all(&mut s, reply.as_bytes()).unwrap();
            tx.send((head, received)).unwrap();
        });
        (url, rx)
    }
    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pm-cloud-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }
    const ANSWER: &str = r#"{"language_code":"en","text":"Okay, um, hi. (laughter)","words":[
        {"text":"Okay,","start":0.88,"end":1.12,"type":"word","logprob":0},
        {"text":" ","start":1.12,"end":1.3,"type":"spacing"},
        {"text":"um,","start":1.3,"end":1.6,"type":"word"},
        {"text":"hi.","start":4.6,"end":5.0,"type":"word"},
        {"text":"(laughter)","start":5.0,"end":5.5,"type":"audio_event"}]}"#;
    #[test]
    fn scribe_sends_verbatim_word_timed_flac_with_the_key_on_stdin_and_reads_words() {
        let (url, got) = serve(200, ANSWER);
        let dir = scratch("ok");
        let samples = vec![0.25f32; 1600];
        let heard = scribe(&url, "sk_test_123", &samples, Some("en"), &dir, &AtomicBool::new(false)).unwrap();
        let (head, body) = got.recv().unwrap();
        assert!(head.contains("xi-api-key: sk_test_123"), "{head}");
        let text = String::from_utf8_lossy(&body);
        for field in ["scribe_v3", "timestamps_granularity", "no_verbatim", "language_code", "audio/flac"] {
            assert!(text.contains(field), "{field} missing");
        }
        assert!(text.contains("name=\"no_verbatim\"\r\n\r\nfalse"));
        // The audio goes up as FLAC, never raw PCM.
        assert!(!text.contains("pcm_s16le_16"));
        let at = body.windows(4).position(|w| w == b"fLaC").expect("a FLAC upload");
        assert_eq!(&body[at + 8 + 10..at + 8 + 13], &[0x03, 0xe8, 0x00][..], "16 kHz mono");
        let words: Vec<_> = heard.segments.iter().flat_map(|s| &s.words).collect();
        let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Okay,", "um,", "hi."]);
        assert_eq!((words[1].start, words[1].end), (1.3, 1.6));
        assert_eq!(words[0].confidence, Some(1.));
        assert_eq!(heard.language.as_deref(), Some("en"));
        // The upload is gone, and the key was never in a file.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_refused_key_and_a_missing_key_read_as_settings_problems() {
        let (url, _got) = serve(401, r#"{"detail":{"message":"Invalid API key"}}"#);
        let dir = scratch("refused");
        let err = scribe(&url, "sk_bad", &[0.; 1600], None, &dir, &AtomicBool::new(false)).unwrap_err();
        assert!(err.contains("refused the API key"), "{err}");
        let err = scribe(&url, " ", &[0.; 1600], None, &dir, &AtomicBool::new(false)).unwrap_err();
        assert!(err.contains("Add your ElevenLabs API key"), "{err}");
        // A key that could break out of curl's config line is refused.
        assert!(scribe(&url, "a\"\nurl = x", &[0.; 16], None, &dir, &AtomicBool::new(false)).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn powermove_cloud_sends_flac_on_the_session_and_reads_scribes_shape() {
        let (url, got) = serve(200, ANSWER);
        let origin = url.trim_end_matches("/v1/speech-to-text").to_owned();
        let dir = scratch("powermove");
        let heard = powermove(Whose { origin: &origin, token: "session-token", workspace: Some("w1") }, &vec![0.1f32; 16_000], Some("en"), &dir, &AtomicBool::new(false)).unwrap();
        let (head, body) = got.recv().unwrap();
        assert!(head.starts_with("POST /v2/transcribe "), "{head}");
        assert!(head.contains("Authorization: Bearer session-token"), "{head}");
        assert!(head.contains("Content-Type: audio/flac"), "{head}");
        assert!(head.contains("X-Powermove-Language: en"), "{head}");
        assert!(head.contains("X-Powermove-Workspace: w1"), "{head}");
        let id = head.lines().find_map(|l| l.strip_prefix("X-Powermove-Request-Id: ")).unwrap().trim();
        assert!((8..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)), "{id}");
        assert_eq!(&body[..4], b"fLaC");
        let texts: Vec<_> = heard.segments.iter().flat_map(|s| &s.words).map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Okay,", "um,", "hi."]);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }
    fn own(origin: &str) -> Whose<'_> {
        Whose { origin, token: "t", workspace: None }
    }
    #[test]
    fn powermove_cloud_refusals_are_typed_for_the_fallback() {
        let dir = scratch("refusals");
        let no = AtomicBool::new(false);
        let (url, _got) = serve(402, r#"{"error":{"code":"plan_required"}}"#);
        let origin = url.trim_end_matches("/v1/speech-to-text").to_owned();
        let err = powermove(own(&origin), &[0.; 1600], None, &dir, &no).unwrap_err();
        assert_eq!(err, Refusal::Billing(402, "plan_required".into()));
        assert_eq!(err.to_string(), "Cloud transcription needs Aerolite.");
        // Its speech service refusing is no unreachable cloud (PMV-3: a day of
        // ElevenLabs 401s behind it read "couldn’t be reached").
        let (url, _got) = serve(503, r#"{"error":{"code":"transcription_unavailable"}}"#);
        let origin = url.trim_end_matches("/v1/speech-to-text").to_owned();
        let err = powermove(own(&origin), &[0.; 1600], None, &dir, &no).unwrap_err();
        assert_eq!(err, Refusal::Unavailable("transcription_unavailable".into()));
        assert_eq!(
            err.to_string(),
            "Powermove Cloud answered but couldn’t transcribe right now (transcription unavailable). The problem is on Powermove’s side, not your connection."
        );
        let (url, _got) = serve(429, r#"{"error":{"code":"rate_limited"}}"#);
        let origin = url.trim_end_matches("/v1/speech-to-text").to_owned();
        let err = powermove(own(&origin), &[0.; 1600], None, &dir, &no).unwrap_err();
        assert_eq!(err.to_string(), "Powermove Cloud is transcribing too much at once. Try again in a minute.");
        let (url, _got) = serve(401, r#"{"error":{"code":"unauthorized"}}"#);
        let origin = url.trim_end_matches("/v1/speech-to-text").to_owned();
        assert_eq!(powermove(own(&origin), &[0.; 1600], None, &dir, &no), Err(Refusal::SignedOut));
        // Nothing listening: unreachable, so the local model can stand in.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        assert!(matches!(powermove(own(&origin), &[0.; 1600], None, &dir, &no), Err(Refusal::Unreachable(_))));
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn long_audio_goes_in_parts_and_comes_back_in_one_timeline() {
        let size = (PART_SECONDS * 16_000.) as usize;
        let samples = vec![0f32; size * 2 + 16_000];
        let mut offsets = vec![];
        let heard = in_parts(&samples, |part| {
            offsets.push(part.len());
            Ok::<_, String>(Heard {
                language: Some("en".into()),
                segments: words_to_segments(vec![Word { text: "hi".into(), start: 1., end: 1.5, confidence: None }]),
            })
        })
        .unwrap();
        assert_eq!(offsets, [size, size, 16_000]);
        let starts: Vec<f64> = heard.segments.iter().flat_map(|s| &s.words).map(|w| w.start).collect();
        assert_eq!(starts, [1., 1. + PART_SECONDS, 1. + 2. * PART_SECONDS]);
    }
    #[test]
    fn errors_name_what_elevenlabs_said() {
        let body: Value = serde_json::from_str(r#"{"detail":{"message":"Quota exceeded"}}"#).unwrap();
        assert_eq!(parse_scribe(&body).unwrap_err(), "ElevenLabs: Quota exceeded");
    }
}
