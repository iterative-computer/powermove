//! music_probe <clip.s16> <ref.json>: the music runs read in a 16 kHz mono
//! s16le clip outside the reference's words (w251: checking the read on
//! clips with and without music beds).
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&args[1]).expect("clip");
    let pcm: Vec<f32> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.).collect();
    let r: serde_json::Value = serde_json::from_slice(&std::fs::read(&args[2]).expect("ref")).expect("json");
    let words: Vec<(f64, f64)> = r["words"].as_array().unwrap().iter().map(|w| (w["start"].as_f64().unwrap(), w["end"].as_f64().unwrap())).collect();
    if let Some(spans) = args.get(3) {
        // Ranges "a:b,c:d": the median level over the floor and flatness by half second.
        let (floor, st) = pm_transcribe::music::steps(&pcm, 16000.);
        for span in spans.split(',') {
            let (a, b) = span.split_once(':').unwrap();
            let (a, b): (f64, f64) = (a.parse().unwrap(), b.parse().unwrap());
            let mut t = a;
            while t < b {
                let mut v: Vec<(f64, f64)> = st[(t / 0.032) as usize..((t + 0.5) / 0.032) as usize].to_vec();
                v.sort_by(|x, y| x.0.total_cmp(&y.0));
                let db = v[v.len() / 2].0 - floor;
                v.sort_by(|x, y| x.1.total_cmp(&y.1));
                println!("{t:7.1}  +{db:5.1} dB  flat {:.3}", v[v.len() / 2].1);
                t += 0.5;
            }
        }
        return;
    }
    for run in pm_transcribe::music::runs(&pcm, 16000., &words) {
        println!("{:7.2}–{:7.2}  {:5.2} s  conf {:.2}  +{:.1} dB", run.start, run.end, run.end - run.start, run.confidence, run.over_noise_db);
    }
}
