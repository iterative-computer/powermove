//! Voice, not noise: in each 20 ms step of a recording, how far its
//! spectrum stands over the recording's own noise, band by band, and whether
//! it is voiced (a pitch). Level alone can't tell a word's tail from a street
//! at speaking level; the shape of the sound against the noise measured in
//! the recording's own quiet stretches can (w249: word edges reached 0.15 s
//! out into street noise, ate the pauses between words, and cuts were held).
//!
//! A step is voice when it is voiced and its spectrum stands over the noise
//! (`VOICED_OVER_DB`), or, unvoiced (an "s", a stop's burst), when it stands
//! well over it (`UNVOICED_OVER_DB`). In a quiet room the noise is far under
//! every sound, so every sound counts as before; in noise, only what rises
//! out of it.
use crate::{perception as p, pipeline::Word};
use realfft::RealFftPlanner;
use serde::Serialize;

/// Bands (log-spaced, `LOW_HZ`..`HIGH_HZ`): the speech band, fricatives
/// included.
pub const BANDS: usize = 16;
const LOW_HZ: f64 = 100.;
const HIGH_HZ: f64 = 7600.;
/// A step's rise over the noise is read in its strongest bands (a quarter):
/// speech stands out where its formants or its hiss are, noise rises (if
/// at all) everywhere a little.
const TOP: usize = BANDS / 4;
/// The FFT each step is read from (32 ms at 16 kHz), centred on the step.
const FFT: usize = 512;
/// A voiced step's spectrum stands this far (mean dB over the bands, each
/// band's rise over its noise counted from 0) over the noise to be voice...
pub const VOICED_OVER_DB: f32 = 6.;
/// ... an unvoiced step (read in its strongest bands) over what the noise
/// itself reaches there in most of its steps (`NOISE_REACH`), by this...
pub const UNVOICED_OVER_DB: f32 = 3.;
/// ... and never under `UNVOICED_MIN_DB` nor over `UNVOICED_MAX_DB` (a hiss
/// this far over the noise is a voice's, however busy the noise).
const UNVOICED_MIN_DB: f32 = 10.;
const UNVOICED_MAX_DB: f32 = 25.;
const NOISE_REACH: f64 = 0.95;
/// Periodicity from which a step holds a pitch (as [`p::pitch`] reads it),
/// in the range a voice speaks in.
const VOICED: f32 = 0.5;
const PITCH_HZ: (f32, f32) = (60., 450.);
/// The noise is read from steps this far from any word...
const WORD_MARGIN: f64 = 0.08;
/// ... at this percentile of each band (the quieter part of the quiet
/// stretches: a breath or a click in a pause doesn't raise it)...
const NOISE_PERCENTILE: f64 = 0.3;
/// ... when the recording has at least this much of them; otherwise from
/// its quietest steps.
const NOISE_MIN_SECONDS: f64 = 1.;
const QUIETEST_SHARE: f64 = 0.15;
/// Sound that is not voice is the noise up to this far over its level
/// (a street's swell); louder, it is something else (a breath, a knock).
pub const NOISE_RANGE_DB: f64 = 10.;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Voice {
    pub step: f64,
    /// Per step: the mean rise of its bands over the noise, dB (0 = noise).
    pub over_db: Vec<f32>,
    /// Per step: the mean rise of its strongest quarter of bands, dB.
    pub peak_db: Vec<f32>,
    /// Per step: periodicity 0..1 (0 out of the voice's pitch range).
    pub voiced: Vec<f32>,
    /// An unvoiced step is voice from this rise (strongest bands), dB.
    pub unvoiced_db: f32,
    /// The noise's spectrum, dB per band.
    pub noise_db: Vec<f32>,
    /// The noise's level, dBFS (its bands' power summed).
    pub noise_level_db: f64,
}

impl Voice {
    /// The voice evidence of `pcm` (mono, `rate` Hz) in `p::STEP` steps,
    /// with the noise read away from `words` (empty: from the quietest steps).
    pub fn read(pcm: &[f32], rate: f64, words: &[Word]) -> Self {
        let size = ((rate * p::STEP).round() as usize).max(1);
        let n = pcm.len().div_ceil(size);
        if n == 0 {
            return Self::default();
        }
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT);
        let mut input = fft.make_input_vec();
        let mut spectrum = fft.make_output_vec();
        let hann: Vec<f32> = (0..FFT)
            .map(|k| 0.5 - 0.5 * (std::f32::consts::TAU * k as f32 / FFT as f32).cos())
            .collect();
        let bin = |hz: f64| ((hz / rate * FFT as f64).round() as usize).clamp(1, FFT / 2);
        let edges: Vec<usize> = (0..=BANDS)
            .map(|k| bin(LOW_HZ * (HIGH_HZ / LOW_HZ).powf(k as f64 / BANDS as f64)))
            .collect();
        // Band power per step.
        let mut power = vec![[0f32; BANDS]; n];
        for (i, bands) in power.iter_mut().enumerate() {
            let c = i * size + size / 2;
            for (k, v) in input.iter_mut().enumerate() {
                let at = (c + k).checked_sub(FFT / 2);
                *v = at.and_then(|a| pcm.get(a)).copied().unwrap_or(0.) * hann[k];
            }
            if fft.process(&mut input, &mut spectrum).is_ok() {
                for (k, band) in bands.iter_mut().enumerate() {
                    let (lo, hi) = (edges[k], edges[k + 1].max(edges[k] + 1));
                    *band = spectrum[lo..hi].iter().map(|z| z.norm_sqr()).sum::<f32>() / (hi - lo) as f32 + 1e-12;
                }
            }
        }
        // The noise: steps away from every word (else the quietest), each
        // band at its percentile.
        let mut near = vec![false; n];
        for w in words.iter().filter(|w| p::spoken(w)) {
            let a = ((w.start - WORD_MARGIN).max(0.) / p::STEP) as usize;
            let b = (((w.end + WORD_MARGIN) / p::STEP).ceil() as usize).min(n);
            for v in near.iter_mut().take(b).skip(a.min(b)) {
                *v = true;
            }
        }
        let total = |b: &[f32; BANDS]| b.iter().sum::<f32>();
        let mut away: Vec<usize> = (0..n).filter(|&i| !near[i] && total(&power[i]) > 1e-9).collect();
        if (away.len() as f64) * p::STEP < NOISE_MIN_SECONDS {
            let mut all: Vec<usize> = (0..n).filter(|&i| total(&power[i]) > 1e-9).collect();
            all.sort_by(|&x, &y| total(&power[x]).total_cmp(&total(&power[y])));
            all.truncate(((all.len() as f64 * QUIETEST_SHARE).ceil() as usize).max(1).min(all.len()));
            away = all;
        }
        let mut noise = [1e-12f32; BANDS];
        if !away.is_empty() {
            for (k, v) in noise.iter_mut().enumerate() {
                let mut col: Vec<f32> = away.iter().map(|&i| power[i][k]).collect();
                col.sort_by(f32::total_cmp);
                *v = col[((col.len() - 1) as f64 * NOISE_PERCENTILE).round() as usize].max(1e-12);
            }
        }
        // Each band's rise over its noise (0 at or under it).
        let rise: Vec<[f32; BANDS]> = power
            .iter()
            .map(|b| std::array::from_fn(|k| (10. * (b[k] / noise[k]).log10()).clamp(0., 40.)))
            .collect();
        let over_db = rise.iter().map(|r| r.iter().sum::<f32>() / BANDS as f32).collect();
        let peak_db: Vec<f32> = rise
            .iter()
            .map(|r| {
                let mut r = *r;
                r.sort_by(|x, y| y.total_cmp(x));
                r[..TOP].iter().sum::<f32>() / TOP as f32
            })
            .collect();
        let voiced = (0..n)
            .map(|i| {
                let pitch = p::pitch(pcm, rate, (i as f64 + 0.5) * size as f64 / rate);
                if (PITCH_HZ.0..=PITCH_HZ.1).contains(&pitch.hz) { pitch.voiced } else { 0. }
            })
            .collect();
        // What the noise reaches in its strongest bands, step to step.
        let mut reach: Vec<f32> = away.iter().map(|&i| peak_db[i]).collect();
        reach.sort_by(f32::total_cmp);
        let unvoiced_db = (reach.get(((reach.len().max(1) - 1) as f64 * NOISE_REACH).round() as usize).copied().unwrap_or(0.)
            + UNVOICED_OVER_DB)
            .clamp(UNVOICED_MIN_DB, UNVOICED_MAX_DB);
        // The noise's level: the same percentile of those steps' RMS.
        let mut rms: Vec<f64> = away
            .iter()
            .map(|&i| {
                let chunk = &pcm[i * size..((i + 1) * size).min(pcm.len())];
                (chunk.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / chunk.len().max(1) as f64).sqrt()
            })
            .collect();
        rms.sort_by(f64::total_cmp);
        let noise_level = rms.get(((rms.len().max(1) - 1) as f64 * NOISE_PERCENTILE).round() as usize).copied().unwrap_or(0.);
        Self {
            step: size as f64 / rate,
            over_db,
            peak_db,
            unvoiced_db,
            voiced,
            noise_db: noise.iter().map(|v| (10. * v.log10() * 10.).round() / 10.).collect(),
            noise_level_db: (p::db(noise_level) * 10.).round() / 10.,
        }
    }
    pub fn len(&self) -> usize {
        self.over_db.len()
    }
    pub fn is_empty(&self) -> bool {
        self.over_db.is_empty()
    }
    /// The step holding time `t`, clamped.
    pub fn index(&self, t: f64) -> usize {
        ((t / self.step).floor().max(0.) as usize).min(self.len().saturating_sub(1))
    }
    /// Whether step `i` is voice: voiced over the noise, or well over it.
    pub fn at(&self, i: usize) -> bool {
        let (Some(over), Some(peak), Some(voiced)) = (self.over_db.get(i), self.peak_db.get(i), self.voiced.get(i)) else {
            return false;
        };
        (*voiced >= VOICED && *over >= VOICED_OVER_DB) || *peak >= self.unvoiced_db
    }
    /// The stretches that are not the noise, [start, end] seconds: voice,
    /// or sound over the noise's own range (`NOISE_RANGE_DB` over its level:
    /// a breath, a knock), by `levels` read on the same steps. Steps apart
    /// by a lone step are joined (a tick of noise inside a word).
    pub fn runs(&self, levels: &p::Levels) -> Vec<[f64; 2]> {
        let mut out: Vec<[f64; 2]> = vec![];
        let r = |v: f64| (v * 100.).round() / 100.;
        let loud = self.noise_level_db + NOISE_RANGE_DB;
        let heard = |i: usize| self.at(i) || levels.rms.get(i).is_some_and(|v| p::db(f64::from(*v)) > loud);
        for i in (0..self.len()).filter(|&i| heard(i)) {
            let (a, b) = (i as f64 * self.step, (i + 1) as f64 * self.step);
            match out.last_mut() {
                Some(last) if a - last[1] <= self.step + 1e-9 => last[1] = r(b),
                _ => out.push([r(a), r(b)]),
            }
        }
        out
    }
    /// The steps that are quiet for edges and cuts: `level_quiet` (the
    /// room's quiet), and the noise: steps that are neither voice nor over
    /// the noise's range (see [`Voice::runs`]).
    pub fn quiet(&self, levels: &p::Levels, level_quiet: &[bool]) -> Vec<bool> {
        let loud = self.noise_level_db + NOISE_RANGE_DB;
        level_quiet
            .iter()
            .enumerate()
            .map(|(i, q)| *q || !(self.at(i) || levels.rms.get(i).is_some_and(|v| p::db(f64::from(*v)) > loud)))
            .collect()
    }
    /// Whether the step holding time `t` is voice (true with no reading).
    pub fn at_time(&self, t: f64) -> bool {
        self.is_empty() || self.at(self.index(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const RATE: f64 = 16000.;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2. - 1.
        }
    }
    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }
    /// A vowel (harmonics of 140 Hz under three formants) at `level` RMS.
    fn vowel(seconds: f64, level: f32) -> Vec<f32> {
        let n = (seconds * RATE) as usize;
        let formant = |hz: f64| [(700., 90.), (1200., 110.), (2600., 160.)].iter().map(|(f, bw)| 1. / (1. + ((hz - f) / bw).powi(2))).sum::<f64>() + 0.02;
        let mut x: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / RATE;
                (1..25).map(|h| formant(140. * h as f64) * (std::f64::consts::TAU * 140. * h as f64 * t).sin()).sum::<f64>() as f32
            })
            .collect();
        let g = level / rms(&x);
        x.iter_mut().for_each(|v| *v *= g);
        x
    }
    /// An "s": noise above 4 kHz at `level` RMS.
    fn hiss(seconds: f64, level: f32, rng: &mut Rng) -> Vec<f32> {
        let n = (seconds * RATE) as usize;
        let w: Vec<f32> = (0..n + 2).map(|_| rng.next()).collect();
        // Second difference: a high-pass (rises 12 dB an octave).
        let mut x: Vec<f32> = (0..n).map(|i| w[i + 2] - 2. * w[i + 1] + w[i]).collect();
        let g = level / rms(&x);
        x.iter_mut().for_each(|v| *v *= g);
        x
    }
    /// A street: low-heavy noise (leaky-integrated white plus a little
    /// white) at `level` RMS, its loudness wandering as traffic does (−10 to +5 dB).
    fn street(seconds: f64, level: f32, rng: &mut Rng) -> Vec<f32> {
        let n = (seconds * RATE) as usize;
        let mut y = 0f32;
        let mut x: Vec<f32> = (0..n)
            .map(|i| {
                let w = rng.next();
                y = 0.98 * y + w;
                let wander = 1. + 0.7 * (std::f32::consts::TAU * 0.7 * i as f32 / RATE as f32).sin();
                (y * 0.15 + w * 0.1) * wander
            })
            .collect();
        let g = level / rms(&x);
        x.iter_mut().for_each(|v| *v *= g);
        x
    }
    fn word(text: &str, start: f64, end: f64) -> Word {
        Word { text: text.into(), start, end, confidence: None }
    }
    /// 6 s: "yes" sounds 1.0–1.6 s (vowel to 1.5, its "s" to 1.6), "no"
    /// 2.4–2.9 s, with street noise `snr` dB under the vowels. The timing
    /// given misses the "s" and starts "no" 50 ms late, as an aligner does.
    fn scene(snr: f32) -> (Vec<f32>, Vec<Word>) {
        let mut rng = Rng(7);
        let speech = 0.1;
        let mut pcm = street(6., speech * 10f32.powf(-snr / 20.), &mut rng);
        let mut put = |at: f64, x: Vec<f32>| {
            let a = (at * RATE) as usize;
            for (k, v) in x.into_iter().enumerate() {
                pcm[a + k] += v;
            }
        };
        put(1.0, vowel(0.5, speech));
        put(1.5, hiss(0.1, speech / 3., &mut rng));
        put(2.4, vowel(0.5, speech));
        (pcm, vec![word("yes", 1.0, 1.5), word("no", 2.45, 2.9)])
    }

    #[test]
    fn noise_is_read_from_the_recordings_own_quiet() {
        for snr in [30., 10.] {
            let (pcm, words) = scene(snr);
            let v = Voice::read(&pcm, RATE, &words);
            let noise = p::db(f64::from(0.1 * 10f32.powf(-snr / 20.)));
            assert!((v.noise_level_db - noise).abs() < 4., "{snr} dB: noise read {} vs {noise:.1}", v.noise_level_db);
            // The vowels are voice; the street between them is not.
            assert!(v.at_time(1.25) && v.at_time(2.65), "{snr} dB: vowels");
            let street = (95..115).filter(|&i| v.at(i)).count();
            assert!(street <= 1, "{snr} dB: {street} steps of the street read as voice");
        }
    }

    #[test]
    fn word_edges_reach_the_voice_and_stop_at_the_noise() {
        for snr in [30., 20., 10., 5.] {
            let (pcm, words) = scene(snr);
            let levels = p::Levels::from_pcm(&pcm, RATE);
            let voice = Voice::read(&pcm, RATE, &words);
            let mut by_voice = words.clone();
            p::edges_on_sound(&mut by_voice, &levels, Some(&voice), &|_| false);
            let (yes, no) = (&by_voice[0], &by_voice[1]);
            // Never into the street past the words (a step of slack).
            assert!(yes.end <= 1.62 + 1e-9, "{snr} dB: \"yes\" runs into the noise to {}", yes.end);
            assert!(no.start >= 2.38 - 1e-9, "{snr} dB: \"no\" starts in the noise at {}", no.start);
            // Its own sound is reached: "no"'s onset, and the "s" wherever it
            // stands out of the street.
            assert!(no.start <= 2.42 + 1e-9, "{snr} dB: \"no\" starts late at {}", no.start);
            if snr >= 10. {
                assert!(yes.end >= 1.58 - 1e-9, "{snr} dB: the \"s\" of \"yes\" is cut off at {}", yes.end);
            }
            // Level alone, where the street is within 20 dB of the words,
            // runs on into it: what this replaces.
            if snr <= 10. {
                let mut by_level = words.clone();
                p::edges_on_sound(&mut by_level, &levels, None, &|_| false);
                assert!(by_level[0].end >= 1.63 || by_level[1].start <= 2.37, "{snr} dB: level alone {:?}", by_level);
            }
        }
    }

    /// The first word-timing pass (`on_sound`) runs a word's end on through
    /// unbroken sound to the first quiet within 0.15 s: with the room's quiet
    /// alone, a street at speaking level that lulls 0.12 s after "yes" takes
    /// "yes" on to the lull; with the noise counted as quiet it stops at its
    /// own sound.
    #[test]
    fn word_times_stop_at_the_noise_in_the_first_pass() {
        let (mut pcm, words) = scene(5.);
        for v in &mut pcm[(1.72 * RATE) as usize..(1.84 * RATE) as usize] {
            *v *= 0.03;
        }
        let words = vec![word("yes", 1.0, 1.6), words[1].clone()];
        let levels = p::Levels::from_pcm(&pcm, RATE);
        let level_quiet = p::quiet_steps(&levels, &p::room(&levels));
        let voice = Voice::read(&pcm, RATE, &words);
        let quiet = voice.quiet(&levels, &level_quiet);
        let (by_level, _) = p::on_sound(&words, &levels, &level_quiet);
        let (by_voice, _) = p::on_sound(&words, &levels, &quiet);
        assert!(by_level[0].end >= 1.7, "level alone: {:?}", by_level[0]);
        assert!(by_voice[0].end <= 1.62 + 1e-9, "with the noise as quiet: {:?}", by_voice[0]);
        // The street between the words is quiet; the vowels are not.
        assert!((90..115).all(|i| quiet[i]) && !quiet[60] && !quiet[130], "{:?}", &quiet[80..120]);
    }

    #[test]
    fn quiet_room_edges_are_as_level_alone() {
        let (pcm, words) = scene(45.);
        let levels = p::Levels::from_pcm(&pcm, RATE);
        let voice = Voice::read(&pcm, RATE, &words);
        let (mut a, mut b) = (words.clone(), words.clone());
        p::edges_on_sound(&mut a, &levels, None, &|_| false);
        p::edges_on_sound(&mut b, &levels, Some(&voice), &|_| false);
        assert_eq!(a, b);
    }
}
