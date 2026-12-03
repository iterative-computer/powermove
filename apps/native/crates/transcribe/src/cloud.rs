//! Cloud transcription, off unless the person turns it on with their own
//! key: ElevenLabs Scribe v3 (`POST /v1/speech-to-text`). The audio goes up
//! as 16 kHz mono 16-bit PCM, verbatim (fillers, false starts and sounds
//! kept) with a time for each word. The request runs the system curl, as
//! model downloads do; the key reaches curl on its standard input, never on
//! its command line, and is never logged or written to disk.
use crate::pipeline::{Segment, Word, words_to_segments};
use serde_json::Value;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub const SCRIBE_ENDPOINT: &str = "https://api.elevenlabs.io/v1/speech-to-text";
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
/// `key`. `scratch` is a private folder for the upload while it runs.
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
    std::fs::create_dir_all(scratch).map_err(|e| e.to_string())?;
    let upload = scratch.join(format!("scribe-{}-{:?}.pcm", std::process::id(), std::thread::current().id()));
    let pcm: Vec<u8> = samples
        .iter()
        .flat_map(|s| ((s.clamp(-1., 1.) * 32767.) as i16).to_le_bytes())
        .collect();
    write_private(&upload, &pcm)?;
    let result = send(endpoint, key, &upload, language, cancel);
    let _ = std::fs::remove_file(&upload);
    let body = result?;
    let value: Value = serde_json::from_slice(&body)
        .map_err(|_| "ElevenLabs answered with something that isn’t a transcript.".to_owned())?;
    parse_scribe(&value)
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
fn send(
    endpoint: &str,
    key: &str,
    upload: &Path,
    language: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let mut command = Command::new("/usr/bin/curl");
    command
        .args(["--silent", "--show-error", "--max-time", "3600", "--config", "-"])
        .args(["--write-out", "\n%{http_code}"])
        .args(["--form-string", &format!("model_id={SCRIBE_MODEL}")])
        .args(["--form-string", "timestamps_granularity=word"])
        .args(["--form-string", "no_verbatim=false"])
        .args(["--form-string", "tag_audio_events=true"])
        .args(["--form-string", "diarize=false"])
        .args(["--form-string", "file_format=pcm_s16le_16"]);
    if let Some(language) = language.filter(|l| !l.is_empty() && *l != "auto") {
        command.args(["--form-string", &format!("language_code={language}")]);
    }
    command
        .arg("--form")
        .arg(format!("file=@{};type=application/octet-stream", upload.display()))
        .arg(endpoint)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("The upload couldn’t start: {e}"))?;
    // The key goes to curl as a config line on its standard input.
    {
        let mut stdin = child.stdin.take().expect("piped");
        let line = format!("header = \"xi-api-key: {}\"\n", key.trim());
        stdin
            .write_all(line.as_bytes())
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
    let body = body[..cut].to_vec();
    match code {
        200 => Ok(body),
        0 => Err(format!(
            "ElevenLabs couldn’t be reached{}",
            if problem.is_empty() { ".".into() } else { format!(": {problem}") }
        )),
        401 | 403 => Err("ElevenLabs refused the API key. Check it in Settings › Transcription.".into()),
        _ => Err(serde_json::from_slice::<Value>(&body)
            .map(|v| scribe_error(&v))
            .unwrap_or_else(|_| format!("ElevenLabs answered {code}."))),
    }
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
    fn scribe_sends_verbatim_word_timed_pcm_with_the_key_on_stdin_and_reads_words() {
        let (url, got) = serve(200, ANSWER);
        let dir = scratch("ok");
        let samples = vec![0.25f32; 1600];
        let heard = scribe(&url, "sk_test_123", &samples, Some("en"), &dir, &AtomicBool::new(false)).unwrap();
        let (head, body) = got.recv().unwrap();
        assert!(head.contains("xi-api-key: sk_test_123"), "{head}");
        let text = String::from_utf8_lossy(&body);
        for field in [
            "scribe_v3",
            "timestamps_granularity",
            "no_verbatim",
            "pcm_s16le_16",
            "language_code",
        ] {
            assert!(text.contains(field), "{field} missing");
        }
        assert!(text.contains("name=\"no_verbatim\"\r\n\r\nfalse"));
        // 1600 samples as 16-bit PCM.
        let pcm = 8191i16.to_le_bytes();
        assert!(body.windows(4).any(|w| w == [pcm[0], pcm[1], pcm[0], pcm[1]]));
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
    fn errors_name_what_elevenlabs_said() {
        let body: Value = serde_json::from_str(r#"{"detail":{"message":"Quota exceeded"}}"#).unwrap();
        assert_eq!(parse_scribe(&body).unwrap_err(), "ElevenLabs: Quota exceeded");
    }
}
