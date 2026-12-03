//! The new catalogue entries for real. Ignored by default.
//!
//! - `downloads_land_checked`: downloads the entries named in
//!   `PM_REAL_DOWNLOAD` (comma-separated ids, e.g. `wav2vec2-base-960h`)
//!   from Hugging Face into a scratch store and checks each file's SHA-256.
//! - `aligned_words_start_on_their_sound`: a speech model
//!   (`PM_TRANSCRIBE_MODEL`, with `PM_TRANSCRIBE_RUNTIME`) through the app's
//!   pipeline with the aligner (`PM_ALIGNER`) on spoken words after silence.
use pm_transcribe::{
    align::Aligner,
    pipeline::{self, Audio, Recognizer, Timing},
    runtime::{Model, RunResult, Runtime},
    store::{Store, catalog_with_aligner},
};
use std::{path::PathBuf, process::Command, sync::{Arc, atomic::AtomicBool}, time::Duration};

#[test]
#[ignore = "downloads from Hugging Face: set PM_REAL_DOWNLOAD to catalogue ids"]
fn downloads_land_checked() {
    let ids = std::env::var("PM_REAL_DOWNLOAD").expect("set PM_REAL_DOWNLOAD");
    let root = std::env::temp_dir().join(format!("pm-real-download-{}", std::process::id()));
    let store = Store::open(&root, catalog_with_aligner(), Arc::new(|| {})).unwrap();
    for id in ids.split(',') {
        store.download(id).unwrap();
        for _ in 0..3600 {
            let status = store.status();
            let model = status["models"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap().clone();
            match model["state"].as_str() {
                Some("ready") => break,
                Some("error") => panic!("{id}: {}", model["error"]),
                _ => std::thread::sleep(Duration::from_millis(500)),
            }
        }
        assert_eq!(store.status()["models"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap()["state"], "ready");
        if id == "wav2vec2-base-960h" {
            let file = store.aligner_file().unwrap();
            Aligner::load(&file).expect("the downloaded aligner loads");
        }
        store.remove(id).unwrap();
    }
    let _ = std::fs::remove_dir_all(root);
}

fn say(text: &str) -> Vec<f32> {
    let out = std::env::temp_dir().join(format!("pm-aligned-say-{}.wav", std::process::id()));
    assert!(Command::new("/usr/bin/say")
        .args(["--file-format=WAVE", "--data-format=LEF32@16000", "-o"])
        .arg(&out)
        .arg(text)
        .status()
        .unwrap()
        .success());
    let bytes = std::fs::read(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    let at = bytes.windows(4).position(|w| w == b"data").unwrap();
    bytes[at + 8..].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
struct Samples(Vec<f32>, usize);
impl Audio for Samples {
    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, String> {
        let end = (self.1 + 8000).min(self.0.len());
        out.extend_from_slice(&self.0[self.1..end]);
        self.1 = end;
        Ok(end < self.0.len())
    }
}
struct Engine<'a, 'r>(&'a mut Model<'r>);
impl Recognizer for Engine<'_, '_> {
    fn run(&mut self, samples: &[f32]) -> Result<RunResult, pm_transcribe::runtime::Error> {
        self.0.run(samples, Some("en"), &AtomicBool::new(false))
    }
}
#[test]
#[ignore = "needs PM_TRANSCRIBE_RUNTIME, PM_TRANSCRIBE_MODEL and PM_ALIGNER"]
fn aligned_words_start_on_their_sound() {
    let var = |n: &str| PathBuf::from(std::env::var_os(n).unwrap_or_else(|| panic!("set {n}")));
    let runtime = Runtime::load(&var("PM_TRANSCRIBE_RUNTIME")).unwrap();
    let mut model = runtime.model(&var("PM_TRANSCRIBE_MODEL"), 4).unwrap();
    let aligner = Aligner::load(&var("PM_ALIGNER")).unwrap();
    // 1.5 s of silence, a sentence, 2 s of silence, another.
    let mut audio = vec![0f32; 24_000];
    audio.extend(say("Um, so the quick brown fox jumps over the lazy dog."));
    audio.extend(vec![0f32; 32_000]);
    let second_at = audio.len() as f64 / 16_000.;
    audio.extend(say("Okay, okay. That is the whole trick."));
    let heard = pipeline::transcribe_aligned(
        &mut Engine(&mut model),
        &mut Samples(audio.clone(), 0),
        pipeline::padded_span(None, None),
        None,
        Timing::Word,
        None,
        Some(&aligner),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    let words: Vec<_> = heard.segments.iter().flat_map(|s| s.words.clone()).collect();
    eprintln!("{:?}", words.iter().map(|w| (&w.text, w.start, w.end)).collect::<Vec<_>>());
    // Where the sound starts after each silence.
    let onset = |from: usize| (from..audio.len()).find(|&i| audio[i].abs() > 0.01).unwrap() as f64 / 16_000.;
    let first = onset(0);
    let again = onset((second_at * 16_000.) as usize);
    assert!((words[0].start - first).abs() < 0.06, "first word at {} vs sound at {first}", words[0].start);
    let okay = words.iter().find(|w| w.start > second_at - 0.5).unwrap();
    assert!((okay.start - again).abs() < 0.06, "{} vs sound at {again}", okay.start);
    assert!(words.windows(2).all(|p| p[0].start <= p[1].start && p[0].end <= p[1].start + 0.02));
    // Nothing in the silences.
    assert!(words.iter().all(|w| w.end <= first - 0.05 || w.start >= first - 0.05));
}
