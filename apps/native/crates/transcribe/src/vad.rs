//! A fast voice-activity check: whether 16 kHz mono audio holds speech, so a
//! background transcription can skip music, B-roll ambience and silence
//! without loading a model. Classic speech/music features on the speech band
//! (300–3400 Hz) envelope, per 1.6 s window:
//!
//! - depth: speech swings 10–30 dB between syllables and pauses; a music bed,
//!   ambience or a steady tone stays within a few dB;
//! - low-energy frames: in speech, most 20 ms frames are quieter than half the
//!   window's mean energy (pauses, consonants); in music, few are;
//! - syllable rate: speech's envelope moves at 2–8 Hz.
//!
//! It is biased towards speech: a clip is skipped only when no stretch of it
//! sounds like speech, because skipping a talking clip costs more than
//! transcribing a song.
use crate::runtime::SAMPLE_RATE;

/// What the check heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing above the noise floor.
    Silent,
    /// Sound, but none of it like speech (music, ambience, tones).
    NoSpeech,
    Speech,
}

const FRAME: usize = SAMPLE_RATE / 50; // 20 ms
const WINDOW_FRAMES: usize = 80; // 1.6 s
const HOP_FRAMES: usize = 40;
/// Below this (dBFS, speech band) a frame is silence.
const FLOOR_DB: f64 = -55.;
/// A window counts when its loudest frame is this far above the floor.
const ACTIVE_DB: f64 = -45.;

/// The features of one window (for tests and tuning).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Window {
    /// Standard deviation of the frames' level, dB.
    pub depth: f64,
    /// Share of frames under half the window's mean energy.
    pub low: f64,
    /// Share of the envelope's movement at 2–8 Hz.
    pub syllabic: f64,
    pub active: bool,
}
impl Window {
    pub fn speechlike(&self) -> bool {
        self.active && self.depth >= 3. && self.low >= 0.3 && self.syllabic >= 0.35
    }
}

/// A second-order section (RBJ cookbook), direct form I.
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}
impl Biquad {
    fn new(high: bool, hz: f64) -> Self {
        let w = 2. * std::f64::consts::PI * hz / SAMPLE_RATE as f64;
        let (s, c) = w.sin_cos();
        let alpha = s / (2. * std::f64::consts::FRAC_1_SQRT_2);
        let a0 = 1. + alpha;
        let b = if high {
            [(1. + c) / 2., -(1. + c), (1. + c) / 2.]
        } else {
            [(1. - c) / 2., 1. - c, (1. - c) / 2.]
        };
        Self {
            b: b.map(|v| v / a0),
            a: [-2. * c / a0, (1. - alpha) / a0],
            x: [0.; 2],
            y: [0.; 2],
        }
    }
    fn step(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// Each 20 ms frame's speech-band energy (mean square).
fn frame_energies(samples: &[f32]) -> Vec<f64> {
    let mut high = [Biquad::new(true, 300.), Biquad::new(true, 300.)];
    let mut low = [Biquad::new(false, 3400.), Biquad::new(false, 3400.)];
    samples
        .chunks_exact(FRAME)
        .map(|frame| {
            frame
                .iter()
                .map(|&v| {
                    let mut y = f64::from(v);
                    for f in high.iter_mut().chain(low.iter_mut()) {
                        y = f.step(y);
                    }
                    y * y
                })
                .sum::<f64>()
                / FRAME as f64
        })
        .collect()
}
fn db(energy: f64) -> f64 {
    10. * (energy + 1e-12).log10()
}

/// The features of the window of `energies` (one per frame).
fn window(energies: &[f64]) -> Window {
    let levels: Vec<f64> = energies.iter().map(|e| db(*e).max(FLOOR_DB)).collect();
    let loudest = levels.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let n = levels.len() as f64;
    let mean_level = levels.iter().sum::<f64>() / n;
    let depth = (levels.iter().map(|l| (l - mean_level).powi(2)).sum::<f64>() / n).sqrt();
    let mean_energy = energies.iter().sum::<f64>() / n;
    let low = energies.iter().filter(|e| **e < mean_energy / 2.).count() as f64 / n;
    // The envelope's spectrum (50 frames a second), DC removed: the share of
    // its power at 2–8 Hz among 0.6–25 Hz.
    let frame_rate = (SAMPLE_RATE / FRAME) as f64;
    let (mut band, mut total) = (0., 0.);
    for k in 1..levels.len() / 2 {
        let hz = k as f64 * frame_rate / n;
        if hz < 0.6 {
            continue;
        }
        let (mut re, mut im) = (0., 0.);
        for (i, l) in levels.iter().enumerate() {
            let phase = 2. * std::f64::consts::PI * (k * i) as f64 / n;
            re += (l - mean_level) * phase.cos();
            im -= (l - mean_level) * phase.sin();
        }
        let power = re * re + im * im;
        total += power;
        if (2. ..=8.).contains(&hz) {
            band += power;
        }
    }
    Window {
        depth,
        low,
        syllabic: if total > 0. { band / total } else { 0. },
        active: loudest >= ACTIVE_DB,
    }
}

/// The features of each 1.6 s window, 0.8 s apart.
pub fn windows(samples: &[f32]) -> Vec<Window> {
    let energies = frame_energies(samples);
    if energies.len() < WINDOW_FRAMES {
        return if energies.len() >= WINDOW_FRAMES / 2 {
            vec![window(&energies)]
        } else {
            vec![]
        };
    }
    (0..=energies.len() - WINDOW_FRAMES)
        .step_by(HOP_FRAMES)
        .map(|at| window(&energies[at..at + WINDOW_FRAMES]))
        .collect()
}

/// Whether `samples` (16 kHz mono) hold speech: enough of its sounding
/// windows sound like speech, or a long stretch of them does.
pub fn classify(samples: &[f32]) -> Verdict {
    let all = windows(samples);
    let active = all.iter().filter(|w| w.active).count();
    if active == 0 {
        return Verdict::Silent;
    }
    let speech = all.iter().filter(|w| w.speechlike()).count();
    if speech >= 8 || (speech >= 2 && speech * 100 >= active * 15) || (active <= 2 && speech >= 1) {
        Verdict::Speech
    } else {
        Verdict::NoSpeech
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;
    const RATE: f64 = SAMPLE_RATE as f64;

    fn noise(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / (1u64 << 53) as f64 * 2. - 1.
    }
    /// Speech-shaped sound: voiced syllables (a gliding pitch with its
    /// harmonics) about four a second, with pauses between words and
    /// breaths between phrases.
    fn talking(seconds: f64, seed: u64) -> Vec<f32> {
        let mut seed = seed | 1;
        let n = (seconds * RATE) as usize;
        let mut out = Vec::with_capacity(n);
        let (mut t_syllable, mut length, mut gap, mut pitch) = (0., 0.2, 0.05, 120.);
        let mut phase = 0.;
        for i in 0..n {
            let t = i as f64 / RATE;
            if t - t_syllable > length + gap {
                t_syllable = t;
                length = 0.12 + 0.15 * (noise(&mut seed) + 1.) / 2.;
                gap = if noise(&mut seed) > 0.6 { 0.35 } else { 0.04 };
                pitch = 100. + 60. * (noise(&mut seed) + 1.) / 2.;
            }
            let into = t - t_syllable;
            let envelope = if into < length {
                (PI * into / length).sin().powi(2)
            } else {
                0.
            };
            phase += 2. * PI * (pitch * (1. - 0.3 * into)) / RATE;
            let voiced: f64 = (1..12).map(|h| (h as f64 * phase).sin() / h as f64).sum();
            out.push((0.3 * envelope * voiced + 0.002 * noise(&mut seed)) as f32);
        }
        out
    }
    /// A loop of chords over a kick and hi-hats at 120 bpm.
    fn music(seconds: f64) -> Vec<f32> {
        let mut seed = 7;
        let n = (seconds * RATE) as usize;
        let chords = [
            [220., 277.2, 329.6],
            [196., 246.9, 293.7],
            [174.6, 220., 261.6],
        ];
        (0..n)
            .map(|i| {
                let t = i as f64 / RATE;
                let chord = chords[(t / 2.) as usize % chords.len()];
                let pad: f64 = chord.iter().map(|f| (2. * PI * f * t).sin()).sum::<f64>() / 6.;
                let beat = t % 0.5;
                let kick = (2. * PI * 60. * beat).sin() * (-beat * 18.).exp();
                let hat = noise(&mut seed) * (-(t % 0.25) * 60.).exp() * 0.2;
                (0.3 * (pad + 0.8 * kick + hat)) as f32
            })
            .collect()
    }
    fn ambience(seconds: f64) -> Vec<f32> {
        let mut seed = 3;
        let mut brown = 0.;
        (0..(seconds * RATE) as usize)
            .map(|i| {
                let t = i as f64 / RATE;
                brown = (brown + 0.02 * noise(&mut seed)) * 0.995;
                // Wind gusting slowly.
                ((brown + 0.03 * noise(&mut seed)) * (0.6 + 0.4 * (0.3 * t).sin())) as f32
            })
            .collect()
    }
    fn mix(a: &[f32], b: &[f32], gain: f32) -> Vec<f32> {
        a.iter().zip(b).map(|(x, y)| x + gain * y).collect()
    }

    #[test]
    fn silence_is_silent() {
        assert_eq!(classify(&vec![0.; 16_000 * 20]), Verdict::Silent);
        let mut seed = 5;
        let hiss: Vec<f32> = (0..16_000 * 20)
            .map(|_| (1e-4 * noise(&mut seed)) as f32)
            .collect();
        assert_eq!(classify(&hiss), Verdict::Silent);
        assert_eq!(classify(&[]), Verdict::Silent);
    }
    #[test]
    fn music_ambience_and_tones_hold_no_speech() {
        assert_eq!(classify(&music(30.)), Verdict::NoSpeech);
        assert_eq!(classify(&ambience(30.)), Verdict::NoSpeech);
        let tone: Vec<f32> = (0..16_000 * 10)
            .map(|i| (0.2 * (2. * PI * 440. * i as f64 / RATE).sin()) as f32)
            .collect();
        assert_eq!(classify(&tone), Verdict::NoSpeech);
    }
    #[test]
    fn talking_is_speech_alone_over_music_and_in_a_long_quiet_clip() {
        assert_eq!(classify(&talking(20., 11)), Verdict::Speech);
        let speech = talking(30., 12);
        assert_eq!(classify(&mix(&speech, &music(30.), 0.25)), Verdict::Speech);
        assert_eq!(
            classify(&mix(&speech, &ambience(30.), 0.5)),
            Verdict::Speech
        );
        // A few words in two minutes of room tone still count.
        let mut long = ambience(120.);
        for (at, s) in long[16_000 * 50..].iter_mut().zip(talking(8., 13)) {
            *at += s;
        }
        assert_eq!(classify(&long), Verdict::Speech);
        // A short clip of one phrase.
        assert_eq!(classify(&talking(2., 14)), Verdict::Speech);
    }
    /// Tuning aid: `PM_VAD_FILES=a.f32,b.f32` (16 kHz mono f32le, as
    /// `ffmpeg -ac 1 -ar 16000 -f f32le` writes) prints each file's verdict
    /// and window features.
    #[test]
    #[ignore = "manual VAD tuning probe; set PM_VAD_FILES"]
    fn print_files() {
        let raw = std::env::var("PM_VAD_FILES")
            .expect("set PM_VAD_FILES=a.f32,b.f32 (16 kHz mono f32le)");
        let mut checked = 0usize;
        for path in raw.split(',').filter(|p| !p.is_empty()) {
            let bytes = std::fs::read(path)
                .unwrap_or_else(|e| panic!("could not read {path}: {e}"));
            checked += 1;
            let samples: Vec<f32> = bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            let all = windows(&samples);
            let active = all.iter().filter(|w| w.active).count();
            let speech = all.iter().filter(|w| w.speechlike()).count();
            let mean = |f: fn(&Window) -> f64| {
                all.iter().filter(|w| w.active).map(f).sum::<f64>() / active.max(1) as f64
            };
            println!(
                "{path}: {:?} speech {speech}/{active} depth {:.1} low {:.2} syllabic {:.2}",
                classify(&samples),
                mean(|w| w.depth),
                mean(|w| w.low),
                mean(|w| w.syllabic)
            );
        }
        assert!(checked > 0, "PM_VAD_FILES contained no paths");
    }
}
