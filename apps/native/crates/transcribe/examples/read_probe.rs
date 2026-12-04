//! read_probe <16 kHz s16 mono> <cached reading json> <ear probs (f32 frames × 32)> <out.json>:
//! the hesitation, restart and speaker passes of the dialogue read, run again
//! on a kept reading's words (the hesitations it heard taken out first), for
//! measuring a change to those passes without the app (w250).
use pm_transcribe::{align, hesitation as h, perception as p, pipeline::Word, speakers};
use serde_json::{Value, json};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let raw = std::fs::read(&args[1]).expect("audio");
    let pcm: Vec<f32> = raw.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.).collect();
    let kept: Value = serde_json::from_slice(&std::fs::read(&args[2]).expect("reading")).expect("json");
    let v = kept["readings"].as_object().and_then(|m| m.values().max_by_key(|_| 0)).map(|r| r["value"].clone()).unwrap_or(kept.clone());
    let heard: Vec<(f64, f64)> = v["fillers"].as_array().into_iter().flatten()
        .filter(|f| f["note"].as_str().is_some_and(|n| n.starts_with("heard, not written")))
        .map(|f| (f["start"].as_f64().unwrap_or(0.), f["end"].as_f64().unwrap_or(0.))).collect();
    let mut words: Vec<Word> = v["words"].as_array().expect("words").iter().filter_map(|w| {
        let (t, a, b) = (w[0].as_str()?, w[1].as_f64()?, w[2].as_f64()?);
        (!heard.iter().any(|(x, y)| (x - a).abs() < 1e-3 && (y - b).abs() < 1e-3)).then(|| Word { text: t.into(), start: a, end: b, confidence: None })
    }).collect();
    let probs: Vec<f32> = std::fs::read(&args[3]).expect("probs").chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let ear = align::greedy(&align::Emissions { probs, db: vec![] });
    let no_ear = std::env::var("NO_EAR").is_ok();
    let ear_ref = (!no_ear).then_some(ear.as_slice());
    let rate = 16000.;
    let levels = p::Levels::from_pcm(&pcm, rate);
    let room = p::room(&levels);
    // Words re-read from holes the ear hears nothing of.
    let holes: Vec<(f64, f64)> = v["holes"].as_array().into_iter().flatten().map(|x| (x["start"].as_f64().unwrap(), x["end"].as_f64().unwrap())).collect();
    let before = words.len();
    if let Some(ear) = ear_ref {
        let all = words.clone();
        words.retain(|w| {
            let Some((a, _)) = holes.iter().find(|(a, b)| w.start >= a - 1e-3 && w.end <= b + 1e-3) else { return true };
            let said: Vec<Word> = all.iter().filter(|x| x.end <= a + 1e-3).cloned().collect();
            !h::made_up(ear, w, &said)
        });
    }
    let phantoms = before - words.len();
    let track = h::Track::read(&pcm, rate);
    let profile = h::Profile::of(&track, &words);
    let gaps: Vec<(usize, f64, f64)> = (0..words.len().saturating_sub(1)).filter(|&i| p::spoken(&words[i]) && p::spoken(&words[i + 1])).map(|i| (i, words[i].end, words[i + 1].start)).collect();
    let found = h::heard_in_gaps(&words, &gaps, &track, &profile, ear_ref);
    let inserted: Vec<Word> = found.iter().map(|f| Word { text: "uh".into(), start: f.start, end: f.end, confidence: Some(f.confidence) }).collect();
    words.extend(inserted.iter().cloned());
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut fillers = p::fillers(&words, &levels, &pcm, rate, ear_ref);
    for f in &mut fillers {
        if let Some(i) = f.word && inserted.iter().any(|x| x.start == words[i].start) {
            f.by = "sound";
            f.note = Some("heard, not written".into());
        }
    }
    let retakes = p::retakes(&words, &levels);
    let (retakes, repeats) = p::abandoned(retakes, &words, &levels, &room);
    let spk = speakers::speakers(&words, &pcm, rate);
    let out = json!({
        "words": words.iter().zip(&spk.per_word).map(|(w, s)| json!([w.text, w.start, w.end, s])).collect::<Vec<_>>(),
        "speakers": {"count": spk.count()},
        "fillers": fillers, "retakes": retakes, "repeats": repeats,
        "heard": found.iter().map(|f| json!([f.start, f.end, f.by, f.confidence])).collect::<Vec<_>>(),
        "phantoms": phantoms,
    });
    std::fs::write(&args[4], out.to_string()).unwrap();
}
