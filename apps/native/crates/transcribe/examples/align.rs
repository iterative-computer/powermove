//! Re-times a bakeoff JSON's words with the CTC aligner and prints the JSON
//! again with the aligner's time; with `--emissions <out>` it also writes the
//! raw log-probabilities (f32, frames × 32) for a parity check. Pass that
//! file to another build with `--reference <file>` to compare scores.
//!
//!   PM_TRANSCRIBE_RUNTIME=<runtime dir> cargo run -p pm-transcribe --release --example align -- <model.safetensors> <audio.wav> <words.json>
use pm_transcribe::{align::Aligner, pipeline::Word};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let t = Instant::now();
    let dir = std::env::var_os("PM_TRANSCRIBE_RUNTIME").expect("set PM_TRANSCRIBE_RUNTIME");
    let runtime = pm_transcribe::runtime::Runtime::load(std::path::Path::new(&dir)).expect("runtime");
    let runtime_s = t.elapsed().as_secs_f64();
    let weights = Instant::now();
    let aligner = Aligner::load(&runtime, args[1].as_ref(), false).expect("aligner");
    let align_load_s = weights.elapsed().as_secs_f64();
    let load_s = t.elapsed().as_secs_f64();
    let bytes = std::fs::read(&args[2]).unwrap();
    let at = bytes.windows(4).position(|w| w == b"data").unwrap();
    let samples: Vec<f32> = bytes[at + 8..].chunks_exact(2)
        .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.).collect();
    let mut doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&args[3]).unwrap()).unwrap();
    let mut words: Vec<Word> = serde_json::from_value(doc["words"].clone()).unwrap();
    let t = Instant::now();
    let emissions = aligner.emissions(&samples);
    let emissions_s = t.elapsed().as_secs_f64();
    // The same audio in odd-sized pieces, as decoding hands it over, gives the same frames.
    let warm = Instant::now();
    let mut stream = aligner.stream();
    for piece in samples.chunks(7_919) {
        stream.push(piece);
    }
    let streamed = stream.finish();
    let warm_s = warm.elapsed().as_secs_f64();
    assert_eq!(streamed.probs, emissions.probs, "streamed emissions differ");
    assert_eq!(streamed.db, emissions.db, "streamed energy differs");
    if let Some(i) = args.iter().position(|a| a == "--emissions") {
        let raw: Vec<u8> = emissions.probs.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(&args[i + 1], raw).unwrap();
    }
    if let Some(i) = args.iter().position(|a| a == "--reference") {
        let bytes = std::fs::read(&args[i + 1]).unwrap();
        let actual = &emissions.probs;
        assert!(!actual.is_empty());
        assert_eq!(bytes.len(), actual.len() * 4, "different frame counts");
        let reference: Vec<_> = bytes.chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let mut max_log = 0f32;
        let mut max_prob = 0f32;
        let mut sum = 0f64;
        for (&a, &b) in actual.iter().zip(&reference) {
            assert!(a.is_finite() && b.is_finite());
            max_log = max_log.max((a - b).abs());
            max_prob = max_prob.max((a.exp() - b.exp()).abs());
            sum += f64::from((a - b).abs());
        }
        let winner = |row: &[f32]| {
            row.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0
        };
        let changed = actual.chunks_exact(32).zip(reference.chunks_exact(32))
            .filter(|(a, b)| winner(a) != winner(b)).count();
        doc["comparison"] = serde_json::json!({
            "frames": emissions.frames(), "changed_winners": changed,
            "max_abs_log_p": max_log, "mean_abs_log_p": sum / actual.len() as f64,
            "max_abs_p": max_prob,
        });
    }
    let t = Instant::now();
    pm_transcribe::align::refine(&emissions, &mut words);
    let fit_s = t.elapsed().as_secs_f64();
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    doc["words"] = serde_json::to_value(&words).unwrap();
    doc["align"] = serde_json::json!({"backend": aligner.backend(), "warm_s": warm_s,
        "runtime_s": runtime_s, "align_load_s": align_load_s,
        "load_s": load_s, "emissions_s": emissions_s, "fit_s": fit_s,
        "x_realtime": samples.len() as f64 / 16000. / (emissions_s + fit_s),
        "peak_rss_mb": usage.ru_maxrss as f64 / if cfg!(target_os = "linux") { 1024. } else { 1048576. }});
    println!("{doc}");
}
