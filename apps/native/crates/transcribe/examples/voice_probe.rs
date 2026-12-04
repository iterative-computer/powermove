//! voice_probe <16 kHz s16 mono> <words json ([{text,start,end}] or {words:[...]})>:
//! how the voice reading separates words from the gaps between them, and how
//! far word edges reach out to their sound with and without it.
use pm_transcribe::{perception as p, pipeline::Word, voice::Voice};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let raw = std::fs::read(&args[1]).expect("audio");
    let pcm: Vec<f32> = raw.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.).collect();
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&args[2]).expect("words")).expect("json");
    let list = v.get("words").unwrap_or(&v).as_array().expect("words array");
    let words: Vec<Word> = list
        .iter()
        .filter_map(|w| {
            Some(Word {
                text: w["text"].as_str()?.into(),
                start: w["start"].as_f64()?,
                end: w["end"].as_f64()?,
                confidence: None,
            })
        })
        .collect();
    let t = std::time::Instant::now();
    let voice = Voice::read(&pcm, 16000., &words);
    let levels = p::Levels::from_pcm(&pcm, 16000.);
    let room = p::room(&levels);
    println!("read {:.2} s; noise {:.1} dBFS, unvoiced from {:.1} dB; room {:?}", t.elapsed().as_secs_f64(), voice.noise_level_db, voice.unvoiced_db, room);
    if args.get(3).is_some_and(|a| a == "noisy-gaps") {
        // Reference gaps of 0.4 s or more holding noise only: no voice step,
        // and a level over the room's quiet most of the way.
        for w in words.windows(2) {
            let (a, b) = (w[0].end + 0.04, w[1].start - 0.04);
            if b - a < 0.32 {
                continue;
            }
            let steps: Vec<usize> = (voice.index(a)..voice.index(b)).collect();
            let loud = steps.iter().filter(|&&i| levels.db_at(i) > room.room_db + 6.).count();
            if steps.iter().all(|&i| !voice.at(i)) && loud * 2 >= steps.len() {
                println!("{:.2} {:.2} {:?} {:?} loud {}/{}", w[0].end, w[1].start, w[0].text, w[1].text, loud, steps.len());
            }
        }
        return;
    }
    if let Some(span) = args.get(3) {
        let (a, b) = span.split_once(':').expect("t0:t1");
        let (a, b): (f64, f64) = (a.parse().unwrap(), b.parse().unwrap());
        for i in voice.index(a)..=voice.index(b) {
            let t = i as f64 * voice.step;
            let w = words.iter().find(|w| t + 0.01 > w.start && t + 0.01 < w.end).map_or("", |w| w.text.as_str());
            println!("{t:7.2} {:6.1} dB  over {:5.1} peak {:5.1} voiced {:.2} {} {w}", levels.db_at_time(t + 0.01), voice.over_db[i], voice.peak_db[i], voice.voiced[i], if voice.at(i) { "VOICE" } else { "" });
        }
        return;
    }
    // Steps in word middles vs steps well inside gaps.
    let (mut inw, mut gap) = (vec![], vec![]);
    for i in 0..voice.len() {
        let tm = (i as f64 + 0.5) * voice.step;
        let d = words.iter().map(|w| if tm < w.start { w.start - tm } else if tm > w.end { tm - w.end } else { -1. }).fold(f64::INFINITY, f64::min);
        let w = words.iter().find(|w| tm > w.start + 0.03 && tm < w.end - 0.03);
        if w.is_some() {
            inw.push(i);
        } else if d >= 0.1 {
            gap.push(i);
        }
    }
    let share = |s: &[usize], f: &dyn Fn(usize) -> bool| s.iter().filter(|&&i| f(i)).count() as f64 / s.len().max(1) as f64;
    let speaking = room.sound_db;
    for (name, s) in [("in words", &inw), ("in gaps", &gap)] {
        let mut o: Vec<f32> = s.iter().map(|&i| voice.over_db[i]).collect();
        o.sort_by(f32::total_cmp);
        let q = |x: f64| o.get(((o.len().max(1) - 1) as f64 * x) as usize).copied().unwrap_or(0.);
        println!(
            "{name:9} n {:5}  voice {:.2}  speaking-level {:.2}  over dB p10 {:.1} p50 {:.1} p90 {:.1}  voiced {:.2}",
            s.len(),
            share(s, &|i| voice.at(i)),
            share(s, &|i| levels.db_at_time((i as f64 + 0.5) * voice.step) >= speaking),
            q(0.1),
            q(0.5),
            q(0.9),
            share(s, &|i| voice.voiced[i] >= 0.5)
        );
    }
    let mut a = words.clone();
    let mut b = words.clone();
    let lv = p::edges_on_sound(&mut a, &levels, None, &|_| false);
    let vo = p::edges_on_sound(&mut b, &levels, Some(&voice), &|_| false);
    let reach = |ws: &[Word]| -> (f64, f64) {
        let (mut e, mut s) = (vec![], vec![]);
        for (x, y) in ws.iter().zip(&words) {
            e.push(x.end - y.end);
            s.push(y.start - x.start);
        }
        e.sort_by(f64::total_cmp);
        s.sort_by(f64::total_cmp);
        (e.iter().sum::<f64>() / e.len().max(1) as f64, s.iter().sum::<f64>() / s.len().max(1) as f64)
    };
    let (le, ls) = reach(&a);
    let (ve, vs) = reach(&b);
    println!("edges by level: {} words moved, ends +{le:.3} s, starts -{ls:.3} s (mean)", lv.len());
    println!("edges by voice: {} words moved, ends +{ve:.3} s, starts -{vs:.3} s (mean)", vo.len());
    let gaps = |ws: &[Word]| ws.windows(2).filter(|w| w[1].start - w[0].end >= 0.2).count();
    println!("gaps >= 0.2 s: reference {}  level {}  voice {}", gaps(&words), gaps(&a), gaps(&b));
}
