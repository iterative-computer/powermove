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

/// Each 32 ms step's level (dB) and flatness, with the noise floor: what
/// `runs` reads (for probes).
pub fn steps(pcm: &[f32], rate: f64) -> (f64, Vec<(f64, f64)>) {
    let hop = ((rate * 0.032).round() as usize).max(1);
    let fr = frames(pcm, rate, hop);
    let floor = percentile(fr.iter().map(|f| f.db).filter(|d| *d > -100.).collect(), 0.1);
    (floor, fr.iter().map(|f| (f.db, f.flatness)).collect())
}

/// Music runs in `pcm` (mono at `rate`) outside the `words` (start, end).
pub fn runs(pcm: &[f32], rate: f64, words: &[(f64, f64)]) -> Vec<Run> {
    let hop = ((rate * 0.032).round() as usize).max(1);
    let step = hop as f64 / rate;
    let fr = frames(pcm, rate, hop);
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
    // The noise floor: the quietest tenth of the steps with any sound (the
    // room between words and under everything; digital silence isn't it).
    // Not only the steps away from words: on a programme with long beds
    // those are mostly the bed.
    let floor = percentile(fr.iter().map(|f| f.db).filter(|d| *d > -100.).collect(), 0.1);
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
}
