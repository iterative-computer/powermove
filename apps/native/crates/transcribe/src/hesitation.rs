//! Hesitations by their sound (w250): a filler ("uh", "um") is a voiced
//! sound held on one flat or slowly falling pitch, with steady formants near
//! the speaker's central vowel (or a nasal for "um"), changing little from
//! one moment to the next, a hesitation's length. Every threshold comes from
//! the recording's own speech: how steady its vowels are, where its voice
//! sits, its noise. It is found between words, at a word's edge where the
//! speech model folded it into the word ("so uh" written "so"), and as a
//! whole word the model wrote as a short real word ("uh" written "a").
use crate::{perception as p, pipeline::Word};
use realfft::RealFftPlanner;

/// One frame every this many seconds.
pub const HOP: f64 = 0.01;
/// Spectrum bands (log-spaced, `LOW_HZ`..`HIGH_HZ`) in a frame's shape.
pub const BANDS: usize = 16;
const LOW_HZ: f64 = 100.;
const HIGH_HZ: f64 = 5000.;
const FFT: usize = 512;
/// The pitch range of a voice (Hz).
const PITCH_LO: f64 = 50.;
const PITCH_HI: f64 = 420.;
/// Pitch is read at this rate (the sound decimated by 2).
const PITCH_RATE: f64 = 8000.;
/// A frame is voiced when its aperiodicity (YIN's normalized difference at
/// the period) is at most this.
pub const VOICED_AP: f32 = 0.35;

/// A moment of sound, centred on `t`.
#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub t: f64,
    /// RMS over 20 ms, dBFS.
    pub db: f32,
    /// YIN aperiodicity at the period (0 a pure tone, 1 noise).
    pub ap: f32,
    /// Pitch (Hz) when voiced, else 0.
    pub hz: f32,
    /// The spectrum's shape: log band energies less their mean (dB).
    pub shape: [f32; BANDS],
    /// How far the shape moved from the frame before (dB RMS).
    pub flux: f32,
}
impl Frame {
    pub fn voiced(&self) -> bool {
        self.hz > 0. && self.ap <= VOICED_AP
    }
}

/// A recording read every 10 ms: level, YIN pitch, the spectrum's shape and
/// how fast it moves.
pub struct Track {
    pub frames: Vec<Frame>,
}
impl Track {
    pub fn read(pcm: &[f32], rate: f64) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT);
        let mut input = fft.make_input_vec();
        let mut spectrum = fft.make_output_vec();
        let hann: Vec<f32> = (0..FFT)
            .map(|n| 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / FFT as f32).cos())
            .collect();
        let bin = |hz: f64| ((hz / rate * FFT as f64).round() as usize).clamp(1, FFT / 2);
        let edges: Vec<usize> = (0..=BANDS)
            .map(|k| bin(LOW_HZ * (HIGH_HZ / LOW_HZ).powf(k as f64 / BANDS as f64)))
            .collect();
        // Decimated by 2 for pitch (a 3-tap low-pass first).
        let step = (rate / PITCH_RATE).round().max(1.) as usize;
        let low: Vec<f32> = (0..pcm.len() / step)
            .map(|i| {
                let k = i * step;
                let a = if k > 0 { pcm[k - 1] } else { pcm[k] };
                let c = pcm.get(k + 1).copied().unwrap_or(pcm[k]);
                0.25 * a + 0.5 * pcm[k] + 0.25 * c
            })
            .collect();
        let prate = rate / step as f64;
        let half = (0.01 * rate) as usize;
        let n = (pcm.len() as f64 / rate / HOP) as usize;
        let mut frames = Vec::with_capacity(n);
        let mut prev: Option<[f32; BANDS]> = None;
        for k in 0..n {
            let t = k as f64 * HOP;
            let c = (t * rate).round() as usize;
            let mut f = Frame { t, db: -120., ap: 1., ..Default::default() };
            if c >= FFT / 2 && c + FFT / 2 < pcm.len() {
                let e: f64 = pcm[c - half..c + half].iter().map(|v| f64::from(*v).powi(2)).sum();
                f.db = (10. * (e / (2 * half) as f64 + 1e-12).log10()) as f32;
                for (j, v) in input.iter_mut().enumerate() {
                    *v = pcm[c - FFT / 2 + j] * hann[j];
                }
                if fft.process(&mut input, &mut spectrum).is_ok() {
                    for b in 0..BANDS {
                        let (lo, hi) = (edges[b], edges[b + 1].max(edges[b] + 1));
                        let power: f32 = spectrum[lo..hi].iter().map(|z| z.norm_sqr()).sum::<f32>() / (hi - lo) as f32;
                        f.shape[b] = 10. * (power + 1e-12).log10();
                    }
                    let mean = f.shape.iter().sum::<f32>() / BANDS as f32;
                    f.shape.iter_mut().for_each(|v| *v -= mean);
                }
                let (ap, hz) = yin(&low, prate, t);
                f.ap = ap;
                f.hz = hz;
            }
            f.flux = prev.map_or(0., |p| distance(&p, &f.shape) as f32);
            prev = Some(f.shape);
            frames.push(f);
        }
        smooth_pitch(&mut frames);
        Self { frames }
    }
    pub fn index(&self, t: f64) -> usize {
        ((t / HOP).round().max(0.) as usize).min(self.frames.len())
    }
    pub fn span(&self, a: f64, b: f64) -> &[Frame] {
        let (i, j) = (self.index(a), self.index(b));
        &self.frames[i.min(j)..j]
    }
}

/// YIN at `t`: aperiodicity at the best period and its pitch (0 when none).
fn yin(x: &[f32], rate: f64, t: f64) -> (f32, f32) {
    let w = (rate * 0.03) as usize;
    let (lo, hi) = ((rate / PITCH_HI) as usize, (rate / PITCH_LO) as usize);
    let c = (t * rate) as usize;
    let Some(s) = c.checked_sub(w / 2) else { return (1., 0.) };
    if s + w + hi + 1 >= x.len() {
        return (1., 0.);
    }
    let frame = &x[s..s + w + hi + 1];
    let e: f32 = frame[..w].iter().map(|v| v * v).sum();
    if e < 1e-8 {
        return (1., 0.);
    }
    let mut d = vec![0f32; hi + 1];
    for (tau, slot) in d.iter_mut().enumerate().skip(1) {
        let mut acc = 0f32;
        for j in 0..w {
            let v = frame[j] - frame[j + tau];
            acc += v * v;
        }
        *slot = acc;
    }
    // Cumulative mean normalized difference.
    let mut cm = vec![1f32; hi + 1];
    let mut sum = 0f32;
    for tau in 1..=hi {
        sum += d[tau];
        cm[tau] = if sum > 0. { d[tau] * tau as f32 / sum } else { 1. };
    }
    // The first dip under the threshold, at its own minimum; else the deepest.
    let mut best = None;
    let mut tau = lo;
    while tau <= hi {
        if cm[tau] < 0.2 {
            while tau < hi && cm[tau + 1] < cm[tau] {
                tau += 1;
            }
            best = Some(tau);
            break;
        }
        tau += 1;
    }
    let tau = best.unwrap_or_else(|| (lo..=hi).min_by(|a, b| cm[*a].total_cmp(&cm[*b])).unwrap_or(lo));
    // Parabolic interpolation around the dip.
    let p = if tau > lo && tau < hi {
        let (a, b, c) = (cm[tau - 1], cm[tau], cm[tau + 1]);
        let den = a - 2. * b + c;
        if den.abs() > 1e-9 { tau as f32 + 0.5 * (a - c) / den } else { tau as f32 }
    } else {
        tau as f32
    };
    (cm[tau].clamp(0., 1.), (rate as f32 / p).clamp(PITCH_LO as f32, PITCH_HI as f32))
}

/// Pitch octave slips taken back toward the frames around them (a median of
/// five on log pitch over voiced frames, folding an octave off when it is
/// nearer the median).
fn smooth_pitch(frames: &mut [Frame]) {
    let logs: Vec<Option<f32>> = frames.iter().map(|f| f.voiced().then(|| f.hz.log2())).collect();
    for i in 0..frames.len() {
        let Some(v) = logs[i] else { continue };
        let mut around: Vec<f32> = (i.saturating_sub(3)..(i + 4).min(frames.len())).filter_map(|j| logs[j]).collect();
        if around.len() < 3 {
            continue;
        }
        around.sort_by(f32::total_cmp);
        let m = around[around.len() / 2];
        let folded = [v - 1., v, v + 1.].into_iter().min_by(|a, b| (a - m).abs().total_cmp(&(b - m).abs())).unwrap_or(v);
        frames[i].hz = 2f32.powf(folded);
    }
}

pub fn distance(x: &[f32; BANDS], y: &[f32; BANDS]) -> f64 {
    (x.iter().zip(y).map(|(a, b)| f64::from(a - b).powi(2)).sum::<f64>() / BANDS as f64).sqrt()
}

/// How a voice sounds in this recording, from its own words: the mean shape
/// of its voiced frames (the centre of its vowels, where a hesitation's
/// neutral vowel sits) and how far a voiced frame typically lies from it;
/// and each word's own voiced level and pitch, so a sound is compared with
/// the voice speaking around it.
pub struct Profile {
    pub vowel: [f32; BANDS],
    pub spread: f64,
    /// Per word: median dB and pitch of its voiced frames (None: none voiced).
    pub per_word: Vec<Option<(f64, f64)>>,
}
fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len() / 2])
}
impl Profile {
    pub fn of(track: &Track, words: &[Word]) -> Self {
        let mut sum = [0f64; BANDS];
        let mut n = 0usize;
        let mut per_word = Vec::with_capacity(words.len());
        let mut voiced: Vec<&Frame> = vec![];
        for w in words {
            let (mut dbs, mut hzs) = (vec![], vec![]);
            if p::spoken(w) {
                for f in track.span(w.start, w.end).iter().filter(|f| f.voiced()) {
                    dbs.push(f64::from(f.db));
                    hzs.push(f64::from(f.hz));
                    for (k, v) in f.shape.iter().enumerate() {
                        sum[k] += f64::from(*v);
                    }
                    n += 1;
                    voiced.push(f);
                }
            }
            per_word.push(median(&mut dbs).zip(median(&mut hzs)));
        }
        let mut vowel = [0f32; BANDS];
        if n > 0 {
            for k in 0..BANDS {
                vowel[k] = (sum[k] / n as f64) as f32;
            }
        }
        let mut d: Vec<f64> = voiced.iter().map(|f| distance(&f.shape, &vowel)).collect();
        let spread = median(&mut d).unwrap_or(6.).max(1.);
        Self { vowel, spread, per_word }
    }
    /// The voice around words `a..=b` (indices): median level and pitch of
    /// the words' own voiced frames.
    pub fn around(&self, a: usize, b: usize) -> Option<(f64, f64)> {
        let (mut dbs, mut hzs): (Vec<f64>, Vec<f64>) = self.per_word[a.min(self.per_word.len())..(b + 1).min(self.per_word.len())]
            .iter()
            .flatten()
            .copied()
            .unzip();
        median(&mut dbs).zip(median(&mut hzs))
    }
}

/// A steady voiced stretch: one pitch, one spectral shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hum {
    pub start: f64,
    pub end: f64,
    /// Median pitch (Hz) and level (dBFS).
    pub hz: f64,
    pub db: f64,
    /// Pitch slope, semitones a second (a hesitation's is flat or falling).
    pub slope: f64,
    /// Pitch spread, semitones (10th to 90th percentile).
    pub wander: f64,
    /// Its mean shape's distance from the voice's vowel centre, over the
    /// voice's typical spread (under 1: nearer the centre than most vowels).
    pub central: f64,
}
impl Hum {
    pub fn seconds(&self) -> f64 {
        self.end - self.start
    }
}
/// The steady voiced stretches in `a..b`, at least 60 ms each.
pub fn hums(track: &Track, profile: &Profile, a: f64, b: f64) -> Vec<Hum> {
    let frames = track.span(a, b);
    let mut out = vec![];
    let mut seg: Vec<&Frame> = vec![];
    let mut miss = 0;
    let close = |seg: &[&Frame], out: &mut Vec<Hum>| {
        if seg.len() >= 6 {
            out.push(hum_of(seg, profile));
        }
    };
    for f in frames {
        if !f.voiced() {
            miss += 1;
            if miss > 2 {
                close(&seg, &mut out);
                seg.clear();
                miss = 0;
            }
            continue;
        }
        if !seg.is_empty() {
            let mut st: Vec<f64> = seg.iter().map(|g| 12. * f64::from(g.hz).log2()).collect();
            let m = median(&mut st).unwrap_or(0.);
            let tail = &seg[seg.len().saturating_sub(8)..];
            let mut mean = [0f32; BANDS];
            for g in tail {
                for k in 0..BANDS {
                    mean[k] += g.shape[k] / tail.len() as f32;
                }
            }
            if (12. * f64::from(f.hz).log2() - m).abs() > 2. || distance(&f.shape, &mean) > profile.spread * 1.2 {
                close(&seg, &mut out);
                seg.clear();
            }
        }
        seg.push(f);
        miss = 0;
    }
    close(&seg, &mut out);
    out
}
fn hum_of(seg: &[&Frame], profile: &Profile) -> Hum {
    let ts: Vec<f64> = seg.iter().map(|f| f.t).collect();
    let st: Vec<f64> = seg.iter().map(|f| 12. * f64::from(f.hz).log2()).collect();
    let n = ts.len() as f64;
    let (mt, ms) = (ts.iter().sum::<f64>() / n, st.iter().sum::<f64>() / n);
    let den: f64 = ts.iter().map(|t| (t - mt).powi(2)).sum::<f64>().max(1e-9);
    let slope = ts.iter().zip(&st).map(|(t, s)| (t - mt) * (s - ms)).sum::<f64>() / den;
    let mut sorted = st.clone();
    sorted.sort_by(f64::total_cmp);
    let q = |x: f64| sorted[((sorted.len() - 1) as f64 * x).round() as usize];
    let mut mean = [0f32; BANDS];
    for f in seg {
        for k in 0..BANDS {
            mean[k] += f.shape[k] / seg.len() as f32;
        }
    }
    let mut hz: Vec<f64> = seg.iter().map(|f| f64::from(f.hz)).collect();
    let mut db: Vec<f64> = seg.iter().map(|f| f64::from(f.db)).collect();
    Hum {
        start: seg[0].t - HOP / 2.,
        end: seg[seg.len() - 1].t + HOP / 2.,
        hz: median(&mut hz).unwrap_or(0.),
        db: median(&mut db).unwrap_or(-120.),
        slope,
        wander: q(0.9) - q(0.1),
        central: distance(&mean, &profile.vowel) / profile.spread,
    }
}

/// How the second ear (the aligner's own decode, [`crate::align::greedy`])
/// spells a hesitation: a vowel, or a vowel with an h, m, n or r ("a",
/// "ah", "uh", "um", "er", "m"), at most three letters.
pub fn spelled_like_filler(text: &str) -> bool {
    let t = p::token(text);
    let n = t.chars().count();
    (1..=3).contains(&n)
        && t.chars().all(|c| "aeiouhmnry".contains(c))
        && t.chars().any(|c| "aeioum".contains(c))
        && !matches!(t.as_str(), "no" | "on" | "in" | "me" | "my" | "you" | "yo" | "oh" | "hey" | "hi" | "here" | "her" | "him" | "may" | "any" | "man" | "men" | "one" | "are" | "our" | "or" | "rim")
}
/// The ear's words over `a..b` (any overlap).
pub fn heard_over(ear: &[Word], a: f64, b: f64) -> impl Iterator<Item = &Word> {
    ear.iter().filter(move |w| w.end > a && w.start < b)
}
/// Whether the ear hears `word` itself where the transcript put it: one of
/// its words there spelled like it (the same first letter and most of the
/// letters, or a short word exactly).
pub fn ear_hears(ear: &[Word], word: &Word) -> bool {
    let t = p::token(&word.text);
    if t.is_empty() {
        return false;
    }
    heard_over(ear, word.start - 0.06, word.end + 0.06).any(|e| spells(e, word))
}
/// Whether the ear's word `e` spells the transcript's word `w`.
fn spells(e: &Word, w: &Word) -> bool {
    let (h, t) = (p::token(&e.text), p::token(&w.text));
    !t.is_empty() && (h == t || (t.len() >= 3 && h.len() >= 2 && h.chars().next() == t.chars().next() && common(&h, &t) * 3 >= t.len().max(h.len()) * 2))
}
/// Letters two spellings share in order (longest common subsequence).
fn common(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row = vec![0usize; b.len() + 1];
    for x in &a {
        let mut prev = 0;
        for (j, y) in b.iter().enumerate() {
            let keep = row[j + 1];
            row[j + 1] = if x == y { prev + 1 } else { row[j + 1].max(row[j]) };
            prev = keep;
        }
    }
    row[b.len()]
}
/// Whether the ear hears any word at all over `a..b` (a word a speech model
/// re-read from a hole the ear hears nothing of is likely made up of music
/// or noise).
pub fn ear_hears_anything(ear: &[Word], a: f64, b: f64) -> bool {
    heard_over(ear, a - 0.06, b + 0.06).next().is_some()
}

/// A hesitation heard between two words, where the transcript has none.
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    pub start: f64,
    pub end: f64,
    pub hz: f64,
    pub confidence: f64,
    /// "ear": the second ear spelled it as a hesitation; "sound": its
    /// sound alone (held, voiced, flat or falling, the voice's own).
    pub by: &'static str,
    /// Words it reaches into: (index, whether the word now starts at the
    /// edge (else ends there), the edge).
    pub trims: Vec<(usize, bool, f64)>,
}
/// A heard hesitation's pitch lies within this ratio of the voice around it
/// (a music bed or a mains hum an octave under it is no voice).
pub const VOICE_PITCH: (f64, f64) = (0.65, 1.6);
/// ... and its level at most this far under that voice (dB): with the
/// second ear's word for it, or on its sound alone.
pub const EAR_UNDER_DB: f64 = 12.;
pub const SOUND_UNDER_DB: f64 = 6.;
/// On its sound alone it is held at least this long (s), its pitch falls at
/// least this fast (semitones a second) and moves little.
pub const SOUND_SECONDS: f64 = 0.12;
pub const SOUND_SLOPE: f64 = -1.;
pub const SOUND_WANDER: f64 = 3.;
/// The ear's hesitation is held at least this long (s).
pub const EAR_SECONDS: f64 = 0.08;
/// Laughter as the ear spells it ("ha", "heh"): no hesitation.
fn laugh(text: &str) -> bool {
    let t = p::token(text);
    t.len() >= 2 && t.starts_with('h') && t.chars().skip(1).all(|c| "aeh".contains(c)) && (t.contains('a') || t.ends_with("eh"))
}
/// Whether the ear's vowel `e` belongs to the transcript's neighbouring
/// word `w` (before it or after it), mistimed by the transcript: the ear's
/// spelling of that word with the vowel matches it better than without
/// ("a" "n" "m" for "A&M" written "AM"), or the vowel is that word ("a").
fn part_of(ear: &[Word], e: &Word, w: &Word, before: bool) -> bool {
    let t = p::token(&w.text);
    if t.is_empty() {
        return false;
    }
    if p::token(&e.text) == t {
        return true;
    }
    // Inside the word's own time, and the ear spells the word nowhere else
    // ("I" heard as "a"): the word's own sound.
    let inside = if before { e.end <= w.end + 0.03 } else { e.start >= w.start - 0.03 };
    if inside && !heard_over(ear, w.start - 0.1, w.end + 0.1).any(|x| !std::ptr::eq(x, e) && spells(x, w)) {
        return true;
    }
    let (a, b) = if before { (w.start - 0.06, e.end) } else { (e.start, w.end + 0.06) };
    let with: String = heard_over(ear, a, b).map(|x| p::token(&x.text)).collect();
    let without: String = heard_over(ear, a, b).filter(|x| !std::ptr::eq(*x, e)).map(|x| p::token(&x.text)).collect();
    common(&with, &t) > common(&without, &t)
}
/// A gap this long or longer is no hesitation's (a bed between answers).
pub const GAP_MOST: f64 = 3.;
/// How far a hesitation may reach into the word after it (s): a speech
/// model often times the next word from the hesitation's start ("uh so"
/// written "So" from the "uh").
pub const INTO_NEXT: f64 = 0.3;
/// ... and back into the word before it.
pub const INTO_PREVIOUS: f64 = 0.15;
/// Hesitations at the boundaries between words where the transcript wrote
/// none. At each boundary (`after` a word, the next spoken word after it),
/// the steady voiced stretches in the voice's own pitch and near its level,
/// from a little inside the word before to a little inside the word after
/// (a hesitation the transcript timed into a word). The second ear's
/// spelling of one as a hesitation ("a", "uh", "um") confirms it, the ear
/// hearing another word there rules it out, and with no ear the sound
/// alone must be a held, falling hum in the gap. A hesitation that
/// reaches into a word takes that part of it (`trims`: the word and its new
/// edge).
pub fn heard_in_gaps(words: &[Word], gaps: &[(usize, f64, f64)], track: &Track, profile: &Profile, ear: Option<&[Word]>) -> Vec<Heard> {
    let mut out: Vec<Heard> = vec![];
    for &(after, a, b) in gaps {
        if b - a > GAP_MOST || after + 1 >= words.len() {
            continue;
        }
        let (before, next) = (&words[after], &words[after + 1]);
        let Some((voice_db, voice_hz)) = profile.around(after.saturating_sub(1), (after + 2).min(words.len() - 1)) else {
            continue;
        };
        // Each word keeps at least its plausible length.
        let lo = (a - INTO_PREVIOUS).max(before.start + p::plausible_length(&before.text));
        let hi = (b + INTO_NEXT).min(next.end - p::plausible_length(&next.text));
        if hi - lo < EAR_SECONDS {
            continue;
        }
        // Voice-like stretches, those close together as one.
        let mut runs: Vec<(f64, f64, f64, Vec<Hum>)> = vec![];
        for h in hums(track, profile, lo, hi) {
            let ratio = h.hz / voice_hz;
            if !(VOICE_PITCH.0..=VOICE_PITCH.1).contains(&ratio) || h.db < voice_db - EAR_UNDER_DB {
                continue;
            }
            match runs.last_mut() {
                Some(r) if h.start - r.1 <= 0.06 => {
                    r.1 = h.end;
                    r.3.push(h);
                }
                _ => runs.push((h.start, h.end, h.hz, vec![h])),
            }
        }
        let debug = std::env::var("PM_HES_DEBUG").ok().and_then(|v| v.parse::<f64>().ok()).filter(|t| (a - 0.5..=b + 0.5).contains(t)).is_some();
        if debug {
            eprintln!("boundary {:?} {:.2}-{:.2} | {:?} {:.2}-{:.2} window {lo:.2}-{hi:.2} voice {voice_db:.1} dB {voice_hz:.0} Hz runs {:?}", before.text, before.start, before.end, next.text, next.start, next.end,
                runs.iter().map(|r| (r.0, r.1, r.3.iter().map(|h| (h.start, h.end, h.hz.round(), h.db.round(), h.central)).collect::<Vec<_>>())).collect::<Vec<_>>());
            for h in hums(track, profile, lo, hi) { eprintln!("   hum {:.2}-{:.2} {:.0} Hz {:.1} dB slope {:.1} wander {:.1} central {:.2}", h.start, h.end, h.hz, h.db, h.slope, h.wander, h.central); }
        }
        for (mut x, mut y, hz, parts) in runs {
            // It begins in the gap or within reach of it, not deep inside a word.
            if y <= a - 0.02 || x >= b + INTO_NEXT - EAR_SECONDS {
                continue;
            }
            let mut by = None;
            if let Some(ear) = ear {
                // The ear's own spelling of the neighbours bounds it.
                for e in heard_over(ear, x - 0.04, y + 0.04) {
                    if spells(e, before) && e.start < x + 0.04 {
                        x = x.max(e.end);
                    } else if spells(e, next) && e.end > y - 0.04 {
                        y = y.min(e.start);
                    }
                }
                // It takes part of a word only where the ear hears that word
                // itself apart from it (w250: "I", "he", "it" spelled "a",
                // "i", "an" by the ear were heard as hesitations).
                let apart = |w: &Word, edge: f64, after_it: bool| {
                    heard_over(ear, w.start - 0.1, w.end + 0.1).any(|e| spells(e, w) && if after_it { e.start >= edge - 0.04 } else { e.end <= edge + 0.04 })
                };
                if y > next.start + 0.02 && !apart(next, y, true) {
                    y = y.min(next.start);
                }
                if x < before.end - 0.02 && !apart(before, x, false) {
                    x = x.max(before.end);
                }
                if y - x < EAR_SECONDS - 0.005 {
                    continue;
                }
                let said: Vec<&Word> = heard_over(ear, x - 0.04, y + 0.04).collect();
                let other = said.iter().any(|e| {
                    let core = e.end > x + 0.02 && e.start < y - 0.02;
                    core && ((!spelled_like_filler(&e.text) && p::token(&e.text).len() >= 2) || laugh(&e.text))
                });
                if other {
                    continue;
                }
                if said.iter().any(|e| spelled_like_filler(&e.text) && !part_of(ear, e, before, true) && !part_of(ear, e, next, false)) {
                    by = Some(("ear", 0.9));
                }
            } else if x >= a - 0.02 && y <= b + 0.02 {
                // No ear: a held, flat or falling hum in the gap itself.
                let h = parts.iter().copied().max_by(|p, q| p.seconds().total_cmp(&q.seconds()));
                if h.is_some_and(|h| {
                    h.seconds() >= SOUND_SECONDS
                        && h.slope <= SOUND_SLOPE
                        && h.wander <= SOUND_WANDER
                        && h.db >= voice_db - SOUND_UNDER_DB
                }) {
                    by = Some(("sound", 0.6));
                }
            }
            let Some((by, confidence)) = by else { continue };
            let mut trims = vec![];
            if x < before.end {
                trims.push((after, false, x));
            }
            if y > next.start {
                trims.push((after + 1, true, y));
            }
            out.push(Heard { start: x, end: y, hz, confidence, by, trims });
        }
    }
    out
}
/// Puts heard hesitations into the words as "uh" (the words they reach into
/// trimmed back to their edges), in time order; returns the words put in.
pub fn put_in(words: &mut Vec<Word>, heard: &[Heard]) -> Vec<Word> {
    let mut put = vec![];
    for h in heard {
        // Never leaves a word shorter than it plausibly lasts (two
        // hesitations either side of one word).
        let fits = h.trims.iter().all(|&(i, starts, at)| {
            let (a, b) = if starts { (at.max(words[i].start), words[i].end) } else { (words[i].start, at.min(words[i].end)) };
            b - a >= p::plausible_length(&words[i].text)
        });
        if !fits {
            continue;
        }
        for &(i, starts, at) in &h.trims {
            if starts {
                words[i].start = words[i].start.max(at);
            } else {
                words[i].end = words[i].end.min(at);
            }
        }
        put.push(Word { text: "uh".into(), start: (h.start * 1000.).round() / 1000., end: (h.end * 1000.).round() / 1000., confidence: Some(h.confidence) });
    }
    words.extend(put.iter().cloned());
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    put
}

/// Whether a word a speech model re-read from a hole in the transcript is
/// made up of the hole's music or noise (w250: "I would tell uh" read from a
/// b-roll bed, "that by" said again over "2030"): the second ear hears
/// nothing there, or hears something else while the word repeats one just
/// said before the hole (`said`: the words before it).
pub fn made_up(ear: &[Word], w: &Word, said: &[Word]) -> bool {
    if !ear_hears_anything(ear, w.start, w.end) {
        return true;
    }
    let t = p::token(&w.text);
    !ear_hears(ear, w) && said.iter().rev().take(4).any(|s| p::token(&s.text) == t)
}

#[cfg(test)]
mod tests {
    use super::*;
    const RATE: f64 = 16000.;
    fn w(text: &str, start: f64, end: f64) -> Word {
        Word { text: text.into(), start, end, confidence: None }
    }
    /// Room noise with sounds laid over it: (start, end, kind) where kind is
    /// "word" (a voiced syllable whose pitch glides, 110–170 Hz), "uh" (a
    /// held voiced sound on one pitch, falling a little, 130→124 Hz), "rise"
    /// (held, but gliding up an octave), or "low" (a steady tone an octave
    /// under the voice, as a music bed's or a mains hum's).
    fn sound(seconds: f64, parts: &[(f64, f64, &str)]) -> Vec<f32> {
        let n = (seconds * RATE) as usize;
        let mut seed = 11u32;
        let mut pcm: Vec<f32> = (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (f64::from((seed >> 9) & 0xffff) / 32768. - 1.) as f32 * 0.0008
            })
            .collect();
        for &(a, b, kind) in parts {
            let (x, y) = ((a * RATE) as usize, ((b * RATE) as usize).min(n));
            let mut phase = 0f64;
            for (k, v) in pcm[x..y].iter_mut().enumerate() {
                let t = k as f64 / RATE;
                let u = t / (b - a);
                let hz = match kind {
                    "word" => 140. + 30. * (t * 9.).sin(),
                    "uh" => 130. - 6. * u,
                    "rise" => 120. * 2f64.powf(u),
                    _ => 65.,
                };
                phase += std::f64::consts::TAU * hz / RATE;
                // A word's vowels move (its harmonics' balance changes); a
                // hesitation holds the vowel in the middle of them.
                let (h2, h3) = if kind == "word" { (0.12 + 0.1 * (t * 11.).sin(), 0.06 + 0.05 * (t * 7.).cos()) } else { (0.12, 0.06) };
                let s = 0.25 * phase.sin() + h2 * (2. * phase).sin() + h3 * (3. * phase).sin();
                *v += s as f32;
            }
        }
        pcm
    }
    fn read(pcm: &[f32], words: &[Word]) -> (Track, Profile) {
        let track = Track::read(pcm, RATE);
        let profile = Profile::of(&track, words);
        (track, profile)
    }
    fn boundaries(words: &[Word]) -> Vec<(usize, f64, f64)> {
        (0..words.len() - 1).map(|i| (i, words[i].end, words[i + 1].start)).collect()
    }

    #[test]
    fn the_track_reads_a_held_sounds_pitch() {
        let pcm = sound(1., &[(0.2, 0.8, "uh")]);
        let track = Track::read(&pcm, RATE);
        let voiced: Vec<&Frame> = track.span(0.3, 0.7).iter().filter(|f| f.voiced()).collect();
        assert!(voiced.len() >= 35, "{}", voiced.len());
        assert!(voiced.iter().all(|f| (f.hz - 127.).abs() < 6.), "{:?}", voiced.iter().map(|f| f.hz).collect::<Vec<_>>());
        assert!(track.span(0.85, 0.95).iter().all(|f| !f.voiced()));
    }

    /// "so [uh] then": the second ear spells the held sound "a"; it is heard
    /// and put into the words as "uh". Where the ear hears a word there
    /// ("the"), the sound is that word, not a hesitation.
    #[test]
    fn a_hesitation_the_ear_spells_is_heard_between_words() {
        let words = vec![w("so", 0.3, 0.7), w("then", 1.4, 1.8), w("we", 1.9, 2.3)];
        let pcm = sound(3., &[(0.3, 0.7, "word"), (0.9, 1.2, "uh"), (1.4, 1.8, "word"), (1.9, 2.3, "word")]);
        let (track, profile) = read(&pcm, &words);
        let ear = vec![w("so", 0.32, 0.4), w("a", 1.0, 1.04), w("then", 1.42, 1.6), w("we", 1.92, 2.0)];
        let heard = heard_in_gaps(&words, &boundaries(&words), &track, &profile, Some(&ear));
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert_eq!(heard[0].by, "ear");
        assert!(heard[0].start >= 0.85 && heard[0].start <= 0.95 && heard[0].end >= 1.15 && heard[0].end <= 1.25, "{heard:?}");
        let mut all = words.clone();
        let put = put_in(&mut all, &heard);
        assert_eq!(put.len(), 1);
        assert_eq!(all.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["so", "uh", "then", "we"]);
        // The ear hears a word there: a word the transcript missed, no filler.
        let ear = vec![w("so", 0.32, 0.4), w("the", 1.0, 1.08), w("then", 1.42, 1.6), w("we", 1.92, 2.0)];
        assert!(heard_in_gaps(&words, &boundaries(&words), &track, &profile, Some(&ear)).is_empty());
        // Laughter isn't a hesitation either.
        let ear = vec![w("so", 0.32, 0.4), w("ha", 1.0, 1.04), w("then", 1.42, 1.6)];
        assert!(heard_in_gaps(&words, &boundaries(&words), &track, &profile, Some(&ear)).is_empty());
    }

    /// A steady tone an octave under the voice (a music bed, a mains hum) is
    /// no hesitation, even where the ear writes a vowel.
    #[test]
    fn a_tone_off_the_voices_pitch_is_no_hesitation() {
        let words = vec![w("so", 0.3, 0.7), w("then", 1.4, 1.8), w("we", 1.9, 2.3)];
        let pcm = sound(3., &[(0.3, 0.7, "word"), (0.9, 1.2, "low"), (1.4, 1.8, "word"), (1.9, 2.3, "word")]);
        let (track, profile) = read(&pcm, &words);
        let ear = vec![w("a", 1.0, 1.04)];
        assert!(heard_in_gaps(&words, &boundaries(&words), &track, &profile, Some(&ear)).is_empty());
    }

    /// "[uh] so" written "So" from the hesitation's start: the ear spells
    /// "so" after the held sound, so the hesitation takes the word's start.
    /// Where the ear has no other spelling for the word ("I" heard as "a"),
    /// the vowel is the word's own and nothing is heard.
    #[test]
    fn a_hesitation_timed_into_the_next_word_takes_its_start() {
        let words = vec![w("go.", 0.3, 0.7), w("So", 1.0, 1.6), w("we", 1.7, 2.1)];
        let pcm = sound(2.5, &[(0.3, 0.7, "word"), (1.0, 1.25, "uh"), (1.3, 1.6, "word"), (1.7, 2.1, "word")]);
        let (track, profile) = read(&pcm, &words);
        let ear = vec![w("go", 0.32, 0.4), w("an", 1.06, 1.1), w("so", 1.32, 1.4), w("we", 1.72, 1.8)];
        let heard = heard_in_gaps(&words, &boundaries(&words), &track, &profile, Some(&ear));
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert_eq!(heard[0].trims.len(), 1, "{heard:?}");
        let (i, starts, at) = heard[0].trims[0];
        assert!(i == 1 && starts && (1.2..=1.33).contains(&at), "{heard:?}");
        let mut all = words.clone();
        put_in(&mut all, &heard);
        assert_eq!(all[1].text, "uh");
        assert!(all[2].text == "So" && all[2].start >= 1.2, "{all:?}");
        // "I" spelled "a" by the ear, inside the word's own time.
        let words = vec![w("go.", 0.3, 0.7), w("I", 1.0, 1.25), w("we", 1.7, 2.1)];
        let ear = vec![w("go", 0.32, 0.4), w("a", 1.06, 1.1), w("we", 1.72, 1.8)];
        assert!(heard_in_gaps(&words, &boundaries(&words), &track, &profile, Some(&ear)).is_empty());
    }

    /// With no ear (the aligner not downloaded), the sound alone: a held,
    /// level or falling hum in the gap is heard; one that glides up an
    /// octave is not.
    #[test]
    fn without_the_ear_a_held_falling_hum_is_heard_and_a_glide_is_not() {
        let words = vec![w("so", 0.3, 0.7), w("then", 1.4, 1.8), w("we", 1.9, 2.3)];
        let held = sound(3., &[(0.3, 0.7, "word"), (0.9, 1.2, "uh"), (1.4, 1.8, "word"), (1.9, 2.3, "word")]);
        let (track, profile) = read(&held, &words);
        let heard = heard_in_gaps(&words, &boundaries(&words), &track, &profile, None);
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert_eq!(heard[0].by, "sound");
        let glide = sound(3., &[(0.3, 0.7, "word"), (0.9, 1.2, "rise"), (1.4, 1.8, "word"), (1.9, 2.3, "word")]);
        let (track, profile) = read(&glide, &words);
        assert!(heard_in_gaps(&words, &boundaries(&words), &track, &profile, None).is_empty());
    }

    #[test]
    fn the_ear_spells_hesitations_with_vowels() {
        for t in ["a", "ah", "uh", "um", "er", "m", "an", "am"] {
            assert!(spelled_like_filler(t), "{t}");
        }
        for t in ["the", "and", "no", "in", "you", "so", "oh", "or"] {
            assert!(!spelled_like_filler(t), "{t}");
        }
        assert!(laugh("ha") && laugh("haha") && laugh("heh") && !laugh("he") && !laugh("hum"));
    }

    /// A word re-read from a hole is kept when the ear hears it; made up of
    /// music when the ear hears nothing there, or when the ear hears
    /// something else and the word repeats one just said.
    #[test]
    fn a_reread_word_the_ear_does_not_hear_is_made_up() {
        let said = vec![w("that", 1.0, 1.2), w("by", 1.3, 1.5)];
        let ear = vec![w("twenty", 2.0, 2.4), w("thirty", 2.5, 2.9), w("tell", 5.0, 5.2)];
        assert!(made_up(&ear, &w("I", 3.6, 3.8), &said), "nothing heard there");
        assert!(made_up(&ear, &w("by", 2.5, 2.9), &said), "a repeat the ear hears as something else");
        assert!(!made_up(&ear, &w("thirty", 2.5, 2.9), &said));
        assert!(!made_up(&ear, &w("tell", 5.0, 5.25), &said));
        assert!(ear_hears(&ear, &w("Thirty.", 2.5, 2.9)) && !ear_hears(&ear, &w("by", 2.5, 2.9)));
    }
}
