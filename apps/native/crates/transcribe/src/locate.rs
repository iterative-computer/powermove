//! Where words sound, by the sound itself: a recording read 10 ms at a time
//! (level, voicing and pitch, brightness and the spectrum's shape), so a
//! filler the aligner timed wrong is found where it is heard, a hesitation
//! the speech model wrote as a word is heard as one, and the boundary
//! between two words said in one breath is found where the sound changes.
use crate::{perception as p, pipeline::Word};
use realfft::RealFftPlanner;
use serde::Serialize;

/// One frame every this many seconds.
pub const HOP: f64 = 0.01;
/// Spectrum bands (log-spaced, `LOW_HZ`..`HIGH_HZ`) in a frame's shape.
pub const BANDS: usize = 12;
const LOW_HZ: f64 = 200.;
const HIGH_HZ: f64 = 4000.;
/// The FFT a frame's shape is read from (32 ms at 16 kHz).
const FFT: usize = 512;

/// A moment of sound, centred on `t` (seconds of the recording).
#[derive(Clone, Debug)]
pub struct Frame {
    pub t: f64,
    /// RMS over 20 ms, dBFS.
    pub db: f64,
    /// Periodicity (0..1) and pitch: see [`p::pitch`].
    pub voiced: f32,
    pub hz: f32,
    /// Energy of the sample-to-sample difference over the energy, 20 ms:
    /// about 0.1 in a vowel, 1–3 in a hiss.
    pub bright: f64,
    /// The spectrum's shape: log band energies less their mean.
    pub shape: [f32; BANDS],
}

/// The frames of `pcm` (mono, `rate` Hz) from `a` to `b` seconds.
pub fn frames(pcm: &[f32], rate: f64, a: f64, b: f64) -> Vec<Frame> {
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT);
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let hann: Vec<f32> = (0..FFT)
        .map(|n| 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / FFT as f32).cos())
        .collect();
    // Band edges in FFT bins.
    let bin = |hz: f64| ((hz / rate * FFT as f64).round() as usize).clamp(1, FFT / 2);
    let edges: Vec<usize> = (0..=BANDS)
        .map(|k| bin(LOW_HZ * (HIGH_HZ / LOW_HZ).powf(k as f64 / BANDS as f64)))
        .collect();
    let half = (0.01 * rate) as usize;
    let mut out = vec![];
    let mut t = a.max(0.);
    while t < b {
        let c = (t * rate).round() as usize;
        if c < half + 1 || c + FFT / 2 >= pcm.len() || c < FFT / 2 {
            t += HOP;
            continue;
        }
        let (mut e, mut d) = (0f64, 0f64);
        for k in c - half..c + half {
            let x = f64::from(pcm[k]);
            e += x * x;
            let y = x - f64::from(pcm[k - 1]);
            d += y * y;
        }
        let db = 10. * (e / (2 * half) as f64 + 1e-12).log10();
        let bright = if e > 0. { d / e } else { 0. };
        for (n, v) in input.iter_mut().enumerate() {
            *v = pcm[c - FFT / 2 + n] * hann[n];
        }
        let mut shape = [0f32; BANDS];
        if fft.process(&mut input, &mut spectrum).is_ok() {
            for k in 0..BANDS {
                let (lo, hi) = (edges[k], edges[k + 1].max(edges[k] + 1));
                let power: f32 = spectrum[lo..hi].iter().map(|z| z.norm_sqr()).sum::<f32>() / (hi - lo) as f32;
                shape[k] = 10. * (power + 1e-12).log10();
            }
            let mean = shape.iter().sum::<f32>() / BANDS as f32;
            for v in &mut shape {
                *v -= mean;
            }
        }
        let pitch = p::pitch(pcm, rate, t);
        out.push(Frame {
            t,
            db,
            voiced: pitch.voiced,
            hz: pitch.hz,
            bright,
            shape,
        });
        t += HOP;
    }
    out
}

pub fn distance(x: &[f32; BANDS], y: &[f32; BANDS]) -> f64 {
    (x.iter().zip(y).map(|(a, b)| f64::from(a - b).powi(2)).sum::<f64>() / BANDS as f64).sqrt()
}
fn semis(a: f64, b: f64) -> f64 {
    12. * (a / b).log2()
}
fn r3(v: f64) -> f64 {
    (v * 1000.).round() / 1000.
}
fn r2(v: f64) -> f64 {
    (v * 100.).round() / 100.
}

/// A held, level sound: a run of voiced frames on one pitch and one
/// spectral shape (an "uh", an "um", a drawn-out vowel).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hum {
    pub start: f64,
    pub end: f64,
    /// Median pitch, Hz.
    pub hz: f64,
    /// How far the pitch moves over it (semitones, 10th to 90th percentile).
    pub wander: f64,
    /// How far the spectrum's shape moves (mean distance from its own mean,
    /// dB): a diphthong ("I'll") moves, a held "uh" doesn't.
    pub glide: f64,
    /// Ends in a nasal ("um"): its last part is darker and quieter.
    pub nasal: bool,
    /// Its mean spectral shape (the vowel), over its first two thirds.
    #[serde(skip)]
    pub shape: [f32; BANDS],
}
impl Hum {
    pub fn seconds(&self) -> f64 {
        self.end - self.start
    }
    /// 0..1: how much this sounds like a filler (long enough, level and
    /// steady).
    pub fn likeness(&self) -> f64 {
        let length = ((self.seconds() - 0.06) / 0.2).clamp(0., 1.);
        let level = (1. - self.wander / 3.).clamp(0., 1.);
        let steady = (1. - (self.glide - 2.) / 4.).clamp(0., 1.);
        r2(length * 0.4 + level * 0.3 + steady * 0.3)
    }
}
/// Voiced frames hold a pitch from this periodicity.
const VOICED: f32 = 0.45;
/// A hum's frames stay within this many semitones of its pitch...
const HUM_SEMIS: f64 = 1.5;
/// ... and this close (dB) to its spectral shape.
const HUM_SHAPE_DB: f64 = 6.;
/// The shortest hum (s).
const HUM_MIN: f64 = 0.06;

/// Every hum in `frames` at speaking level (`floor_db` and up), longest
/// first, none overlapping.
pub fn hums(frames: &[Frame], floor_db: f64) -> Vec<Hum> {
    let ok = |f: &Frame| f.db >= floor_db && f.voiced >= VOICED && f.hz > 0.;
    let mut taken = vec![false; frames.len()];
    let mut out = vec![];
    loop {
        // The longest run grown from any free frame.
        let mut best: Option<(usize, usize)> = None;
        for s in 0..frames.len() {
            if taken[s] || !ok(&frames[s]) {
                continue;
            }
            let (mut hz_sum, mut n) = (f64::from(frames[s].hz).ln(), 1.);
            let mut mean = frames[s].shape;
            let mut e = s + 1;
            while e < frames.len() && !taken[e] && ok(&frames[e]) {
                let f = &frames[e];
                let hz = (hz_sum / n).exp();
                if semis(f64::from(f.hz), hz).abs() > HUM_SEMIS || distance(&f.shape, &mean) > HUM_SHAPE_DB {
                    break;
                }
                hz_sum += f64::from(f.hz).ln();
                n += 1.;
                for (m, v) in mean.iter_mut().zip(&f.shape) {
                    *m += (v - *m) / n as f32;
                }
                e += 1;
            }
            if best.is_none_or(|(a, b)| e - s > b - a) {
                best = Some((s, e));
            }
        }
        let Some((s, e)) = best else { break };
        if (e - s) as f64 * HOP < HUM_MIN {
            break;
        }
        for t in &mut taken[s..e] {
            *t = true;
        }
        out.push(hum_of(&frames[s..e]));
    }
    out
}
fn hum_of(run: &[Frame]) -> Hum {
    let mut hz: Vec<f64> = run.iter().map(|f| f64::from(f.hz)).collect();
    hz.sort_by(f64::total_cmp);
    let pct = |q: f64| hz[((hz.len() - 1) as f64 * q).round() as usize];
    let mut mean = [0f32; BANDS];
    for f in run {
        for (m, v) in mean.iter_mut().zip(&f.shape) {
            *m += v / run.len() as f32;
        }
    }
    let glide = run.iter().map(|f| distance(&f.shape, &mean)).sum::<f64>() / run.len() as f64;
    // An "m": the last third is darker (the top bands fall) than the first.
    let third = (run.len() / 3).max(1);
    let top = |fs: &[Frame]| fs.iter().map(|f| f64::from(f.shape[BANDS - 4..].iter().sum::<f32>())).sum::<f64>() / fs.len() as f64;
    let nasal = run.len() >= 9 && top(&run[run.len() - third..]) < top(&run[..third]) - 8.;
    let mut vowel = [0f32; BANDS];
    let head = &run[..(run.len() * 2).div_ceil(3)];
    for f in head {
        for (m, v) in vowel.iter_mut().zip(&f.shape) {
            *m += v / head.len() as f32;
        }
    }
    Hum {
        shape: vowel,
        start: r3(run[0].t - HOP / 2.),
        end: r3(run[run.len() - 1].t + HOP / 2.),
        hz: r2(pct(0.5)),
        wander: r2(semis(pct(0.9), pct(0.1))),
        glide: r2(glide),
        nasal,
    }
}

/// Where a word sounds.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Located {
    pub word: usize,
    pub text: String,
    /// Its sound, seconds of the recording.
    pub start: f64,
    pub end: f64,
    /// Where the transcript has it.
    pub was: [f64; 2],
    /// 0..1.
    pub confidence: f64,
    /// `"hum"` (a filler's held sound), `"energy"` (the sound over its
    /// time, onset to offset) or `"transcript"` (no better read).
    pub by: &'static str,
    /// Moved off the transcript's time by more than 50 ms.
    pub moved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hum: Option<Hum>,
    pub note: String,
}

/// About how long a word takes to say (s): 60 ms a letter, 0.12–0.8 s.
pub fn typical_length(text: &str) -> f64 {
    let letters = p::token(text).chars().filter(|c| c.is_alphanumeric()).count();
    (0.06 * letters as f64).clamp(0.12, 0.8)
}
/// The level speech sits at around `t` less this is still speech (dB).
const SPEECH_RANGE_DB: f64 = 22.;

/// Where filler word `i` sounds: the hum nearest its transcript time
/// between the words either side (a neighbour gives up a hum only when its
/// own time is longer than the word needs). Any other word: its sound over
/// its time, from onset to offset.
pub fn locate(words: &[Word], i: usize, pcm: &[f32], rate: f64) -> Option<Located> {
    let w = words.get(i)?;
    let filler = p::is_filler(&p::token(&w.text));
    let spoken: Vec<usize> = (0..words.len()).filter(|&k| p::spoken(&words[k])).collect();
    let at = spoken.iter().position(|&k| k == i);
    let prev = at.and_then(|k| k.checked_sub(1)).map(|k| &words[spoken[k]]);
    let next = at.and_then(|k| spoken.get(k + 1)).map(|&k| &words[k]);
    let (lo, hi) = (
        prev.map_or(w.start - 1., |x| x.start).max(w.start - 1.5).max(0.),
        next.map_or(w.end + 1., |x| x.end).min(w.end + 1.5),
    );
    let fr = frames(pcm, rate, lo, hi);
    if fr.is_empty() {
        return None;
    }
    let loud = fr.iter().map(|f| f.db).fold(f64::NEG_INFINITY, f64::max);
    let floor = (loud - SPEECH_RANGE_DB).max(-60.);
    let was = [r3(w.start), r3(w.end)];
    let base = |start: f64, end: f64, confidence: f64, by: &'static str, hum: Option<Hum>, note: String| Located {
        word: i,
        text: w.text.trim().to_owned(),
        start: r3(start),
        end: r3(end),
        was,
        confidence: r2(confidence),
        by,
        moved: (start - w.start).abs() > 0.05 || (end - w.end).abs() > 0.05,
        hum,
        note,
    };
    // How much of its own time sounds at speaking level.
    let own: Vec<&Frame> = fr.iter().filter(|f| f.t >= w.start && f.t <= w.end).collect();
    let sounds = if own.is_empty() { 0. } else { own.iter().filter(|f| f.db >= floor).count() as f64 / own.len() as f64 };
    if filler {
        let overlap = |h: &Hum| (h.end.min(w.end) - h.start.max(w.start)).max(0.);
        let gap = |h: &Hum| if overlap(h) > 0. { 0. } else { (h.start - w.end).max(w.start - h.end) };
        let all: Vec<Hum> = hums(&fr, floor).into_iter().filter(|h| h.seconds() >= 0.08 && h.wander <= 2.5).collect();
        let best = if sounds >= 0.5 {
            // Its time sounds: the hum over it, if any.
            all.into_iter()
                .filter(|h| gap(h) <= 0.06)
                .max_by(|a, b| (overlap(a) + a.likeness() * 0.1).total_cmp(&(overlap(b) + b.likeness() * 0.1)))
                .map(|mut h| {
                    // Never into the words either side ("but um" is one
                    // voiced run: the "um" starts where "but" ends).
                    h.start = h.start.max(prev.map_or(0., |x| x.end));
                    h.end = h.end.min(next.map_or(f64::INFINITY, |x| x.start));
                    let c = if h.end - h.start >= 0.06 { h.likeness() } else { 0. };
                    (h, c)
                })
                .filter(|(_, c)| *c > 0.)
        } else {
            // Nothing sounds at its time: the hum between its neighbours,
            // where a neighbour gives up a hum only when its own time holds
            // more than the word needs.
            let room = |x: Option<&Word>| x.map_or(0., |x| (x.end - x.start) - typical_length(&x.text));
            let inside = |x: Option<&Word>, h: &Hum| x.is_some_and(|x| h.start < x.end - 0.02 && h.end > x.start + 0.02);
            all.into_iter()
                .filter(|h| !(inside(prev, h) && room(prev) < h.seconds() * 0.8) && !(inside(next, h) && room(next) < h.seconds() * 0.8))
                .max_by(|a, b| (a.likeness() - 0.3 * gap(a)).total_cmp(&(b.likeness() - 0.3 * gap(b))))
                .map(|h| {
                    let c = h.likeness() * (1. - 0.3 * gap(&h)).clamp(0.6, 1.);
                    (h, c)
                })
        };
        if let Some((mut h, confidence)) = best {
            // Its whole sound: the hum is its steady part; the onset before
            // it and the decay after it (an "m" fading) are the filler's
            // too, out to where the sound stops, or to the lowest point
            // before the word beside it when they run together (w244: "but
            // um"'s decay was left as sound no word explains, and the cut
            // was held).
            // A neighbour whose time held the hum gives it up, and the decay
            // out to where the sound stops; it never gives up its own
            // sound (no lowest-point fallback into it).
            let held_prev = prev.is_some_and(|x| x.end > h.start + 1e-6);
            let held_next = next.is_some_and(|x| x.start < h.end - 1e-6);
            let lo_t = prev.map_or(lo, |x| if held_prev { x.start } else { x.end }).max(lo);
            let hi_t = next.map_or(hi, |x| if held_next { x.end } else { x.start }).min(hi);
            let after: Vec<&Frame> = fr.iter().filter(|f| f.t > h.end && f.t < hi_t).collect();
            h.end = match after.iter().position(|f| f.db < floor) {
                Some(k) => r3(after[k].t),
                None if !held_next => after.iter().min_by(|a, b| a.db.total_cmp(&b.db)).map_or(h.end, |f| r3(f.t)),
                None => h.end,
            };
            let before: Vec<&Frame> = fr.iter().rev().filter(|f| f.t < h.start && f.t > lo_t).collect();
            h.start = match before.iter().position(|f| f.db < floor) {
                Some(k) => r3(before[k].t),
                None if !held_prev => before.iter().min_by(|a, b| a.db.total_cmp(&b.db)).map_or(h.start, |f| r3(f.t)),
                None => h.start,
            };
            let note = if overlap(&h) > 0. {
                format!("held {:.2} s at {:.0} Hz over its transcript time", h.seconds(), h.hz)
            } else {
                format!(
                    "the transcript has it at {:.2}–{:.2} s, where nothing like it sounds; the held sound {:.2}–{:.2} s ({:.0} Hz, level) is it",
                    w.start, w.end, h.start, h.end, h.hz
                )
            };
            return Some(base(h.start, h.end, confidence, "hum", Some(h), note));
        }
    }
    // Onset to offset over its time: the frames at speaking level.
    let on: Vec<&Frame> = fr.iter().filter(|f| f.t >= w.start - 0.02 && f.t <= w.end + 0.02 && f.db >= floor).collect();
    match (on.first(), on.last()) {
        (Some(a), Some(b)) => {
            let share = on.len() as f64 * HOP / (w.end - w.start + 0.04).max(HOP);
            Some(base(a.t - HOP / 2., b.t + HOP / 2., share.min(1.) * 0.8, "energy", None, "its sound over its transcript time".into()))
        }
        _ => Some(base(w.start, w.end, 0.2, "transcript", None, "no sound at speaking level over its time".into())),
    }
}

/// Fillers moved to where they sound (w244: "Um" timed at 65.08, inside
/// "crazy"'s tail, sounds at 65.93–66.29, inside the time the aligner gave
/// "anyways"). A neighbour whose time held the filler's sound gives that
/// part up; word order never changes. Returns each filler moved.
pub fn relocate_fillers(words: &mut [Word], pcm: &[f32], rate: f64) -> Vec<Located> {
    let mut moved = vec![];
    for i in 0..words.len() {
        if !p::spoken(&words[i]) || !p::is_filler(&p::token(&words[i].text)) {
            continue;
        }
        let Some(l) = locate(words, i, pcm, rate) else { continue };
        if l.by != "hum" || !l.moved || l.confidence < 0.5 {
            continue;
        }
        place(words, i, l.start, l.end);
        // The word after it starts where it sounds (not at the filler's end).
        if let Some(x) = words.get(i + 1)
            && (x.start - l.end).abs() < 1e-9
        {
            let fr = frames(pcm, rate, x.start, x.end);
            let loud = fr.iter().map(|f| f.db).fold(f64::NEG_INFINITY, f64::max);
            if let Some(f) = fr.iter().find(|f| f.db >= loud - 12.) {
                let on = r3((f.t - HOP).max(x.start));
                if on < x.end - 0.04 {
                    words[i + 1].start = on;
                }
            }
        }
        moved.push(l);
    }
    moved
}
/// Word `i` set to `start..end`; the words before it end by its start and
/// the words after it start after its end (each keeps at least 40 ms).
fn place(words: &mut [Word], i: usize, start: f64, end: f64) {
    words[i].start = start;
    words[i].end = end;
    for k in (0..i).rev() {
        let x = &mut words[k];
        if x.end <= start {
            break;
        }
        x.end = start;
        x.start = x.start.min(x.end - 0.04);
    }
    for x in words.iter_mut().skip(i + 1) {
        if x.start >= end {
            break;
        }
        x.start = end;
        x.end = x.end.max(x.start + 0.04);
    }
}

/// Short words a hesitation is written as when the speech model hears a
/// word in it ("uh" as "I'll" or "a").
const HEARD_AS: &[&str] = &["i'll", "ill", "i", "ah", "oh", "huh", "eh"];

/// The held sound over word `i`'s own time: its longest voiced run within
/// 10 dB of its loudest frame, as a [`Hum`], with the share of the word's
/// time it covers.
pub fn word_hum(w: &Word, pcm: &[f32], rate: f64) -> Option<(Hum, f64)> {
    let fr = frames(pcm, rate, w.start, w.end);
    let loud = fr.iter().map(|f| f.db).fold(f64::NEG_INFINITY, f64::max);
    let ok = |f: &Frame| f.db >= loud - 10. && f.voiced >= VOICED && f.hz > 0.;
    let (mut best, mut s) = ((0, 0), None);
    for (k, f) in fr.iter().enumerate() {
        match (ok(f), s) {
            (true, None) => s = Some(k),
            (false, Some(a)) => {
                if k - a > best.1 - best.0 {
                    best = (a, k);
                }
                s = None;
            }
            _ => {}
        }
    }
    if let Some(a) = s
        && fr.len() - a > best.1 - best.0
    {
        best = (a, fr.len());
    }
    if best.1 == best.0 {
        return None;
    }
    let hum = hum_of(&fr[best.0..best.1]);
    let covers = hum.seconds() / (w.end - w.start).max(HOP);
    Some((hum, r2(covers.min(1.))))
}
/// How this speaker's fillers sound: the mean vowel shape of the
/// transcript's fillers found as hums (at least two), else None.
pub fn filler_voice(words: &[Word], pcm: &[f32], rate: f64) -> Option<[f32; BANDS]> {
    let mut sum = [0f32; BANDS];
    let mut n = 0;
    for i in 0..words.len() {
        if !p::spoken(&words[i]) || !p::is_filler(&p::token(&words[i].text)) {
            continue;
        }
        if let Some(Located { hum: Some(h), confidence, .. }) = locate(words, i, pcm, rate)
            && confidence >= 0.6
        {
            for (m, v) in sum.iter_mut().zip(&h.shape) {
                *m += v;
            }
            n += 1;
        }
    }
    (n >= 2).then(|| sum.map(|v| v / n as f32))
}
/// A transcript word that sounds like a filler: one of [`HEARD_AS`], whose
/// sound over its time is one level hum with no glide (a diphthong like
/// "I'll" or "I" glides; the "uh" the speech model heard as "I'll" doesn't),
/// shaped like this speaker's own fillers (`voice`, [`filler_voice`]; none
/// without it).
/// Returns the hum, how far its vowel is from the speaker's fillers (dB),
/// and a confidence.
pub fn heard_as_word(w: &Word, pcm: &[f32], rate: f64, voice: Option<&[f32; BANDS]>) -> Option<(Hum, Option<f64>, f64)> {
    let k = p::token(&w.text);
    if !HEARD_AS.contains(&k.as_str()) || w.end - w.start > 0.45 {
        return None;
    }
    // Without the speaker's own fillers to compare with, a level vowel is
    // no evidence (a flat "I" is a word).
    let voice = voice?;
    let (hum, covers) = word_hum(w, pcm, rate)?;
    let like = Some(r2(distance(&hum.shape, voice)));
    let level = hum.wander <= 1. && hum.glide <= HEARD_GLIDE && hum.seconds() >= 0.07 && covers >= 0.45 && like.is_none_or(|d| d <= VOICE_DB);
    level.then(|| {
        let c = r2((0.4 + 0.2 * covers + 0.1 * (HEARD_GLIDE - hum.glide) + like.map_or(0., |d| 0.05 * (VOICE_DB - d))).clamp(0.3, 0.75));
        (hum, like, c)
    })
}
/// A vowel this close (dB, spectral shape) to the speaker's fillers is one.
const VOICE_DB: f64 = 4.;
/// A hum whose spectral shape moves more than this (dB) is a diphthong.
const HEARD_GLIDE: f64 = 3.;

/// Where the sound between two words said in one breath changes from one
/// to the other, near `at` (within `reach` s, the nearest): a dip in level,
/// or a voiced sound turning into a hiss (or back). None when the voicing,
/// level and spectrum run straight through ("but um", "for like", "and
/// uh"): no edge there keeps one word whole without the other. `pcm` starts
/// at second 0 of `at`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Boundary {
    pub at: f64,
    /// `"dip"`, `"brightness"` or `"spectrum"` ([`spectral_boundary`]).
    pub by: &'static str,
    /// dB under the sound either side (dip), or the brightness ratio.
    pub strength: f64,
}
/// A dip this far under both sides (dB) is a boundary.
pub const BOUNDARY_DIP_DB: f64 = 6.;
/// Brightness this many times over (or under) across 15 ms is one, when
/// one side is a hiss (a vowel running into a nasal inside "and" is not).
pub const BOUNDARY_BRIGHTNESS: f64 = 4.;
const HISS: f64 = 0.5;
pub fn boundary(pcm: &[f32], rate: f64, at: f64, reach: f64) -> Option<Boundary> {
    let side = |a: f64, b: f64| -> Option<(f64, f64)> {
        let (i, j) = ((a * rate).round().max(1.) as usize, ((b * rate).round() as usize).min(pcm.len()));
        if j <= i + 4 {
            return None;
        }
        let (mut e, mut d) = (0f64, 0f64);
        for k in i..j {
            let x = f64::from(pcm[k]);
            e += x * x;
            let y = x - f64::from(pcm[k - 1]);
            d += y * y;
        }
        Some((10. * (e / (j - i) as f64 + 1e-12).log10(), if e > 0. { d / e } else { 0. }))
    };
    let mut best: Option<Boundary> = None;
    let mut t = at - reach;
    while t <= at + reach + 1e-9 {
        if let (Some((_, lb)), Some((_, rb)), Some((md, _)), Some((ld, _)), Some((rd, _))) =
            (side(t - 0.015, t), side(t, t + 0.015), side(t - 0.005, t + 0.005), side(t - 0.04, t - 0.015), side(t + 0.015, t + 0.04))
        {
            let ratio = (lb / rb.max(1e-9)).max(rb / lb.max(1e-9));
            let (by, strength) = if ld.min(rd) - md >= BOUNDARY_DIP_DB {
                ("dip", ld.min(rd) - md)
            } else if ratio >= BOUNDARY_BRIGHTNESS && lb.max(rb) >= HISS {
                ("brightness", ratio)
            } else {
                t += 0.0025;
                continue;
            };
            let here = Boundary { at: r3(t), by, strength: r2(strength) };
            if best.as_ref().is_none_or(|b| (t - at).abs() < (b.at - at).abs() - 1e-9) {
                best = Some(here);
            }
        }
        t += 0.0025;
    }
    best
}

/// Spectral change this large (dB, the shape's RMS difference across the
/// boundary) is a place the sound turns from one word to the next.
pub const SPECTRAL_MIN_DB: f64 = 3.;
/// Where the spectrum's shape changes most between `lo` and `hi` s (w247:
/// "uh, most" and "Like I'm" over street noise had no dip and no hiss, so
/// [`boundary`] found nothing and the held filler had no option): the mean
/// shape of the 30 ms before each point against the 30 ms after it, the
/// level left out (the room's noise moves it). None when no point changes
/// by [`SPECTRAL_MIN_DB`]. `pcm` starts at second 0.
#[cfg(test)]
fn spectral_boundary(pcm: &[f32], rate: f64, lo: f64, hi: f64) -> Option<Boundary> {
    spectral_turns(pcm, rate, lo, hi, 1).into_iter().next()
}
/// The places between `lo` and `hi` s where the spectrum's shape turns, as
/// [`spectral_boundary`] reads them: up to `n` turns of at least
/// [`SPECTRAL_MIN_DB`], at least [`TURN_APART`] s apart, strongest first
/// (w247: in "Like I'm" the strongest turn was into the /k/ of "like", so a
/// cut there left the /k/ playing; the turn out of it, into "I'm", was the
/// next strongest).
pub fn spectral_turns(pcm: &[f32], rate: f64, lo: f64, hi: f64, n: usize) -> Vec<Boundary> {
    let fr = frames(pcm, rate, lo - 0.035, hi + 0.035);
    if fr.len() < 6 {
        return vec![];
    }
    let mean = |s: &[Frame]| {
        let mut m = [0f32; BANDS];
        for f in s {
            for (k, v) in m.iter_mut().enumerate() {
                *v += f.shape[k] / s.len() as f32;
            }
        }
        m
    };
    let mut all: Vec<Boundary> = vec![];
    for k in 3..=fr.len() - 3 {
        let t = (fr[k - 1].t + fr[k].t) / 2.;
        if t < lo - 1e-9 || t > hi + 1e-9 {
            continue;
        }
        let d = distance(&mean(&fr[k - 3..k]), &mean(&fr[k..k + 3]));
        all.push(Boundary { at: r3(t), by: "spectrum", strength: r2(d) });
    }
    all.retain(|b| b.strength >= SPECTRAL_MIN_DB);
    all.sort_by(|a, b| b.strength.total_cmp(&a.strength));
    let mut out: Vec<Boundary> = vec![];
    for b in all {
        if out.len() < n && out.iter().all(|o| (o.at - b.at).abs() >= TURN_APART) {
            out.push(b);
        }
    }
    out
}
/// Turns closer than this (s) are one.
pub const TURN_APART: f64 = 0.03;

#[cfg(test)]
mod tests {
    use super::*;
    const RATE: f64 = 16_000.;
    /// A voiced sound from `a` to `b` s: harmonics of `hz` weighted by a
    /// vowel shape that moves from `from` to `to` (formant-ish weights per
    /// harmonic band), at `amp`.
    fn voice(pcm: &mut [f32], a: f64, b: f64, hz: f64, from: [f32; 4], to: [f32; 4], amp: f32) {
        let (i, j) = ((a * RATE) as usize, ((b * RATE) as usize).min(pcm.len()));
        let mut phase = 0f64;
        for n in i..j {
            let x = (n - i) as f32 / (j - i).max(1) as f32;
            let shape: Vec<f32> = from.iter().zip(&to).map(|(p, q)| p + (q - p) * x).collect();
            phase += std::f64::consts::TAU * hz / RATE;
            let mut v = 0f32;
            for h in 1..30 {
                let f = hz * h as f64;
                let band = ((f / 1000.).floor() as usize).min(3);
                v += shape[band] * (phase * h as f64).sin() as f32 / h as f32;
            }
            // 5 ms ramps.
            let ramp = ((n - i) as f32 / 80.).min((j - n) as f32 / 80.).min(1.);
            pcm[n] += amp * v * ramp;
        }
    }
    fn hiss(pcm: &mut [f32], a: f64, b: f64, amp: f32) {
        let mut seed = 12345u32;
        for v in &mut pcm[(a * RATE) as usize..(b * RATE) as usize] {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let r = (seed >> 16) as f32 / 32768. - 1.;
            *v += amp * r;
        }
    }
    fn room(len: f64) -> Vec<f32> {
        let mut pcm = vec![0f32; (len * RATE) as usize];
        hiss(&mut pcm, 0., len, 0.0005);
        pcm
    }
    fn w(text: &str, start: f64, end: f64) -> Word {
        Word { text: text.into(), start, end, confidence: None }
    }
    const UH: [f32; 4] = [1., 0.6, 0.15, 0.05];
    const EE: [f32; 4] = [1., 0.1, 0.5, 0.3];
    const AH: [f32; 4] = [1., 0.9, 0.2, 0.05];

    #[test]
    fn a_filler_timed_where_nothing_sounds_moves_onto_its_hum() {
        // IMG_6254 word 183: "crazy. Um anyways" with "Um" timed in
        // crazy's tail (65.08) and its hum inside the time given "anyways".
        let mut pcm = room(4.);
        voice(&mut pcm, 0.5, 1.0, 140., AH, EE, 0.2); // "crazy"
        voice(&mut pcm, 1.9, 2.25, 116., UH, UH, 0.2); // the um, level
        voice(&mut pcm, 2.35, 2.75, 125., AH, EE, 0.2); // "anyways"
        let mut words = vec![w("crazy.", 0.5, 1.0), w("Um", 1.02, 1.12), w("anyways,", 1.9, 2.75), w("next", 3.2, 3.5)];
        let moved = relocate_fillers(&mut words, &pcm, RATE);
        assert_eq!(moved.len(), 1, "{moved:?}");
        assert!((words[1].start - 1.9).abs() < 0.04 && (words[1].end - 2.25).abs() < 0.04, "{:?}", words[1]);
        // "anyways" gives the um up and starts at its own onset.
        assert!(words[2].start > 2.25 && words[2].start < 2.4, "{:?}", words[2]);
        assert!(moved[0].note.contains("nothing like it sounds"), "{}", moved[0].note);
    }
    #[test]
    fn a_filler_where_it_sounds_stays_and_never_takes_its_neighbour() {
        // "but um": one voiced run; the um's hum starts where "but" ends.
        let mut pcm = room(2.);
        voice(&mut pcm, 0.47, 0.78, 121., UH, UH, 0.2);
        let mut words = vec![w("but", 0.47, 0.58), w("um", 0.66, 0.78), w("it", 0.88, 0.96)];
        relocate_fillers(&mut words, &pcm, RATE);
        assert!(words[1].start >= 0.58 - 1e-9, "{:?}", words[1]);
        assert!((words[0].start - 0.47).abs() < 1e-9 && (words[0].end - 0.58).abs() < 1e-9, "{:?}", words[0]);
    }
    #[test]
    fn words_said_in_one_breath_have_a_boundary_only_where_the_sound_changes() {
        // "but um" / "for like" / "and uh": the voice runs straight through.
        let mut pcm = room(1.);
        voice(&mut pcm, 0.2, 0.8, 120., AH, UH, 0.2);
        assert_eq!(boundary(&pcm, RATE, 0.5, 0.06), None);
        // "uh sometimes": the voice turns into a hiss.
        let mut pcm = room(1.);
        voice(&mut pcm, 0.2, 0.5, 120., UH, UH, 0.2);
        hiss(&mut pcm, 0.5, 0.7, 0.05);
        let b = boundary(&pcm, RATE, 0.48, 0.06).expect("a boundary");
        assert_eq!(b.by, "brightness");
        assert!((b.at - 0.5).abs() < 0.02, "{b:?}");
        // A dip between two vowels (the voice drops 14 dB for 30 ms).
        let mut pcm = room(1.);
        voice(&mut pcm, 0.2, 0.49, 120., UH, UH, 0.2);
        voice(&mut pcm, 0.485, 0.515, 120., UH, UH, 0.04);
        voice(&mut pcm, 0.51, 0.8, 120., UH, UH, 0.2);
        let b = boundary(&pcm, RATE, 0.5, 0.06).expect("a dip");
        assert_eq!(b.by, "dip");
    }
    /// w247: "Like I'm" over street noise: no dip, no hiss, but the vowel
    /// turns; the boundary by spectrum sits where it turns. A vowel that
    /// never changes has none.
    #[test]
    fn a_boundary_by_spectrum_is_found_over_noise() {
        let mut pcm = room(1.2);
        hiss(&mut pcm, 0., 1.2, 0.03);
        // The two vowels overlap by their 5 ms ramps: no dip between them.
        voice(&mut pcm, 0.2, 0.505, 120., AH, AH, 0.2);
        voice(&mut pcm, 0.495, 0.8, 120., EE, EE, 0.2);
        assert_eq!(boundary(&pcm, RATE, 0.5, 0.06).map(|b| b.by), None, "no dip, no hiss: the old boundary finds nothing");
        let b = spectral_boundary(&pcm, RATE, 0.4, 0.6).expect("a boundary by spectrum");
        assert_eq!(b.by, "spectrum");
        assert!((b.at - 0.5).abs() <= 0.02, "{b:?}");
        let mut flat = room(1.2);
        hiss(&mut flat, 0., 1.2, 0.03);
        voice(&mut flat, 0.2, 0.8, 120., UH, UH, 0.2);
        assert_eq!(spectral_boundary(&flat, RATE, 0.4, 0.6), None);
        // A third vowel 0.1 s on: two turns, apart, the vowel change each.
        let mut three = room(1.2);
        hiss(&mut three, 0., 1.2, 0.03);
        voice(&mut three, 0.2, 0.505, 120., AH, AH, 0.2);
        voice(&mut three, 0.495, 0.605, 120., EE, EE, 0.2);
        voice(&mut three, 0.595, 0.9, 120., UH, UH, 0.2);
        let turns = spectral_turns(&three, RATE, 0.4, 0.7, 3);
        assert!(turns.len() >= 2, "{turns:?}");
        assert!(turns.iter().any(|t| (t.at - 0.5).abs() <= 0.02) && turns.iter().any(|t| (t.at - 0.6).abs() <= 0.02), "{turns:?}");
        assert!(turns.windows(2).all(|w| w[0].strength >= w[1].strength && (w[0].at - w[1].at).abs() >= TURN_APART), "{turns:?}");
    }
    #[test]
    fn a_hesitation_written_as_a_word_is_heard_as_a_filler() {
        // IMG_6254 70.38: "and uh follow" read "and I'll follow". The
        // speaker's own uhs set how their fillers sound.
        let mut pcm = room(6.);
        voice(&mut pcm, 0.5, 0.8, 120., UH, UH, 0.2); // uh
        voice(&mut pcm, 1.5, 1.8, 118., UH, UH, 0.2); // um
        voice(&mut pcm, 3.0, 3.1, 121., UH, UH, 0.2); // "I'll": level, like the uhs
        voice(&mut pcm, 4.0, 4.15, 125., [1., 1., 0.02, 0.01], [1., 0.02, 1., 0.8], 0.2); // a real "I'll": it glides
        let words = vec![w("uh", 0.5, 0.8), w("um", 1.5, 1.8), w("I'll", 2.98, 3.12), w("I'll", 4.0, 4.15)];
        let v = filler_voice(&words, &pcm, RATE).expect("the speaker's fillers");
        let flat = heard_as_word(&words[2], &pcm, RATE, Some(&v));
        assert!(flat.is_some(), "the level hum is a filler");
        assert!(heard_as_word(&words[3], &pcm, RATE, Some(&v)).is_none(), "a diphthong is a word");
        assert!(heard_as_word(&words[2], &pcm, RATE, None).is_none(), "no fillers to compare with: no call");
        // A level vowel unlike the speaker's fillers is not one either.
        let mut other = room(6.);
        voice(&mut other, 0.5, 0.8, 120., UH, UH, 0.2);
        voice(&mut other, 1.5, 1.8, 118., UH, UH, 0.2);
        voice(&mut other, 3.0, 3.1, 121., EE, EE, 0.2);
        let v = filler_voice(&words, &other, RATE).expect("fillers");
        assert!(heard_as_word(&words[2], &other, RATE, Some(&v)).is_none());
    }
    #[test]
    fn locate_says_where_a_word_sounds() {
        let mut pcm = room(3.);
        voice(&mut pcm, 1.0, 1.3, 120., AH, EE, 0.2);
        let words = vec![w("hello", 0.95, 1.4)];
        let l = locate(&words, 0, &pcm, RATE).expect("located");
        assert_eq!(l.by, "energy");
        assert!((l.start - 1.0).abs() < 0.03 && (l.end - 1.3).abs() < 0.03, "{l:?}");
    }
}
