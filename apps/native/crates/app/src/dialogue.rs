//! Dialogue perception for agents (`pm.media.dialogue`, `pm.timeline.joins`
//! and the cut gate): a recording's sound and its transcript read together
//! once and kept per file, in memory and on disk, so every later read
//! answers from cache. A word-timed transcript of a whole file is completed
//! here as it finishes: each stretch with speech but no words is read again
//! on its own and the words heard go back into the transcript.
use crate::transcription::{self, Transcript};
use pm_transcribe::{
    locate as loc,
    perception::{self as p, Levels, Room},
    pipeline::{Segment, Word},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicBool},
};

/// Bump when what a reading holds or how it is measured changes.
const VERSION: u32 = 23;
const RATE: f64 = 16000.;
/// A gap's sound read again with no words is no speech only when it runs on
/// at least this long without a break (s): longer than a missed word.
const NO_SPEECH_RUN: f64 = 1.;
/// At most this many stretches are read again per file.
const MOST_HOLES: usize = 200;

/// One file's sound, read once.
pub struct Sound {
    pub levels: Levels,
    pub room: Room,
    pub quiet: Vec<bool>,
}
impl Sound {
    fn of(levels: Levels) -> Self {
        let room = p::room(&levels);
        let quiet = p::quiet_steps(&levels, &room);
        Self {
            levels,
            room,
            quiet,
        }
    }
}
/// What a file's transcript and sound say, for one transcript model: the
/// words (the transcript's and those read again from its holes, in time
/// order) and the reading agents get.
pub struct Reading {
    pub words: Vec<Word>,
    pub recovered: Vec<Word>,
    pub value: Value,
}
impl Reading {
    /// Whether a word of this reading is a filler the read heard but no
    /// transcript wrote (w248, put in as "uh" so cuts can name it): captions
    /// show what was said in words, not these.
    pub fn heard_only(&self, w: &Word) -> bool {
        self.value["fillers"].as_array().is_some_and(|fs| {
            fs.iter().any(|f| {
                f["note"].as_str().is_some_and(|n| n.starts_with("heard, not written"))
                    && f["start"].as_f64().is_some_and(|a| (a - w.start).abs() < 1e-3)
                    && f["end"].as_f64().is_some_and(|b| (b - w.end).abs() < 1e-3)
            })
        })
    }
}
#[derive(Default)]
struct Entry {
    sound: Option<Arc<Sound>>,
    readings: HashMap<String, Arc<Reading>>,
}
static CACHE: Mutex<Option<HashMap<String, Entry>>> = Mutex::new(None);

fn cached<T>(id: &str, f: impl FnOnce(&mut Entry) -> T) -> T {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    f(cache
        .get_or_insert_with(HashMap::new)
        .entry(id.to_owned())
        .or_default())
}
/// A file as it is now: its path, size and modification time.
fn identity(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!(
        "{}|{}|{modified}|v{VERSION}",
        path.display(),
        meta.len()
    ))
}
fn disk(profile: &Path, id: &str) -> PathBuf {
    let hash = Sha256::digest(id.as_bytes());
    let name: String = hash[..10].iter().map(|b| format!("{b:02x}")).collect();
    profile
        .join("cache")
        .join("dialogue")
        .join(format!("{name}.json"))
}
fn load(profile: &Path, id: &str) -> Option<Value> {
    let bytes = std::fs::read(disk(profile, id)).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    (value["id"] == id).then_some(value)
}
/// Writes the file's sound and readings beside each other, atomically.
fn save(profile: &Path, id: &str) {
    if profile.as_os_str().is_empty() {
        return;
    }
    let value = cached(id, |e| {
        json!({"id": id,
            "levels": e.sound.as_ref().map(|s| json!(s.levels)),
            "readings": e.readings.iter().map(|(k, r)| (k.clone(), json!({
                "words": r.words, "recovered": r.recovered, "value": r.value}))).collect::<serde_json::Map<_, _>>()})
    });
    let path = disk(profile, id);
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let partial = path.with_extension("partial");
    if std::fs::write(&partial, value.to_string()).is_ok() {
        let _ = std::fs::rename(&partial, &path);
    }
}
/// What memory or the disk already holds for the file.
fn remembered(profile: &Path, id: &str) {
    if cached(id, |e| e.sound.is_some()) || profile.as_os_str().is_empty() {
        return;
    }
    let Some(value) = load(profile, id) else {
        return;
    };
    let sound = serde_json::from_value::<Levels>(value["levels"].clone())
        .ok()
        .map(|l| Arc::new(Sound::of(l)));
    let readings: HashMap<String, Arc<Reading>> = value["readings"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, r)| {
            Some((
                k.clone(),
                Arc::new(Reading {
                    words: serde_json::from_value(r["words"].clone()).ok()?,
                    recovered: serde_json::from_value(r["recovered"].clone()).ok()?,
                    value: r["value"].clone(),
                }),
            ))
        })
        .collect();
    cached(id, |e| {
        e.sound = e.sound.take().or(sound);
        for (k, r) in readings {
            e.readings.entry(k).or_insert(r);
        }
    });
}

/// The file's sound: kept, else decoded now (blocking).
pub fn sound(path: &Path, profile: &Path) -> Result<Arc<Sound>, String> {
    let id = identity(path).ok_or("The media file could not be found.")?;
    remembered(profile, &id);
    if let Some(sound) = cached(&id, |e| e.sound.clone()) {
        return Ok(sound);
    }
    let pcm = transcription::listen(path, &[])?.ok_or("This file has no audio.")?;
    let sound = Arc::new(Sound::of(Levels::from_pcm(&pcm, RATE)));
    cached(&id, |e| e.sound = Some(sound.clone()));
    save(profile, &id);
    Ok(sound)
}
/// The file's sound from `a` to `b` source seconds at the rate levels are
/// read at (16 kHz mono), its first sample at `a`; read now, not kept.
pub fn pcm(path: &Path, a: f64, b: f64) -> Option<Vec<f32>> {
    // A little before, so the resampler has settled by `a`.
    const LEAD: f64 = 0.05;
    let from = (a - LEAD).max(0.);
    let mut pcm = transcription::listen(path, &[(from, b)]).ok()??;
    let skip = (((a - from) * RATE).round() as usize).min(pcm.len());
    pcm.drain(..skip);
    Some(pcm)
}
/// The reading of a finished transcript of the whole file, kept, else
/// worked out now (blocking: it decodes the file and reads its holes again
/// on the transcription worker).
pub fn reading(
    path: &Path,
    profile: &Path,
    transcript: &Transcript,
    language: Option<String>,
    cancel: Arc<AtomicBool>,
    background: Option<transcription::Gate>,
) -> Result<Arc<Reading>, String> {
    let id = identity(path).ok_or("The media file could not be found.")?;
    remembered(profile, &id);
    let model = format!("{}|{}", transcript.model_id, transcript.timing);
    if let Some(r) = cached(&id, |e| e.readings.get(&model).cloned()) {
        return Ok(r);
    }
    let started = std::time::Instant::now();
    // Someone waits: its second looks don't queue behind another clip's import.
    let _ahead = background.is_none().then(crate::transcripts::get).flatten().map(|t| t.ahead());
    let pcm = transcription::listen(path, &[])?.ok_or("This file has no audio.")?;
    let sound = Arc::new(Sound::of(Levels::from_pcm(&pcm, RATE)));
    let (levels, room) = (&sound.levels, &sound.room);
    let heard: Vec<Word> = transcript
        .segments
        .iter()
        .flat_map(|s| s.words.iter().cloned())
        .collect();
    // The voice against this recording's own noise (w249): its quiet is the
    // room's and the noise's, so word times never run on into a street at
    // speaking level.
    // The second ear (w250): the aligner's own decode of the whole file, with
    // no words given. It hears hesitations the speech model leaves out (as
    // "a", "uh", "um"), says when a short word is the word itself and not a
    // drawn-out hesitation, and hears nothing where a re-read hole's words
    // were made up of music or noise.
    // The transcription heard it on the way; a transcript kept from before
    // that is heard here.
    let ear: Option<Vec<Word>> = transcript.ear.clone().or_else(|| {
        (transcript.timing == "word")
            .then(transcription::word_aligner)
            .flatten()
            .map(|aligner| pm_transcribe::align::greedy(&aligner.emissions(&pcm)))
    });
    let voiced = pm_transcribe::voice::Voice::read(&pcm, RATE, &heard);
    let quiet = voiced.quiet(levels, &sound.quiet);
    // Word times brought in to the sound, so the waits they covered show.
    let (mut words, on_sound) = p::on_sound(&heard, levels, &quiet);
    // Speech the transcript skipped: read again on its own, words back in.
    let holes = p::holes(&p::gaps(&words, levels, room, p::GAP_SECONDS));
    let mut reread = vec![];
    let mut recovered = vec![];
    if transcript.timing == "word" {
        for hole in holes.iter().take(MOST_HOLES) {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            let request = transcription::Request {
                path: path.to_path_buf(),
                start: Some(hole.start),
                end: Some(hole.end),
                language: language.clone(),
                word_timestamps: true,
                background: background.clone(),
                project: None,
            };
            // A second opinion from this Mac's model, never the cloud (no
            // credits for a re-read); none without a local model.
            let heard: Vec<Word> = transcription::transcribe_on_this_mac(request, cancel.clone())
                .map(|t| t.segments.into_iter().flat_map(|s| s.words).collect())
                .unwrap_or_default();
            let mut back = p::recovered(&words, *hole, heard);
            if let Some(ear) = &ear {
                let said: Vec<Word> = words.iter().filter(|w| w.end <= hole.start + 1e-3).cloned().collect();
                back.retain(|w| !pm_transcribe::ear::made_up(ear, w, &said));
            }
            reread.push(json!({"start": hole.start, "end": hole.end,
                "words": back.iter().map(|w| json!([w.text.trim(), w.start, w.end])).collect::<Vec<_>>()}));
            recovered.extend(back);
        }
    }
    // Holes left unread would be kept as holding no speech.
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Reading the dialogue was cancelled.".into());
    }
    words.extend(recovered.iter().cloned());
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    // The short-word recovery pass (w242: "I interview" read "INEV", "money
    // can't" read "money can"): a word that looks misheard, or one whose
    // "n't" a speech model drops, read again on its own sound by the
    // aligner (a contraction whose n't is there; the aligner's own decode
    // where it fits the sound far better).
    let mut reheard: Vec<Value> = vec![];
    if transcript.timing == "word"
        && let Some(aligner) = transcription::word_aligner()
    {
        let mut out: Vec<Word> = Vec::with_capacity(words.len());
        for i in 0..words.len() {
            if pm_transcribe::lifetime::closing() {
                return Err("Reading the dialogue was cancelled.".into());
            }
            let w = &words[i];
            let next = words.get(i + 1).map_or(f64::INFINITY, |n| n.start);
            let prev = if i > 0 { words[i - 1].end } else { 0. };
            if !pm_transcribe::align::worth_rehearing(w, next - w.end) {
                out.push(w.clone());
                continue;
            }
            let (a, b) = ((w.start - 0.08).max(prev).max(0.), (w.end + 0.3).min(next));
            let (x, y) = ((a * RATE).round() as usize, ((b * RATE).round() as usize).min(pcm.len()));
            let local = Word { start: w.start - a, end: w.end - a, ..w.clone() };
            let again = (y > x + 400)
                .then(|| aligner.emissions(&pcm[x..y]))
                .and_then(|em| pm_transcribe::align::rehear(&em, &local));
            match again {
                Some(r) => {
                    let now: Vec<Word> = r.words.into_iter().map(|n| Word { start: (n.start + a).max(prev), end: (n.end + a).min(next), ..n }).collect();
                    reheard.push(json!({"was": w.text.trim(), "now": now.iter().map(|n| n.text.trim()).collect::<Vec<_>>().join(" "),
                        "start": w.start, "end": w.end, "why": r.why}));
                    out.extend(now);
                }
                None => out.push(w.clone()),
            }
        }
        words = out;
    }
    // A word the aligner timed implausibly short, re-timed from the sound (w231).
    let mut lengthened: Vec<Value> = p::lengthen_short(&mut words, levels)
        .into_iter()
        .map(|(i, (a, b))| json!({"word": i, "text": words[i].text.trim(), "was": [a, b], "now": [words[i].start, words[i].end]}))
        .collect();
    // Fillers where they sound, not where the aligner put them (w244: "Um"
    // timed inside "crazy"'s tail sounds a second later, inside the time
    // given "anyways"): the neighbour gives that part up.
    let mut relocated: Vec<Value> = loc::relocate_fillers(&mut words, &pcm, RATE)
        .into_iter()
        .map(|l| json!({"word": l.word, "text": l.text, "was": l.was, "now": [l.start, l.end], "confidence": l.confidence, "note": l.note}))
        .collect();
    // A hesitation the speech model wrote as a word ("and uh follow" read
    // "and I'll follow"): a short word whose sound is one level hum shaped
    // like this speaker's own fillers. Its time is its hum's.
    let voice = loc::filler_voice(&words, &pcm, RATE);
    let mut heard_as = vec![];
    for i in 0..words.len() {
        if !p::spoken(&words[i]) {
            continue;
        }
        if let Some((hum, like, confidence)) = loc::heard_as_word(&words[i], &pcm, RATE, voice.as_ref()) {
            let w = &mut words[i];
            let was = [w.start, w.end];
            w.start = w.start.max(hum.start - 0.02);
            w.end = w.end.min(hum.end + 0.02);
            heard_as.push(p::Filler {
                start: w.start,
                end: w.end,
                by: "sound",
                text: Some(w.text.trim().into()),
                word: Some(i),
                confidence,
                pitch_hz: Some(hum.hz),
                level_db: (levels.db_at_time((hum.start + hum.end) / 2.) * 100.).round() / 100.,
                note: Some(format!(
                    "written \"{}\" ({:.2}–{:.2} s), but it sounds like this speaker's fillers: one level hum at {:.0} Hz with no glide{}; cutting word {i} cuts the filler",
                    w.text.trim(), was[0], was[1], hum.hz,
                    like.map_or(String::new(), |d| format!(", {d:.1} dB from their \"uh\""))
                )),
            });
        }
    }
    // Every word's edges out to its own sound, after the passes above
    // re-timed some (w246: "comments" ended at 69.72 while its "s" sounds to
    // 69.82, and the cut clipped it). Fillers placed on their hum keep it.
    let by_sound: std::collections::HashSet<usize> = relocated
        .iter()
        .filter_map(|r| r["word"].as_u64().map(|i| i as usize))
        .chain(heard_as.iter().filter_map(|h| h.word))
        .collect();
    // Only while the sound is voice, against this recording's own noise
    // (w249: in a street at speaking level, level alone ran edges into it).
    let mut resettled: Vec<Value> = p::edges_on_sound(&mut words, levels, Some(&voiced), &|i| by_sound.contains(&i))
        .into_iter()
        .map(|(i, was)| json!({"word": i, "text": words[i].text.trim(), "was": was, "now": [words[i].start, words[i].end]}))
        .collect();
    // A filler the speech model dropped (w248: most models write few "uh"s;
    // only some clips' transcripts carry them): a level, voiced hum in a gap
    // among the speech goes into the words as "uh", so a cut names it by
    // index like any filler. Indices read above move past the words put in.
    // After the words' edges went out to their own sound (w248: before it,
    // a word timed short left its own voiced tail in the gap, heard as a
    // hum, and the filler cut took the end of "Earth."): only a hum apart
    // from its neighbours' sound is a filler.
    // Hesitations the transcript left out, as the second ear spells them in
    // the gaps between words (w250: most of an unseen speaker's "uh"s were
    // never listed).
    let gaps_between: Vec<(usize, f64, f64)> = (0..words.len().saturating_sub(1))
        .filter(|&i| p::spoken(&words[i]) && p::spoken(&words[i + 1]))
        .map(|i| (i, words[i].end, words[i + 1].start))
        .collect();
    let hesitations = ear.as_deref().map(|e| pm_transcribe::ear::heard_in_gaps(&words, &gaps_between, e)).unwrap_or_default();
    let before_put = words.clone();
    let heard_words = pm_transcribe::ear::put_in(&mut words, &hesitations);
    if !heard_words.is_empty() {
        // Indices read above move past the words put in.
        let shift = |i: usize| i + heard_words.iter().filter(|h| h.start < before_put[i].start).count();
        for v in lengthened.iter_mut().chain(relocated.iter_mut()).chain(resettled.iter_mut()) {
            if let Some(i) = v["word"].as_u64() {
                v["word"] = json!(shift(i as usize));
            }
        }
        for f in &mut heard_as {
            f.word = f.word.map(shift);
        }
    }
    let gaps = p::gaps(&words, levels, room, p::GAP_SECONDS);
    let mut fillers = p::fillers(&words, levels, &pcm, RATE, ear.as_deref());
    fillers.retain(|f| !heard_as.iter().any(|h| h.word == f.word));
    fillers.extend(heard_as);
    for f in &mut fillers {
        if let Some(i) = f.word
            && let Some(h) = hesitations.iter().find(|h| (h.start - words[i].start).abs() < 2e-3 && (h.end - words[i].end).abs() < 2e-3)
        {
            f.by = "sound";
            f.confidence = 0.9;
            f.note = Some(format!(
                "heard, not written: the second ear (the aligner's own decode) hears \"{}\" here and the transcript has no word, put in as word {i} (\"uh\"); cutting word {i} cuts it",
                h.spelled
            ));
        }
    }
    fillers.sort_by(|a, b| a.start.total_cmp(&b.start));
    // Only deliveries that were abandoned (w250): deliberate parallels and
    // repeats said on purpose are listed apart.
    let (mut retakes, repeats) = p::abandoned(p::retakes(&words, levels), &words, levels, room);
    let read = |a: f64, b: f64| -> Option<Vec<f32>> {
        let (x, y) = ((a.max(0.) * RATE).round() as usize, (b * RATE).round() as usize);
        (x < y && x < pcm.len()).then(|| pcm[x..y.min(pcm.len())].to_vec())
    };
    p::same_word_joins(&mut retakes, &words, levels, &sound.quiet, &read);
    p::restart_candidates(&mut retakes, &words, levels, &sound.quiet);
    let cues = p::cues(&words);
    // Who says each word (speaker separation on the file's own sound).
    let speakers = pm_transcribe::speakers::speakers(&words, &pcm, RATE);
    // A gap whose sound was read again as a hole (above) and still has no
    // words holds no speech the transcript missed: music, a b-roll bed, noise
    // (w248: a 4.5 s music interlude between answers was held as "words the
    // transcript missed" in every cut and reel).
    let read_again = |g: &p::Gap| {
        let (Some(a), Some(b)) = (g.sound.runs.first(), g.sound.runs.last()) else {
            return false;
        };
        // A word the second reading still missed is under a second of sound;
        // a bed or a held note under the gap runs on longer (w248: podcast-voa's
        // "dollars", missed by both readings, was trimmed as no speech).
        let longest = g.sound.runs.iter().map(|r| r.end - r.start).fold(0., f64::max);
        transcript.timing == "word"
            && longest >= NO_SPEECH_RUN
            && holes.iter().take(MOST_HOLES).any(|h| h.start <= a.start + 1e-6 && b.end <= h.end + 1e-6)
    };
    let gaps: Vec<Value> = gaps
        .iter()
        .map(|g| {
            let again = read_again(g);
            let says = if g.sound.runs.is_empty() {
                "quiet".to_owned()
            } else if again {
                format!(
                    "{:.2} s of it sound at speaking level, read again with no words in it: music or noise, not speech",
                    g.sound.seconds
                )
            } else {
                format!(
                    "{:.2} s of it sound at speaking level that no word explains",
                    g.sound.seconds
                )
            };
            json!({"afterWord": g.after_word, "beforeWord": g.before_word, "start": g.start, "end": g.end,
                "quiet": g.sound.runs.is_empty(), "says": says, "noSpeech": again,
                "sound": g.sound.runs.iter().map(|r| [r.start, r.end]).collect::<Vec<_>>()})
        })
        .collect();
    // Music and other designed sound where nobody speaks (w251): a card's
    // bed, an intro sting. Programme structure protects it from dead-air cuts.
    let spans: Vec<(f64, f64)> = words.iter().map(|w| (w.start, w.end)).collect();
    let music: Vec<Value> = pm_transcribe::music::runs(&pcm, RATE, &spans)
        .iter()
        .map(|r| json!({"start": (r.start * 1000.).round() / 1000., "end": (r.end * 1000.).round() / 1000., "confidence": r.confidence, "overNoiseDb": r.over_noise_db}))
        .collect();
    let value = json!({
        "music": music,
        "room": room,
        // The noise the voice was read against (its level, dBFS).
        "noiseDb": voiced.noise_level_db,
        // Where the sound is voice, or over the noise's range (the cut's
        // quiet is everything else; not shown to agents).
        "voice": voiced.runs(levels),
        "words": words.iter().zip(&speakers.per_word).map(|(w, s)| json!([w.text.trim(), w.start, w.end, s])).collect::<Vec<_>>(),
        "speakers": {"count": speakers.count(), "levelsDb": speakers.levels_db, "talkSeconds": speakers.talk_seconds},
        // Words said over another voice: their times and speaker are a weak
        // read (cut edges there say so).
        "overlapped": speakers.overlapped.iter().enumerate().filter(|(_, o)| **o).map(|(i, _)| i).collect::<Vec<_>>(),
        "recoveredWords": recovered.len(),
        // Fillers heard in gaps with no word, put into `words` as "uh" (w248).
        "heardFillers": heard_words.len(),
        // Words read again on their own sound (the recovery pass): was, now, why.
        "reheard": reheard,
        "wordsOnSound": on_sound,
        "lengthened": lengthened,
        // Fillers moved to where they sound: word, was, now, why.
        "relocated": relocated,
        // Word edges put back on the sound after the passes that re-timed them.
        "resettled": resettled,
        "gaps": gaps,
        "holes": reread,
        "fillers": fillers,
        "retakes": retakes,
        // Phrases said again on purpose (a parallel, emphasis, a sentence
        // said twice): not restarts; listed so nothing heard is hidden.
        "repeats": repeats.iter().map(|r| json!({"kind": r.kind, "phrase": r.phrase,
            "deliveries": r.deliveries.iter().map(|d| json!({"fromWord": d.from_word, "toWord": d.to_word, "start": d.start, "end": d.end, "text": d.text})).collect::<Vec<_>>()})).collect::<Vec<_>>(),
        "cues": cues,
        "computeMs": started.elapsed().as_millis() as u64,
    });
    let reading = Arc::new(Reading {
        words,
        recovered,
        value,
    });
    cached(&id, |e| {
        e.sound = Some(sound.clone());
        e.readings.insert(model, reading.clone());
    });
    save(profile, &id);
    Ok(reading)
}
/// A finished transcript of the whole file with the words its holes held:
/// each stretch read again goes in as a segment of its own.
pub fn complete(
    path: &Path,
    profile: &Path,
    mut transcript: Transcript,
    language: Option<String>,
    cancel: Arc<AtomicBool>,
) -> Transcript {
    let Ok(reading) = reading(path, profile, &transcript, language, cancel, None) else {
        return transcript;
    };
    if let Ok(sound) = self::sound(path, profile) {
        let quiet = cut_quiet(&sound, Some(&reading));
        for segment in &mut transcript.segments {
            segment.words = p::on_sound(&segment.words, &sound.levels, &quiet).0;
            if let (Some(a), Some(b)) = (segment.words.first(), segment.words.last()) {
                (segment.start, segment.end) = (a.start, b.end);
            }
        }
    }
    let mut extra: Vec<Segment> = vec![];
    for w in &reading.recovered {
        match extra.last_mut() {
            Some(s) if w.start - s.end < 1. => {
                s.end = w.end;
                s.text = format!("{} {}", s.text, w.text.trim());
                s.words.push(w.clone());
            }
            _ => extra.push(Segment {
                text: w.text.trim().into(),
                start: w.start,
                end: w.end,
                words: vec![w.clone()],
            }),
        }
    }
    transcript.segments.extend(extra);
    transcript
        .segments
        .sort_by(|a, b| a.start.total_cmp(&b.start));
    transcript
}
/// A reading kept for the file under any transcript model, without working
/// one out (the gate never waits for transcription).
/// The steps a cut counts as quiet: the room's quiet, and, where the
/// reading read the voice (w249), the noise: steps that are not voice and
/// within the noise's range (a street or a fan at speaking level is no
/// word to keep whole; a breath over it stays sound).
pub fn cut_quiet(sound: &Sound, reading: Option<&Reading>) -> Vec<bool> {
    let Some(runs) = reading.and_then(|r| r.value["voice"].as_array()) else {
        return sound.quiet.clone();
    };
    let step = sound.levels.step;
    let mut voice = vec![false; sound.quiet.len()];
    for r in runs {
        if let (Some(a), Some(b)) = (r[0].as_f64(), r[1].as_f64()) {
            let j = ((b / step).round().max(0.) as usize).min(voice.len());
            let i = ((a / step).round().max(0.) as usize).min(j);
            voice[i..j].iter_mut().for_each(|v| *v = true);
        }
    }
    sound.quiet.iter().zip(&voice).map(|(q, v)| *q || !v).collect()
}
pub fn kept_reading(path: &Path, profile: &Path) -> Option<Arc<Reading>> {
    let id = identity(path)?;
    remembered(profile, &id);
    cached(&id, |e| {
        e.readings
            .iter()
            .max_by_key(|(k, _)| k.ends_with("|word"))
            .map(|(_, r)| r.clone())
    })
}

/// A clip that plays its source at one constant rate: composition seconds
/// `from..from+dur` show source `trim + (t - from) * speed`.
#[derive(Clone, Copy, Debug)]
pub struct Linear {
    pub from: f64,
    pub dur: f64,
    pub trim: f64,
    pub speed: f64,
}
impl Linear {
    pub fn source(&self, t: f64) -> f64 {
        self.trim + (t - self.from) * self.speed
    }
    pub fn composition(&self, s: f64) -> f64 {
        self.from + (s - self.trim) / self.speed
    }
    fn shows(&self, s: f64) -> bool {
        let t = self.composition(s);
        t >= self.from - 1e-6 && t <= self.from + self.dur + 1e-6
    }
}
fn round3(v: f64) -> f64 {
    (v * 1000.).round() / 1000.
}
/// A reading in a clip's composition seconds, keeping only what it shows.
/// Speakers corrected with pm.media.assignSpeaker, kept on the project's
/// media record (`[{start, end, speaker}]`, media seconds): each word whose
/// middle falls in one is that speaker's (the latest wins). The count is the
/// speakers the words now name.
pub fn assign_speakers(value: &mut Value, assigned: &Value) {
    let Some(list) = assigned.as_array().filter(|a| !a.is_empty()) else {
        return;
    };
    let Some(words) = value["words"].as_array_mut() else {
        return;
    };
    for w in words.iter_mut() {
        let (Some(a), Some(b)) = (w.get(1).and_then(Value::as_f64), w.get(2).and_then(Value::as_f64)) else {
            continue;
        };
        let mid = (a + b) / 2.;
        let hit = list.iter().rev().find(|r| {
            r["start"].as_f64().is_some_and(|s| s <= mid + 1e-3) && r["end"].as_f64().is_some_and(|e| mid <= e + 1e-3)
        });
        if let (Some(r), Some(arr)) = (hit, w.as_array_mut()) {
            arr.resize(arr.len().max(4), Value::Null);
            arr[3] = r["speaker"].clone();
        }
    }
    let named: std::collections::BTreeSet<u64> = words.iter().filter_map(|w| w.get(3).and_then(Value::as_u64)).collect();
    value["speakers"]["count"] = json!(named.len());
    value["speakers"]["assigned"] = json!(list.len());
}
pub fn in_composition(value: &Value, clip: Linear) -> Value {
    let map = |v: &Value| v.as_f64().map(|s| json!(round3(clip.composition(s))));
    let shown = |item: &Value| {
        let at = item["start"]
            .as_f64()
            .or_else(|| item.get(1).and_then(Value::as_f64));
        let to = item["end"]
            .as_f64()
            .or_else(|| item.get(2).and_then(Value::as_f64));
        match (at, to) {
            (Some(a), Some(b)) => clip.shows(a) || clip.shows(b),
            _ => true,
        }
    };
    fn walk(v: &mut Value, map: &dyn Fn(&Value) -> Option<Value>, key: &str) {
        match v {
            Value::Object(o) => {
                for (k, x) in o.iter_mut() {
                    if matches!(k.as_str(), "start" | "end") {
                        if let Some(m) = map(x) {
                            *x = m;
                        }
                    } else {
                        walk(x, map, k);
                    }
                }
            }
            Value::Array(a) => {
                for x in a.iter_mut() {
                    match key {
                        // [text, start, end]
                        "words" if x.get(1).is_some() => {
                            for i in [1, 2] {
                                if let Some(m) = map(&x[i]) {
                                    x[i] = m;
                                }
                            }
                        }
                        // [start, end]
                        "sound" => {
                            for i in [0, 1] {
                                if let Some(m) = x.get(i).and_then(map) {
                                    x[i] = m;
                                }
                            }
                        }
                        _ => walk(x, map, key),
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = value.clone();
    // Items wholly outside the clip go; words keep their indices, so they
    // are left in place.
    for key in ["gaps", "holes", "fillers", "retakes", "repeats", "cues"] {
        if let Some(a) = out[key].as_array_mut() {
            a.retain(
                |item| match item.get("deliveries").and_then(Value::as_array) {
                    Some(d) => d.iter().any(&shown),
                    None => shown(item),
                },
            );
        }
    }
    walk(&mut out, &map, "");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16 kHz mono WAV: quiet, with a tone from 1 s to 2 s.
    fn wav(path: &Path, seconds: f64) {
        let n = (seconds * RATE) as usize;
        let samples: Vec<i16> = (0..n)
            .map(|i| {
                let t = i as f64 / RATE;
                if (1.0..2.0).contains(&t) {
                    ((2. * std::f64::consts::PI * 150. * t).sin() * 9000.) as i16
                } else {
                    0
                }
            })
            .collect();
        let data = (n * 2) as u32;
        let mut b = vec![];
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&16000u32.to_le_bytes());
        b.extend_from_slice(&32000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    /// A file's sound is decoded once: the next read answers from memory,
    /// and after a restart (memory empty) from the disk, in milliseconds.
    #[test]
    fn a_files_sound_is_read_once_and_kept_on_disk() {
        let dir = std::env::temp_dir().join(pm_kernel::new_id("dialogue-cache"));
        std::fs::create_dir_all(&dir).unwrap();
        let media = dir.join("talk.wav");
        wav(&media, 3.);
        let profile = dir.join("profile");
        let first = sound(&media, &profile).unwrap();
        // 3 s in 20 ms steps (the resampler may hand back a partial last step).
        assert!((150..=151).contains(&first.levels.rms.len()), "{}", first.levels.rms.len());
        assert!(first.quiet[25] && !first.quiet[75], "{:?}", first.room);
        assert!(Arc::ptr_eq(&first, &sound(&media, &profile).unwrap()));
        let id = identity(&media).unwrap();
        CACHE.lock().unwrap().as_mut().unwrap().remove(&id);
        let started = std::time::Instant::now();
        let again = sound(&media, &profile).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_millis(200));
        assert_eq!(again.levels, first.levels);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A cancelled reading leaves holes unread: kept, their sound would pass
    /// for no speech and be cut as dead air.
    #[test]
    fn a_cancelled_reading_is_not_kept() {
        let dir = std::env::temp_dir().join(pm_kernel::new_id("dialogue-cancel"));
        std::fs::create_dir_all(&dir).unwrap();
        let media = dir.join("talk.wav");
        wav(&media, 3.);
        let profile = dir.join("profile");
        let words: Vec<Word> = [("one", 0.2, 0.4), ("two", 2.6, 2.8)]
            .map(|(text, start, end)| Word { text: text.into(), start, end, confidence: None })
            .into();
        let transcript = Transcript {
            model_id: "parakeet".into(),
            language: None,
            duration: 3.,
            segments: vec![Segment { text: "one two".into(), start: 0.2, end: 2.8, words }],
            timing: "word".into(),
            ear: None,
        };
        let cancel = Arc::new(AtomicBool::new(true));
        let read = reading(&media, &profile, &transcript, None, cancel, None);
        assert_eq!(read.err().as_deref(), Some("Reading the dialogue was cancelled."));
        assert!(kept_reading(&media, &profile).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A reading in a clip's composition seconds: times move with the clip,
    /// and what the clip doesn't show is left out.
    #[test]
    fn a_reading_maps_to_a_clips_composition_time() {
        let reading = json!({
            "words": [["one", 1.0, 1.4], ["two", 9.0, 9.4]],
            "gaps": [{"start": 1.4, "end": 2.0, "sound": [[1.5, 1.7]]}, {"start": 9.4, "end": 10.0, "sound": []}],
            "holes": [{"start": 1.4, "end": 2.0, "words": [["uh", 1.5, 1.7]]}],
            "fillers": [{"start": 1.5, "end": 1.7}],
            "retakes": [{"deliveries": [{"start": 1.0, "end": 1.4}, {"start": 9.0, "end": 9.4}]}],
            "cues": [{"start": 9.0, "end": 9.4}],
        });
        // The clip plays source 1–5 s at composition 10–14 s.
        let clip = Linear {
            from: 10.,
            dur: 4.,
            trim: 1.,
            speed: 1.,
        };
        let out = in_composition(&reading, clip);
        assert_eq!(out["words"][0], json!(["one", 10.0, 10.4]));
        assert_eq!(out["gaps"].as_array().unwrap().len(), 1);
        assert_eq!(out["gaps"][0]["sound"], json!([[10.5, 10.7]]));
        assert_eq!(out["holes"][0]["words"][0], json!(["uh", 10.5, 10.7]));
        assert_eq!(out["fillers"][0]["start"], 10.5);
        assert_eq!(out["retakes"][0]["deliveries"][0]["start"], 10.0);
        assert_eq!(out["cues"], json!([]));
    }
    #[test]
    fn assigned_speakers_override_the_read() {
        let mut v = json!({"words": [["Blood", 57.68, 57.92, 1], ["of", 57.96, 58.03, 1], ["Jesus.", 58.04, 58.32, 1], ["So", 58.42, 58.5, 1]], "speakers": {"count": 2}});
        assign_speakers(&mut v, &json!([{"start": 57.68, "end": 58.32, "speaker": 0}]));
        let who: Vec<u64> = v["words"].as_array().unwrap().iter().map(|w| w[3].as_u64().unwrap()).collect();
        assert_eq!(who, vec![0, 0, 0, 1]);
        assert_eq!(v["speakers"]["count"], 2);
        assert_eq!(v["speakers"]["assigned"], 1);
    }


    /// w248: a filler only heard (put into the words so a cut can name it) is
    /// not a word captions show; one the transcript wrote is.
    #[test]
    fn a_heard_only_filler_is_known_by_its_times() {
        let w = |t: &str, a: f64, b: f64| Word { text: t.into(), start: a, end: b, confidence: None };
        let reading = Reading {
            words: vec![w("I", 1.0, 1.2), w("uh", 1.5, 1.8), w("um", 2.5, 2.8)],
            recovered: vec![],
            value: json!({"fillers": [
                {"start": 1.5, "end": 1.8, "by": "sound", "word": 1, "note": "heard, not written: a level hum the transcript has no word for"},
                {"start": 2.5, "end": 2.8, "by": "transcript", "word": 2}
            ]}),
        };
        assert!(reading.heard_only(&reading.words[1]));
        assert!(!reading.heard_only(&reading.words[2]) && !reading.heard_only(&reading.words[0]));
    }
}
