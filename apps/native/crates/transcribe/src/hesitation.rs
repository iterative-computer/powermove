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
    heard_over(ear, word.start - 0.06, word.end + 0.06).any(|e| {
        let h = p::token(&e.text);
        h == t || (t.len() >= 3 && h.len() >= 2 && h.chars().next() == t.chars().next() && common(&h, &t) * 3 >= t.len().max(h.len()) * 2)
    })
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
}
/// A heard hesitation's pitch lies within this ratio of the voice around it
/// (a music bed or a mains hum an octave under it is no voice).
pub const VOICE_PITCH: (f64, f64) = (0.65, 1.6);
/// ... and its level at most this far under that voice (dB): with the
/// second ear's word for it, or on its sound alone.
pub const EAR_UNDER_DB: f64 = 12.;
pub const SOUND_UNDER_DB: f64 = 6.;
/// On its sound alone it is held at least this long (s), its pitch falls at
/// least this fast or stays level (semitones a second) and moves little.
pub const SOUND_SECONDS: f64 = 0.12;
pub const SOUND_SLOPE: f64 = -1.;
pub const SOUND_WANDER: f64 = 3.;
/// The ear's hesitation is held at least this long (s).
pub const EAR_SECONDS: f64 = 0.08;
/// Laughter as the ear spells it ("ha", "heh"): no hesitation.
fn laugh(text: &str) -> bool {
    let t = p::token(text);
    t.len() >= 2 && t.starts_with('h') && t.chars().skip(1).all(|c| "ae".contains(c) || c == 'h')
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
    let (a, b) = if before { (w.start - 0.06, e.end) } else { (e.start, w.end + 0.06) };
    let with: String = heard_over(ear, a, b).map(|x| p::token(&x.text)).collect();
    let without: String = heard_over(ear, a, b).filter(|x| !std::ptr::eq(*x, e)).map(|x| p::token(&x.text)).collect();
    common(&with, &t) > common(&without, &t)
}
/// A gap this long or longer is no hesitation's (a bed between answers).
pub const GAP_MOST: f64 = 3.;
/// Hesitations between words where the transcript wrote none: in each gap
/// between spoken words (`after` the word index, from `a` to `b`), the
/// steady voiced stretches in the voice's own pitch and near its level;
/// the second ear's spelling of one as a hesitation ("a", "uh", "um")
/// confirms it, the ear hearing a word there rules it out, and with the
/// ear silent the sound alone must be a held, flat or falling hum.
pub fn heard_in_gaps(words: &[Word], gaps: &[(usize, f64, f64)], track: &Track, profile: &Profile, ear: Option<&[Word]>) -> Vec<Heard> {
    let mut out = vec![];
    for &(after, a, b) in gaps {
        if b - a < 0.1 || b - a > GAP_MOST || after + 1 >= words.len() {
            continue;
        }
        let Some((voice_db, voice_hz)) = profile.around(after.saturating_sub(1), (after + 2).min(words.len() - 1)) else {
            continue;
        };
        let mut found: Vec<Heard> = vec![];
        for h in hums(track, profile, a + 0.02, b - 0.02) {
            let ratio = h.hz / voice_hz;
            if !(VOICE_PITCH.0..=VOICE_PITCH.1).contains(&ratio) || h.db < voice_db - EAR_UNDER_DB {
                continue;
            }
            let (x, y) = (h.start - 0.06, h.end + 0.06);
            let mut by = None;
            if let Some(ear) = ear {
                let said: Vec<&Word> = heard_over(ear, x, y).collect();
                if said.iter().any(|e| (!spelled_like_filler(&e.text) && p::token(&e.text).len() >= 2) || laugh(&e.text)) {
                    continue;
                }
                let (before, next) = (&words[after], &words[after + 1]);
                if h.seconds() >= EAR_SECONDS
                    && said.iter().any(|e| spelled_like_filler(&e.text) && !part_of(ear, e, before, true) && !part_of(ear, e, next, false))
                {
                    by = Some(("ear", 0.9));
                }
            }
            // With the ear there and not hearing a hesitation, the sound
            // alone doesn't make one (w250: the tail of a mistimed word and
            // a music bed's held note were heard as "uh").
            if by.is_none()
                && ear.is_none()
                && h.seconds() >= SOUND_SECONDS
                && h.slope <= SOUND_SLOPE.abs()
                && (h.slope <= SOUND_SLOPE || h.wander <= 1.)
                && h.wander <= SOUND_WANDER
                && h.db >= voice_db - SOUND_UNDER_DB
                && h.central <= 1.2
            {
                by = Some(("sound", 0.6));
            }
            if let Some((by, confidence)) = by {
                match found.last_mut() {
                    Some(f) if h.start - f.end <= 0.1 => {
                        f.end = h.end;
                        f.confidence = f.confidence.max(confidence);
                        if by == "ear" {
                            f.by = "ear";
                        }
                    }
                    _ => found.push(Heard { start: h.start, end: h.end, hz: h.hz, confidence, by }),
                }
            }
        }
        out.extend(found);
    }
    out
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
