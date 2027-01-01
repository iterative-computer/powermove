//! Runs one model over a 16 kHz mono 16-bit WAV through the app's own
//! pipeline (windows, lead-in, lag, seams) and prints the words as JSON with
//! the wall time and peak resident memory. Used by the speech-model
//! comparison; not part of the app.
//!
//!   cargo run -p pm-transcribe --release --example bakeoff -- \
//!     <runtime dir> <model.gguf> <audio.wav> <word|segment|none> [onset,inner,end]
//!
//! With `PM_ALIGNER=<model.safetensors>` the words are re-timed by the aligner;
//! `PM_LANGUAGE=<tag>` names the language (unset: the model detects it);
//! `PM_REPEAT=<n>` runs the job n times on the loaded model and reports the
//! first run and the fastest of the rest (`warm_run_s`).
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
struct Engine<'a, 'r>(&'a mut Model<'r>, Option<String>, AtomicBool);
impl Recognizer for Engine<'_, '_> {
    fn run(&mut self, samples: &[f32]) -> Result<RunResult, pm_transcribe::runtime::Error> {
        self.0.run(samples, self.1.as_deref(), &self.2)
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
    // Linux reports KiB, macOS bytes.
    usage.ru_maxrss as f64 / if cfg!(target_os = "linux") { 1024. } else { 1024. * 1024. }
}
fn processor_seconds() -> f64 {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a writable timespec for a clock shared by the process's threads.
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) };
    time.tv_sec as f64 + time.tv_nsec as f64 * 1e-9
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let start = Instant::now();
    let runtime = Runtime::load(&PathBuf::from(&args[1])).expect("runtime");
    let runtime_s = start.elapsed().as_secs_f64();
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
    let cpu = std::env::var("TRANSCRIBE_BACKENDS").as_deref() == Ok("cpu");
    let aligning = Instant::now();
    let aligner = std::env::var_os("PM_ALIGNER")
        .map(|p| pm_transcribe::align::Aligner::load(&runtime, p.as_ref(), cpu).expect("aligner"));
    let align_load_s = aligner.as_ref().map(|_| aligning.elapsed().as_secs_f64());
    let language = std::env::var("PM_LANGUAGE").ok();
    let mut engine = Engine(&mut model, language, AtomicBool::new(false));
    let repeat: usize = std::env::var("PM_REPEAT").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    let mut runs = vec![];
    let mut cpu_seconds = vec![];
    let mut heard = None;
    for _ in 0..repeat.max(1) {
        let mut audio = Wav { samples: samples.clone(), at: 0 };
        let before = processor_seconds();
        let started = Instant::now();
        heard = Some(
            pipeline::transcribe_aligned(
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
            .unwrap_or_else(|_| panic!("transcription failed")),
        );
        runs.push(started.elapsed().as_secs_f64());
        cpu_seconds.push(processor_seconds() - before);
    }
    let heard = heard.expect("one run");
    let run_s = runs[0];
    let warm_run_s = runs[1..].iter().copied().reduce(f64::min);
    let words: Vec<_> = heard.segments.iter().flat_map(|s| s.words.clone()).collect();
    println!(
        "{}",
        serde_json::json!({
            "backend": engine.0.backend().expect("model backend"),
            "align_backend": aligner.as_ref().map(|a| a.backend()),
            "seconds": seconds,
            "runtime_s": runtime_s,
            "align_load_s": align_load_s,
            "load_s": load_s,
            "run_s": run_s,
            "run_seconds": runs,
            "cpu_seconds": cpu_seconds,
            "x_realtime": seconds / run_s,
            "warm_run_s": warm_run_s,
            "warm_x_realtime": warm_run_s.map(|w| seconds / w),
            "peak_rss_mb": peak_rss_mb(),
            "language": heard.language,
            "text": pipeline::join_words(&words),
            "words": words,
        })
    );
}
