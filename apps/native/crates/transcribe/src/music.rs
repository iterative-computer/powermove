//! Music (and other designed programme sound) in the stretches where nobody
//! speaks: a title card's bed, an intro sting, b-roll scored under no voice.
//! It is told from the room by two things the room never has together:
//!
//! - level: it stands well over the recording's own noise floor (read from
//!   the steps away from every word), where a fan, traffic or a room tone
//!   *is* that floor;
//! - tone: its spectrum is peaked (notes and their harmonics) rather than
//!   flat like hiss, wind or crowd noise (spectral flatness over the band
//!   instruments and voices share, 150 Hz–4 kHz).
//!
//! A stretch that sounds like speech (vad's syllable-rate envelope) is not
//! music: a missed word or a laugh is no bed.
use realfft::RealFftPlanner;

/// A stretch of music, seconds, with how sure the read is (0–1).
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub start: f64,
    pub end: f64,
    pub confidence: f64,
    /// dB over the noise floor (median over the run).
    pub over_noise_db: f64,
}

const FFT: usize = 1024;
const LOW_HZ: f64 = 150.;
const HIGH_HZ: f64 = 4000.;
/// Music stands at least this far over the noise floor.
pub const OVER_NOISE_DB: f64 = 6.;
/// …and its spectrum is at least this peaked (flatness under it; white noise
/// reads about 0.55 over the band, pink about 0.7, a chord over noise 0.02–0.2).
pub const TONAL: f64 = 0.25;
/// The shortest stretch with no words read, and the shortest run kept.
const MIN_STRETCH: f64 = 1.;
const MIN_RUN: f64 = 0.8;
/// Steps this close to a word are the word's.
const WORD_MARGIN: f64 = 0.12;

struct Frame {
    db: f64,
    flatness: f64,
}

fn frames(pcm: &[f32], rate: f64, hop: usize) -> Vec<Frame> {
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT);
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let hann: Vec<f32> = (0..FFT).map(|k| 0.5 - 0.5 * (std::f32::consts::TAU * k as f32 / FFT as f32).cos()).collect();
    let bin = |hz: f64| ((hz / rate * FFT as f64).round() as usize).clamp(1, FFT / 2);
    let (lo, hi) = (bin(LOW_HZ), bin(HIGH_HZ).max(bin(LOW_HZ) + 2));
    let n = pcm.len().div_ceil(hop);
    (0..n)
        .map(|i| {
            let c = i * hop + hop / 2;
            for (k, v) in input.iter_mut().enumerate() {
                *v = (c + k).checked_sub(FFT / 2).and_then(|a| pcm.get(a)).copied().unwrap_or(0.) * hann[k];
            }
            if fft.process(&mut input, &mut spectrum).is_err() {
                return Frame { db: -120., flatness: 1. };
            }
            let p: Vec<f64> = spectrum[lo..hi].iter().map(|z| z.norm_sqr() as f64 + 1e-14).collect();
            let mean = p.iter().sum::<f64>() / p.len() as f64;
            let geo = (p.iter().map(|x| x.ln()).sum::<f64>() / p.len() as f64).exp();
            Frame { db: 10. * (mean / (FFT as f64 * FFT as f64 / 4.)).log10(), flatness: geo / mean }
        })
        .collect()
}

fn percentile(mut v: Vec<f64>, q: f64) -> f64 {
    if v.is_empty() {
        return -120.;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn floor_of(fr: &[Frame]) -> f64 {
    percentile(fr.iter().map(|f| f.db).filter(|d| *d > -100.).collect(), 0.1)
}

/// Each 32 ms step's level (dB) and flatness, with the noise floor: what
/// `runs` reads (for probes).
pub fn steps(pcm: &[f32], rate: f64) -> (f64, Vec<(f64, f64)>) {
    let hop = ((rate * 0.032).round() as usize).max(1);
    let fr = frames(pcm, rate, hop);
    let floor = floor_of(&fr);
    (floor, fr.iter().map(|f| (f.db, f.flatness)).collect())
}

/// Music runs in `pcm` (mono at `rate`) outside the `words` (start, end).
pub fn runs(pcm: &[f32], rate: f64, words: &[(f64, f64)]) -> Vec<Run> {
    let hop = ((rate * 0.032).round() as usize).max(1);
    let step = hop as f64 / rate;
    let fr = frames(pcm, rate, hop);
    if fr.is_empty() {
        return vec![];
    }
    // The noise floor: the quietest tenth of the steps with any sound (the
    // room between words and under everything; digital silence isn't it).
    // Not only the steps away from words: on a programme with long beds
    // those are mostly the bed.
    let floor = floor_of(&fr);
    runs_from_frames(pcm, rate, step, &fr, floor, words)
}

fn runs_from_frames(
    pcm: &[f32],
    rate: f64,
    step: f64,
    fr: &[Frame],
    floor: f64,
    words: &[(f64, f64)],
) -> Vec<Run> {
    let n = fr.len();
    if n == 0 {
        return vec![];
    }
    let mut near = vec![false; n];
    for &(a, b) in words {
        let (x, y) = ((((a - WORD_MARGIN) / step).floor().max(0.)) as usize, (((b + WORD_MARGIN) / step).ceil() as usize).min(n));
        for v in near.iter_mut().take(y).skip(x.min(y)) {
            *v = true;
        }
    }
    let musical: Vec<bool> = fr.iter().map(|f| f.db >= floor + OVER_NOISE_DB && f.flatness < TONAL).collect();
    let mut out = vec![];
    let mut i = 0;
    while i < n {
        if near[i] {
            i += 1;
            continue;
        }
        let a = i;
        while i < n && !near[i] {
            i += 1;
        }
        let b = i;
        if (b - a) as f64 * step < MIN_STRETCH {
            continue;
        }
        // Majority over about a second, centred.
        let half = ((0.5 / step).round() as usize).max(1);
        let smooth: Vec<bool> = (a..b)
            .map(|k| {
                let (x, y) = (k.saturating_sub(half).max(a), (k + half + 1).min(b));
                (x..y).filter(|&j| musical[j]).count() * 2 >= y - x
            })
            .collect();
        let mut k = 0;
        while k < smooth.len() {
            if !smooth[k] {
                k += 1;
                continue;
            }
            let s = k;
            while k < smooth.len() && smooth[k] {
                k += 1;
            }
            let (ra, rb) = (a + s, a + k);
            let (start, end) = (ra as f64 * step, (rb as f64 * step).min(pcm.len() as f64 / rate));
            if end - start < MIN_RUN {
                continue;
            }
            // Not speech: a stretch whose envelope moves like syllables is a
            // voice (a missed word, a laugh), not a bed.
            let (x, y) = ((start * rate) as usize, ((end * rate) as usize).min(pcm.len()));
            if rate as usize == crate::runtime::SAMPLE_RATE && y > x {
                let w = crate::vad::windows(&pcm[x..y]);
                let speechy = w.iter().filter(|w| w.speechlike()).count();
                if !w.is_empty() && speechy * 2 > w.len() {
                    continue;
                }
            }
            let share = (ra..rb).filter(|&j| musical[j]).count() as f64 / (rb - ra) as f64;
            let over = percentile((ra..rb).map(|j| fr[j].db - floor).collect(), 0.5);
            let tone = percentile((ra..rb).map(|j| fr[j].flatness).collect(), 0.5);
            // Sure when most steps are musical, it stands far over the
            // floor, its spectrum is clearly peaked, and it lasts.
            let confidence = (0.4 * share + 0.25 * ((over - OVER_NOISE_DB) / 15.).clamp(0., 1.) + 0.2 * (1. - tone / TONAL).clamp(0., 1.) + 0.15 * ((end - start) / 3.).min(1.)).clamp(0., 1.);
            out.push(Run { start, end, confidence: (confidence * 100.).round() / 100., over_noise_db: (over * 10.).round() / 10. });
        }
    }
    out
}

/// A stretch the voice check calls speech-like is notes when the loudest
/// half of its steps has a median spectral flatness under this: a plucked
/// guitar's notes read 0.004 or less, a voice's vowels between its
/// consonants and breaths 0.02 or more (ENT's footage).
const NOTES_FLATNESS: f64 = 0.005;
/// …and a knock or a breath when less than this (seconds) of it stands
/// 6 dB over the floor.
const VOICE_SECONDS: f64 = 0.25;
/// Music this close (seconds) is one stretch.
const MUSIC_JOIN: f64 = 0.5;

/// Where nothing sounds: 10 ms steps under −50 dBFS for half a second.
pub fn silence_runs(mono: &[f32], rate: u32) -> Vec<[f64; 2]> {
    let seconds = |samples: usize| samples as f64 / f64::from(rate);
    let quiet = 10f32.powf(-50. / 20.);
    let step = rate as usize / 100;
    let mut silence: Vec<[f64; 2]> = vec![];
    let mut from: Option<usize> = None;
    let steps = mono.len().div_ceil(step.max(1));
    for k in 0..=steps {
        let loud = mono
            .get(k * step..((k + 1) * step).min(mono.len()))
            .is_some_and(|s| s.iter().any(|v| v.abs() >= quiet));
        match (from, k == steps || loud) {
            (None, false) => from = Some(k),
            (Some(a), true) => {
                if (k - a) * step >= rate as usize / 2 {
                    silence.push([seconds(a * step), seconds((k * step).min(mono.len()))]);
                }
                from = None;
            }
            _ => {}
        }
    }
    silence
}

/// Where a watched span (16 kHz mono) holds speech and music. The voice
/// check leans towards speech, so what it calls speech-like (its 1.6 s
/// windows 0.8 s apart and 0.8 s windows 0.4 s apart, which catch a short
/// line, each with one ending at the span's end when they leave a tail)
/// counts as speech only when the music detector's steps don't explain it:
/// deeply tonal steps are notes, and a stretch with too little sound over
/// the floor is a knock or a breath. Music is the detector's runs outside
/// speech and notes, with the notes, joined across short gaps, and never
/// over speech.
pub fn speech_and_music(mono: &[f32], rate: u32) -> (Vec<[f64; 2]>, Vec<[f64; 2]>) {
    let hz = f64::from(rate);
    let length = mono.len() as f64 / hz;
    let speechlike = |pcm: &[f32]| crate::vad::windows(pcm).first().is_some_and(|w| w.speechlike());
    let mut candidates: Vec<[f64; 2]> = vec![];
    let windows = crate::vad::windows(mono);
    for (i, w) in windows.iter().enumerate() {
        if w.speechlike() {
            candidates.push([i as f64 * 0.8, (i as f64 * 0.8 + 1.6).min(length)]);
        }
    }
    let window = (1.6 * hz) as usize;
    if !windows.is_empty()
        && (windows.len() - 1) as f64 * 0.8 + 1.6 < length - 0.02
        && mono.len() > window
        && speechlike(&mono[mono.len() - window..])
    {
        candidates.push([(length - 1.6).max(0.), length]);
    }
    let (short, hop_short) = ((0.8 * hz) as usize, (0.4 * hz) as usize);
    let mut at = 0;
    while short > 0 && at + short <= mono.len() {
        if speechlike(&mono[at..at + short]) {
            candidates.push([at as f64 / hz, (at + short) as f64 / hz]);
        }
        at += hop_short.max(1);
    }
    if at > 0 && at - hop_short.max(1) + short + ((0.02 * hz) as usize) < mono.len() && speechlike(&mono[mono.len() - short..]) {
        candidates.push([(mono.len() - short) as f64 / hz, length]);
    }
    let hop = ((hz * 0.032).round() as usize).max(1);
    let step = hop as f64 / hz;
    let fr = frames(mono, hz, hop);
    let floor = floor_of(&fr);
    let steps: Vec<(f64, f64)> = fr.iter().map(|f| (f.db, f.flatness)).collect();
    let (mut speech, mut notes) = (vec![], vec![]);
    for [a, b] in candidates {
        let at = |t: f64| ((t / step) as usize).min(steps.len());
        let mut heard = steps[at(a)..at(b)].to_vec();
        if heard.is_empty() {
            continue;
        }
        let sounding = heard.iter().filter(|(db, _)| *db >= floor + 6.).count() as f64 * step;
        heard.sort_by(|p, q| q.0.total_cmp(&p.0));
        let mut loudest: Vec<f64> = heard[..heard.len().div_ceil(2)].iter().map(|(_, flatness)| *flatness).collect();
        loudest.sort_by(f64::total_cmp);
        if loudest[(loudest.len() - 1) / 2] < NOTES_FLATNESS {
            notes.push([a, b]);
        } else if sounding >= VOICE_SECONDS {
            speech.push([a, b]);
        }
    }
    let speech = joined(speech, 0.);
    let notes = joined(notes, 0.);
    let words: Vec<(f64, f64)> = speech.iter().chain(&notes).map(|[a, b]| (*a, *b)).collect();
    let runs = runs_from_frames(mono, hz, step, &fr, floor, &words);
    let music = joined(runs.iter().map(|run| [run.start, run.end]).chain(notes).collect(), MUSIC_JOIN);
    let music = without(reach(music, floor, &steps, step, length), &speech, 0.8);
    (speech, music)
}

/// Music reaches as far as the detector's steps (`step` seconds each over
/// `floor`) are music: a bed's opening before the voice check's first
/// window of its notes is too short to be read on its own, and is no pause
/// between words (a guitar bed was read from 0.8 s).
fn reach(music: Vec<[f64; 2]>, floor: f64, steps: &[(f64, f64)], step: f64, length: f64) -> Vec<[f64; 2]> {
    let musical = |k: usize| {
        steps.get(k).is_some_and(|(db, flatness)| {
            *db >= floor + OVER_NOISE_DB && *flatness < TONAL
        })
    };
    joined(
        music
            .into_iter()
            .map(|[a, b]| {
                let (mut from, mut to) = ((a / step) as usize, (b / step).ceil() as usize);
                while from > 0 && musical(from - 1) {
                    from -= 1;
                }
                while musical(to) {
                    to += 1;
                }
                [(from as f64 * step).min(a), (to as f64 * step).min(length).max(b)]
            })
            .collect(),
        0.,
    )
}

/// `spans` in order, joined where they overlap or lie under `gap` apart.
fn joined(mut spans: Vec<[f64; 2]>, gap: f64) -> Vec<[f64; 2]> {
    spans.sort_by(|p, q| p[0].total_cmp(&q[0]));
    let mut out: Vec<[f64; 2]> = vec![];
    for [a, b] in spans {
        match out.last_mut() {
            Some(last) if a <= last[1] + gap => last[1] = last[1].max(b),
            _ => out.push([a, b]),
        }
    }
    out
}

/// `spans` with the (ordered) `cut` taken out, keeping pieces that last
/// `min` seconds or more.
fn without(spans: Vec<[f64; 2]>, cut: &[[f64; 2]], min: f64) -> Vec<[f64; 2]> {
    let mut out = vec![];
    for [mut a, b] in spans {
        for [c, d] in cut {
            if *d <= a || *c >= b {
                continue;
            }
            if c - a >= min {
                out.push([a, *c]);
            }
            a = a.max(*d);
        }
        if b - a >= min {
            out.push([a, b]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;
    const RATE: f64 = 16000.;

    fn noise(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / (1u64 << 53) as f64 * 2. - 1.
    }
    fn room(seconds: f64, level: f64, seed: u64) -> Vec<f32> {
        let mut s = seed | 1;
        (0..(seconds * RATE) as usize).map(|_| (noise(&mut s) * level) as f32).collect()
    }
    /// Chords changing every half second (three notes, a few harmonics).
    fn chords(seconds: f64, level: f64) -> Vec<f32> {
        let roots = [220., 261.6, 196., 293.7];
        (0..(seconds * RATE) as usize)
            .map(|i| {
                let t = i as f64 / RATE;
                let r = roots[(t / 0.5) as usize % roots.len()];
                let mut v = 0.;
                for m in [1., 1.26, 1.5] {
                    for h in 1..4 {
                        v += (2. * PI * r * m * h as f64 * t).sin() / h as f64;
                    }
                }
                (v * level / 6.) as f32
            })
            .collect()
    }
    fn add(a: &mut [f32], b: &[f32], at: f64) {
        let x = (at * RATE) as usize;
        for (k, v) in b.iter().enumerate() {
            if let Some(o) = a.get_mut(x + k) {
                *o += v;
            }
        }
    }
    /// Speaking-level noise words at 0–2 s and 8–10 s around the gap.
    fn words() -> Vec<(f64, f64)> {
        (0..8).map(|k| (k as f64 * 0.25, k as f64 * 0.25 + 0.2)).chain((0..8).map(|k| (8. + k as f64 * 0.25, 8. + k as f64 * 0.25 + 0.2))).collect()
    }

    #[test]
    fn a_music_bed_between_lines_is_music() {
        let mut pcm = room(10., 0.003, 7);
        add(&mut pcm, &chords(5., 0.2), 2.5);
        let r = runs(&pcm, RATE, &words());
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].start <= 2.8 && r[0].end >= 7.2, "{r:?}");
        assert!(r[0].confidence >= 0.6, "{r:?}");
    }

    #[test]
    fn the_room_and_a_loud_hiss_are_not_music() {
        // The room alone (its own floor), and a burst of hiss 20 dB over it.
        let pcm = room(10., 0.01, 3);
        assert!(runs(&pcm, RATE, &words()).is_empty());
        let mut pcm = room(10., 0.003, 5);
        add(&mut pcm, &room(5., 0.1, 9), 2.5);
        assert!(runs(&pcm, RATE, &words()).is_empty());
    }

    #[test]
    fn a_hum_that_is_the_room_is_not_music() {
        // A fan: a steady tone plus hiss, all through, words over it.
        let n = (10. * RATE) as usize;
        let mut s = 11u64;
        let pcm: Vec<f32> = (0..n).map(|i| (0.05 * (2. * PI * 180. * i as f64 / RATE).sin() + 0.02 * noise(&mut s)) as f32).collect();
        assert!(runs(&pcm, RATE, &words()).is_empty());
    }

    #[test]
    fn silence_is_not_music() {
        let pcm = vec![0f32; (10. * RATE) as usize];
        assert!(runs(&pcm, RATE, &words()).is_empty());
    }

    /// Outdoor ambience: a brown rumble with a little hiss.
    fn ambience(seconds: f64, level: f64, seed: u64) -> Vec<f64> {
        let mut seed = seed | 1;
        let mut brown = 0.;
        (0..(seconds * RATE) as usize)
            .map(|_| {
                brown = (brown + 0.02 * noise(&mut seed)) * 0.995;
                level * (brown * 4. + 0.15 * noise(&mut seed))
            })
            .collect()
    }
    /// Fingerpicked: a string plucked every 0.2 s through Am, F, C and
    /// G, each a harmonic series to 4 kHz whose upper partials die
    /// first, ringing on under the next pluck.
    fn guitar(seconds: f64, level: f64) -> Vec<f64> {
        let chords = [
            [220., 261.63, 329.63, 440.],
            [174.61, 220., 261.63, 349.23],
            [261.63, 329.63, 392., 523.25],
            [196., 246.94, 293.66, 392.],
        ];
        let n = (seconds * RATE) as usize;
        let mut out = vec![0.; n];
        let mut k = 0;
        while k as f64 * 0.2 < seconds {
            let at = k as f64 * 0.2;
            let f = chords[(at / 1.6) as usize % 4][k % 4];
            for (i, v) in out.iter_mut().enumerate().skip((at * RATE) as usize) {
                let t = i as f64 / RATE - at;
                let mut h = 1;
                while f * (h as f64) < 4000. {
                    *v += (2. * PI * f * h as f64 * t).sin() / h as f64 * (-t * (2.5 + 1.5 * h as f64)).exp();
                    h += 1;
                }
            }
            k += 1;
        }
        let peak = out.iter().fold(0f64, |m, v| m.max(v.abs()));
        out.iter().map(|v| level * v / peak).collect()
    }
    /// A hand on the phone: 40 ms of broadband noise, falling fast.
    fn knock(seconds: f64, at: f64, level: f64, seed: u64) -> Vec<f64> {
        let mut seed = seed | 1;
        let mut out = vec![0.; (seconds * RATE) as usize];
        let from = (at * RATE) as usize;
        for i in 0..(0.04 * RATE) as usize {
            out[from + i] = level * noise(&mut seed) * (-(i as f64) / RATE * 90.).exp();
        }
        out
    }
    /// "Oh my god": three voiced syllables 40 ms apart on a falling,
    /// jittering pitch, a glottal pulse through three formants with
    /// breath in the voice, and a /g/ burst before the last.
    fn exclaim(seconds: f64, at: f64, level: f64, seed: u64) -> Vec<f64> {
        let mut seed = seed | 1;
        let mut out = vec![0.; (seconds * RATE) as usize];
        let syllables = [
            (0., 0.22, 210., [700., 1200., 2600.]),
            (0.26, 0.18, 190., [650., 1700., 2500.]),
            (0.48, 0.26, 160., [550., 900., 2500.]),
        ];
        for (start, length, pitch, formants) in syllables {
            let from = ((at + start) * RATE) as usize;
            let m = (length * RATE) as usize;
            let mut voice = vec![0.; m];
            let mut left = 0.;
            for (i, v) in voice.iter_mut().enumerate() {
                let t = i as f64 / RATE;
                let f = pitch * (1. - 0.25 * t / length) * (1. + 0.03 * noise(&mut seed));
                left -= 1.;
                if left <= 0. {
                    *v = 1.;
                    left = RATE / f;
                }
            }
            for (formant, width) in formants.into_iter().zip([130., 200., 300.]) {
                let r = (-PI * width / RATE).exp();
                let (a1, a2) = (-2. * r * (2. * PI * formant / RATE).cos(), r * r);
                let (mut z1, mut z2) = (0., 0.);
                for v in voice.iter_mut() {
                    let o = *v - a1 * z1 - a2 * z2;
                    (z2, z1) = (z1, o);
                    *v = o;
                }
            }
            let peak = voice.iter().fold(0f64, |p, v| p.max(v.abs())) + 1e-9;
            for v in voice.iter_mut() {
                *v = *v / peak + 0.1 * noise(&mut seed);
            }
            for (i, v) in voice.iter().enumerate() {
                out[from + i] += v * (PI * i as f64 / m as f64).sin().powf(0.6);
            }
        }
        let burst = ((at + 0.44) * RATE) as usize;
        for i in 0..(0.02 * RATE) as usize {
            out[burst + i] += 0.5 * noise(&mut seed) * (-(i as f64) / RATE * 150.).exp();
        }
        out.iter().map(|v| level * v).collect()
    }
    fn mix(parts: &[Vec<f64>]) -> Vec<f32> {
        (0..parts[0].len()).map(|i| parts.iter().map(|p| p[i]).sum::<f64>() as f32).collect()
    }
    fn speechlike(pcm: &[f32]) -> bool {
        crate::vad::windows(pcm).iter().any(|w| w.speechlike())
    }
    fn span_seconds(spans: &[[f64; 2]]) -> f64 {
        spans.iter().map(|[a, b]| b - a).sum()
    }

    #[test]
    fn speech_in_a_short_spans_tail_is_speech() {
        let mut pcm = mix(&[ambience(3., 0.004, 13), exclaim(3., 1.65, 0.08, 17)]);
        pcm.truncate((2.39 * RATE) as usize);
        let (speech, _) = speech_and_music(&pcm, 16_000);
        assert!(speech.iter().any(|[a, b]| *a <= 1.7 && *b >= 2.3), "{speech:?}");
    }

    #[test]
    fn a_fingerpicked_guitar_is_music_not_speech() {
        let pcm = mix(&[ambience(10., 0.004, 3), guitar(10., 0.25)]);
        assert!(speechlike(&pcm), "the voice check alone hears the plucks as syllables");
        let (speech, music) = speech_and_music(&pcm, 16_000);
        assert!(speech.is_empty(), "{speech:?}");
        assert!(span_seconds(&music) >= 6., "{music:?}");
    }

    #[test]
    fn a_bed_is_music_from_its_first_note() {
        let floor = -59.4;
        let opening = [
            (-40., 0.12), (-24., 0.01), (-27., 0.03), (-25., 0.12), (-8., 0.08), (12., 0.02), (17., 0.), (21., 0.),
            (17., 0.), (15., 0.), (13., 0.), (11., 0.), (11., 0.), (10., 0.), (9., 0.01), (13., 0.01), (14., 0.),
            (14., 0.), (13., 0.), (13., 0.), (13., 0.), (13., 0.), (12., 0.), (14., 0.01), (23., 0.), (22., 0.),
        ];
        let steps: Vec<(f64, f64)> =
            opening.iter().chain(std::iter::repeat_n(&(13., 0.), 600)).map(|(db, flatness)| (floor + db, *flatness)).collect();
        let length = steps.len() as f64 * 0.032;
        let music = reach(vec![[0.8, 20.]], floor, &steps, 0.032, length);
        assert_eq!(music.len(), 1, "{music:?}");
        assert!((music[0][0] - 0.16).abs() < 1e-9 && music[0][1] == length, "{music:?}");
    }

    #[test]
    fn a_knock_on_the_phone_is_not_speech() {
        let pcm = mix(&[ambience(10., 0.012, 5), knock(10., 0.05, 0.25, 9)]);
        assert!(speechlike(&pcm), "the voice check alone hears the knock as a word");
        assert_eq!(speech_and_music(&pcm, 16_000), (vec![], vec![]));
    }

    #[test]
    fn a_short_exclamation_is_speech() {
        let pcm = mix(&[ambience(10., 0.004, 7), exclaim(10., 7., 0.08, 11)]);
        assert!(!speechlike(&pcm), "the voice check's 1.6 s windows miss it");
        let (speech, music) = speech_and_music(&pcm, 16_000);
        assert!(speech.iter().any(|[a, b]| *a <= 7. && *b >= 7.7), "{speech:?}");
        assert!(span_seconds(&speech) <= 1.6, "{speech:?}");
        assert!(music.is_empty(), "{music:?}");
    }
}
