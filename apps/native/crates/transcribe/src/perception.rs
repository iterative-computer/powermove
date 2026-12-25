//! What a recording holds around its transcript, measured so an agent can
//! cut dialogue well: levels in 20 ms steps and the room's quiet ceiling,
//! what sounds in each gap between words, stretches with speech but no
//! words, fillers by word and by sound, phrases said again, and where a cut
//! edge can sit. These only measure: the model decides what to cut. The one
//! override is safety (`place_edge`): an edge never lands in a sounding word.
use crate::pipeline::Word;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Levels are read in 20 ms steps.
pub const STEP: f64 = 0.02;
/// A gap between words is described from this length.
pub const GAP_SECONDS: f64 = 0.4;
/// A stretch without words is read again from this length.
pub const HOLE_GAP: f64 = 1.;
/// A cut edge moves at most this far onto quiet; past it, it is held.
pub const SNAP_LIMIT: f64 = 0.12;
/// How far either side a held edge's nearest quiet is looked for.
pub const REACH: f64 = 0.75;
/// Words said in one breath: the cut goes at the deepest step within this
/// many seconds of their junction...
pub const DIP_REACH: f64 = 0.05;
/// ...when it is this far (dB) under the clip's speaking level
/// (`Clip::sound_db`) or quieter. Relative to the recording's own levels
/// (w248): the fixed −44 dBFS it replaces was 20 dB under the speech of the
/// clip it was set on, only 12 dB under a quiet studio lav's (inside words),
/// and under the room of a phone or a street interview (never reached).
pub const DIP_UNDER_SOUND_DB: f64 = 8.;
/// Words said in one breath rarely dip that deep: the cut then goes at the
/// lowest-energy point between them (this RMS window, seconds), on a zero
/// crossing, when it sits at least `DIP_BELOW_DB` under the speech either
/// side (the loudest window within `DIP_SIDE` seconds), and the join gets a short
/// centred fade (`JOIN_FADE` each side). Shallower than that, the dip is
/// inside a sounding vowel and the edge is held.
pub const DIP_WINDOW: f64 = 0.01;
pub const DIP_BELOW_DB: f64 = 6.;
pub const DIP_SIDE: f64 = 0.1;
/// A tight join needs sound at most this far over speaking level within
/// `DIP_NEAR` of the cut (its quietest 10 ms): otherwise the voice carries
/// on through the cut (a filler run into the next word's soft onset), and
/// the cut is held instead.
pub const DIP_NEAR_SOUND_DB: f64 = 2.;
pub const DIP_NEAR: f64 = 0.025;
/// A dip this close to the lowest point is as low (see `deepest_dip`).
pub const DIP_PLATEAU_DB: f64 = 2.;
pub const JOIN_FADE: f64 = 0.004;
/// The rate of the sound `Clip::pcm` reads.
pub const PCM_RATE: f64 = 16000.;
/// Phrases said again within this many seconds and words are restarts.
pub const RESTART_WITHIN_SECONDS: f64 = 12.;
/// How much of the kept side an edge's level is read over (s): the join
/// listener's measure of the voice at a cut.
pub const EDGE_APPROACH: f64 = 0.04;
pub const RESTART_WITHIN_WORDS: usize = 12;
/// A cut-off word finished within this many seconds is a stumble.
pub const STUMBLE_WITHIN_SECONDS: f64 = 3.;

/// RMS and peak (0..1) per step of a recording's 16 kHz mono sound.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Levels {
    pub step: f64,
    pub rms: Vec<f32>,
    pub peak: Vec<f32>,
    /// RMS of the sample-to-sample difference per step: over `rms`, how
    /// bright the sound is (a hiss or an "s" high, a hum low). Empty in a
    /// reading kept before w236.
    #[serde(default)]
    pub bright: Vec<f32>,
}
pub fn db(v: f64) -> f64 {
    20. * v.max(1e-10).log10()
}
fn r2(v: f64) -> f64 {
    (v * 100.).round() / 100.
}
fn r3(v: f64) -> f64 {
    (v * 1000.).round() / 1000.
}
impl Levels {
    pub fn from_pcm(pcm: &[f32], rate: f64) -> Self {
        let size = ((rate * STEP).round() as usize).max(1);
        let mut rms = Vec::with_capacity(pcm.len() / size + 1);
        let mut peak = Vec::with_capacity(rms.capacity());
        let mut bright = Vec::with_capacity(rms.capacity());
        let mut last = 0f32;
        for chunk in pcm.chunks(size) {
            let mut sum = 0f64;
            let mut diff = 0f64;
            let mut top = 0f32;
            for &v in chunk {
                sum += f64::from(v) * f64::from(v);
                diff += f64::from(v - last) * f64::from(v - last);
                last = v;
                top = top.max(v.abs());
            }
            rms.push((sum / chunk.len() as f64).sqrt() as f32);
            bright.push((diff / chunk.len() as f64).sqrt() as f32);
            peak.push(top.min(1.));
        }
        Self {
            step: size as f64 / rate,
            rms,
            peak,
            bright,
        }
    }
    pub fn duration(&self) -> f64 {
        self.rms.len() as f64 * self.step
    }
    /// The step holding time `t`, clamped to the recording.
    pub fn index(&self, t: f64) -> usize {
        ((t / self.step).floor().max(0.) as usize).min(self.rms.len().saturating_sub(1))
    }
    /// The level at time `t`, dBFS RMS.
    pub fn db_at_time(&self, t: f64) -> f64 {
        if self.rms.is_empty() {
            return -100.;
        }
        self.db_at(self.index(t))
    }
    pub fn db_at(&self, i: usize) -> f64 {
        db(f64::from(self.rms[i]))
    }
    /// 85th-percentile level of steps `from..to`, in dBFS: where speech sits.
    fn typical(&self, from: usize, to: usize) -> Option<f64> {
        let mut s: Vec<f32> = self.rms.get(from..to.min(self.rms.len()))?.to_vec();
        if s.is_empty() {
            return None;
        }
        s.sort_by(f32::total_cmp);
        Some(db(f64::from(s[(s.len() as f64 * 0.85) as usize])))
    }
}

/// The room a recording was made in, and the levels that follow from it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Room {
    /// The quietest fiftieth of steps, dBFS.
    pub room_db: f64,
    /// Where speech sits (85th percentile), dBFS.
    pub speech_db: f64,
    /// From here up, sound is at speaking level, dBFS.
    pub sound_db: f64,
    /// At or under these (RMS, peak) a step is quiet.
    pub quiet_rms: f32,
    pub quiet_peak: f32,
}
/// Steps this quiet (RMS) are digital silence (a muted or gated stretch, a
/// title card with no sound), not a room: no microphone's room sits under
/// −80 dBFS. The room is read from the recording's live steps (w248: a
/// studio answer with silent question cards read its room as −80 dBFS, so
/// its real −57 dB room counted as breaths and never as quiet).
pub const DIGITAL_SILENCE: f32 = 1e-4;
/// Quiet sits at most a studio's −40 dBFS, at most 20 dB above the room, and
/// on a noisy recording up to 3–6 dB above the room (more as the room's own
/// level moves), never as loud as speech.
pub fn room(levels: &Levels) -> Room {
    let mut sorted: Vec<f32> = levels.rms.iter().copied().filter(|v| *v > DIGITAL_SILENCE).collect();
    if sorted.len() < levels.rms.len() / 20 {
        sorted = levels.rms.clone();
    }
    sorted.sort_by(f32::total_cmp);
    let at = |q: f64| {
        sorted
            .get((sorted.len() as f64 * q) as usize)
            .map_or(1e-4, |v| f64::from(*v).max(1e-4))
    };
    let room = at(0.02);
    let room_db = db(room);
    let speech_db = levels.typical(0, levels.rms.len()).unwrap_or(-90.);
    let sound_db = sound_floor(speech_db, room_db);
    let spread = db(at(0.1)) - room_db;
    let headroom = (3. + 2. * spread).min(6.);
    let noisy = room * 10f64.powf(headroom / 20.);
    let ceiling = if noisy > 0.01 && room <= 0.063 && speech_db - room_db >= 8. {
        noisy
    } else {
        0.01
    };
    let quiet = ceiling.min(room * 10.).min(10f64.powf(sound_db / 20.));
    Room {
        room_db: r2(room_db),
        speech_db: r2(speech_db),
        sound_db: r2(sound_db),
        quiet_rms: quiet as f32,
        quiet_peak: (quiet * 5.).max(0.05) as f32,
    }
}
/// Sound counts as speaking level within 12 dB of speech, never under
/// −45 dBFS, and nearer the speech than the room.
pub fn sound_floor(speech_db: f64, room_db: f64) -> f64 {
    (speech_db - 12.).max(-45.).max((speech_db + room_db) / 2.)
}
/// Which steps are quiet: at the room's level, a lone tick between two quiet
/// steps included.
pub fn quiet_steps(levels: &Levels, room: &Room) -> Vec<bool> {
    let n = levels.rms.len();
    let mut quiet: Vec<bool> = (0..n)
        .map(|i| levels.rms[i] <= room.quiet_rms && levels.peak[i] <= room.quiet_peak)
        .collect();
    let tick = (room.quiet_rms * 1.25).max(0.0056);
    for i in 1..n.saturating_sub(1) {
        if !quiet[i] && quiet[i - 1] && quiet[i + 1] && levels.rms[i] <= tick {
            quiet[i] = true;
        }
    }
    quiet
}

/// A word that is spoken (not a sound tag like "[laughs]", not empty).
pub fn spoken(w: &Word) -> bool {
    let t = w.text.trim();
    w.end > w.start && !(t.starts_with('[') || t.starts_with('(')) && !token(t).is_empty()
}
/// A word as compared: lower case, letters and digits only.
pub fn token(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub start: f64,
    pub end: f64,
}
/// Sound at speaking level in a stretch: every run of 0.1 s or more.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GapSound {
    pub seconds: f64,
    pub runs: Vec<Run>,
}
/// Sound at `floor_db` or more between `start + edge` and `end - edge`.
pub fn gap_sound(levels: &Levels, start: f64, end: f64, edge: f64, floor_db: f64) -> GapSound {
    let (a, b) = (start + edge, end - edge);
    let mut runs = vec![];
    if b <= a || levels.rms.is_empty() {
        return GapSound::default();
    }
    let mut open: Option<f64> = None;
    let close = |open: &mut Option<f64>, at: f64, runs: &mut Vec<Run>| {
        if let Some(o) = open.take()
            && at - o >= 0.1 - 1e-6
        {
            runs.push(Run {
                start: r2(o),
                end: r2(at),
            });
        }
    };
    let first = (a / levels.step).floor().max(0.) as usize;
    for i in first..levels.rms.len() {
        let (s, e) = (
            (i as f64 * levels.step).max(a),
            ((i + 1) as f64 * levels.step).min(b),
        );
        if e <= s {
            if i as f64 * levels.step >= b {
                break;
            }
            continue;
        }
        if levels.db_at(i) >= floor_db {
            open.get_or_insert(s);
        } else {
            close(&mut open, s, &mut runs);
        }
    }
    close(&mut open, b.min(levels.duration()), &mut runs);
    GapSound {
        seconds: r2(runs.iter().map(|r| r.end - r.start).sum()),
        runs,
    }
}
/// Speaking level around a time, read five minutes at a time (a long
/// recording's level drifts).
fn speaking_at(levels: &Levels, room: &Room) -> impl Fn(f64) -> f64 {
    const CHUNK: f64 = 300.;
    let per = (CHUNK / levels.step) as usize;
    let chunks: Vec<f64> = (0..levels.rms.len().div_ceil(per.max(1)).max(1))
        .map(|c| {
            levels
                .typical(c * per, (c + 1) * per)
                .map_or(room.sound_db, |speech| sound_floor(speech, room.room_db))
        })
        .collect();
    move |t: f64| chunks[((t / CHUNK).floor().max(0.) as usize).min(chunks.len() - 1)]
}

/// A word timed shorter than this per letter (never under
/// [`SHORT_FLOOR`], at most [`SHORT_CAP`]) is implausibly short: the
/// aligner put its letters on a frame or two (w231: "I" timed 59.56–59.58
/// s on a talk over music, heard clipped at every edge tried before it).
pub const SHORT_PER_LETTER: f64 = 0.035;
pub const SHORT_FLOOR: f64 = 0.06;
pub const SHORT_CAP: f64 = 0.15;
/// The onset of a short word: where the level rises this much out of the
/// lowest point between the word before and its start (within
/// [`ONSET_REACH`] of its start).
const ONSET_RISE_DB: f64 = 6.;
const ONSET_REACH: f64 = 0.15;
/// How far past its plausible length a short word's end may go, to the
/// lowest point before the next word.
const END_REACH: f64 = 0.25;
/// The shortest a word with `text` plausibly lasts.
pub fn plausible_length(text: &str) -> f64 {
    let letters = token(text).chars().filter(|c| c.is_alphanumeric()).count();
    (SHORT_PER_LETTER * letters as f64).clamp(SHORT_FLOOR, SHORT_CAP)
}
/// Implausibly short words re-timed from the sound: the start goes back to
/// the acoustic onset (the rise of [`ONSET_RISE_DB`] out of the lowest
/// point since the word before), the end on to the word's plausible length
/// and then to the lowest point before the next word. Never into a
/// neighbour. Returns each word moved: its index and its times before.
pub fn lengthen_short(words: &mut [Word], levels: &Levels) -> Vec<(usize, (f64, f64))> {
    let mut moved = vec![];
    if levels.rms.is_empty() {
        return moved;
    }
    let order = timeline(words);
    let step = levels.step;
    for (k, &i) in order.iter().enumerate() {
        let w = words[i].clone();
        let want = plausible_length(&w.text);
        if token(&w.text).is_empty() || w.end - w.start >= want - 1e-9 {
            continue;
        }
        let prev_end = k.checked_sub(1).map_or(w.start - ONSET_REACH, |j| words[order[j]].end);
        let next_start = order.get(k + 1).map_or(w.end + END_REACH, |&j| words[j].start);
        // The onset: out of the lowest point between the word before and this start.
        let (a, b) = (levels.index(prev_end.max(w.start - ONSET_REACH)), levels.index(w.start));
        let valley = (a..=b).min_by(|&x, &y| levels.db_at(x).total_cmp(&levels.db_at(y))).unwrap_or(b);
        let start = (valley + 1..=b)
            .find(|&j| levels.db_at(j) >= levels.db_at(valley) + ONSET_RISE_DB)
            .map_or(w.start, |j| (j as f64 * step).max(prev_end).min(w.start));
        // The end: at least the plausible length, on to the lowest point before the next word.
        let mut end = w.end.max(start + want);
        if end >= next_start {
            end = next_start;
        } else {
            let (c, d) = (levels.index(end), levels.index(next_start.min(start + END_REACH)));
            if d > c {
                let low = (c..d).min_by(|&x, &y| levels.db_at(x).total_cmp(&levels.db_at(y))).unwrap_or(c);
                end = end.max(low as f64 * step).min(next_start);
            }
        }
        let (start, end) = (r3(start), r3(end));
        if (start, end) != (w.start, w.end) && end > start {
            words[i].start = start;
            words[i].end = end;
            moved.push((i, (w.start, w.end)));
        }
    }
    moved
}

/// The spoken words in time order, as indices into `words`.
fn timeline(words: &[Word]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..words.len()).filter(|&i| spoken(&words[i])).collect();
    order.sort_by(|&a, &b| words[a].start.total_cmp(&words[b].start));
    order
}

/// Words whose timing runs over quiet, brought in to their sound. A
/// quarter second or more of quiet at a word's start, or after its sound
/// began, is a wait the timing covers, not the word: some models time each
/// word up to the next one's start, which hides the pause (and any filler)
/// after it. A word quiet throughout keeps its times. A word timed late or
/// short (its sound starts up to `REACH_SOUND` before its start, or runs on
/// past its end, unbroken) takes that sound, up to the next word either
/// side: so the read, the cut and the gate all see one set of word edges on
/// the measured sound. Returns the words and how many moved.
pub fn on_sound(words: &[Word], levels: &Levels, quiet: &[bool]) -> (Vec<Word>, usize) {
    let (mut out, mut moved) = brought_in(words, levels, quiet);
    if levels.rms.is_empty() || quiet.is_empty() {
        return (out, moved);
    }
    let step = levels.step;
    let order = timeline(&out);
    let quiet_at = |t: f64| {
        let i = ((t / step).floor().max(0.) as usize).min(quiet.len() - 1);
        quiet[i]
    };
    for (k, &i) in order.iter().enumerate() {
        let before = k.checked_sub(1).map(|j| out[order[j]].end);
        let after = order.get(k + 1).map(|&j| out[j].start);
        let w = out[i].clone();
        let mut start = w.start;
        // Back from the start through unbroken sound to the quiet before it.
        if !quiet_at(w.start + step / 2.) {
            let floor = before.unwrap_or(0.).max(w.start - REACH_SOUND);
            let mut t = w.start;
            while t - step >= floor - 1e-9 && !quiet_at(t - step / 2.) {
                t -= step;
            }
            if quiet_at(t - step / 2.) && t < w.start - 1e-9 {
                start = t;
            }
        }
        let mut end = w.end;
        if !quiet_at(w.end - step / 2.) {
            let ceiling = after.unwrap_or(levels.duration()).min(w.end + REACH_SOUND);
            let mut t = w.end;
            while t + step <= ceiling + 1e-9 && !quiet_at(t + step / 2.) {
                t += step;
            }
            if quiet_at(t + step / 2.) && t > w.end + 1e-9 {
                end = t;
            }
        }
        if start != w.start || end != w.end {
            if out[i] == words[i] {
                moved += 1;
            }
            out[i].start = r3(start);
            out[i].end = r3(end);
        }
    }
    (out, moved)
}
/// How far a word's start or end reaches out to sound its timing missed.
pub const REACH_SOUND: f64 = 0.15;
/// Under a word's own loudest step by this, its sound has stopped (its
/// onset has not begun).
const WORD_RANGE_DB: f64 = 20.;
/// Each word's edges out to where its own sound starts and stops (w246:
/// "comments" read as ending at 69.72 while its "s" sounds at −24 to −31
/// dBFS to 69.82, 10 dB over the room the quiet steps measure, and the cut
/// at its end clipped it): from an edge in sound, out while the level stays
/// within `WORD_RANGE_DB` of the word's loudest step, up to `REACH_SOUND`
/// and never into a neighbour. With `voice`, only while the sound is voice
/// (w249: in a street at speaking level, edges ran 0.15 s out into the
/// noise, closed the pauses between words and held cuts the read made
/// before): see [`crate::voice`]. Words `skip` names (fillers placed on
/// their hum) stay. Returns each word moved: index, was.
pub fn edges_on_sound(
    words: &mut [Word],
    levels: &Levels,
    voice: Option<&crate::voice::Voice>,
    skip: &dyn Fn(usize) -> bool,
) -> Vec<(usize, [f64; 2])> {
    let mut out = vec![];
    if levels.rms.is_empty() {
        return out;
    }
    let step = levels.step;
    let order = timeline(words);
    for (k, &i) in order.iter().enumerate() {
        if skip(i) || !spoken(&words[i]) {
            continue;
        }
        let before = k.checked_sub(1).map_or(0., |j| words[order[j]].end);
        let after = order.get(k + 1).map_or(levels.duration(), |&j| words[j].start);
        let w = &words[i];
        let (a, b) = (levels.index(w.start), levels.index(w.end).max(levels.index(w.start) + 1));
        let loud = (a..b.min(levels.rms.len())).map(|x| levels.db_at(x)).fold(f64::NEG_INFINITY, f64::max);
        if !loud.is_finite() {
            continue;
        }
        let floor = loud - WORD_RANGE_DB;
        let sounds = |t: f64| levels.db_at_time(t) >= floor && voice.is_none_or(|v| v.at_time(t));
        let mut end = w.end;
        if sounds(end - step / 2.) {
            let ceiling = after.min(w.end + REACH_SOUND);
            while end + step <= ceiling + 1e-9 && sounds(end + step / 2.) {
                end += step;
            }
        }
        let mut start = w.start;
        if sounds(start + step / 2.) {
            let ground = before.max(w.start - REACH_SOUND).max(0.);
            while start - step >= ground - 1e-9 && sounds(start - step / 2.) {
                start -= step;
            }
        }
        if end > w.end + 1e-6 || start < w.start - 1e-6 {
            out.push((i, [w.start, w.end]));
            words[i].start = r3(start);
            words[i].end = r3(end);
        }
    }
    out
}
/// `on_sound`'s first half: quiet at a word's edges taken off it.
fn brought_in(words: &[Word], levels: &Levels, quiet: &[bool]) -> (Vec<Word>, usize) {
    const EDGE_QUIET: f64 = 0.25;
    const MIN_WORD: f64 = 0.05;
    let step = levels.step;
    let mut moved = 0;
    let out = words
        .iter()
        .map(|w| {
            if !spoken(w) || w.end - w.start < EDGE_QUIET + MIN_WORD || levels.rms.is_empty() {
                return w.clone();
            }
            let first = ((w.start / step) - 1e-6).ceil().max(0.) as usize;
            let last = (((w.end / step) + 1e-6).floor() as usize).min(quiet.len());
            if first >= last {
                return w.clone();
            }
            let mut lead = first;
            while lead < last && quiet[lead] {
                lead += 1;
            }
            let start = if (lead - first) as f64 * step >= EDGE_QUIET {
                lead as f64 * step
            } else {
                w.start
            };
            let mut end = w.end;
            let mut i = lead;
            while i < last {
                if !quiet[i] {
                    i += 1;
                    continue;
                }
                let run = i;
                while i < last && quiet[i] {
                    i += 1;
                }
                if (i - run) as f64 * step >= EDGE_QUIET {
                    end = run as f64 * step;
                    break;
                }
            }
            if (start == w.start && end == w.end) || end - start < MIN_WORD {
                return w.clone();
            }
            moved += 1;
            Word {
                start: r3(start),
                end: r3(end),
                ..w.clone()
            }
        })
        .collect();
    (out, moved)
}

/// A gap of `GAP_SECONDS` or more between words and what sounds in it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gap {
    /// The word before and after (indices into the words given).
    pub after_word: Option<usize>,
    pub before_word: Option<usize>,
    pub start: f64,
    pub end: f64,
    /// Sound at speaking level no word explains; none: quiet.
    pub sound: GapSound,
}
/// Every gap of `min` seconds or more between spoken words (and before the
/// first or after the last), with the sound at speaking level in it.
pub fn gaps(words: &[Word], levels: &Levels, room: &Room, min: f64) -> Vec<Gap> {
    let floor = speaking_at(levels, room);
    let mut out = vec![];
    let mut consider = |after: Option<usize>, before: Option<usize>, a: f64, b: f64| {
        if b - a >= min - 1e-9 {
            // A word's sound runs a little past its timing either way.
            let edge = |w: Option<usize>| if w.is_some() { 0.05 } else { 0. };
            let sound = gap_sound(levels, a + edge(after), b - edge(before), 0., floor(a));
            out.push(Gap {
                after_word: after,
                before_word: before,
                start: r2(a),
                end: r2(b),
                sound,
            });
        }
    };
    let mut cursor = 0.;
    let mut last = None;
    for i in timeline(words) {
        let w = &words[i];
        consider(last, Some(i), cursor, w.start.min(levels.duration()));
        if w.end >= cursor {
            cursor = w.end;
            last = Some(i);
        }
    }
    if last.is_some() || words.is_empty() {
        consider(last, None, cursor, levels.duration());
    }
    out
}
/// Stretches of a second or more without words that hold sound at speaking
/// level (0.4 s in all, one run of 0.25 s): speech the transcript skipped,
/// to be read again on its own. Padded 0.3 s inside the gap.
pub fn holes(gaps: &[Gap]) -> Vec<Run> {
    gaps.iter()
        .filter(|g| g.end - g.start >= HOLE_GAP - 1e-9)
        .filter(|g| g.sound.seconds >= 0.4 && g.sound.runs.iter().any(|r| r.end - r.start >= 0.25))
        .map(|g| Run {
            start: r2(g.start.max(g.sound.runs[0].start - 0.3)),
            end: r2(g.end.min(g.sound.runs.last().unwrap().end + 0.3)),
        })
        .collect()
}
/// The words heard on their own in `hole` that belong in the transcript:
/// spoken, with their middle inside the hole and clear of every word there.
pub fn recovered(words: &[Word], hole: Run, heard: Vec<Word>) -> Vec<Word> {
    heard
        .into_iter()
        .filter(spoken)
        .filter(|w| {
            let mid = (w.start + w.end) / 2.;
            mid >= hole.start
                && mid <= hole.end
                && !words
                    .iter()
                    .any(|o| spoken(o) && o.start < w.end - 0.02 && o.end > w.start + 0.02)
        })
        .collect()
}

/// A phrase said again: `length` words from `at`, said again from `next`
/// (`again` words when the second saying adds or drops one).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Restart {
    pub at: usize,
    pub length: usize,
    pub next: usize,
    pub again: Option<usize>,
}
/// A single-word stumble: a word abandoned and said in full right after
/// ("crypt cryptography", "some something"), not a word and its derivative.
fn prefix_stumble(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() || a == b || b.len() < a.len() + 3 {
        return false;
    }
    let prefix = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let (ta, tb) = (a.chars().count() - prefix, b.chars().count() - prefix);
    (ta == 0 && prefix >= 4 && tb >= 4) || (ta <= 2 && prefix >= 5 && tb >= 4)
}
/// A contraction compares as the word it starts with.
pub fn uncontract(k: &str) -> &str {
    match k {
        "ill" | "im" | "ive" | "id" => "i",
        "youll" | "youre" | "youve" | "youd" => "you",
        "theyre" | "theyll" | "theyve" => "they",
        "itll" | "its" => "it",
        "thats" => "that",
        "whats" => "what",
        "theres" => "there",
        "heres" => "here",
        "lets" => "let",
        "weve" => "we",
        "dont" => "do",
        "doesnt" => "does",
        "didnt" => "did",
        "cant" => "can",
        "wont" => "will",
        "isnt" => "is",
        "wanna" => "want",
        "gonna" => "going",
        _ => k,
    }
}
/// A word set off from the next by a mark ("views,", "Okay.", "so—").
fn marked(text: &str) -> bool {
    text.trim_end().ends_with([',', '.', '!', '?', ';', ':', '…', '-', '—'])
}
/// Whether the word at `k` (timeline order) is said on from the word before
/// it, as one unit: that word is no filler and no mark sets them apart.
fn glued(words: &[Word], order: &[usize], key: &[String], k: usize) -> bool {
    k > 0 && !key[k - 1].is_empty() && !is_filler(&key[k - 1]) && !marked(&words[order[k - 1]].text)
}
/// Two sayings of a phrase (`length` words from `at`, again from `next`)
/// as parallel items of a list: each is said on from its own head word,
/// and the second's head is all that lies between them ("1 million views,
/// 6 million views"; "red sports cars, blue sports cars"). A restart begins
/// again where the first saying began; a list says a new item each time.
/// (A clause said again with more between, "it sits in the kitchen. Like
/// it charges in the kitchen", stays a repeat to listen to.)
fn parallel(words: &[Word], order: &[usize], key: &[String], at: usize, length: usize, next: usize) -> bool {
    next == at + length + 1
        && glued(words, order, key, at)
        && glued(words, order, key, next)
        && key[at - 1] != key[next - 1]
}
/// How many words between two sayings (`length` words from `at`, again
/// from `next`) are no content of their own: an abandoned start of the
/// phrase ("150,000…" before "150,000 views"), fillers, and a word or two
/// said alone as a reset ("Okay.", set off by a mark or a pause either
/// side).
fn redone(words: &[Word], order: &[usize], key: &[String], at: usize, length: usize, next: usize) -> usize {
    let (lo, hi) = (at + length, next);
    let mut k = lo;
    let mut skipped = 0;
    let pause_before = |k: usize| k == 0 || words[order[k]].start - words[order[k - 1]].end >= RESTART_PAUSE || marked(&words[order[k - 1]].text);
    let pause_after = |k: usize| k + 1 >= order.len() || words[order[k + 1]].start - words[order[k]].end >= RESTART_PAUSE || marked(&words[order[k]].text);
    while k < hi {
        // The phrase begun and dropped.
        let prefix = (0..length).take_while(|m| k + m < hi && key[k + m] == key[at + m]).count();
        if prefix > 0 && k + prefix < hi && prefix < length {
            skipped += prefix;
            k += prefix;
            continue;
        }
        if is_filler(&key[k]) {
            skipped += 1;
            k += 1;
            continue;
        }
        // A word or two standing alone.
        if let Some(len) = (1..=2).find(|len| k + len <= hi && pause_before(k) && pause_after(k + len - 1) && (k + len == hi || pause_before(k + len))) {
            skipped += len;
            k += len;
            continue;
        }
        k += 1;
    }
    skipped
}
/// Whether the phrase (`length` words from `at`) was begun again and
/// dropped between its two sayings: the speaker abandoned an attempt, so the
/// last saying is a retake, whatever the first one finished.
fn begun_and_dropped(key: &[String], at: usize, length: usize, next: usize) -> bool {
    (at + length..next).any(|k| {
        let prefix = (0..length).take_while(|m| k + m < next && key[k + m] == key[at + m]).count();
        prefix > 0 && prefix < length
    })
}
/// The words a clause restarts on.
const SUBJECTS: [&str; 7] = ["i", "you", "we", "he", "she", "they", "it"];
/// Phrases said twice within a moment, in order: a restart, a retake left
/// beside the take that replaced it, or a deliberate parallel (which one it
/// is takes the sentence to tell). Three words or more (two with at most
/// one between); a first attempt said again with one word added or
/// dropped; a cut-off word the next saying finishes; and a single-word
/// stumble within `STUMBLE_WITHIN_SECONDS`.
pub fn restarts(words: &[Word]) -> (Vec<usize>, Vec<Restart>) {
    let order = timeline(words);
    let key: Vec<String> = order
        .iter()
        .map(|&i| uncontract(&token(&words[i].text)).to_owned())
        .collect();
    let starts: Vec<f64> = order.iter().map(|&i| words[i].start).collect();
    let ends: Vec<f64> = order.iter().map(|&i| words[i].end).collect();
    let n = key.len();
    let same = |a: usize, b: usize| !key[a].is_empty() && key[a] == key[b];
    let distinct = |a: usize, b: usize| {
        key[a..b]
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
    };
    let mut found = vec![];
    let mut paired = std::collections::HashSet::new();
    let mut i = 0;
    while i + 1 < n {
        let mut best: Option<Restart> = None;
        let mut j = i + 2;
        while j < n && j <= i + 2 * RESTART_WITHIN_WORDS + 2 {
            if !same(i, j) || paired.contains(&j) {
                j += 1;
                continue;
            }
            let mut length = 0;
            while i + length < j && j + length < n && same(i + length, j + length) {
                length += 1;
            }
            if length > 0
                && i + length + 1 == j
                && j + length < n
                && key[i + length].len() >= 3
                && key[j + length].len() > key[i + length].len()
                && key[j + length].starts_with(&key[i + length])
            {
                length += 1;
            }
            // What lies between the sayings that is no content of its own
            // doesn't separate them: an abandoned start of the phrase, a
            // filler, or a word or two said alone as a reset ("Okay.")
            // (w258: "150,000 views. 150,000… Okay. 150,000 views" was
            // missed).
            let between = j - (i + length) - redone(words, &order, &key, i, length, j);
            let d = distinct(i, i + length);
            // Parallel items, not a restart: each saying is said on from a
            // head of its own ("1 million views, 6 million views"): the
            // phrase ends an item each time, nothing was abandoned (w258).
            if parallel(words, &order, &key, i, length, j) {
                j += 1;
                continue;
            }
            if between <= RESTART_WITHIN_WORDS
                && starts[j] - ends[i + length - 1] <= RESTART_WITHIN_SECONDS
                && ((length >= 3 && d >= 2) || (length == 2 && d == 2 && between <= 1))
            {
                if best.is_none_or(|b| length > b.length) {
                    best = Some(Restart {
                        at: i,
                        length,
                        next: j,
                        again: None,
                    });
                }
                j += 1;
                continue;
            }
            // The whole first attempt again, with a word slipped in or left
            // out after its first word.
            for (skip_a, skip_b) in [(0, 1), (1, 0)] {
                let (mut a, mut b, mut more) = (i + length + skip_a, j + length + skip_b, 0);
                while a < j && b < n && same(a, b) {
                    a += 1;
                    b += 1;
                    more += 1;
                }
                if a != j
                    || length + more < 3
                    || more < 1
                    || distinct(i, j) < 2
                    || starts[j] - ends[j - 1] > RESTART_WITHIN_SECONDS
                {
                    continue;
                }
                if best.is_none_or(|bst| j - i > bst.length) {
                    best = Some(Restart {
                        at: i,
                        length: j - i,
                        next: j,
                        again: Some(b - j),
                    });
                }
                break;
            }
            j += 1;
        }
        // One word dropped and said again once its clause restarts on its
        // subject: "never, [pause] I never stop going" (w237: neither
        // delivery was in the read, and both played).
        if best.is_none()
            && i + 2 < n
            && same(i, i + 2)
            && key[i].len() >= 3
            && SUBJECTS.contains(&key[i + 1].as_str())
            && !paired.contains(&(i + 2))
            && !closes(&words[order[i]].text)
            && (starts[i + 1] - ends[i] >= 0.15 || words[order[i]].text.trim_end().ends_with(','))
        {
            best = Some(Restart {
                at: i,
                length: 1,
                next: i + 2,
                again: None,
            });
        }
        if best.is_none()
            && !paired.contains(&(i + 1))
            && !key[i + 1].is_empty()
            && starts[i + 1] >= ends[i] - 0.05
            && starts[i + 1] - ends[i] <= STUMBLE_WITHIN_SECONDS
            && prefix_stumble(&key[i], &key[i + 1])
        {
            best = Some(Restart {
                at: i,
                length: 1,
                next: i + 1,
                again: None,
            });
        }
        match best {
            Some(b) => {
                found.push(b);
                paired.insert(b.next);
                i = b.at + b.length;
            }
            None => i += 1,
        }
    }
    (order, found)
}
/// One saying of a retake group.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub from_word: usize,
    pub to_word: usize,
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Where its words sit (85th percentile), dBFS.
    pub level_db: Option<f64>,
}
/// A phrase said more than once, every saying in order.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Retake {
    pub kind: &'static str,
    pub phrase: String,
    pub deliveries: Vec<Delivery>,
    /// "high": said again where the first saying broke off; "low": the
    /// first saying finished its sentence (or ran on several words) before
    /// the phrase came back, which is as often a clarification or emphasis
    /// as a retake. A low one is a repeat, possibly deliberate: listen
    /// before cutting.
    pub confidence: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<&'static str>,
    /// The joins a cut of one saying makes onto the next that begins with
    /// the same word: whether they match on their sound (`same_word_joins`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub same_word: Vec<SameWordJoin>,
    /// The ways to cut it, in the order the cut gate tries them
    /// (`restart_candidates`), read from the words and quiet alone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<RestartCandidate>,
}
/// A cut of saying `deliveries[0]` up to saying `deliveries[1]` (indices in
/// the group), both beginning with `word`: `capable` when the two match on
/// their sound (`r` at least `SAME_WORD_R`), so the cut gate can join them
/// at the matched onsets (`offset` seconds apart) where no quiet or dip is;
/// `runsTogether` when an edge of that cut has no quiet to sit in.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SameWordJoin {
    pub deliveries: [usize; 2],
    pub word: String,
    pub r: f64,
    pub offset: f64,
    pub capable: bool,
    pub runs_together: bool,
}
/// A pause before a clause begun again on its first word, for it to read
/// as a restart (seconds).
pub const RESTART_PAUSE: f64 = 0.3;
const RESTARTED_CLAUSE: &str = "begun again on the same word after a pause: the first saying was dropped after a word or few. The second saying, or the first kept with the second's repeat cut (candidate c), reads whole.";
const POSSIBLY_DELIBERATE: &str = "repeat (possibly deliberate): the first saying finished its sentence before the phrase came back, as a clarification or emphasis does. Listen before cutting.";
/// Restarts as retake groups: each saying with its words and level. A
/// first saying runs to where the next begins (what a cut of it takes);
/// a third saying of the same phrase joins the group.
pub fn retakes(words: &[Word], levels: &Levels) -> Vec<Retake> {
    let (order, found) = restarts(words);
    let text = |a: usize, b: usize| {
        order[a..b]
            .iter()
            .map(|&i| words[i].text.trim())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let delivery = |a: usize, b: usize| {
        let b = b.max(a + 1).min(order.len());
        let mut samples: Vec<f32> = vec![];
        for &i in &order[a..b] {
            let w = &words[i];
            if levels.rms.is_empty() {
                break;
            }
            let (x, y) = (levels.index(w.start), levels.index(w.end));
            samples.extend_from_slice(&levels.rms[x..=y.max(x)]);
        }
        samples.sort_by(f32::total_cmp);
        Delivery {
            from_word: order[a],
            to_word: order[b - 1],
            start: r3(words[order[a]].start),
            end: r3(words[order[b - 1]].end),
            text: text(a, b),
            level_db: (!samples.is_empty()).then(|| {
                r2(db(f64::from(
                    samples[(samples.len() as f64 * 0.85) as usize],
                )))
            }),
        }
    };
    let keys: Vec<String> = order.iter().map(|&i| uncontract(&token(&words[i].text)).to_owned()).collect();
    let mut groups: Vec<(Retake, usize)> = vec![];
    for r in found {
        let again = r.again.unwrap_or(r.length);
        let second = delivery(r.next, r.next + again);
        if let Some((group, last)) = groups.iter_mut().find(|(_, last)| *last == r.at) {
            // A third saying of the phrase.
            group
                .deliveries
                .last_mut()
                .unwrap()
                .clone_from(&delivery(r.at, r.next));
            group.deliveries.push(second);
            *last = r.next;
            continue;
        }
        // A word dropped before its clause restarts (r.length 1, its subject
        // between) is only that word: the subject plays once, after it.
        let first = if r.length == 1 && r.next > r.at + 1 { delivery(r.at, r.at + 1) } else { delivery(r.at, r.next) };
        // The first saying ran on and closed a sentence before the phrase
        // came back: maybe a clarification, not a retake.
        // Unless the phrase was begun and dropped in between: then the last
        // saying redoes it (w258: "150,000 views. 150,000… Okay. 150,000
        // views", the hat-on take).
        let redo = begun_and_dropped(&keys, r.at, r.length, r.next);
        let ran_on = !redo
            && (r.next - (r.at + r.length) > 3 || order[r.at..r.next].iter().any(|&i| closes(&words[i].text)));
        let kind = if ran_on {
            "repeat"
        } else if r.length == 1 {
            "stumble"
        } else {
            "restart"
        };
        groups.push((
            Retake {
                kind,
                phrase: text(r.at, r.at + r.length),
                deliveries: vec![first, second],
                confidence: if ran_on { "low" } else { "high" },
                note: ran_on.then_some(POSSIBLY_DELIBERATE),
                same_word: vec![],
                candidates: vec![],
            },
            r.next,
        ));
    }
    // The same word twice in a row within `STUMBLE_WITHIN_SECONDS` ("I I",
    // "okay, okay", "hi. Hi."): a repeat.
    for k in 0..order.len().saturating_sub(1) {
        let (a, b) = (&words[order[k]], &words[order[k + 1]]);
        let (ka, kb) = (token(&a.text), token(&b.text));
        if !ka.is_empty()
            && ka == kb
            && b.start - a.end <= STUMBLE_WITHIN_SECONDS
            && !is_filler(&ka)
        {
            let covered = groups.iter().any(|(g, _)| {
                g.deliveries
                    .iter()
                    .any(|d| d.start <= a.start + 1e-6 && d.end >= b.end - 1e-6)
            });
            if !covered {
                groups.push((
                    Retake {
                        kind: "repeat",
                        phrase: a.text.trim().to_owned(),
                        deliveries: vec![delivery(k, k + 1), delivery(k + 1, k + 2)],
                        confidence: "high",
                        note: None,
                        same_word: vec![],
                        candidates: vec![],
                    },
                    k + 1,
                ));
            }
        }
    }
    // A clause begun, dropped after a word or three, and begun again on the
    // same word after a pause ("I actually … I read now"): a restart.
    for k in 0..order.len() {
        let key = |i: usize| uncontract(&token(&words[order[i]].text)).to_owned();
        if key(k).is_empty() || is_filler(&key(k)) {
            continue;
        }
        for j in k + 2..(k + 5).min(order.len()) {
            if key(j) != key(k) {
                continue;
            }
            let (a, b) = (&words[order[j - 1]], &words[order[j]]);
            let pause = b.start - a.end;
            if pause < RESTART_PAUSE
                || b.start - words[order[k]].end > STUMBLE_WITHIN_SECONDS
                || order[k..j].iter().any(|&i| closes(&words[i].text))
            {
                break;
            }
            let covered = groups.iter().any(|(g, _)| {
                g.deliveries.iter().any(|d| {
                    d.start <= words[order[k]].start + 1e-6 && d.end >= words[order[k]].end - 1e-6
                        || d.start <= b.start + 1e-6 && d.end >= b.end - 1e-6
                })
            });
            if !covered {
                let again = (j + (j - k)).min(order.len());
                groups.push((
                    Retake {
                        kind: "restart",
                        phrase: words[order[k]].text.trim().to_owned(),
                        deliveries: vec![delivery(k, j), delivery(j, again)],
                        confidence: "high",
                        note: Some(RESTARTED_CLAUSE),
                        same_word: vec![],
                        candidates: vec![],
                    },
                    j,
                ));
            }
            break;
        }
    }
    let mut out: Vec<Retake> = groups.into_iter().map(|(g, _)| g).collect();
    out.sort_by(|a, b| a.deliveries[0].start.total_cmp(&b.deliveries[0].start));
    // Candidates that overlap ("that that works, that works" found as a
    // repeat and as a restart) are one group: the stronger one's sayings
    // (restart over stumble over repeat, then the longer), with the other's
    // that don't overlap them, in order.
    let position = |w: usize| order.iter().position(|&i| i == w).unwrap_or(0);
    let said = |d: &Delivery| (position(d.from_word), position(d.to_word) + 1);
    let span = |r: &Retake| (r.deliveries[0].start, r.deliveries.last().unwrap().end);
    let rank = |r: &Retake| {
        let kind = match r.kind {
            "restart" => 2,
            "stumble" => 1,
            _ => 0,
        };
        (kind, ((span(r).1 - span(r).0) * 1000.).round() as i64)
    };
    let mut merged: Vec<Retake> = vec![];
    for g in out {
        let Some(last) = merged
            .last_mut()
            .filter(|m| span(&g).0 < span(m).1 - 1e-6)
        else {
            merged.push(g);
            continue;
        };
        let (mut main, other) = if rank(&g) > rank(last) {
            (g, last.clone())
        } else {
            (last.clone(), g)
        };
        for d in other.deliveries {
            let (a, b) = said(&d);
            if main.deliveries.iter().all(|m| {
                let (x, y) = said(m);
                b <= x || a >= y
            }) {
                main.deliveries.push(d);
            }
        }
        main.deliveries.sort_by(|x, y| x.start.total_cmp(&y.start));
        *last = main;
    }
    merged
}
/// Laughter written as words ("ha ha ha"): said again, but nothing abandoned.
const LAUGHS: &[&str] = &["ha", "haha", "hah", "heh", "hehe", "hahaha"];
/// A word cut off as it was said: much shorter than any plausible saying of
/// it, or its sound stopping dead (from speaking level to this many dB under
/// within two steps of its end) before a pause.
pub const CUT_OFF_DROP_DB: f64 = 15.;
pub fn cut_off(w: &Word, next: Option<&Word>, levels: &Levels, room: &Room) -> bool {
    if w.end - w.start < plausible_length(&w.text) * 0.8 {
        return true;
    }
    if levels.rms.is_empty() || next.is_some_and(|n| n.start - w.end < CUT_OFF_PAUSE) {
        return false;
    }
    let last = levels.db_at(levels.index(w.end - 0.03));
    let after = levels.db_at(levels.index(w.end + 0.03));
    last >= room.speech_db - 12. && after <= last - CUT_OFF_DROP_DB
}
/// A word cut off is followed by a pause at least this long (s): the
/// speaker stopped.
pub const CUT_OFF_PAUSE: f64 = 0.15;
/// Words said twice on purpose, for emphasis ("very, very", "no, no").
const DOUBLED: &[&str] = &["very", "really", "no", "yes", "yeah", "bye", "wow", "much", "many"];
/// Which retake groups abandon a delivery (w250: agents stopped trusting
/// a read that listed deliberate parallels as restarts). Kept: a delivery
/// that is the repeated phrase and no more ("I, I", "it's been a, it's been
/// a"), or one whose further words break off (the last cut off, or followed
/// by a filler or a cue to start over). Set apart: a first saying that ran
/// on and finished (a low-confidence repeat), a complete parallel phrase
/// ("to little girls, to little kids", "the energy flow, the energy..."),
/// laughter, a word doubled for emphasis ("very, very"), and one sentence
/// said twice ("hi. Hi,"). Returns (restarts,
/// repeats said on purpose).
pub fn abandoned(groups: Vec<Retake>, words: &[Word], levels: &Levels, room: &Room) -> (Vec<Retake>, Vec<Retake>) {
    let (mut kept, mut apart) = (vec![], vec![]);
    let next_after = |i: usize| -> Option<&Word> {
        let end = words[i].end;
        words.iter().filter(|w| spoken(w) && w.start >= end - 1e-6).min_by(|a, b| a.start.total_cmp(&b.start))
    };
    for g in groups {
        let phrase: Vec<String> = g.phrase.split_whitespace().map(token).filter(|t| !t.is_empty()).collect();
        let on_purpose = !phrase.is_empty() && phrase.iter().all(|t| LAUGHS.contains(&t.as_str()) || (phrase.len() == 1 && DOUBLED.contains(&t.as_str())));
        let gives_up = g.deliveries[..g.deliveries.len() - 1].iter().any(|d| {
            let said: Vec<usize> = (d.from_word..=d.to_word.min(words.len().saturating_sub(1)))
                .filter(|&i| spoken(&words[i]) && !is_filler(&token(&words[i].text)))
                .collect();
            let Some(&last) = said.last() else { return true };
            // One sentence said twice: the first closes before the second.
            if said.len() == phrase.len() && closes(&words[last].text) && phrase.len() <= 2 {
                return false;
            }
            if said.len() <= phrase.len() {
                return true;
            }
            // Its further words start the phrase's end over ("so what I
            // what I started"): a restart inside it.
            let tail: Vec<&String> = phrase.iter().rev().take(2).collect();
            if said[phrase.len()..].iter().any(|&i| tail.contains(&&token(&words[i].text))) {
                return true;
            }
            // A complete phrase the transcript closed ("to little girls,",
            // "the energy flow,"): a parallel, not a restart.
            if words[last].text.trim_end().ends_with([',', '.', '?', '!', ';', ':']) {
                return false;
            }
            let then = next_after(d.to_word.min(words.len() - 1));
            cut_off(&words[last], then, levels, room)
                || then.is_some_and(|n| is_filler(&token(&n.text)))
                || d.to_word != last && (last + 1..=d.to_word).any(|i| is_filler(&token(&words[i].text)))
        });
        if g.confidence == "low" || on_purpose || !gives_up {
            apart.push(g);
        } else {
            kept.push(g);
        }
    }
    (kept, apart)
}
/// For each retake group, the cuts of one saying up to the next that begin
/// on the same word, matched on their sound (`read`: source seconds to
/// sound at `PCM_RATE`).
pub fn same_word_joins(
    groups: &mut [Retake],
    words: &[Word],
    levels: &Levels,
    quiet: &[bool],
    read: &dyn Fn(f64, f64) -> Option<Vec<f32>>,
) {
    let order = timeline(words);
    let key = |w: &Word| uncontract(&token(&w.text)).to_owned();
    // Quiet anywhere from where the word before ends to where this one starts.
    let quiet_before = |at: usize| {
        let p = order.iter().position(|&i| i == at).unwrap_or(0);
        let start = words[at].start;
        let end = p.checked_sub(1).map_or(start - 0.3, |k| words[order[k]].end);
        if levels.rms.is_empty() {
            return true;
        }
        (levels.index((end.min(start) - 0.02).max(0.))..=levels.index(start + 0.02))
            .any(|i| quiet.get(i) == Some(&true))
    };
    for g in groups.iter_mut() {
        for k in 0..g.deliveries.len().saturating_sub(1) {
            let (a, b) = (g.deliveries[k].from_word, g.deliveries[k + 1].from_word);
            if key(&words[a]).is_empty() || key(&words[a]) != key(&words[b]) {
                continue;
            }
            let Some(m) = same_word(read, &words[a], &words[b]) else {
                continue;
            };
            g.same_word.push(SameWordJoin {
                deliveries: [k, k + 1],
                word: words[b].text.trim().to_owned(),
                r: m.r,
                offset: m.lag,
                capable: m.matched(),
                runs_together: !(quiet_before(a) && quiet_before(b)),
            });
        }
    }
}
/// One way to cut a restart, as the dialogue read lists it in advance
/// (no listening; the gate places and listening hears the one cut).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestartCandidate {
    /// a: join on the same word, b: cut the first delivery, c: cut the
    /// second's repeat keeping the first, d: the whole false start back to
    /// its phrase's start, e: at the deepest point between the deliveries.
    pub alt: &'static str,
    pub does: &'static str,
    /// What it cuts (source seconds, between the words either side; e ends
    /// where the gate finds the dip, at most this far).
    pub cut: [f64; 2],
    pub text: String,
    /// What plays across the join once it's cut.
    pub reads: String,
    /// Every word it drops is said again nearby (or is a filler or joiner).
    pub keeps_every_word: bool,
    /// Quiet in the gap at each edge (a and e cut where words run together).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quiet: Option<[bool; 2]>,
}
/// Words a first delivery may add that still fit before the second's
/// continuation ("I actually | I read now" → "I actually read now").
const INSERTABLE: &[&str] = &[
    "actually", "really", "just", "also", "even", "still", "literally", "basically", "honestly",
    "definitely", "totally", "probably", "truly", "seriously", "genuinely", "usually",
];
/// Joiners and fillers whose loss nobody hears.
const JOINERS: &[&str] = &["and", "but", "so", "or", "like", "um", "uh", "uhm", "er", "erm", "ah", "well", "hmm", "mm"];
/// For each retake group, the ways to cut its first saying up to its
/// second, in the order the cut gate tries them: the same-word join (when
/// the sayings start on one word and match), the first saying, the
/// second's repeat keeping a clean first, the whole false start back to
/// where its phrase begins, and the deepest point between them; those that
/// keep every word first.
pub fn restart_candidates(groups: &mut [Retake], words: &[Word], levels: &Levels, quiet: &[bool]) {
    let order = timeline(words);
    let pos = |w: usize| order.iter().position(|&i| i == w);
    let key = |k: usize| uncontract(&token(&words[order[k]].text)).to_owned();
    let quiet_in = |a: f64, b: f64| {
        !levels.rms.is_empty() && (levels.index(a.min(b).max(0.))..=levels.index(a.max(b).max(0.))).any(|i| quiet.get(i) == Some(&true))
    };
    let text = |a: usize, b: usize| order[a..b].iter().map(|&i| words[i].text.trim()).collect::<Vec<_>>().join(" ");
    let gap = |a: usize, b: usize| (words[order[a]].end + words[order[b]].start) / 2.;
    for g in groups.iter_mut() {
        if g.deliveries.len() < 2 {
            continue;
        }
        let (Some(f0), Some(f1), Some(s0), Some(s1)) = (
            pos(g.deliveries[0].from_word),
            pos(g.deliveries[0].to_word),
            pos(g.deliveries[1].from_word),
            pos(g.deliveries[1].to_word),
        ) else {
            continue;
        };
        if f0 == 0 || s0 != f1 + 1 {
            continue;
        }
        let n = order.len();
        let near: std::collections::HashSet<String> =
            (f0.saturating_sub(6)..f0).chain(s0..(s1 + 5).min(n)).map(key).collect();
        let keeps = |a: usize, b: usize| (a..b).all(|k| JOINERS.contains(&key(k).as_str()) || near.contains(&key(k)));
        let reads = |before: usize, after: usize| format!("{} | {}", text(before.saturating_sub(2), before + 1), text(after, (after + 3).min(n)));
        let mut out = vec![];
        let capable = g.same_word.iter().find(|j| j.deliveries == [0, 1]);
        if let Some(j) = capable.filter(|j| j.capable && j.runs_together) {
            out.push(RestartCandidate { alt: "a", does: "join the two deliveries on the same word", cut: [r3(words[order[f0]].start), r3(words[order[f0]].start + j.offset)],
                text: text(f0, s0), reads: reads(f0 - 1, s0), keeps_every_word: keeps(f0, s0), quiet: None });
        }
        out.push(RestartCandidate { alt: "b", does: "cut the first delivery", cut: [r3(gap(f0 - 1, f0)), r3(gap(f1, s0))], text: text(f0, s0), reads: reads(f0 - 1, s0),
            keeps_every_word: keeps(f0, s0), quiet: Some([quiet_in(words[order[f0 - 1]].end, words[order[f0]].start), quiet_in(words[order[f1]].end, words[order[s0]].start)]) });
        // c: the first is clean (no word doubled in it) and starts as the
        // second does; what it adds past their shared start fits before the
        // second's next word.
        let clean = (f0 + 1..=f1).all(|k| key(k) != key(k - 1));
        if clean && key(f0) == key(s0) {
            let mut k = 1;
            while f0 + k <= f1 && s0 + k < n && key(f0 + k) == key(s0 + k) {
                k += 1;
            }
            if s0 + k < n && (f0 + k..=f1).all(|i| INSERTABLE.contains(&key(i).as_str())) {
                out.push(RestartCandidate { alt: "c", does: "cut the second delivery's repeat, keeping the first", cut: [r3(gap(f1, s0)), r3(gap(s0 + k - 1, s0 + k))],
                    text: text(s0, s0 + k), reads: reads(f1, s0 + k), keeps_every_word: true,
                    quiet: Some([quiet_in(words[order[f1]].end, words[order[s0]].start), quiet_in(words[order[s0 + k - 1]].end, words[order[s0 + k]].start)]) });
            }
        }
        // d: back to where the phrase begins.
        let mut start = f0;
        while start > 0 && f0 - start < 6 {
            let (prev, here) = (&words[order[start - 1]], &words[order[start]]);
            if closes(&prev.text) || prev.text.trim().ends_with([',', ';', ':']) || here.start - prev.end >= 0.15 {
                break;
            }
            start -= 1;
        }
        if start < f0 && start > 0 {
            out.push(RestartCandidate { alt: "d", does: "cut the whole false start, back to where its phrase begins", cut: [r3(gap(start - 1, start)), r3(gap(f1, s0))],
                text: text(start, s0), reads: reads(start - 1, s0), keeps_every_word: keeps(start, s0),
                quiet: Some([quiet_in(words[order[start - 1]].end, words[order[start]].start), quiet_in(words[order[f1]].end, words[order[s0]].start)]) });
        }
        out.push(RestartCandidate { alt: "e", does: "cut at the deepest point between the deliveries", cut: [r3(gap(f0 - 1, f0)), r3(words[order[s0]].start)], text: text(f0, s0), reads: reads(f0 - 1, s0),
            keeps_every_word: keeps(f0, s0), quiet: None });
        // Every word kept first, each group in order.
        out.sort_by_key(|c| !c.keeps_every_word);
        g.candidates = out;
    }
}
/// A word that ends a sentence ("kitchen.", "right?"); trailing off
/// ("started...") does not.
fn closes(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['"', '\'', '”', '’', ')']);
    t.ends_with(['.', '?', '!']) && !t.ends_with("..")
}
/// Words a speaker says when they abandon a take.
const CUES: &[&str] = &[
    "let me start over",
    "start over",
    "start again",
    "try that again",
    "one more time",
    "take two",
    "from the top",
    "scratch that",
    "let me rephrase",
    "where was i",
    "hold on",
    "sorry",
    "wait",
];
/// A cue stands as its own phrase when it ends on a mark ("sorry,", "start
/// over.") or a pause this long (s), or ends the recording: "wait until you
/// see" or "I'm sorry to hear that" say the words without abandoning anything.
pub const CUE_PAUSE: f64 = 0.25;
/// Where a speaker says they are starting over or stopping ("let me start
/// over", "sorry, hold on"): a retake often begins after one. Only where the
/// words stand as their own phrase (`CUE_PAUSE`, w248).
pub fn cues(words: &[Word]) -> Vec<Value> {
    let order = timeline(words);
    let keys: Vec<String> = order.iter().map(|&i| token(&words[i].text)).collect();
    let mut out = vec![];
    let mut k = 0;
    while k < keys.len() {
        let alone = |len: usize| {
            let last = &words[order[k + len - 1]];
            let marked = last.text.trim_end().ends_with([',', '.', '!', '?', ';', ':', '…', '-', '—']);
            marked || order.get(k + len).is_none_or(|&n| words[n].start - last.end >= CUE_PAUSE)
        };
        let hit = CUES.iter().find_map(|cue| {
            let parts: Vec<&str> = cue.split(' ').collect();
            (k + parts.len() <= keys.len()
                && parts.iter().enumerate().all(|(j, p)| keys[k + j] == *p)
                && alone(parts.len()))
            .then_some(parts.len())
        });
        match hit {
            Some(len) => {
                let (a, b) = (order[k], order[k + len - 1]);
                out.push(json!({"text": order[k..k + len].iter().map(|&i| words[i].text.trim()).collect::<Vec<_>>().join(" "),
                    "fromWord": a, "toWord": b, "start": r3(words[a].start), "end": r3(words[b].end)}));
                k += len;
            }
            None => k += 1,
        }
    }
    out
}

/// Filler words a transcript writes.
pub fn is_filler(token: &str) -> bool {
    matches!(
        token,
        "um" | "umm"
            | "uhm"
            | "uh"
            | "uhh"
            | "er"
            | "erm"
            | "ah"
            | "ahh"
            | "hmm"
            | "hm"
            | "mm"
            | "mmm"
            | "eh"
            | "huh"
    )
}
/// Eight sums side by side, which the compiler turns into vector code.
fn dot(a: &[f64], b: &[f64]) -> f64 {
    let mut lanes = [0f64; 8];
    let ((a, rest_a), (b, rest_b)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (x, y) in a.iter().zip(b) {
        for k in 0..8 {
            lanes[k] += x[k] * y[k];
        }
    }
    lanes.iter().sum::<f64>() + rest_a.iter().zip(rest_b).map(|(x, y)| x * y).sum::<f64>()
}
/// How periodic a moment of sound is and at what pitch: normalized
/// autocorrelation over a 40 ms window at 16 kHz, pitch 60–500 Hz.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pitch {
    pub voiced: f32,
    pub hz: f32,
}
pub fn pitch(pcm: &[f32], rate: f64, t: f64) -> Pitch {
    let window = (rate * 0.04) as usize;
    let (lo, hi) = ((rate / 500.) as usize, (rate / 60.) as usize);
    let centre = (t * rate) as usize;
    let start = centre.saturating_sub(window / 2);
    let Some(frame) = pcm.get(start..start + window + hi) else {
        return Pitch::default();
    };
    let mean = frame.iter().map(|v| f64::from(*v)).sum::<f64>() / frame.len() as f64;
    let x: Vec<f64> = frame.iter().map(|v| f64::from(*v) - mean).collect();
    let e0: f64 = x[..window].iter().map(|v| v * v).sum();
    if e0 < 1e-9 {
        return Pitch::default();
    }
    let mut scores = Vec::with_capacity(hi - lo + 1);
    // The delayed window's energy, slid along one sample at a time.
    let mut el: f64 = x[lo..lo + window].iter().map(|v| v * v).sum();
    for lag in lo..=hi {
        scores.push(if el > 1e-12 {
            dot(&x[..window], &x[lag..lag + window]) / (e0 * el).sqrt()
        } else {
            0.
        });
        if let Some(next) = x.get(lag + window) {
            el += next * next - x[lag] * x[lag];
        }
    }
    let best = scores.iter().copied().fold(0., f64::max);
    // The first lag near the best avoids taking an octave below.
    let lag = scores.iter().position(|s| *s >= best * 0.92).unwrap_or(0) + lo;
    Pitch {
        voiced: best.max(0.) as f32,
        hz: (rate / lag as f64) as f32,
    }
}
/// A filler: written by the transcript, or heard as one (a short word drawn
/// out on one level pitch).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Filler {
    pub start: f64,
    pub end: f64,
    /// "transcript" (the word is written) or "sound".
    pub by: &'static str,
    /// What the transcript has there (a filler word, a short word, none).
    pub text: Option<String>,
    pub word: Option<usize>,
    /// 0..1: share of the sound that is voiced and level-pitched.
    pub confidence: f64,
    pub pitch_hz: Option<f64>,
    pub level_db: f64,
    /// Why a word the transcript wrote is heard as a filler (w244: the
    /// "uh" in "and uh follow" written "I'll").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}
/// The shape of a held vowel or hum over `[a, b]`: share of steps voiced,
/// median pitch and how far it wanders (semitones, middle half).
fn hum(pcm: &[f32], rate: f64, a: f64, b: f64) -> (f64, Option<f64>, f64) {
    let mut voiced = 0;
    let mut steps = 0;
    let mut hz = vec![];
    let mut t = a + STEP / 2.;
    while t < b {
        let p = pitch(pcm, rate, t);
        steps += 1;
        if p.voiced >= 0.6 {
            voiced += 1;
            hz.push(f64::from(p.hz));
        }
        t += STEP;
    }
    if steps == 0 || hz.is_empty() {
        return (0., None, f64::INFINITY);
    }
    hz.sort_by(f64::total_cmp);
    let semis = |f: f64| 12. * (f / hz[hz.len() / 2]).log2();
    let wander = semis(hz[hz.len() * 3 / 4]) - semis(hz[hz.len() / 4]);
    (
        f64::from(voiced) / f64::from(steps),
        Some(hz[hz.len() / 2]),
        wander,
    )
}
/// Fillers by the transcript's words and by sound. `pcm` is the 16 kHz
/// mono sound the levels were read from.
/// A drawn-out word is followed by at least this pause (s) to be heard as a
/// hesitation.
pub const HESITATION_PAUSE: f64 = 0.15;
/// Short words a held hesitation is often written as.
const HESITANT: &[&str] = &[
    "a", "i", "the", "and", "so", "to", "er", "eh", "ah", "oh", "mm", "an", "but", "or",
];
pub fn fillers(
    words: &[Word],
    levels: &Levels,
    pcm: &[f32],
    rate: f64,
    ear: Option<&[Word]>,
) -> Vec<Filler> {
    let level = |a: f64, b: f64| {
        let (x, y) = (levels.index(a), levels.index(b));
        levels.typical(x, y + 1).map_or(-90., r2)
    };
    let mut out = vec![];
    for (i, w) in words.iter().enumerate() {
        if !spoken(w) {
            continue;
        }
        let k = token(&w.text);
        if is_filler(&k) {
            out.push(Filler {
                start: r3(w.start),
                end: r3(w.end),
                by: "transcript",
                text: Some(w.text.trim().into()),
                word: Some(i),
                confidence: 1.,
                pitch_hz: None,
                level_db: level(w.start, w.end),
                note: None,
            });
            continue;
        }
        // A short word drawn out on one level pitch: an "uh" written as
        // "a" or "I", or a hesitation on "the". Only the words a hesitation
        // is heard as: never a number ("21") or a name drawn out.
        // Never from its identity alone (w250: a slow read's "and", "the"
        // and "or" were listed): the second ear must not hear the word
        // itself there; it hears the hesitation instead, or nothing.
        // And a hesitation stops the speech: a pause or a filler follows it
        // (a slow read's "and" runs straight into the next word).
        let d = w.end - w.start;
        let next = words[i + 1..].iter().find(|n| spoken(n));
        let stops = next.is_none_or(|n| n.start - w.end >= HESITATION_PAUSE || is_filler(&token(&n.text)));
        if HESITANT.contains(&k.as_str())
            && d >= 0.35
            && stops
            && !pcm.is_empty()
            && !ear.is_some_and(|e| crate::ear::ear_hears(e, w))
        {
            let (voiced, hz, wander) = hum(pcm, rate, w.start, w.end);
            if voiced >= 0.7 && wander <= 2. {
                out.push(Filler {
                    start: r3(w.start),
                    end: r3(w.end),
                    by: "sound",
                    text: Some(w.text.trim().into()),
                    word: Some(i),
                    confidence: r2(voiced * 0.8),
                    pitch_hz: hz.map(r2),
                    level_db: level(w.start, w.end),
                    note: None,
                });
            }
        }
    }
    // Hesitations no word explains are put into the words first (the second
    // ear's, [`crate::ear::heard_in_gaps`]), so each has a word here.
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}
/// Where a cut edge can sit, given in composition seconds on a frame grid.
#[derive(Clone, Debug, PartialEq)]
pub enum Placed {
    /// Not inside a sounding word: the edge stays.
    Kept,
    /// Moved onto measured quiet (at most `SNAP_LIMIT`).
    Snapped { to: f64, word: String },
    /// Words said in one breath, no quiet within reach: moved to their
    /// lowest-energy point (`dip_db`, `below_db` under the speech either
    /// side), for a join with a centred fade.
    Tight {
        to: f64,
        word: String,
        dip_db: f64,
        below_db: f64,
    },
    /// Inside a sounding word with no quiet within `SNAP_LIMIT`: the cut is
    /// held for the agent, with the nearest quiet either side (within
    /// `REACH`) and the words moving there keeps or takes.
    Held {
        word: String,
        db: f64,
        quiet_before: Option<f64>,
        quiet_after: Option<f64>,
        /// The lowest point near the edge where the words run together
        /// (composition seconds, dBFS, dB under the speech either side), even
        /// when it is under `DIP_BELOW_DB`: a cut the agent may take exactly.
        dip: Option<(f64, f64, f64)>,
    },
}
/// What the gate knows about one clip's sound.
pub struct Clip<'a> {
    pub words: &'a [Word],
    pub levels: &'a Levels,
    pub quiet: &'a [bool],
    /// Sound at or over this is at speaking level (`Room::sound_db`).
    pub sound_db: f64,
    /// Composition seconds to source seconds.
    pub source: &'a dyn Fn(f64) -> f64,
    /// The clip's first frame and its end, composition seconds.
    pub from: f64,
    pub end: f64,
    pub fps: f64,
    /// The sound between two source moments at `PCM_RATE` (the first sample
    /// at the first moment), for a tight join. None: levels only.
    pub pcm: Option<&'a dyn Fn(f64, f64) -> Option<Vec<f32>>>,
}
impl Clip<'_> {
    /// Quiet at a source moment: its step and 10 ms either side.
    pub fn quiet_at(&self, s: f64) -> bool {
        if self.levels.rms.is_empty() || s < 0. || s > self.levels.duration() {
            return false;
        }
        [s - 0.01, s, s + 0.01]
            .iter()
            .all(|t| self.quiet[self.levels.index(t.max(0.))])
    }
    /// What sounds at a source moment that an edge must not split: a word
    /// while it sounds, or sound at speaking level that no word explains (a
    /// word the transcript missed or timed short). None: safe to cut.
    pub fn sounding(&self, s: f64) -> Option<String> {
        if self.levels.rms.is_empty() || self.quiet_at(s) {
            return None;
        }
        if let Some(w) = self
            .words
            .iter()
            .find(|w| spoken(w) && w.start + 0.02 < s && s < w.end - 0.02)
        {
            return Some(format!("“{}”", w.text.trim()));
        }
        if let Some((_, words)) = self.junction(s) {
            return Some(format!("{words} where they run together"));
        }
        (self.levels.db_at(self.levels.index(s)) >= self.sound_db)
            .then(|| "sound at speaking level no word explains".to_owned())
    }
    /// Sound at speaking level running up to an edge on its kept side: the
    /// 40 ms the kept piece plays into an out edge (`out`, the cut's start)
    /// or out of an in edge, measured as the join listener measures a cut's
    /// edge, so the gate and review hold one definition of an edge in
    /// speech (w258: a pause cut stopped mid-sound and the listener's
    /// "stops abruptly" ranked it info). None: it approaches on quiet.
    pub fn approach(&self, s: f64, out: bool) -> Option<String> {
        if self.levels.rms.is_empty() {
            return None;
        }
        let (a, b) = if out { (s - EDGE_APPROACH, s) } else { (s, s + EDGE_APPROACH) };
        let (i, j) = (self.levels.index(a.max(0.)), self.levels.index(b.max(0.)));
        let steps: Vec<f64> = (i..=j.max(i)).map(|k| f64::from(self.levels.rms[k]).powi(2)).collect();
        let level = db((steps.iter().sum::<f64>() / steps.len() as f64).sqrt());
        (level >= self.sound_db).then(|| format!("sound at speaking level ({level:.1} dBFS) running {} the edge", if out { "up to" } else { "on from" }))
    }
    /// The nearest junction of two spoken words that touch or nearly touch
    /// (under 0.1 s apart), within `SNAP_LIMIT` of a source moment: its
    /// middle, and the two words.
    pub fn junction(&self, s: f64) -> Option<(f64, String)> {
        let mut spoken_words: Vec<&Word> = self.words.iter().filter(|w| spoken(w)).collect();
        spoken_words.sort_by(|a, b| a.start.total_cmp(&b.start));
        spoken_words
            .windows(2)
            .filter(|p| p[1].start - p[0].end < 0.1)
            .map(|p| ((p[0].end + p[1].start) / 2., p))
            .filter(|(j, _)| (j - s).abs() <= SNAP_LIMIT + 1e-6)
            .min_by(|a, b| (a.0 - s).abs().total_cmp(&(b.0 - s).abs()))
            .map(|(j, p)| {
                (
                    j,
                    format!("“{}” and “{}”", p[0].text.trim(), p[1].text.trim()),
                )
            })
    }
}
/// The lowest-energy point for a tight join: within `zones` (source
/// seconds), or, for an out edge, at one of `frames` (composition seconds)
/// since the piece before it ends on a frame. Its moment (composition
/// seconds, on a zero crossing for an in edge), level and depth under the
/// speech either side; None without sound to read.
fn deepest_dip(
    clip: &Clip,
    zones: &[(f64, f64)],
    frames: &[f64],
    out: bool,
) -> Option<(f64, f64, f64, f64)> {
    let read = clip.pcm?;
    let lo = zones.iter().map(|z| z.0).fold(f64::INFINITY, f64::min);
    let hi = zones.iter().map(|z| z.1).fold(f64::NEG_INFINITY, f64::max);
    if !(lo < hi) {
        return None;
    }
    let pad = DIP_SIDE + DIP_WINDOW;
    let start = (lo - pad).max(0.);
    let pcm = read(start, hi + pad)?;
    // Running power, so any window's RMS is one subtraction.
    let mut sum = Vec::with_capacity(pcm.len() + 1);
    sum.push(0f64);
    for v in &pcm {
        sum.push(sum.last().unwrap() + f64::from(*v) * f64::from(*v));
    }
    let n = pcm.len();
    let at = |t: f64| ((t - start) * PCM_RATE).round() as isize;
    let level = |a: isize, b: isize| -> Option<f64> {
        let (a, b) = (a.max(0) as usize, (b.max(0) as usize).min(n));
        (b > a).then(|| db(((sum[b] - sum[a]) / (b - a) as f64).sqrt()))
    };
    let half = (DIP_WINDOW * PCM_RATE / 2.).round() as isize;
    let window = |c: isize| level(c - half, c + half);
    // Composition seconds from source seconds (the clip is linear).
    let s0 = (clip.source)(clip.from);
    let rate = (clip.source)(clip.from + 1.) - s0;
    let comp = |s: f64| clip.from + (s - s0) / rate;
    let inside = |s: f64| zones.iter().any(|z| s >= z.0 - 1e-9 && s <= z.1 + 1e-9);
    let candidates: Vec<isize> = if out {
        frames
            .iter()
            .map(|t| (clip.source)(*t))
            .filter(|s| inside(*s))
            .map(at)
            .collect()
    } else {
        zones
            .iter()
            .flat_map(|z| at(z.0)..=at(z.1))
            .collect()
    };
    let levels: Vec<(isize, f64)> = candidates
        .into_iter()
        .filter(|c| *c - half >= 0 && ((*c + half) as usize) <= n)
        .filter_map(|c| Some((c, window(c)?)))
        .collect();
    let lowest = levels.iter().map(|x| x.1).reduce(f64::min)?;
    // On a flat low stretch (a word's soft tail running into a soft onset,
    // an "s"), the end of it farthest from the kept word: the edge in, the
    // earliest point within `DIP_PLATEAU_DB` of the lowest; the edge out,
    // the latest.
    let flat = levels.iter().filter(|x| x.1 <= lowest + DIP_PLATEAU_DB);
    let (c, dip) = if out { flat.max_by_key(|x| x.0) } else { flat.min_by_key(|x| x.0) }.copied()?;
    let side = (DIP_SIDE * PCM_RATE).round() as isize;
    // The speech either side: its loudest window (a closure or a soft
    // start right by the dip is not the word's level).
    let loudest = |a: isize, b: isize| {
        (a + half..=b - half)
            .step_by(16)
            .filter(|c| *c - half >= 0 && ((*c + half) as usize) <= n)
            .filter_map(|c| window(c))
            .reduce(f64::max)
    };
    let before = loudest(c - half - side, c - half)?;
    let after = loudest(c + half, c + half + side)?;
    let below = (before - dip).min(after - dip);
    // The quietest 10 ms within `DIP_NEAR` of the dip.
    let reach = ((DIP_NEAR - DIP_WINDOW / 2.) * PCM_RATE).round() as isize;
    let near = (c - reach..=c + reach)
        .step_by(16)
        .filter(|x| *x - half >= 0 && ((*x + half) as usize) <= n)
        .filter_map(|x| window(x))
        .fold(dip, f64::min);
    // An in edge goes on the nearest zero crossing (within half the window).
    let mut cut = c;
    if !out {
        let crossing = (c - half..=c + half)
            .filter(|i| *i >= 1 && (*i as usize) < n)
            .filter(|i| (pcm[*i as usize - 1] <= 0.) != (pcm[*i as usize] <= 0.))
            .min_by_key(|i| (i - c).abs());
        if let Some(i) = crossing {
            cut = i;
        }
    }
    let t = if out {
        frames
            .iter()
            .copied()
            .find(|t| at((clip.source)(*t)) == c)?
    } else {
        comp(start + cut as f64 / PCM_RATE)
    };
    Some((t, dip, below, near))
}
/// A restart's dip candidate wants its deepest point at least this far (dB)
/// under the speech either side (a tight join at an edge wants
/// `DIP_BELOW_DB`; this one is heard before it is kept).
pub const RESTART_DIP_BELOW_DB: f64 = 3.;
/// The deepest point anywhere between two source moments, for joining a
/// restart's first delivery onto its second (w229): its moment
/// (composition seconds, on a zero crossing), level (dBFS) and depth under
/// the speech either side. None without sound to read.
pub fn best_dip_between(clip: &Clip, lo: f64, hi: f64) -> Option<(f64, f64, f64)> {
    deepest_dip(clip, &[(lo.min(hi), lo.max(hi))], &[], false).map(|(t, d, below, _)| (t, d, below))
}
/// The local room tone sits at least this far under the local speech…
pub const ROOM_UNDER_DB: f64 = 10.;
/// …and a step within this much of it counts as the room.
pub const ROOM_SPREAD_DB: f64 = 3.;
impl Clip<'_> {
    /// The nearest frame within `SNAP_LIMIT` that sounds only the local
    /// room tone: on a noisy floor (a street, a fan) nothing is quiet by an
    /// absolute measure, so quiet is relative. Around the edge (±0.3 s) the
    /// room is the quietest fifth of the steps and the speech the loudest
    /// tenth; when the room sits `ROOM_UNDER_DB` or more under the speech, a
    /// frame whose step and both neighbours are within `ROOM_SPREAD_DB` of
    /// the room is out of every word, whatever the word times say. The
    /// frame, the room's level and how far under the speech it sits.
    pub fn room_tone(&self, s: f64, frames: &[f64]) -> Option<(f64, f64, f64)> {
        if self.levels.rms.is_empty() {
            return None;
        }
        let (a, b) = (
            self.levels.index((s - 0.3).max(0.)),
            self.levels.index(s + 0.3),
        );
        let mut around: Vec<f64> = (a..=b).map(|i| self.levels.db_at(i)).collect();
        if around.len() < 10 {
            return None;
        }
        around.sort_by(f64::total_cmp);
        let floor = around[around.len() / 5];
        let speech = around[around.len() * 9 / 10];
        let under = speech - floor;
        if under < ROOM_UNDER_DB {
            return None;
        }
        let last = self.levels.rms.len() - 1;
        let room = |x: f64| {
            let i = self.levels.index(x);
            [i.saturating_sub(1), i, (i + 1).min(last)]
                .iter()
                .all(|&k| self.levels.db_at(k) <= floor + ROOM_SPREAD_DB)
        };
        frames
            .iter()
            .copied()
            .filter(|t| {
                let x = (self.source)(*t);
                (x - s).abs() <= SNAP_LIMIT + 1e-6 && room(x)
            })
            .min_by(|p, q| {
                ((self.source)(*p) - s)
                    .abs()
                    .total_cmp(&((self.source)(*q) - s).abs())
            })
            .map(|t| (t, r1(floor), r1(under)))
    }
    /// The end of one spoken word and the start of the next when they
    /// touch or nearly touch (under 0.1 s apart) within `SNAP_LIMIT` of a
    /// source moment, source seconds.
    pub fn touching(&self, s: f64) -> Option<(f64, f64)> {
        let mut spoken_words: Vec<&Word> = self.words.iter().filter(|w| spoken(w)).collect();
        spoken_words.sort_by(|a, b| a.start.total_cmp(&b.start));
        spoken_words
            .windows(2)
            .filter(|p| p[1].start - p[0].end < 0.1)
            .map(|p| (p[0].end, p[1].start))
            .filter(|(a, b)| (((a + b) / 2.) - s).abs() <= SNAP_LIMIT + 1e-6)
            .min_by(|x, y| {
                (((x.0 + x.1) / 2.) - s)
                    .abs()
                    .total_cmp(&(((y.0 + y.1) / 2.) - s).abs())
            })
    }
}
/// The spoken word an applied edge (source seconds) would split while it
/// sounds, for a cut removing `cut` (source seconds): inside the word's
/// timing, not on measured quiet, and the cut doesn't take the word whole.
pub fn splits_word<'a>(clip: &Clip<'a>, x: f64, cut: (f64, f64)) -> Option<&'a Word> {
    if clip.quiet_at(x) {
        return None;
    }
    clip.words.iter().find(|w| {
        spoken(w)
            && w.start + 0.02 < x
            && x < w.end - 0.02
            && !(w.start >= cut.0 - 0.02 && w.end <= cut.1 + 0.02)
    })
}
/// How far past a word's timed end its release may still sound: a stop's
/// burst after its closure ("trick." ends on a "k"), a vowel's decay.
pub const RELEASE_REACH: f64 = 0.15;
/// Quiet this long after a word's sound ends it (a stop's closure is shorter).
pub const RELEASE_GAP: f64 = 0.06;
/// A step this much (dB, by peak) over the low between an edge and it is a
/// release the edge cut off (w241: the edge sat in the "k"'s closure and
/// the burst after it went with the cut).
pub const RELEASE_RISE_DB: f64 = 6.;
/// Where a word that ends at `end` (source seconds) stops sounding,
/// measured on the sound, not the word's time: past its release and decay,
/// up to `RELEASE_REACH` and never past `limit` (the next word's start).
/// Quiet `RELEASE_GAP` long ends it.
pub fn release_end(levels: &Levels, quiet: &[bool], end: f64, limit: f64) -> f64 {
    if levels.rms.is_empty() || limit <= end {
        return end;
    }
    let stop = (end + RELEASE_REACH).min(limit);
    let (mut last, mut run) = (end, 0.);
    let mut i = levels.index(end.max(0.));
    while (i as f64) * levels.step < stop - 1e-9 && i < levels.rms.len() {
        if quiet.get(i).copied().unwrap_or(true) {
            run += levels.step;
            if run >= RELEASE_GAP - 1e-9 {
                break;
            }
        } else {
            run = 0.;
            last = ((i + 1) as f64 * levels.step).min(stop);
        }
        i += 1;
    }
    last.max(end)
}
/// Whether an out edge at `edge` (source seconds) cuts off the release of
/// the word before it: sound past the edge, before the word's sound ends
/// (`release_end`), rises `RELEASE_RISE_DB` over the low between them (a
/// stop's burst after its closure).
pub fn cuts_release(levels: &Levels, quiet: &[bool], edge: f64, word_end: f64, limit: f64) -> bool {
    if levels.rms.is_empty() || edge < word_end - 0.04 || edge > word_end + RELEASE_REACH {
        return false;
    }
    let tail = release_end(levels, quiet, word_end, limit);
    if edge >= tail - levels.step / 2. {
        return false;
    }
    let peak = |i: usize| db(f64::from(levels.peak.get(i).copied().unwrap_or(0.)));
    let (i0, i1) = (levels.index(edge.max(0.)), levels.index((tail - 1e-6).max(0.)));
    let mut low = peak(i0);
    for i in i0..=i1 {
        let d = peak(i);
        if !quiet.get(i).copied().unwrap_or(true) && d - low >= RELEASE_RISE_DB {
            return true;
        }
        low = low.min(d);
    }
    false
}
impl Clip<'_> {
    /// The release end (source seconds) of the spoken word that ends at
    /// `kept` (composition seconds), and the word: an out edge after it
    /// never sits before it.
    fn release_of(&self, kept: f64) -> Option<(f64, &Word)> {
        let k = (self.source)(kept);
        let w = self
            .words
            .iter()
            .filter(|w| spoken(w) && (w.end - k).abs() <= 0.03)
            .min_by(|a, b| (a.end - k).abs().total_cmp(&(b.end - k).abs()))?;
        let next = self
            .words
            .iter()
            .filter(|x| spoken(x) && x.start >= w.end - 1e-6)
            .map(|x| x.start)
            .fold(f64::INFINITY, f64::min);
        Some((release_end(self.levels, self.quiet, w.end, next), w))
    }
}
/// How far past the words a cut names its edge may move (word times are
/// aligned to the sound, within about this much).
pub const NAMED_SLACK: f64 = 0.02;
/// How far over the lowest point between a cut's words and the kept word
/// beside them an edge may sit before it moves there (dB).
pub const DIP_GAIN_DB: f64 = 4.;
/// An edge between the words a cut takes and the kept word beside them,
/// where they sit close (under 0.4 s apart by their times): when the level
/// at the edge is [`DIP_GAIN_DB`] or more over the lowest point between
/// them, the edge goes to that point (w227: "um today" was cut 0.02 s into
/// "today", whose transcript time starts late, and again on the sounding
/// tail of "um"). `named` is where the cut's words begin (out edge) or end
/// (in edge), `kept` where the kept word ends (out) or begins (in),
/// composition seconds. Returns (where, level at the edge, level there).
pub fn onto_dip(
    clip: &Clip,
    at: f64,
    out: bool,
    named: Option<f64>,
    kept: Option<f64>,
) -> Option<(f64, f64, f64)> {
    let (n, mut k) = (named?, kept?);
    // Never back into the kept word's release (w241).
    if out && let Some((tail, _)) = clip.release_of(k) {
        let rate = ((clip.source)(clip.from + 1.) - (clip.source)(clip.from)).abs().max(1e-6);
        k = k.max(k + (tail - (clip.source)(k)) / rate).min(n.max(k));
    }
    let (lo, hi) = if out { (k, n) } else { (n, k) };
    // An edge already on quiet is where it should be.
    if clip.quiet_at((clip.source)(at)) {
        return None;
    }
    if clip.levels.rms.is_empty() || hi - lo > 0.4 || hi < lo - 1e-6 {
        return None;
    }
    // The peak of each step (a consonant's onset or a word's tail shows in
    // it where the RMS smooths it away), step by step in the source; the
    // lowest step's side toward the cut is the place.
    let peak = |i: usize| db(f64::from(clip.levels.peak.get(i).copied().unwrap_or(0.)));
    let (lo, hi) = (lo.min(at), hi.max(at));
    let (s_lo, s_hi) = ((clip.source)(lo).max(0.), (clip.source)(hi).max(0.));
    let comp = |s: f64| if s_hi > s_lo { lo + (s - s_lo) * (hi - lo) / (s_hi - s_lo) } else { lo };
    let step = clip.levels.step;
    let mut best = (at, f64::MAX);
    let (first, last) = (clip.levels.index(s_lo), clip.levels.index(s_hi));
    for i in first..=last {
        let d = peak(i);
        // The earliest of equal lows for an in edge, the latest for an out
        // edge: the most of the kept word's approach stays.
        if d < best.1 - 1e-9 || (out && (d - best.1).abs() <= 1e-9) {
            // The low step's side toward the cut: all of it stays with the
            // kept word's approach.
            let edge = if out { i as f64 + 1. } else { i as f64 };
            best = (comp((edge * step).clamp(s_lo, s_hi)), d);
        }
    }
    let level = |t: f64| peak(clip.levels.index((clip.source)(t).max(0.)));
    let here = level(at);
    (here - best.1 >= DIP_GAIN_DB && (best.0 - at).abs() > step / 4.).then_some((best.0, here, best.1))
}
/// `place_edge` for a range that names words: `limit` is where its first
/// word starts (an out edge never moves later) or its last word ends (an in
/// edge never moves earlier), composition seconds, so the cut never keeps a
/// word it was asked to take. `kept` is the other way: where the kept word
/// before an out edge ends (or after an in edge starts); the edge never
/// moves into it, except through sound under speaking level.
pub fn place_edge_within(
    clip: &Clip,
    at: f64,
    out: bool,
    limit: Option<f64>,
    kept: Option<f64>,
) -> Placed {
    let s = (clip.source)(at);
    // Composition seconds the edge may reach toward the cut's words: up to
    // their first start (out) or last end (in), or past it only through
    // sound under speaking level (a word timed onto its neighbour's tail or
    // onto quiet plays nothing there).
    let unheard = |x: f64, y: f64| {
        let (x, y) = ((clip.source)(x.min(y)), (clip.source)(x.max(y)));
        !clip.levels.rms.is_empty()
            && (clip.levels.index(x.max(0.))..=clip.levels.index(y.max(0.)))
                .all(|i| clip.levels.db_at(i) < clip.sound_db)
    };
    let allowed = |t: f64| {
        (match limit {
            Some(n) if out => t <= n.max(at) + NAMED_SLACK + 1e-6 || unheard(n.max(at), t),
            Some(n) => t >= n.min(at) - NAMED_SLACK - 1e-6 || unheard(t, n.min(at)),
            None => true,
        }) && (match kept {
            Some(k) if out => t >= k.min(at) - NAMED_SLACK - 1e-6 || unheard(t, k.min(at)),
            Some(k) => t <= k.max(at) + NAMED_SLACK + 1e-6 || unheard(k.max(at), t),
            None => true,
        })
    };
    // The media's first or last moment is always a clean edge.
    let half = clip.levels.step / 2.;
    if s <= half || (!clip.levels.rms.is_empty() && s >= clip.levels.duration() - half) {
        return Placed::Kept;
    }
    // An out edge never sits in the release of the kept word before it
    // (w241: on the quiet of a "k"'s closure, it cut the burst after it):
    // it moves to the first frame past the word's measured sound, within
    // the words the cut names.
    // Where the kept word's release ends (composition seconds), when it ends
    // before the words the cut names: an edge never sits before it. A
    // release that runs into those words is words said in one breath, for
    // the junction rules below.
    let release_floor = if out
        && let Some(k) = kept
        && let Some((tail, w)) = clip.release_of(k)
        && s >= w.end - 0.04
    {
        let rate = ((clip.source)(clip.from + 1.) - (clip.source)(clip.from)).abs().max(1e-6);
        let floor = at + (tail - s) / rate;
        limit.is_none_or(|n| floor < n.max(at) - 1e-6).then_some((floor, w.text.trim().to_owned(), tail - w.end))
    } else {
        None
    };
    if let Some((floor, word, by)) = &release_floor
        && s < (clip.source)(*floor) - 1e-6
    {
        let frame = 1. / clip.fps;
        let mut to = clip.from + ((floor - clip.from) * clip.fps - 1e-6).ceil() * frame;
        if let Some(n) = limit {
            to = to.min(n.max(at));
        }
        if to > at + 1e-6 && to <= clip.end + 1e-6 && clip.sounding((clip.source)(to)).is_none() {
            return Placed::Snapped {
                to: r3(to),
                word: format!("past the release of “{word}” (its sound ends {by:.2} s after its time)"),
            };
        }
    }
    let Some(word) = clip.sounding(s).or_else(|| clip.approach(s, out)) else {
        return Placed::Kept;
    };
    let frame = 1. / clip.fps;
    let k0 = ((at - clip.from) * clip.fps).round();
    let reach = (REACH * clip.fps).ceil() as i64;
    let mut frames: Vec<f64> = (-reach..=reach)
        .map(|d| clip.from + (k0 + d as f64) * frame)
        .filter(|t| {
            *t >= clip.from - 1e-6 && *t <= clip.end + 1e-6 && (t - at).abs() <= REACH + 1e-6
        })
        .collect();
    // The quiet either side is reported whatever the words; the edge only
    // moves where `allowed`.
    let reported = frames.clone();
    // A relative quiet (the room tone) back inside a spoken word of the piece
    // the edge closes is that word's own low point (the closure before a
    // "p"), not the room: w222, "people" clipped by a room-tone snap.
    let inside_kept = |t: f64| {
        let toward_kept = if out { t < at - 1e-6 } else { t > at + 1e-6 };
        let x = (clip.source)(t);
        toward_kept
            && clip
                .words
                .iter()
                .any(|w| spoken(w) && w.start + 0.02 < x && x < w.end - 0.02)
    };
    frames.retain(|t| allowed(*t) && release_floor.as_ref().is_none_or(|(floor, ..)| *t >= floor - 1e-6));
    frames.sort_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs()));
    // Quiet there, and the kept side approaches it on quiet too.
    let quiet = |t: &f64| clip.quiet_at((clip.source)(*t)) && clip.approach((clip.source)(*t), out).is_none();
    if let Some(&to) = frames
        .iter()
        .find(|t| (*t - at).abs() <= SNAP_LIMIT + 1e-6 && quiet(t))
    {
        return Placed::Snapped { to: r3(to), word };
    }
    // A pause on a noisy floor (a street, a fan): quiet is relative to the
    // pause's own room tone, not an absolute level.
    let roomy: Vec<f64> = frames.iter().copied().filter(|t| !inside_kept(*t)).collect();
    if let Some((to, floor, under)) = clip.room_tone(s, &roomy) {
        return Placed::Snapped {
            to: r3(to),
            word: format!(
                "the room tone ({floor:.1} dBFS, {under:.1} dB under the speech around it)"
            ),
        };
    }
    // Words said in one breath have no quiet between them: cut at the
    // deepest frame within `DIP_REACH` of their junction if it dips
    // `DIP_UNDER_SOUND_DB` under the speaking level or deeper.
    if let Some((j, words)) = clip.junction(s) {
        let dip = frames
            .iter()
            .copied()
            .filter(|t| ((clip.source)(*t) - j).abs() <= DIP_REACH + 1e-6)
            .map(|t| (t, clip.levels.db_at(clip.levels.index((clip.source)(t)))))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((t, db)) = dip
            && db <= clip.sound_db - DIP_UNDER_SOUND_DB
        {
            return Placed::Snapped {
                to: r3(t),
                word: format!("the dip between {words} ({db:.1} dBFS)"),
            };
        }
    }
    // No dip that deep: the lowest-energy point between the words, near the
    // edge asked or their junction, when it is clearly under the speech.
    // Within `DIP_REACH` of the edge asked, and of the two words' edges
    // when their junction is that close (word times can be off: the dip is
    // looked for near where the cut was asked).
    let mut zones = vec![(s - DIP_REACH, s + DIP_REACH)];
    let mut named = None;
    // Never into the word the cut keeps, by its timing (aligned to the
    // sound): where a piece ends, not before the kept word's end; where one
    // begins, not past the kept word's start. A word's quiet onset (an "s")
    // is the lowest point between two words, and cutting it clips the word.
    let mut keep = (f64::NEG_INFINITY, f64::INFINITY);
    if let Some((a, b)) = clip.touching(s)
        && ((a + b) / 2. - s).abs() <= DIP_REACH + 1e-6
    {
        zones.push((a - DIP_REACH, b + DIP_REACH));
        named = clip.junction(s).map(|(_, words)| format!("between {words}"));
        keep = if out { (a, f64::INFINITY) } else { (f64::NEG_INFINITY, b) };
    }
    // Nor into the kept words either side.
    if let Some(k) = kept {
        let k = (clip.source)(k);
        keep = if out {
            (keep.0.max(k.min(s) - NAMED_SLACK), keep.1)
        } else {
            (keep.0, keep.1.min(k.max(s) + NAMED_SLACK))
        };
    }
    // The words the cut names stay inside it (a tight join is always in
    // sound, so never past them).
    if let Some(n) = limit {
        let n = (clip.source)(n);
        keep = if out {
            (keep.0, keep.1.min(n.max(s) + NAMED_SLACK))
        } else {
            (keep.0.max(n.min(s) - NAMED_SLACK), keep.1)
        };
    }
    let (s_from, s_end) = ((clip.source)(clip.from), (clip.source)(clip.end));
    let zones: Vec<(f64, f64)> = zones
        .into_iter()
        .map(|(a, b)| (a.max(s_from).max(half).max(keep.0), b.min(s_end).min(keep.1)))
        .filter(|(a, b)| a < b)
        .collect();
    let lowest = deepest_dip(clip, &zones, &frames, out)
        .filter(|(t, ..)| *t >= clip.from - 1e-6 && *t <= clip.end + 1e-6);
    if let Some((t, dip, below, near)) = lowest
        && below >= DIP_BELOW_DB
        && near <= clip.sound_db + DIP_NEAR_SOUND_DB
    {
        let place = named.unwrap_or_else(|| format!("by {word}"));
        return Placed::Tight {
            to: (t * 1e6).round() / 1e6,
            word: format!("the lowest point {place}"),
            dip_db: r1(dip),
            below_db: r1(below),
        };
    }
    let before = reported
        .iter()
        .copied()
        .filter(|t| *t < at && quiet(t))
        .reduce(f64::max);
    let after = reported
        .iter()
        .copied()
        .filter(|t| *t > at && quiet(t))
        .reduce(f64::min);
    Placed::Held {
        word,
        db: r2(clip.levels.db_at(clip.levels.index(s))),
        quiet_before: before.map(r3),
        quiet_after: after.map(r3),
        dip: lowest.map(|(t, d, b, _)| ((t * 1e6).round() / 1e6, r1(d), r1(b))),
    }
}

/// Two deliveries of one word said back to back ("that that", "and and")
/// sound alike: their loudness follows the same curve. They match when the
/// envelopes correlate at least this well (Pearson r)...
pub const SAME_WORD_R: f64 = 0.6;
/// ...with the second's onset lined up within this many seconds of where the
/// word times put the first's...
pub const SAME_WORD_SEARCH: f64 = 0.12;
/// A match from the vowel stands only when the first delivery's onset it
/// implies is this near that word's start (seconds).
pub const SAME_WORD_VOWEL_SLIP: f64 = 0.06;
/// ...on 16 kHz envelopes (`SAME_WORD_HOP` steps of `SAME_WORD_WINDOW` RMS)
/// floored here, so the depth of a silence doesn't decide the match.
pub const SAME_WORD_FLOOR_DB: f64 = -60.;
pub const SAME_WORD_HOP: f64 = 0.005;
pub const SAME_WORD_WINDOW: f64 = 0.01;
/// The match reads at most this much of the second delivery, and at least
/// `SAME_WORD_SHORTEST`.
const SAME_WORD_SPAN: f64 = 0.25;
const SAME_WORD_SHORTEST: f64 = 0.06;
/// Where two deliveries of one word line up, source seconds: the second's
/// onset, the first's (the same sound `lag` seconds earlier), and how well
/// their envelopes match (`r`). A cut from `first` to `second` plays the
/// word once, the second delivery whole from the sound the first began with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SameWord {
    pub first: f64,
    pub second: f64,
    pub lag: f64,
    pub r: f64,
}
impl SameWord {
    pub fn matched(&self) -> bool {
        self.r >= SAME_WORD_R
    }
}
/// The loudness envelope (dBFS, floored) of `pcm` at `PCM_RATE`, one value
/// per `SAME_WORD_HOP` from its first sample.
fn envelope(pcm: &[f32]) -> Vec<f64> {
    let hop = (SAME_WORD_HOP * PCM_RATE).round() as usize;
    let half = (SAME_WORD_WINDOW * PCM_RATE / 2.).round() as usize;
    let mut sum = Vec::with_capacity(pcm.len() + 1);
    sum.push(0f64);
    for v in pcm {
        sum.push(sum.last().unwrap() + f64::from(*v) * f64::from(*v));
    }
    (0..pcm.len() / hop)
        .map(|k| {
            let c = k * hop;
            let (a, b) = (c.saturating_sub(half), (c + half).min(pcm.len()));
            if b <= a {
                return SAME_WORD_FLOOR_DB;
            }
            db(((sum[b] - sum[a]) / (b - a) as f64).sqrt()).max(SAME_WORD_FLOOR_DB)
        })
        .collect()
}
fn pearson(x: &[f64], y: &[f64]) -> Option<f64> {
    let n = x.len().min(y.len());
    if n < 2 {
        return None;
    }
    let (x, y) = (&x[..n], &y[..n]);
    let mean = |v: &[f64]| v.iter().sum::<f64>() / n as f64;
    let (mx, my) = (mean(x), mean(y));
    let (mut sxy, mut sxx, mut syy) = (0., 0., 0.);
    for k in 0..n {
        let (a, b) = (x[k] - mx, y[k] - my);
        sxy += a * b;
        sxx += a * a;
        syy += b * b;
    }
    let spread = (sxx * syy).sqrt();
    (spread > 1e-9).then(|| sxy / spread)
}
/// Two deliveries of the same word (`first`, then `second`, source
/// seconds), matched on their sound. The second's onset is the lowest point
/// where the first runs into it (near their junction, at the rise out of
/// it); the first's is the same sound one lag earlier, the lag being the
/// shift within `SAME_WORD_SEARCH` of the word times' that best correlates
/// their envelopes. The best match is returned whatever its `r` (see
/// `matched`); None without sound to read.
pub fn same_word(read: &dyn Fn(f64, f64) -> Option<Vec<f32>>, first: &Word, second: &Word) -> Option<SameWord> {
    let timed = second.start - first.start;
    if !(timed > SAME_WORD_SHORTEST) || second.end <= second.start {
        return None;
    }
    let from = (first.start - SAME_WORD_SEARCH - 0.05).max(0.);
    let pcm = read(from, second.end + 0.05)?;
    let env = envelope(&pcm);
    let at = |t: f64| ((t - from) / SAME_WORD_HOP).round() as isize;
    let time = |k: usize| from + k as f64 * SAME_WORD_HOP;
    let n = env.len() as isize;
    // The second delivery's onset: the lowest point within 0.06 s of the
    // junction (between the two words' middles). Not where the level rises
    // into the vowel: a soft start ("th", "s") sits on the low stretch, and
    // an edge past it played "that" without its "th" (w226, snaptik 244.9).
    let (mid_a, mid_b) = ((first.start + first.end) / 2., (second.start + second.end) / 2.);
    let junction = (first.end + second.start) / 2.;
    let lo = at((junction - 0.06).max(mid_a)).clamp(0, n - 1);
    let hi = at((junction + 0.06).min(mid_b)).clamp(0, n - 1);
    if hi <= lo {
        return None;
    }
    let (onset, _) = (lo..=hi)
        .map(|k| (k, env[k as usize]))
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    let onset = onset as usize;
    let shortest = (SAME_WORD_SHORTEST / SAME_WORD_HOP).round() as usize;
    let search = (SAME_WORD_SEARCH / SAME_WORD_HOP).round() as isize;
    let timed_steps = (timed / SAME_WORD_HOP).round() as isize;
    // The second delivery from step `from` on, matched against the sound
    // before it: the lag with the best r.
    let matched = |from: usize| -> Option<(isize, f64)> {
        // As much of the second delivery as the match reads.
        let span = (SAME_WORD_SPAN.min(second.end - time(from)) / SAME_WORD_HOP).floor() as usize;
        if span < shortest || from + span > env.len() {
            return None;
        }
        let heard = &env[from..from + span];
        // A flat stretch says nothing about its shape.
        let mean = heard.iter().sum::<f64>() / span as f64;
        if (heard.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / span as f64).sqrt() < 1. {
            return None;
        }
        let mut best: Option<(isize, f64)> = None;
        for d in (timed_steps - search).max(shortest as isize)..=timed_steps + search {
            let start = from as isize - d;
            if start < 0 {
                continue;
            }
            // Never into the second delivery itself.
            let len = span.min(d as usize);
            if len < shortest {
                continue;
            }
            let x = &env[start as usize..start as usize + len];
            if let Some(r) = pearson(x, &heard[..len])
                && best.is_none_or(|b| r > b.1 + 1e-9)
            {
                best = Some((d, r));
            }
        }
        best
    };
    let mut best = matched(onset);
    // Matched from the onset below the bar, the second delivery is matched
    // again from its vowel (where the level rises 6 dB out of the onset): a
    // music bed under a soft "th" or "a" says little (w231: snaptik "and
    // and" r 0.44 from the onset, 0.67 from the vowel). The lag found there
    // cuts at the onsets as before.
    if best.is_none_or(|b| b.1 < SAME_WORD_R) {
        let rise = (0.1 / SAME_WORD_HOP) as usize;
        if let Some(vowel) = (onset + 1..(onset + rise).min(env.len())).find(|&k| env[k] >= env[onset] + 6.)
            && let Some(v) = matched(vowel)
            && best.is_none_or(|b| v.1 > b.1 + 1e-9)
            // ... only where it puts the first delivery's onset at that word's start.
            && (time(onset) - v.0 as f64 * SAME_WORD_HOP - first.start).abs() <= SAME_WORD_VOWEL_SLIP
        {
            best = Some(v);
        }
    }
    let (d, r) = best?;
    let lag = d as f64 * SAME_WORD_HOP;
    Some(SameWord {
        first: r3(time(onset) - lag),
        second: r3(time(onset)),
        lag: r3(lag),
        r: r2(r),
    })
}
/// The zero crossing nearest a source moment, within 1 ms (the moment
/// itself without one or without sound to read).
pub fn zero_crossing(read: &dyn Fn(f64, f64) -> Option<Vec<f32>>, s: f64) -> f64 {
    let reach = 0.001;
    let from = (s - reach).max(0.);
    let Some(pcm) = read(from, s + reach) else {
        return s;
    };
    let c = ((s - from) * PCM_RATE).round() as isize;
    (1..pcm.len() as isize)
        .filter(|i| (pcm[*i as usize - 1] <= 0.) != (pcm[*i as usize] <= 0.))
        .min_by_key(|i| (i - c).abs())
        .map_or(s, |i| from + i as f64 / PCM_RATE)
}

/// A breath at a source moment: a run of 0.1 s or more over the room but
/// under speaking level that no word covers (the join audit's breath),
/// containing the moment or within one step of it. Its source seconds.
pub fn breath_around(levels: &Levels, room: &Room, words: &[Word], s: f64) -> Option<(f64, f64)> {
    let n = levels.rms.len();
    if n == 0 || s < 0. || s > levels.duration() {
        return None;
    }
    let step = levels.step;
    let breathy = |i: usize| {
        let d = levels.db_at(i);
        let (a, b) = (i as f64 * step, (i + 1) as f64 * step);
        d >= room.room_db + 8.
            && d < room.sound_db
            && !words.iter().any(|w| spoken(w) && w.start < b && a < w.end)
    };
    let i0 = levels.index(s);
    let seed = [i0, i0.saturating_sub(1), (i0 + 1).min(n - 1)]
        .into_iter()
        .find(|i| breathy(*i))?;
    let (mut a, mut b) = (seed, seed);
    while a > 0 && breathy(a - 1) {
        a -= 1;
    }
    while b + 1 < n && breathy(b + 1) {
        b += 1;
    }
    let (start, end) = (a as f64 * step, (b + 1) as f64 * step);
    (end - start >= 0.1 - 1e-9).then_some((start, end))
}
/// One side of a join: what plays up to the cut (`out`) or from it (`in`).
pub struct Side<'a> {
    pub words: &'a [Word],
    pub levels: &'a Levels,
    pub room: &'a Room,
    pub quiet: &'a [bool],
    /// The edge, source seconds.
    pub edge: f64,
    /// Source seconds per composition second (speed).
    pub rate: f64,
}
impl Side<'_> {
    /// Seconds between the edge and the nearest word played, looking back
    /// (out) or ahead (in), up to 5 s: the same word edges (aligned and on
    /// the measured sound) the dialogue read's gaps and tighten's `left`
    /// measure. With no word that near, sound under speaking level.
    fn air(&self, ahead: bool) -> f64 {
        // An edge inside a word's timing has no air on that side (tighten's
        // `left` counts it the same way).
        if self
            .words
            .iter()
            .any(|w| spoken(w) && w.start < self.edge - 1e-6 && self.edge < w.end - 1e-6)
        {
            return 0.;
        }
        if let Some(w) = self.played(ahead).first() {
            let gap = if ahead {
                w.start - self.edge
            } else {
                self.edge - w.end
            };
            if gap <= 5. * self.rate {
                return (gap.max(0.) / self.rate).min(5.);
            }
        }
        if self.levels.rms.is_empty() {
            return 0.;
        }
        let speech = |i: usize| self.levels.db_at(i) >= self.room.sound_db;
        let i0 = self.levels.index(self.edge);
        let most = (5. / self.levels.step) as usize;
        let mut n = 0;
        let mut i = i0;
        loop {
            if speech(i) || n >= most {
                break;
            }
            n += 1;
            if ahead {
                if i + 1 >= self.levels.rms.len() {
                    break;
                }
                i += 1;
            } else {
                if i == 0 {
                    break;
                }
                i -= 1;
            }
        }
        if n == 0 {
            return 0.;
        }
        // From the edge to the speech step's near side.
        let near = if ahead {
            i as f64 * self.levels.step
        } else {
            (i + 1) as f64 * self.levels.step
        };
        ((near - self.edge).abs() / self.rate).min(5.)
    }
    fn clipped(&self) -> Option<&Word> {
        let quiet = |t: f64| {
            !self.levels.rms.is_empty()
                && [t - 0.01, t, t + 0.01]
                    .iter()
                    .all(|x| self.quiet[self.levels.index(x.max(0.))])
        };
        self.words
            .iter()
            .find(|w| spoken(w) && w.start + 0.02 < self.edge && self.edge < w.end - 0.02)
            .filter(|_| !quiet(self.edge))
    }
    /// The word before an out edge whose release the edge cuts off (a
    /// stop's burst after its closure), by the sound, not the word's time.
    fn release_clipped(&self) -> Option<&Word> {
        let w = *self.played(false).first()?;
        let next = self
            .words
            .iter()
            .filter(|x| spoken(x) && x.start >= w.end - 1e-6)
            .map(|x| x.start)
            .fold(f64::INFINITY, f64::min);
        cuts_release(self.levels, self.quiet, self.edge, w.end, next).then_some(w)
    }
    /// Spoken words played before the edge (out) or after it (in), nearest first.
    fn played(&self, ahead: bool) -> Vec<&Word> {
        let mut ws: Vec<&Word> = self
            .words
            .iter()
            .filter(|w| spoken(w))
            .filter(|w| {
                let mid = (w.start + w.end) / 2.;
                if ahead {
                    mid > self.edge
                } else {
                    mid < self.edge
                }
            })
            .collect();
        ws.sort_by(|a, b| a.start.total_cmp(&b.start));
        if !ahead {
            ws.reverse();
        }
        ws
    }
}
/// The air either side of a join stepping this much (dB) is heard as the room
/// changing, when the louder side stands `ROOM_AUDIBLE_DB` over the room.
pub const ROOM_STEP_DB: f64 = 6.;
pub const ROOM_AUDIBLE_DB: f64 = 6.;
/// The air's brightness changing this much (dB) across a join.
pub const TONE_STEP_DB: f64 = 6.;
/// How far either side of a join its sound is summarised, in composition seconds.
pub const HEARD_SPAN: f64 = 0.3;
/// The steps of a join's loudness envelope, in composition seconds.
pub const HEARD_STEP: f64 = 0.05;
impl Side<'_> {
    /// Source seconds `d` composition seconds before (out) or after (in) the edge.
    fn at(&self, ahead: bool, d: f64) -> f64 {
        if ahead {
            self.edge + d * self.rate
        } else {
            self.edge - d * self.rate
        }
    }
    /// Steps between composition offsets `a` and `b` from the edge (a < b).
    fn steps(&self, ahead: bool, a: f64, b: f64) -> std::ops::Range<usize> {
        let (x, y) = if ahead {
            (self.at(true, a), self.at(true, b))
        } else {
            (self.at(false, b), self.at(false, a))
        };
        let end = self.levels.rms.len();
        if y <= 0. || x >= self.levels.duration() {
            return 0..0;
        }
        let i = ((x.max(0.) / self.levels.step).floor() as usize).min(end);
        let j = ((y / self.levels.step).ceil() as usize).clamp(i, end);
        i..j
    }
    /// The level (RMS power mean, dBFS) of those steps; none outside the file.
    fn level(&self, ahead: bool, a: f64, b: f64) -> Option<f64> {
        let r = self.steps(ahead, a, b);
        if r.is_empty() {
            return None;
        }
        let n = r.len() as f64;
        let power: f64 = self.levels.rms[r].iter().map(|v| f64::from(*v).powi(2)).sum();
        Some(db((power / n).sqrt()))
    }
    /// How bright the sound of those steps is: the difference's power over
    /// the sound's, in dB (w236: the room's tone either side of a join).
    fn tone(&self, ahead: bool, a: f64, b: f64) -> Option<f64> {
        let r = self.steps(ahead, a, b);
        if r.is_empty() || self.levels.bright.len() < r.end {
            return None;
        }
        let p: f64 = self.levels.rms[r.clone()].iter().map(|v| f64::from(*v).powi(2)).sum();
        let d: f64 = self.levels.bright[r].iter().map(|v| f64::from(*v).powi(2)).sum();
        (p > 0. && d > 0.).then(|| 10. * (d / p).log10())
    }
    /// Where the speech on this side sits (85th percentile of its speaking
    /// steps within 1.5 s), dBFS.
    fn speech_level(&self, ahead: bool) -> Option<f64> {
        let mut s: Vec<f64> = self
            .steps(ahead, 0., 1.5)
            .map(|i| self.levels.db_at(i))
            .filter(|d| *d >= self.room.sound_db)
            .collect();
        if s.len() < 5 {
            return None;
        }
        s.sort_by(f64::total_cmp);
        Some(s[(s.len() as f64 * 0.85) as usize])
    }
    /// Composition offset of step `i` from the edge (negative before it).
    fn offset(&self, i: usize) -> f64 {
        let t = (i as f64 + 0.5) * self.levels.step;
        (t - self.edge) / self.rate
    }
    fn covered(&self, i: usize) -> bool {
        let (a, b) = (i as f64 * self.levels.step, (i + 1) as f64 * self.levels.step);
        self.words.iter().any(|w| spoken(w) && w.start < b && a < w.end)
    }
}
/// What a join sounds like, for a model that can't hear it: the loudness
/// envelope [`HEARD_SPAN`] either side, whether the voice stops and starts
/// cleanly, breaths and clicks near the cut, and the jump in level across it.
///
/// `gain_db`: each side's clip gain as the mix plays it (out, in), so the
/// jump is the one heard in the mix, not in the recording.
fn heard(out: &Side, into: &Side, gain_db: [f64; 2]) -> (Value, Vec<String>) {
    if out.levels.rms.is_empty() || into.levels.rms.is_empty() {
        return (Value::Null, vec![]);
    }
    let n = (HEARD_SPAN / HEARD_STEP).round() as usize;
    let envelope = |s: &Side, ahead: bool| -> Vec<Value> {
        let mut v: Vec<Value> = (0..n)
            .map(|k| {
                let (a, b) = (k as f64 * HEARD_STEP, (k + 1) as f64 * HEARD_STEP);
                s.level(ahead, a, b).map_or(Value::Null, |d| json!(d.round()))
            })
            .collect();
        if !ahead {
            v.reverse();
        }
        v
    };
    // The voice at the cut: the last (or first) 40 ms.
    let edge_state = |s: &Side, ahead: bool| -> (&'static str, Option<f64>) {
        let Some(d) = s.level(ahead, 0., EDGE_APPROACH) else {
            return ("no sound", None);
        };
        let state = if d >= s.room.sound_db {
            "sounding"
        } else if d >= s.room.room_db + 8. {
            "low sound"
        } else {
            "clean"
        };
        (state, Some(d))
    };
    let (ends, out_db) = edge_state(out, false);
    let (starts, in_db) = edge_state(into, true);
    // Breaths: 0.1 s or more over the room but under speaking level, with
    // no word on it. Clicks: a step whose peak stands far over its own level
    // and the room while the voice is quiet.
    let mut breaths = vec![];
    let mut clicks = vec![];
    let mut problems = vec![];
    for (s, ahead, side) in [(out, false, "out"), (into, true, "in")] {
        let r = s.steps(ahead, 0., HEARD_SPAN + 0.2);
        // The step right at the cut: a breath touches the cut only when it
        // still sounds there (w231: a whole breath that ended 0.01 s before
        // the cut was flagged as split).
        let at_cut = if r.is_empty() { None } else if ahead { Some(r.start) } else { Some(r.end - 1) };
        let mut run: Option<(usize, usize)> = None;
        let close = |run: &mut Option<(usize, usize)>, breaths: &mut Vec<Value>| {
            if let Some((a, b)) = run.take() {
                let secs = (b - a) as f64 * s.levels.step / s.rate;
                if secs >= 0.1 {
                    let (x, y) = (s.offset(a) - 0.01 / s.rate, s.offset(b - 1) + 0.01 / s.rate);
                    let touches = at_cut.is_some_and(|c| (a..b).contains(&c));
                    breaths.push(json!({"side": side, "start": r2(x), "end": r2(y), "touchesCut": touches}));
                }
            }
        };
        for i in r {
            let d = s.levels.db_at(i);
            let breathy = d >= s.room.room_db + 8. && d < s.room.sound_db && !s.covered(i);
            if breathy {
                run = Some(run.map_or((i, i + 1), |(a, _)| (a, i + 1)));
            } else {
                close(&mut run, &mut breaths);
            }
            let peak = db(f64::from(s.levels.peak[i]));
            if d < s.room.sound_db && peak >= s.room.room_db + 30. && peak - d >= 15. {
                let at = s.offset(i);
                if at.abs() <= HEARD_SPAN {
                    clicks.push(json!({"side": side, "at": r2(at), "peakDb": peak.round()}));
                }
            }
        }
        close(&mut run, &mut breaths);
    }
    let [gain_out, gain_in] = gain_db;
    let level_jump = match (out.speech_level(false), into.speech_level(true)) {
        (Some(a), Some(b)) => Some(r1(b + gain_in - (a + gain_out))),
        _ => None,
    };
    let edge_jump = out_db
        .zip(in_db)
        .map(|(a, b)| r1(b + gain_in - (a + gain_out)));
    if let Some(j) = level_jump.filter(|j| j.abs() >= 4.) {
        problems.push(format!(
            "the voice is {:.1} dB {} after the cut",
            j.abs(),
            if j > 0. { "louder" } else { "quieter" }
        ));
    }
    if breaths.iter().any(|b| b["touchesCut"] == true) {
        problems.push("the cut splits a breath".into());
    }
    for c in &clicks {
        problems.push(format!(
            "a click {:.2} s {} the cut",
            c["at"].as_f64().unwrap_or(0.).abs(),
            if c["side"] == "out" { "before" } else { "after" }
        ));
    }
    if ends == "sounding" && starts != "sounding" {
        problems.push("sound stops abruptly at the cut".into());
    }
    // The room either side (w236): the air the cut abuts, when neither side
    // is speech, its level and its tone (brightness). A step the louder side
    // stands clear of the room over is heard as the room changing.
    let air = ends != "sounding" && starts != "sounding";
    let room_jump = edge_jump.filter(|_| air);
    let tone_jump = (air && out_db.zip(in_db).is_some_and(|(a, b)| a.max(b) >= out.room.room_db + ROOM_AUDIBLE_DB))
        .then(|| out.tone(false, 0., 0.04).zip(into.tone(true, 0., 0.04)).map(|(a, b)| r1(b - a)))
        .flatten();
    if let Some(j) = room_jump.filter(|j| j.abs() >= ROOM_STEP_DB)
        && out_db.zip(in_db).is_some_and(|(a, b)| a.max(b) + gain_out.max(gain_in) >= out.room.room_db + ROOM_AUDIBLE_DB)
    {
        problems.push(format!(
            "the room tone steps {:.1} dB {} at the cut",
            j.abs(),
            if j > 0. { "up" } else { "down" }
        ));
    }
    if let Some(j) = tone_jump.filter(|j| j.abs() >= TONE_STEP_DB) {
        problems.push(format!(
            "the air turns {:.1} dB {} at the cut",
            j.abs(),
            if j > 0. { "brighter" } else { "duller" }
        ));
    }
    let audio = json!({
        "envelopeDb": {"step": HEARD_STEP, "out": envelope(out, false), "in": envelope(into, true)},
        "voiceEnds": ends,
        "voiceStarts": starts,
        "breaths": breaths,
        "clicks": clicks,
        "levelJumpDb": level_jump,
        "edgeJumpDb": edge_jump,
        // The room either side, when neither side is speech (w236).
        "roomJumpDb": room_jump,
        "toneJumpDb": tone_jump,
        // Where the speech sits either side in the recording (before gain),
        // so a jump from a change of speaker reads apart from one from gain.
        "speechDb": {"out": out.speech_level(false).map(r1), "in": into.speech_level(true).map(r1)},
        "gainDb": {"out": r1(gain_out), "in": r1(gain_in)},
        // The recording's room floor and speech (w247: over street noise a
        // "breath" can be the street; how far the speech stands over the
        // room says how much a breath call is worth).
        "room": {"db": r1(out.room.room_db), "speechDb": r1(out.room.speech_db)},
        "clean": problems.is_empty(),
    });
    (audio, problems)
}
fn r1(v: f64) -> f64 {
    (v * 10.).round() / 10.
}
/// A join as heard: the quiet it plays, an edge in a sounding word, the
/// voice's entry after the cut, words said on both sides of it, and what it
/// sounds like (`audio`, see [`heard`]).
pub fn join(out: &Side, into: &Side) -> Value {
    join_in_mix(out, into, [0., 0.])
}
/// As [`join`], with each side's clip gain in dB (out, in) as the mix plays
/// it: the level jump is measured as heard in the mix.
pub fn join_in_mix(out: &Side, into: &Side, gain_db: [f64; 2]) -> Value {
    let after = r2(out.air(false));
    let before = r2(into.air(true));
    let last = out.played(false);
    let next = into.played(true);
    let quote = |ws: &[&Word]| {
        ws.iter()
            .map(|w| w.text.trim())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut doubled = None;
    // The speaker's own repeat across the join is not the cut's (w230:
    // "right people. People will take"): the word before the cut ends a
    // sentence and the next one starts the next.
    let own = last
        .first()
        .is_some_and(|a| a.text.trim().trim_end_matches(['"', '\'', ')', '”', '’']).ends_with(['.', '?', '!']));
    for k in (1..=3).rev() {
        if own {
            break;
        }
        if last.len() >= k && next.len() >= k {
            let a: Vec<String> = last[..k]
                .iter()
                .rev()
                .map(|w| uncontract(&token(&w.text)).to_owned())
                .collect();
            let b: Vec<String> = next[..k]
                .iter()
                .map(|w| uncontract(&token(&w.text)).to_owned())
                .collect();
            if a == b && a.iter().all(|t| !t.is_empty()) {
                doubled = Some(quote(&next[..k]));
                break;
            }
        }
    }
    if doubled.is_none()
        && !own
        && let (Some(a), Some(b)) = (last.first(), next.first())
    {
        let (ka, kb) = (token(&a.text), token(&b.text));
        if ka.len() >= 3 && kb.len() > ka.len() && kb.starts_with(&ka) {
            doubled = Some(format!("{} ‖ {}", a.text.trim(), b.text.trim()));
        }
    }
    let clip_out = out.clipped().or_else(|| out.release_clipped());
    let clip_in = into.clipped();
    let voice_in = next
        .first()
        .map(|w| r2(((w.start - into.edge) / into.rate).max(0.)));
    let tail: Vec<&Word> = last.iter().take(3).rev().copied().collect();
    let head: Vec<&Word> = next.iter().take(3).copied().collect();
    let mut problems = vec![];
    if let Some(w) = clip_out {
        problems.push(format!(
            "the out edge cuts into “{}” while it sounds",
            w.text.trim()
        ));
    }
    if let Some(w) = clip_in {
        problems.push(format!(
            "the in edge cuts into “{}” while it sounds",
            w.text.trim()
        ));
    }
    if let Some(d) = &doubled {
        problems.push(format!("plays “{d}” on both sides"));
    }
    let (audio, heard_problems) = heard(out, into, gain_db);
    problems.extend(heard_problems);
    json!({
        "pause": r2(after + before), "airAfter": after, "airBefore": before,
        "outWords": quote(&tail), "inWords": quote(&head),
        "edgeInWord": {
            "out": clip_out.map(|w| w.text.trim()),
            "in": clip_in.map(|w| w.text.trim()),
        },
        "voiceIn": voice_in,
        "doubled": doubled,
        "problems": problems,
        "audio": audio,
    })
}

#[cfg(test)]
#[path = "perception_tests.rs"]
mod tests;
