//! Who speaks each word: speaker separation on this Mac with no model to
//! download. Speech is split into short stretches between pauses; each
//! stretch gets a voice print (its spectral envelope as cepstra, how much
//! that varies, its pitch and its level), and stretches are grouped by
//! k-means (k = 1–4, the count the prints separate best). Two voices at
//! different distances from different microphones (an interview, a call)
//! differ in all four, so they separate well; two similar voices on one
//! microphone may read as one.
use crate::pipeline::Word;
use realfft::RealFftPlanner;

/// What the separation found.
#[derive(Clone, Debug, PartialEq)]
pub struct Speakers {
    /// Each word's speaker (0 talks most), `None` for a word too short to read.
    pub per_word: Vec<Option<u8>>,
    /// Each speaker's speech level (median of their stretches' RMS, dBFS).
    pub levels_db: Vec<f64>,
    /// Seconds each speaker talks.
    pub talk_seconds: Vec<f64>,
    /// Words said over another voice (the speaker changes with no pause
    /// between): their times and speaker are a weak read.
    pub overlapped: Vec<bool>,
}
impl Speakers {
    pub fn count(&self) -> usize {
        self.levels_db.len()
    }
}

const FRAME: usize = 400; // 25 ms at 16 kHz
const HOP: usize = 160; // 10 ms
const FFT: usize = 1024;
const MELS: usize = 24;
const CEPS: usize = 12;
/// Words closer than this belong to one stretch.
const JOIN_GAP: f64 = 0.25;
/// The longest stretch.
const LONGEST: f64 = 3.0;
/// A stretch needs this much sound to read a voice from.
const SHORTEST: f64 = 0.3;
/// The separation a split needs (mean silhouette) to count as two voices.
const SEPARATE: f64 = 0.15;

struct Stretch {
    words: std::ops::Range<usize>,
    start: f64,
    end: f64,
    print: Vec<f64>,
    /// The print as measured (cepstra, spread, ln pitch, dB), for telling
    /// whether two groups really are two voices.
    raw: Vec<f64>,
    level_db: f64,
}

/// Speakers of `words` in `pcm` (mono at `rate` Hz, its first sample at
/// source second 0).
pub fn speakers(words: &[Word], pcm: &[f32], rate: f64) -> Speakers {
    let mut stretches = stretches(words, pcm, rate);
    let none = Speakers {
        per_word: vec![None; words.len()],
        levels_db: vec![],
        talk_seconds: vec![],
        overlapped: vec![false; words.len()],
    };
    if stretches.is_empty() {
        return none;
    }
    // Each feature weighed by how much it tells voices apart, on one scale.
    let dims = stretches[0].print.len();
    let n = stretches.len() as f64;
    for d in 0..dims {
        let mean = stretches.iter().map(|s| s.print[d]).sum::<f64>() / n;
        let sd = (stretches.iter().map(|s| (s.print[d] - mean).powi(2)).sum::<f64>() / n)
            .sqrt()
            .max(1e-6);
        let weight = weight(d);
        for s in &mut stretches {
            s.print[d] = (s.print[d] - mean) / sd * weight;
        }
    }
    if let Ok(path) = std::env::var("PM_SPEAKERS_DUMP") {
        let rows: Vec<String> = stretches.iter().map(|s| format!("{:.2}\t{:.2}\t{}", s.start, s.end, s.raw.iter().map(|v| format!("{v:.3}")).collect::<Vec<_>>().join("\t"))).collect();
        let _ = std::fs::write(path, rows.join("\n"));
    }
    let points: Vec<&[f64]> = stretches.iter().map(|s| s.print.as_slice()).collect();
    let mut best = (vec![0usize; stretches.len()], 1usize, SEPARATE);
    for k in 2..=4.min(stretches.len() / 3) {
        let labels = kmeans(&points, k);
        let score = silhouette(&points, &labels, k);
        if score > best.2 && audibly_apart(&stretches, &labels, k) {
            best = (labels, k, score);
        }
    }
    let (mut labels, k, _) = best;
    // A stretch shorter than a second between two of one speaker is theirs.
    for i in 1..labels.len().saturating_sub(1) {
        let s = &stretches[i];
        if s.end - s.start < 1.0 && labels[i - 1] == labels[i + 1] && labels[i] != labels[i - 1] {
            labels[i] = labels[i - 1];
        }
    }
    // Speaker 0 talks most.
    let mut talk = vec![0f64; k];
    for (s, &l) in stretches.iter().zip(&labels) {
        talk[l] += s.end - s.start;
    }
    let mut order: Vec<usize> = (0..k).filter(|&l| talk[l] > 0.).collect();
    order.sort_by(|a, b| talk[*b].total_cmp(&talk[*a]));
    let rank = |l: usize| order.iter().position(|&o| o == l).unwrap_or(0) as u8;
    let mut per_word = vec![None; words.len()];
    for (s, &l) in stretches.iter().zip(&labels) {
        for w in s.words.clone() {
            per_word[w] = Some(rank(l));
        }
    }
    // Words left out (too short to read) take the nearest stretch's speaker.
    for i in 0..words.len() {
        if per_word[i].is_none() {
            let t = (words[i].start + words[i].end) / 2.;
            per_word[i] = stretches
                .iter()
                .zip(&labels)
                .min_by(|a, b| distance(a.0, t).total_cmp(&distance(b.0, t)))
                .map(|(_, &l)| rank(l));
        }
    }
    let levels_db: Vec<f64> = order
        .iter()
        .map(|&l| {
            let mut v: Vec<f64> = stretches
                .iter()
                .zip(&labels)
                .filter(|(_, x)| **x == l)
                .map(|(s, _)| s.level_db)
                .collect();
            v.sort_by(f64::total_cmp);
            (v[v.len() / 2] * 10.).round() / 10.
        })
        .collect();
    let talk_seconds = order.iter().map(|&l| (talk[l] * 100.).round() / 100.).collect();
    let contested = reassign_by_level(words, pcm, rate, &mut per_word, &levels_db);
    reassign_by_pitch(words, pcm, rate, &mut per_word);
    // Where the voice changes with no pause between, one talks over the
    // other: both words either side are a weak read (w233: "Blood of Jesus"
    // said over the guest got the guest's times and speaker).
    let mut overlapped = contested;
    for i in 1..words.len() {
        if per_word[i].is_some() && per_word[i - 1].is_some() && per_word[i] != per_word[i - 1] && words[i].start - words[i - 1].end < OVERLAP_GAP {
            overlapped[i - 1] = true;
            overlapped[i] = true;
        }
    }
    Speakers {
        per_word,
        levels_db,
        talk_seconds,
        overlapped,
    }
}
/// Two voices this close (seconds) where the speaker changes overlap.
const OVERLAP_GAP: f64 = 0.05;
/// Speakers whose pitches differ by this (ln Hz, about 25%) can be told
/// apart word by word.
const PITCH_APART: f64 = 0.22;
/// Each voice's pitch, word by word: a word much nearer another speaker's
/// pitch than its own is theirs (w233: the guest's "So" at 98 Hz inside the
/// interviewer's 200 Hz stretch; "I'm" and "I said…" in the other's turn):
/// a word at a turn's edge, 35% or more from its own speaker's pitch and
/// within 28% of another's.
fn reassign_by_pitch(words: &[Word], pcm: &[f32], rate: f64, per_word: &mut [Option<u8>]) {
    let k = per_word.iter().flatten().map(|&s| s as usize + 1).max().unwrap_or(0);
    if k < 2 {
        return;
    }
    let track = pitch_track(pcm, rate);
    let frame = |t: f64| ((t * rate) / HOP as f64).max(0.) as usize;
    let pitch: Vec<Option<(f64, usize)>> = words
        .iter()
        .map(|w| {
            let mut v: Vec<f64> = track.get(frame(w.start)..frame(w.end).min(track.len()))?.iter().flatten().copied().collect();
            if v.len() < 4 {
                return None;
            }
            v.sort_by(f64::total_cmp);
            Some((v[v.len() / 2], v.len()))
        })
        .collect();
    let median_of = |s: usize| -> Option<f64> {
        let mut v: Vec<f64> = per_word.iter().zip(&pitch).filter(|(x, _)| **x == Some(s as u8)).filter_map(|(_, p)| p.map(|p| p.0)).collect();
        if v.len() < 5 {
            return None;
        }
        v.sort_by(f64::total_cmp);
        Some(v[v.len() / 2])
    };
    let medians: Vec<Option<f64>> = (0..k).map(median_of).collect();
    let known: Vec<f64> = medians.iter().flatten().copied().collect();
    if known.len() < 2 || known.iter().copied().fold(f64::MIN, f64::max) - known.iter().copied().fold(f64::MAX, f64::min) < PITCH_APART {
        return;
    }
    // Each speaker's level, for telling a pitch read wrong by an octave (a
    // loud voice read at half its pitch) from the other voice.
    let level: Vec<Option<f64>> = words
        .iter()
        .map(|w| {
            let (a, b) = (((w.start * rate) as usize).min(pcm.len()), ((w.end * rate) as usize).min(pcm.len()));
            word_level(&pcm[a..b])
        })
        .collect();
    let level_of = |s: usize| -> Option<f64> {
        let mut v: Vec<f64> = per_word.iter().zip(&level).filter(|(x, _)| **x == Some(s as u8)).filter_map(|(_, l)| *l).collect();
        if v.is_empty() {
            return None;
        }
        v.sort_by(f64::total_cmp);
        Some(v[v.len() / 2])
    };
    let levels: Vec<Option<f64>> = (0..k).map(level_of).collect();
    // Only words at a turn's edge (within two words of where the speaker
    // changes) move, and the edge walks on as they do: the stretch around
    // them took them in. A word sitting at its own voice's level (within
    // 3 dB) and far from the other's (6 dB) stays, whatever its pitch.
    for _ in 0..1 {
        let edge = |i: usize| (i.saturating_sub(2)..(i + 3).min(words.len())).any(|j| j > 0 && per_word[j] != per_word[j - 1]);
        let moves: Vec<(usize, u8)> = (0..words.len())
            .filter_map(|i| {
                let s = per_word[i]? as usize;
                let (p, n) = pitch[i]?;
                let own = (p - medians[s]?).abs();
                let (t, near) = medians.iter().enumerate().filter(|(t, _)| *t != s).filter_map(|(t, m)| Some((t, (p - (*m)?).abs()))).min_by(|a, b| a.1.total_cmp(&b.1))?;
                let stays = match (level[i], levels[s], levels[t]) {
                    (Some(l), Some(ls), Some(lt)) => (l - ls).abs() < 3. && (l - lt).abs() > 6.,
                    _ => false,
                };
                (edge(i) && n >= 6 && own > 0.3 && near < 0.25 && own - near > 0.45 && !stays).then_some((i, t as u8))
            })
            .collect();
        if moves.is_empty() {
            break;
        }
        for (i, t) in moves {
            per_word[i] = Some(t);
        }
    }
}
/// ln pitch (Hz) every [`HOP`], where the sound is voiced: the
/// autocorrelation's strongest peak between 70 and 350 Hz, as the voice
/// prints read it.
fn pitch_track(pcm: &[f32], rate: f64) -> Vec<Option<f64>> {
    let mut planner = RealFftPlanner::<f32>::new();
    let forward = planner.plan_fft_forward(FFT);
    let inverse = planner.plan_fft_inverse(FFT);
    let mut input = forward.make_input_vec();
    let mut spectrum = forward.make_output_vec();
    let mut back = inverse.make_output_vec();
    let (lo, hi) = ((rate / 350.) as usize, ((rate / 70.) as usize).min(FRAME - 1));
    let mut out = vec![];
    let mut at = 0;
    while at + FRAME <= pcm.len() {
        let chunk = &pcm[at..at + FRAME];
        at += HOP;
        let energy = chunk.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / FRAME as f64;
        if energy < 1e-6 {
            out.push(None);
            continue;
        }
        input.iter_mut().for_each(|v| *v = 0.);
        input[..FRAME].copy_from_slice(chunk);
        if forward.process(&mut input, &mut spectrum).is_err() {
            out.push(None);
            continue;
        }
        for c in spectrum.iter_mut() {
            *c = realfft::num_complex::Complex::new(c.norm_sqr(), 0.);
        }
        out.push(if inverse.process(&mut spectrum, &mut back).is_ok() && back[0] > 0. {
            (lo..=hi)
                .max_by(|a, b| back[*a].total_cmp(&back[*b]))
                .filter(|&lag| back[lag] / back[0] > 0.45)
                .map(|lag| (rate / lag as f64).ln())
        } else {
            None
        });
    }
    out
}
/// Every two groups differ the way two voices do: pitch by more than
/// [`PITCH_APART_LN`] and the spectral envelope by more than a voice's own
/// variation (cepstra, RMS over the twelve, in ln-energy units) both, or
/// the channel the sound comes through ([`CHANNEL_APART`]).
fn audibly_apart(stretches: &[Stretch], labels: &[usize], k: usize) -> bool {
    let centre = |c: usize| -> Option<Vec<f64>> {
        let mine: Vec<&Stretch> = stretches.iter().zip(labels).filter(|(_, l)| **l == c).map(|(s, _)| s).collect();
        if mine.is_empty() {
            return None;
        }
        let dims = mine[0].raw.len();
        Some((0..dims).map(|d| {
            let mut v: Vec<f64> = mine.iter().map(|s| s.raw[d]).collect();
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        }).collect())
    };
    let centres: Vec<Vec<f64>> = (0..k).filter_map(centre).collect();
    if centres.len() < k {
        return false;
    }
    for a in 0..k {
        for b in a + 1..k {
            let (x, y) = (&centres[a], &centres[b]);
            let pitch = (x[2 * CEPS] - y[2 * CEPS]).abs();
            let ceps = ((0..CEPS).map(|d| (x[d] - y[d]).powi(2)).sum::<f64>() / CEPS as f64).sqrt();
            let channel = (x[2 * CEPS + 2] - y[2 * CEPS + 2]).abs();
            // Two voices differ in pitch and in envelope both (w250: one
            // voice's pitch read an octave off, or its envelope dulled off
            // the microphone, split one speaker in two; a level step alone
            // is one voice at another distance), or the sound comes through
            // another channel (a radio downlink's band against a hall's).
            if !((pitch > PITCH_APART_LN && ceps > ENVELOPE_APART) || channel > CHANNEL_APART) {
                return false;
            }
        }
    }
    true
}
/// Two channels: the share of sound past a radio band's top differs by this
/// much (ln energy, about 9 dB).
const CHANNEL_APART: f64 = 2.;
/// Cepstral distance (RMS over c1–c12) beyond one voice's stretch-to-stretch
/// variation.
const ENVELOPE_APART: f64 = 0.9;
/// Pitch apart (ln, about 13%).
const PITCH_APART_LN: f64 = 0.12;
/// When the voices sit far apart in level (two microphones, two distances),
/// a word much louder than its speaker and near a louder voice's level is
/// that voice's: an interjection said over the end of a turn joins the
/// stretch around it, but its level gives it away. A word of 0.25 s or more moves alone; shorter ones in runs
/// of two or more. Returns the words louder voice's level says are another
/// voice's, moved or not (said over the turn: a weak read).
fn reassign_by_level(words: &[Word], pcm: &[f32], rate: f64, per_word: &mut [Option<u8>], levels: &[f64]) -> Vec<bool> {
    let mut contested = vec![false; words.len()];
    if levels.len() < 2 {
        return contested;
    }
    let spread = levels.iter().copied().fold(f64::MIN, f64::max) - levels.iter().copied().fold(f64::MAX, f64::min);
    if spread < 8. {
        return contested;
    }
    let toward: Vec<Option<u8>> = words
        .iter()
        .zip(per_word.iter())
        .map(|(w, s)| {
            let s = (*s)? as usize;
            let (a, b) = (((w.start * rate) as usize).min(pcm.len()), ((w.end * rate) as usize).min(pcm.len()));
            let level = word_level(&pcm[a..b])?;
            // Only ever towards a louder voice: a speaker trailing off is
            // still themselves, but the quieter voice doesn't shout.
            let own = level - levels[s];
            let (other, near) = levels
                .iter()
                .enumerate()
                .filter(|(t, l)| *t != s && **l > levels[s])
                .map(|(t, l)| (t, (level - l).abs()))
                .min_by(|x, y| x.1.total_cmp(&y.1))?;
            (own > 5. && near + 3. < own).then_some(other as u8)
        })
        .collect();
    let mut i = 0;
    while i < words.len() {
        let Some(t) = toward[i] else {
            i += 1;
            continue;
        };
        let mut j = i;
        while j < words.len() && toward[j] == Some(t) {
            j += 1;
        }
        if j - i >= 2 || words[i].end - words[i].start >= 0.25 {
            for x in &mut per_word[i..j] {
                *x = Some(t);
            }
        }
        for x in &mut contested[i..j] {
            *x = true;
        }
        i = j;
    }
    contested
}
/// A word's speech level as the stretches' is read: the mean energy of its
/// 25 ms frames within 15 dB of its loudest (dBFS).
fn word_level(pcm: &[f32]) -> Option<f64> {
    let energies: Vec<f64> = pcm
        .windows(FRAME)
        .step_by(HOP)
        .map(|c| c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / FRAME as f64)
        .collect();
    let top = energies.iter().copied().fold(0f64, f64::max);
    if top <= 1e-10 {
        return None;
    }
    let voiced: Vec<f64> = energies.into_iter().filter(|e| *e >= top * 10f64.powf(-1.5)).collect();
    Some(10. * (voiced.iter().sum::<f64>() / voiced.len() as f64).log10())
}
fn distance(s: &Stretch, t: f64) -> f64 {
    if t < s.start {
        s.start - t
    } else if t > s.end {
        t - s.end
    } else {
        0.
    }
}
/// What groups the stretches: the envelope's broad shape (c1–c6), pitch
/// twice over, and the channel (past the top of a radio band). The finer
/// cepstra, their spread and the level move with the words and the
/// distance more than with the voice (w250: they split one speaker by the
/// room's music beds and pulled two apart voices together).
fn weight(d: usize) -> f64 {
    match d {
        d if d < 6 => 1.0,
        d if d == 2 * CEPS => 2.0,
        d if d == 2 * CEPS + 2 => 1.0,
        _ => 0.,
    }
}

fn stretches(words: &[Word], pcm: &[f32], rate: f64) -> Vec<Stretch> {
    let spoken = |w: &Word| w.end > w.start && !w.text.trim().is_empty();
    let mut out = vec![];
    let mut i = 0;
    let mut planner = RealFftPlanner::<f32>::new();
    let forward = planner.plan_fft_forward(FFT);
    let inverse = planner.plan_fft_inverse(FFT);
    let mel = mel_bank(rate);
    while i < words.len() {
        if !spoken(&words[i]) {
            i += 1;
            continue;
        }
        let first = i;
        let mut j = i + 1;
        while j < words.len()
            && spoken(&words[j])
            && words[j].start - words[j - 1].end < JOIN_GAP
            && words[j].end - words[first].start <= LONGEST
        {
            j += 1;
        }
        let (start, end) = (words[first].start, words[j - 1].end);
        i = j;
        if end - start < SHORTEST {
            continue;
        }
        let a = ((start * rate) as usize).min(pcm.len());
        let b = ((end * rate) as usize).min(pcm.len());
        if let Some((print, level_db)) =
            voice_print(&pcm[a..b], rate, &mel, forward.as_ref(), inverse.as_ref())
        {
            out.push(Stretch {
                words: first..j,
                start,
                end,
                raw: print.clone(),
                print,
                level_db,
            });
        }
    }
    out
}

/// Triangular mel filters over the FFT's bins, 100–7000 Hz.
fn mel_bank(rate: f64) -> Vec<Vec<(usize, f32)>> {
    let mel = |f: f64| 2595. * (1. + f / 700.).log10();
    let hz = |m: f64| 700. * (10f64.powf(m / 2595.) - 1.);
    let (lo, hi) = (mel(100.), mel(7000f64.min(rate / 2. - 100.)));
    let points: Vec<f64> = (0..MELS + 2)
        .map(|i| hz(lo + (hi - lo) * i as f64 / (MELS + 1) as f64))
        .collect();
    let bin = |f: f64| f * FFT as f64 / rate;
    (0..MELS)
        .map(|m| {
            let (a, c, b) = (bin(points[m]), bin(points[m + 1]), bin(points[m + 2]));
            (a.floor() as usize..=b.ceil() as usize)
                .filter(|&k| k <= FFT / 2)
                .filter_map(|k| {
                    let x = k as f64;
                    let w = if x <= c { (x - a) / (c - a) } else { (b - x) / (b - c) };
                    (w > 0.).then_some((k, w as f32))
                })
                .collect()
        })
        .collect()
}

/// A stretch's voice print and level, from its louder frames (the voice,
/// not the pauses inside it).
fn voice_print(
    pcm: &[f32],
    rate: f64,
    mel: &[Vec<(usize, f32)>],
    forward: &dyn realfft::RealToComplex<f32>,
    inverse: &dyn realfft::ComplexToReal<f32>,
) -> Option<(Vec<f64>, f64)> {
    if pcm.len() < FRAME * 3 {
        return None;
    }
    let window: Vec<f32> = (0..FRAME)
        .map(|i| 0.5 - 0.5 * (2. * std::f32::consts::PI * i as f32 / (FRAME - 1) as f32).cos())
        .collect();
    let mut frames: Vec<(f64, Vec<f64>, Option<f64>, [f64; 2])> = vec![];
    let mut input = forward.make_input_vec();
    let mut spectrum = forward.make_output_vec();
    let mut back = inverse.make_output_vec();
    let mut at = 0;
    while at + FRAME <= pcm.len() {
        let chunk = &pcm[at..at + FRAME];
        at += HOP;
        let energy = chunk.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / FRAME as f64;
        input.iter_mut().for_each(|v| *v = 0.);
        for (i, v) in chunk.iter().enumerate() {
            input[i] = v * window[i];
        }
        if forward.process(&mut input, &mut spectrum).is_err() {
            return None;
        }
        let power: Vec<f32> = spectrum.iter().map(|c| c.norm_sqr()).collect();
        let bands: Vec<f64> = mel
            .iter()
            .map(|f| f64::from(f.iter().map(|&(k, w)| power[k] * w).sum::<f32>()).max(1e-12).ln())
            .collect();
        let ceps: Vec<f64> = (1..=CEPS)
            .map(|c| {
                bands
                    .iter()
                    .enumerate()
                    .map(|(m, e)| {
                        e * (std::f64::consts::PI * c as f64 * (m as f64 + 0.5) / MELS as f64).cos()
                    })
                    .sum::<f64>()
                    * (2. / MELS as f64).sqrt()
            })
            .collect();
        // Pitch: the autocorrelation's strongest peak between 70 and 350 Hz.
        let mut auto = spectrum.clone();
        for (c, p) in auto.iter_mut().zip(&power) {
            *c = realfft::num_complex::Complex::new(*p, 0.);
        }
        let pitch = if inverse.process(&mut auto, &mut back).is_ok() && back[0] > 0. {
            let (lo, hi) = ((rate / 350.) as usize, ((rate / 70.) as usize).min(FRAME - 1));
            (lo..=hi)
                .max_by(|a, b| back[*a].total_cmp(&back[*b]))
                .filter(|&lag| back[lag] / back[0] > 0.35)
                .map(|lag| (rate / lag as f64).ln())
        } else {
            None
        };
        // The channel: how much of the sound reaches past a phone or radio
        // band's top (3.6–7 kHz over 0.3–3.4 kHz) and under its bottom
        // (60–250 Hz), ln-energy (w250: a downlink and a conference hall
        // differ in the band the sound comes through, whoever speaks).
        let band = |a: f64, b: f64| -> f64 {
            let (x, y) = (((a / rate) * FFT as f64) as usize, (((b / rate) * FFT as f64) as usize).min(FFT / 2));
            f64::from(power[x..y.max(x + 1)].iter().sum::<f32>()).max(1e-12)
        };
        let mid = band(300., 3400.);
        let channel = [(band(3600., 7000f64.min(rate / 2. - 100.)) / mid).ln(), (band(60., 250.) / mid).ln()];
        frames.push((energy, ceps, pitch, channel));
    }
    // The voice: frames within 15 dB of the stretch's loudest.
    let top = frames.iter().map(|f| f.0).fold(0f64, f64::max);
    if top <= 1e-10 {
        return None;
    }
    let voiced: Vec<&(f64, Vec<f64>, Option<f64>, [f64; 2])> =
        frames.iter().filter(|f| f.0 >= top * 10f64.powf(-1.5)).collect();
    if voiced.len() < 3 {
        return None;
    }
    let n = voiced.len() as f64;
    let mean: Vec<f64> = (0..CEPS)
        .map(|c| voiced.iter().map(|f| f.1[c]).sum::<f64>() / n)
        .collect();
    let spread: Vec<f64> = (0..CEPS)
        .map(|c| (voiced.iter().map(|f| (f.1[c] - mean[c]).powi(2)).sum::<f64>() / n).sqrt())
        .collect();
    let mut pitches: Vec<f64> = voiced.iter().filter_map(|f| f.2).collect();
    pitches.sort_by(f64::total_cmp);
    let pitch = pitches.get(pitches.len() / 2).copied().unwrap_or(5.0);
    let rms = voiced.iter().map(|f| f.0).sum::<f64>() / n;
    let level_db = 10. * rms.max(1e-12).log10();
    let mut print = mean;
    print.extend(spread);
    print.push(pitch);
    print.push(level_db);
    for c in 0..2 {
        print.push(voiced.iter().map(|f| f.3[c]).sum::<f64>() / n);
    }
    Some((print, level_db))
}

/// k-means with deterministic farthest-point seeds.
fn kmeans(points: &[&[f64]], k: usize) -> Vec<usize> {
    let d2 = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>();
    let mut centres: Vec<Vec<f64>> = vec![points[0].to_vec()];
    while centres.len() < k {
        let far = points
            .iter()
            .max_by(|a, b| {
                let da = centres.iter().map(|c| d2(a, c)).fold(f64::MAX, f64::min);
                let db = centres.iter().map(|c| d2(b, c)).fold(f64::MAX, f64::min);
                da.total_cmp(&db)
            })
            .unwrap();
        centres.push(far.to_vec());
    }
    let mut labels = vec![0; points.len()];
    for _ in 0..50 {
        let next: Vec<usize> = points
            .iter()
            .map(|p| {
                (0..k)
                    .min_by(|a, b| d2(p, &centres[*a]).total_cmp(&d2(p, &centres[*b])))
                    .unwrap()
            })
            .collect();
        let moved = next != labels;
        labels = next;
        for (c, centre) in centres.iter_mut().enumerate() {
            let mine: Vec<&&[f64]> = points.iter().zip(&labels).filter(|(_, l)| **l == c).map(|(p, _)| p).collect();
            if mine.is_empty() {
                continue;
            }
            for (d, v) in centre.iter_mut().enumerate() {
                *v = mine.iter().map(|p| p[d]).sum::<f64>() / mine.len() as f64;
            }
        }
        if !moved {
            break;
        }
    }
    labels
}

/// Mean silhouette: how much nearer each point is to its own group than to
/// the next (−1…1).
fn silhouette(points: &[&[f64]], labels: &[usize], k: usize) -> f64 {
    let d = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt();
    let mut total = 0.;
    for (i, p) in points.iter().enumerate() {
        let mut mean = vec![(0f64, 0usize); k];
        for (j, q) in points.iter().enumerate() {
            if i != j {
                mean[labels[j]].0 += d(p, q);
                mean[labels[j]].1 += 1;
            }
        }
        let own = mean[labels[i]];
        if own.1 == 0 {
            continue;
        }
        let a = own.0 / own.1 as f64;
        let b = (0..k)
            .filter(|&c| c != labels[i] && mean[c].1 > 0)
            .map(|c| mean[c].0 / mean[c].1 as f64)
            .fold(f64::MAX, f64::min);
        if b < f64::MAX {
            total += (b - a) / a.max(b);
        }
    }
    total / points.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 16_000.;
    fn w(text: &str, start: f64, end: f64) -> Word {
        Word {
            text: text.into(),
            start,
            end,
            confidence: None,
        }
    }
    /// A voice: harmonics of `f0` under a spectral tilt, syllable-shaped.
    fn voice(pcm: &mut [f32], start: f64, end: f64, f0: f64, tilt: f64, gain: f32) {
        let (a, b) = ((start * RATE) as usize, (end * RATE) as usize);
        for i in a..b.min(pcm.len()) {
            let t = i as f64 / RATE;
            let syl = (std::f64::consts::PI * ((t - start) * 4.).fract()).sin().max(0.);
            // A little vibrato, as a phase (so the pitch stays put).
            let phase = f0 * (t + 0.004 * (2. * std::f64::consts::PI * 5. * t).sin());
            let s: f64 = (1..=20)
                .map(|h| (2. * std::f64::consts::PI * phase * h as f64).sin() / (h as f64).powf(tilt))
                .sum();
            pcm[i] += (s * syl) as f32 * gain;
        }
    }

    /// An interview: a near, low voice and a far, higher one take turns.
    #[test]
    fn two_voices_taking_turns_are_told_apart() {
        let mut pcm = vec![0f32; (40. * RATE) as usize];
        let mut seed = 5u32;
        for v in pcm.iter_mut() {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            *v = ((seed >> 16) as f32 / 65536. - 0.5) * 0.002;
        }
        let mut words = vec![];
        let mut who = vec![];
        let mut t = 0.3;
        for turn in 0..10 {
            let host = turn % 2 == 0;
            for _ in 0..4 {
                let (a, b) = (t, t + 0.5);
                if host {
                    voice(&mut pcm, a, b, 110., 1.0, 0.08);
                } else {
                    voice(&mut pcm, a, b, 190., 2.0, 0.025);
                }
                words.push(w("word", a, b));
                who.push(host);
                t = b + 0.1;
            }
            t += 0.6;
        }
        // The host says one word over the end of the guest's last turn, with
        // no pause: the level gives it away.
        let (a, b) = (t - 0.6 + 0.1, t - 0.6 + 0.6);
        voice(&mut pcm, a, b, 110., 1.0, 0.08);
        words.push(w("fire", a, b));
        who.push(true);
        let s = speakers(&words, &pcm, RATE);
        assert_eq!(s.count(), 2, "{s:?}");
        let host = s.per_word[0].unwrap();
        for (i, h) in who.iter().enumerate() {
            assert_eq!(s.per_word[i] == Some(host), *h, "word {i}: {:?}", s.per_word);
        }
        // The far voice reads about 10 dB quieter.
        let guest = 1 - host as usize;
        let gap = s.levels_db[host as usize] - s.levels_db[guest];
        assert!((gap - 10.).abs() < 3., "{s:?}");
    }

    #[test]
    fn one_voice_is_one_speaker() {
        let mut pcm = vec![0f32; (20. * RATE) as usize];
        let mut words = vec![];
        let mut t = 0.3;
        for i in 0..24 {
            let (a, b) = (t, t + 0.45);
            voice(&mut pcm, a, b, 120. + (i % 3) as f64 * 4., 1.2, 0.05);
            words.push(w("word", a, b));
            t = b + if i % 4 == 3 { 0.7 } else { 0.1 };
        }
        let s = speakers(&words, &pcm, RATE);
        assert_eq!(s.count(), 1, "{s:?}");
        assert!(s.per_word.iter().all(|x| *x == Some(0)));
    }
    /// w233: one person turning off the microphone for an aside (the same
    /// pitch, 10 dB quieter, a duller envelope) is still one speaker.
    #[test]
    fn an_off_mic_aside_is_the_same_speaker() {
        let mut pcm = vec![0f32; (30. * RATE) as usize];
        let mut words = vec![];
        let mut t = 0.3;
        for i in 0..36 {
            let (a, b) = (t, t + 0.45);
            let aside = (12..20).contains(&i);
            if aside {
                voice(&mut pcm, a, b, 118., 1.6, 0.025);
            } else {
                voice(&mut pcm, a, b, 120., 1.2, 0.08);
            }
            words.push(w("word", a, b));
            t = b + if i % 4 == 3 { 0.7 } else { 0.1 };
        }
        let s = speakers(&words, &pcm, RATE);
        assert_eq!(s.count(), 1, "{s:?}");
        assert!(s.overlapped.iter().all(|x| !x), "{s:?}");
    }
}
