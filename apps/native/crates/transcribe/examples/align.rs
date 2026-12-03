//! Re-times a bakeoff JSON's words with the CTC aligner and prints the JSON
//! again with the aligner's time; with `--emissions <out>` it also writes the
//! raw log-probabilities (f32, frames × 32) for a parity check.
//!
//!   cargo run -p pm-transcribe --release --example align -- <model.safetensors> <audio.wav> <words.json>
use pm_transcribe::{align::Aligner, pipeline::Word};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let t = Instant::now();
    let aligner = Aligner::load(args[1].as_ref()).expect("aligner");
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
    let mut stream = aligner.stream();
    for piece in samples.chunks(7_919) {
        stream.push(piece);
    }
    let streamed = stream.finish();
    assert_eq!(streamed.probs, emissions.probs, "streamed emissions differ");
    assert_eq!(streamed.db, emissions.db, "streamed energy differs");
    if let Some(i) = args.iter().position(|a| a == "--emissions") {
        let raw: Vec<u8> = emissions.probs.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(&args[i + 1], raw).unwrap();
    }
    let t = Instant::now();
    pm_transcribe::align::refine(&emissions, &mut words);
    let fit_s = t.elapsed().as_secs_f64();
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    doc["words"] = serde_json::to_value(&words).unwrap();
    doc["align"] = serde_json::json!({"load_s": load_s, "emissions_s": emissions_s, "fit_s": fit_s,
        "x_realtime": samples.len() as f64 / 16000. / (emissions_s + fit_s),
        "peak_rss_mb": usage.ru_maxrss as f64 / 1048576.});
    println!("{doc}");
}
