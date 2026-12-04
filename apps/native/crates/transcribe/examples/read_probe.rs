//! read_probe <16 kHz s16 mono> <words json> <ear probs (f32 frames × 32)> <out.json>:
//! the filler, restart and speaker passes of the dialogue read on a kept
//! reading's words (the fillers it heard taken out first) or any
//! transcript's words, for measuring those passes and transcript sources
//! without the app (w250). NO_EAR=1 runs without the second ear, NO_HEARD=1
//! without its hesitations in the gaps.
use pm_transcribe::{align, ear as h, perception as p, pipeline::Word, speakers};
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
    // A kept reading's words ([text, start, end, speaker]), or any
    // transcript's ({text, start, end}: Scribe's, whisper's).
    let list = v.get("words").unwrap_or(&v).as_array().expect("words");
    let mut words: Vec<Word> = list.iter().filter_map(|w| {
        let (t, a, b) = if w.is_array() { (w[0].as_str()?, w[1].as_f64()?, w[2].as_f64()?) } else { (w["text"].as_str()?, w["start"].as_f64()?, w["end"].as_f64()?) };
        if w.get("type").is_some_and(|k| k != "word") || t.trim().is_empty() {
            return None;
        }
        (!heard.iter().any(|(x, y)| (x - a).abs() < 1e-3 && (y - b).abs() < 1e-3)).then(|| Word { text: t.trim().into(), start: a, end: b, confidence: None })
    }).collect();
    let probs: Vec<f32> = std::fs::read(&args[3]).expect("probs").chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let emissions = align::Emissions { probs, db: vec![] };
    let ear = align::greedy(&emissions);
    // ALIGN=1: the words re-timed by the aligner first, as Powermove times any
    // transcript whose own times are coarse (whisper's).
    if std::env::var("ALIGN").is_ok() {
        align::refine(&emissions, &mut words);
    }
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
    let gaps: Vec<(usize, f64, f64)> = (0..words.len().saturating_sub(1)).filter(|&i| p::spoken(&words[i]) && p::spoken(&words[i + 1])).map(|i| (i, words[i].end, words[i + 1].start)).collect();
    let found = match ear_ref { Some(e) if std::env::var("NO_HEARD").is_err() => h::heard_in_gaps(&words, &gaps, e), _ => vec![] };
    let inserted = h::put_in(&mut words, &found);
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
        "heard": found.iter().map(|f| json!([f.start, f.end, f.spelled])).collect::<Vec<_>>(),
        "phantoms": phantoms,
    });
    std::fs::write(&args[4], out.to_string()).unwrap();
}
