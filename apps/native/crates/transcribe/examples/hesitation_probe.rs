//! hesitation_probe <16 kHz s16 mono> <out.tsv>: the hesitation track of a
//! recording (t, dB, aperiodicity, pitch, flux, shape), for study.
use pm_transcribe::hesitation::Track;
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let raw = std::fs::read(&args[1]).expect("audio");
    let pcm: Vec<f32> = raw.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.).collect();
    let t = std::time::Instant::now();
    let track = Track::read(&pcm, 16000.);
    eprintln!("{} frames in {:.2} s", track.frames.len(), t.elapsed().as_secs_f64());
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2]).expect("out"));
    for f in &track.frames {
        let shape: Vec<String> = f.shape.iter().map(|v| format!("{v:.1}")).collect();
        writeln!(out, "{:.2}\t{:.1}\t{:.2}\t{:.0}\t{:.1}\t{}", f.t, f.db, f.ap, if f.voiced() { f.hz } else { 0. }, f.flux, shape.join("\t")).unwrap();
    }
    // --ear <model.safetensors> <out.json>: the aligner's own decode (the second ear), whole file.
    if let Some(i) = args.iter().position(|a| a == "--ear") {
        let t = std::time::Instant::now();
        let aligner = pm_transcribe::align::Aligner::load(args[i + 1].as_ref()).expect("aligner");
        let em = aligner.emissions(&pcm);
        let words = pm_transcribe::align::greedy(&em);
        eprintln!("ear: {} words in {:.1} s", words.len(), t.elapsed().as_secs_f64());
        std::fs::write(&args[i + 2], serde_json::to_vec(&words).unwrap()).unwrap();
        let raw: Vec<u8> = em.probs.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(format!("{}.probs", args[i + 2]), raw).unwrap();
    }
}
