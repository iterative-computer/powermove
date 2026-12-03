//! Dialogue perception for agents (`pm.media.dialogue`, `pm.timeline.joins`
//! and the cut gate): a recording's sound and its transcript read together
//! once and kept per file, in memory and on disk, so every later read
//! answers from cache. A word-timed transcript of a whole file is completed
//! here as it finishes: each stretch with speech but no words is read again
//! on its own and the words heard go back into the transcript.
use crate::transcription::{self, Transcript};
use pm_transcribe::{
    perception::{self as p, Levels, Room, Run},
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
const VERSION: u32 = 1;
const RATE: f64 = 16000.;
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
    Some(format!("{}|{}|{modified}|v{VERSION}", path.display(), meta.len()))
}
fn disk(profile: &Path, id: &str) -> PathBuf {
    let hash = Sha256::digest(id.as_bytes());
    let name: String = hash[..10].iter().map(|b| format!("{b:02x}")).collect();
    profile.join("cache").join("dialogue").join(format!("{name}.json"))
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
    let pcm = transcription::decode_mono(path)?;
    let sound = Arc::new(Sound::of(Levels::from_pcm(&pcm, RATE)));
    cached(&id, |e| e.sound = Some(sound.clone()));
    save(profile, &id);
    Ok(sound)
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
) -> Result<Arc<Reading>, String> {
    let id = identity(path).ok_or("The media file could not be found.")?;
    remembered(profile, &id);
    let model = format!("{}|{}", transcript.model_id, transcript.timing);
    if let Some(r) = cached(&id, |e| e.readings.get(&model).cloned()) {
        return Ok(r);
    }
    let started = std::time::Instant::now();
    let pcm = transcription::decode_mono(path)?;
    let sound = Arc::new(Sound::of(Levels::from_pcm(&pcm, RATE)));
    let (levels, room) = (&sound.levels, &sound.room);
    let heard: Vec<Word> = transcript
        .segments
        .iter()
        .flat_map(|s| s.words.iter().cloned())
        .collect();
    // Word times brought in to the sound, so the waits they covered show.
    let (mut words, on_sound) = p::on_sound(&heard, levels, &sound.quiet);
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
            };
            let heard: Vec<Word> = transcription::transcribe(request, cancel.clone(), |_| {})
                .map(|t| t.segments.into_iter().flat_map(|s| s.words).collect())
                .unwrap_or_default();
            let back = p::recovered(&words, *hole, heard);
            reread.push(json!({"start": hole.start, "end": hole.end,
                "words": back.iter().map(|w| json!([w.text.trim(), w.start, w.end])).collect::<Vec<_>>()}));
            recovered.extend(back);
        }
    }
    words.extend(recovered.iter().cloned());
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    let gaps = p::gaps(&words, levels, room, p::GAP_SECONDS);
    let fine = p::gaps(&words, levels, room, 0.15);
    let fillers = p::fillers(&words, &fine, levels, &pcm, RATE);
    let retakes = p::retakes(&words, levels);
    let cues = p::cues(&words);
    let gaps: Vec<Value> = gaps
        .iter()
        .map(|g| {
            let says = if g.sound.runs.is_empty() {
                "quiet".to_owned()
            } else {
                format!(
                    "{:.2} s of it sound at speaking level that no word explains",
                    g.sound.seconds
                )
            };
            json!({"afterWord": g.after_word, "beforeWord": g.before_word, "start": g.start, "end": g.end,
                "quiet": g.sound.runs.is_empty(), "says": says,
                "sound": g.sound.runs.iter().map(|r| [r.start, r.end]).collect::<Vec<_>>()})
        })
        .collect();
    let value = json!({
        "room": room,
        "words": words.iter().map(|w| json!([w.text.trim(), w.start, w.end])).collect::<Vec<_>>(),
        "recoveredWords": recovered.len(),
        "wordsOnSound": on_sound,
        "gaps": gaps,
        "holes": reread,
        "fillers": fillers,
        "retakes": retakes,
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
    let Ok(reading) = reading(path, profile, &transcript, language, cancel) else {
        return transcript;
    };
    if let Ok(sound) = self::sound(path, profile) {
        for segment in &mut transcript.segments {
            segment.words = p::on_sound(&segment.words, &sound.levels, &sound.quiet).0;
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
    for key in ["gaps", "holes", "fillers", "retakes", "cues"] {
        if let Some(a) = out[key].as_array_mut() {
            a.retain(|item| match item.get("deliveries").and_then(Value::as_array) {
                Some(d) => d.iter().any(shown),
                None => shown(item),
            });
        }
    }
    walk(&mut out, &map, "");
    out
}
