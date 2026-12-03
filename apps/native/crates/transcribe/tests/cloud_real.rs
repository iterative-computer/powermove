//! ElevenLabs Scribe for real. Ignored by default: it needs a key file
//! (`PM_SCRIBE_KEY_FILE`) and a 16 kHz mono 16-bit WAV the owner has cleared
//! for upload (`PM_SCRIBE_WAV`). The key is read here and never printed.
use pm_transcribe::cloud::{SCRIBE_ENDPOINT, scribe};
use std::sync::atomic::AtomicBool;

#[test]
#[ignore = "sends audio to ElevenLabs: needs PM_SCRIBE_KEY_FILE and PM_SCRIBE_WAV"]
fn scribe_transcribes_verbatim_with_word_times() {
    let key = std::fs::read_to_string(std::env::var("PM_SCRIBE_KEY_FILE").unwrap()).unwrap();
    let bytes = std::fs::read(std::env::var("PM_SCRIBE_WAV").unwrap()).unwrap();
    let at = bytes.windows(4).position(|w| w == b"data").unwrap();
    let samples: Vec<f32> = bytes[at + 8..]
        .chunks_exact(2)
        .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.)
        .collect();
    let scratch = std::env::temp_dir().join(format!("pm-scribe-real-{}", std::process::id()));
    let heard = scribe(SCRIBE_ENDPOINT, key.trim(), &samples, Some("en"), &scratch, &AtomicBool::new(false)).unwrap();
    let words: Vec<_> = heard.segments.iter().flat_map(|s| &s.words).collect();
    let text = words.iter().map(|w| w.text.to_lowercase()).collect::<Vec<_>>().join(" ");
    eprintln!("heard {} words: {text}", words.len());
    assert!(words.len() > 20);
    assert!(text.contains("um"), "fillers kept: {text}");
    assert!(words.windows(2).all(|p| p[0].start <= p[1].start));
    let _ = std::fs::remove_dir_all(scratch);
}
