//! Runs one model over a 16 kHz mono 16-bit WAV through the app's own
//! pipeline (windows, lead-in, lag, seams) and prints the words as JSON with
//! the wall time and peak resident memory. Used by the speech-model
//! comparison; not part of the app.
//!
//!   cargo run -p pm-transcribe --release --example bakeoff -- \
//!     <runtime dir> <model.gguf> <audio.wav> <word|segment|none> [onset,inner,end]
//!
//! With `PM_ALIGNER=<model.safetensors>` each window's words are re-timed by the aligner.
use pm_transcribe::pipeline::{self, Audio, Recognizer, Timing};
use pm_transcribe::runtime::{Model, RunResult, Runtime};
use std::{path::PathBuf, sync::atomic::AtomicBool, time::Instant};

struct Wav {
    samples: Vec<f32>,
    at: usize,
}
impl Audio for Wav {
    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, String> {
        let end = (self.at + 8000).min(self.samples.len());
        out.extend_from_slice(&self.samples[self.at..end]);
        self.at = end;
        Ok(self.at < self.samples.len())
    }
}
struct Engine<'a, 'r>(&'a mut Model<'r>, AtomicBool);
impl Recognizer for Engine<'_, '_> {
    fn run(&mut self, samples: &[f32]) -> Result<RunResult, pm_transcribe::runtime::Error> {
        self.0.run(samples, Some("en"), &self.1)
    }
}
fn read_wav(path: &PathBuf) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("wav");
    let at = bytes.windows(4).position(|w| w == b"data").expect("data chunk");
    bytes[at + 8..]
        .chunks_exact(2)
        .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.)
        .collect()
}
fn peak_rss_mb() -> f64 {
    // SAFETY: getrusage fills a zeroed struct.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    usage.ru_maxrss as f64 / (1024. * 1024.) // bytes on macOS
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let runtime = Runtime::load(&PathBuf::from(&args[1])).expect("runtime");
    let loading = Instant::now();
    let mut model = runtime.model(&PathBuf::from(&args[2]), 6).expect("model");
    let load_s = loading.elapsed().as_secs_f64();
    let samples = read_wav(&PathBuf::from(&args[3]));
    let seconds = samples.len() as f64 / 16_000.;
    let timing = Timing::of(&args[4]);
    let lag = args.get(5).map(|s| {
        let v: Vec<f64> = s.split(',').map(|x| x.parse().unwrap()).collect();
        [v[0], v[1], v[2]]
    });
    let aligner = std::env::var_os("PM_ALIGNER")
        .map(|p| pm_transcribe::align::Aligner::load(p.as_ref()).expect("aligner"));
    let mut engine = Engine(&mut model, AtomicBool::new(false));
    let mut audio = Wav { samples, at: 0 };
    let started = Instant::now();
    let heard = pipeline::transcribe_aligned(
        &mut engine,
        &mut audio,
        pipeline::padded_span(None, None),
        Some(seconds),
        timing,
        lag,
        aligner.as_ref().map(|a| a as &dyn pipeline::Refine),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap_or_else(|_| panic!("transcription failed"));
    let run_s = started.elapsed().as_secs_f64();
    let words: Vec<_> = heard.segments.iter().flat_map(|s| s.words.clone()).collect();
    println!(
        "{}",
        serde_json::json!({
            "seconds": seconds,
            "load_s": load_s,
            "run_s": run_s,
            "x_realtime": seconds / run_s,
            "peak_rss_mb": peak_rss_mb(),
            "language": heard.language,
            "text": pipeline::join_words(&words),
            "words": words,
        })
    );
}
