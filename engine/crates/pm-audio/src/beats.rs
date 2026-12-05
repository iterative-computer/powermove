//! The pulse of music: its tempo, beats, bars and onsets, read from the
//! sound by general methods tuned to no track.
//!
//! * Onsets: spectral flux of the log-compressed spectrum (each bin's rise
//!   over the louder of its neighbours a few milliseconds before, so vibrato
//!   and slides don't read as hits), its local mean taken out.
//! * Tempo: the autocorrelation of that onset strength, weighted toward
//!   moderate tempi (a log-normal prior around 120 BPM, an octave wide).
//! * Beats: dynamic programming that rewards onset strength on a beat and
//!   penalises intervals far from the period (beats bend with the music).
//! * Downbeats: of each phase of 3 or 4 beats, the one where the bass hits
//!   and the harmony changes most.
//! * Every beat and onset time is refined to its attack (the steepest rise
//!   of a millisecond energy envelope near it), so cuts land on the hit.
use realfft::RealFftPlanner;

/// What [`beats`] found. Times are seconds from the first sample given.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Beats {
    /// Beats per minute, from the beats found (their mean interval).
    pub tempo: f64,
    /// 0–1: how strongly the sound repeats at that period and how clearly
    /// that period stands out (speech and ambience read low).
    pub tempo_confidence: f64,
    /// Other readings of the same pulse (half and double time) with their
    /// scores relative to the chosen one (1 = as likely).
    pub alternatives: Vec<(f64, f64)>,
    pub beats: Vec<f64>,
    /// Onset strength on each beat, 0–1.
    pub beat_strength: Vec<f64>,
    /// Beats per bar (3 or 4).
    pub meter: usize,
    pub downbeats: Vec<f64>,
    /// 0–1: how clearly one phase of the bar stands out.
    pub downbeat_confidence: f64,
    /// Onsets (hits, notes, accents) with their strength, 0–1.
    pub onsets: Vec<(f64, f64)>,
}

/// Tempi tried, in beats per minute.
pub const MIN_BPM: f64 = 50.;
pub const MAX_BPM: f64 = 220.;

struct Analysis {
    /// Onset strength per frame (local mean out, half-wave rectified,
    /// unit standard deviation).
    onset: Vec<f64>,
    /// The same for the bass (under 150 Hz).
    bass: Vec<f64>,
    /// Pitch-class energy per frame (12 values).
    chroma: Vec<[f64; 12]>,
    /// Frames per second; frame `i` is centred at `i / frame_rate`.
    frame_rate: f64,
    /// Seconds a frame spans.
    frame: f64,
}

fn analyse(samples: &[f32], rate: f64) -> Analysis {
    // ~46 ms frames every ~5.8 ms.
    let n = ((rate * 0.046) as usize).next_power_of_two().max(64);
    let hop = (n / 8).max(1);
    let frames = samples.len() / hop + 1;
    let window: Vec<f64> = (0..n)
        .map(|i| 0.5 - 0.5 * (2. * std::f64::consts::PI * i as f64 / n as f64).cos())
        .collect();
    let mut planner = RealFftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(n);
    let bins = n / 2 + 1;
    let hz = rate / n as f64;
    // Pitch class of each bin between 55 Hz and 2 kHz.
    let class: Vec<Option<usize>> = (0..bins)
        .map(|k| {
            let f = k as f64 * hz;
            (55. ..=2000.).contains(&f).then(|| {
                let midi = 69. + 12. * (f / 440.).log2();
                (midi.round() as i64).rem_euclid(12) as usize
            })
        })
        .collect();
    let mut buf = vec![0f64; n];
    let mut spec = fft.make_output_vec();
    let mut mags: Vec<Vec<f64>> = Vec::with_capacity(frames);
    let mut chroma = Vec::with_capacity(frames);
    for i in 0..frames {
        let centre = (i * hop) as i64;
        for (j, b) in buf.iter_mut().enumerate() {
            let at = centre - (n / 2) as i64 + j as i64;
            *b = if at >= 0 && (at as usize) < samples.len() {
                f64::from(samples[at as usize]) * window[j]
            } else {
                0.
            };
        }
        fft.process(&mut buf, &mut spec).expect("fft");
        let mut c = [0f64; 12];
        let m: Vec<f64> = spec
            .iter()
            .enumerate()
            .map(|(k, x)| {
                let a = x.norm();
                if let Some(p) = class[k] {
                    c[p] += a * a;
                }
                (1. + 100. * a).ln()
            })
            .collect();
        mags.push(m);
        chroma.push(c);
    }
    // Flux against the frame ~12 ms before, its bins max-filtered over ±1.
    let bass_bins = ((150. / hz).ceil() as usize).clamp(1, bins);
    let lag = ((0.012 * rate / hop as f64).round() as usize).max(1);
    let mut flux = vec![0f64; frames];
    let mut bass = vec![0f64; frames];
    for i in lag..frames {
        let (cur, prev) = (&mags[i], &mags[i - lag]);
        for k in 0..bins {
            let p = prev[k.saturating_sub(1)].max(prev[k]).max(prev[(k + 1).min(bins - 1)]);
            let rise = (cur[k] - p).max(0.);
            flux[i] += rise;
            if k < bass_bins {
                bass[i] += rise;
            }
        }
    }
    let frame_rate = rate / hop as f64;
    Analysis {
        onset: novelty(&flux, frame_rate),
        bass: novelty(&bass, frame_rate),
        chroma,
        frame_rate,
        frame: n as f64 / rate,
    }
}

/// A flux curve with its local mean (±0.25 s) taken out, rectified and
/// scaled to unit standard deviation.
fn novelty(flux: &[f64], frame_rate: f64) -> Vec<f64> {
    let half = (0.25 * frame_rate) as usize;
    let mut prefix = vec![0.; flux.len() + 1];
    for (i, v) in flux.iter().enumerate() {
        prefix[i + 1] = prefix[i] + v;
    }
    let out: Vec<f64> = (0..flux.len())
        .map(|i| {
            let (lo, hi) = (i.saturating_sub(half), (i + half + 1).min(flux.len()));
            (flux[i] - (prefix[hi] - prefix[lo]) / (hi - lo) as f64).max(0.)
        })
        .collect();
    let mean = out.iter().sum::<f64>() / out.len().max(1) as f64;
    let sd = (out.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / out.len().max(1) as f64).sqrt();
    if sd < 1e-12 {
        return vec![0.; out.len()];
    }
    out.into_iter().map(|v| v / sd).collect()
}

/// Autocorrelation of `x` (mean out) for lags 0..`max`, normalised by lag 0
/// and by each lag's overlap.
fn autocorrelation(x: &[f64], max: usize) -> Vec<f64> {
    let mean = x.iter().sum::<f64>() / x.len().max(1) as f64;
    let n = (2 * x.len()).next_power_of_two();
    let mut planner = RealFftPlanner::<f64>::new();
    let (fwd, inv) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let mut buf = vec![0.; n];
    for (b, v) in buf.iter_mut().zip(x) {
        *b = v - mean;
    }
    let mut spec = fwd.make_output_vec();
    fwd.process(&mut buf, &mut spec).expect("fft");
    for s in spec.iter_mut() {
        *s = realfft::num_complex::Complex::new(s.norm_sqr(), 0.);
    }
    let mut out = vec![0.; n];
    inv.process(&mut spec, &mut out).expect("ifft");
    let zero = out[0].max(1e-12);
    (0..=max.min(x.len() - 1))
        .map(|l| out[l] / zero * x.len() as f64 / (x.len() - l) as f64)
        .collect()
}

/// Lag (frames, refined between frames) with the best prior-weighted
/// autocorrelation, its score, and every lag's score.
fn tempo_lag(ac: &[f64], frame_rate: f64) -> Option<(f64, Vec<f64>)> {
    let lo = (60. * frame_rate / MAX_BPM).floor() as usize;
    let hi = ((60. * frame_rate / MIN_BPM).ceil() as usize).min(ac.len().saturating_sub(2));
    if hi <= lo + 2 {
        return None;
    }
    let prior = |lag: f64| {
        let bpm = 60. * frame_rate / lag;
        (-0.5 * (bpm / 120.).log2().powi(2)).exp()
    };
    let score: Vec<f64> = (0..ac.len())
        .map(|l| if l < lo || l > hi { f64::NEG_INFINITY } else { ac[l].max(0.) * prior(l as f64) })
        .collect();
    let best = (lo..=hi).max_by(|a, b| score[*a].total_cmp(&score[*b]))?;
    let (l, c, r) = (ac[best - 1], ac[best], ac[best + 1]);
    let d = l - 2. * c + r;
    let refined = if d.abs() > 1e-12 { best as f64 + (0.5 * (l - r) / d).clamp(-0.5, 0.5) } else { best as f64 };
    Some((refined, score))
}

/// Ellis's beat tracker: the beat sequence that best trades onset strength
/// on each beat against intervals near `period` frames.
fn track(onset: &[f64], period: f64) -> Vec<usize> {
    const TIGHTNESS: f64 = 100.;
    let n = onset.len();
    let mut score = vec![0f64; n];
    let mut back = vec![usize::MAX; n];
    let (near, far) = ((period / 2.).round() as usize, (2. * period).round() as usize);
    for t in 0..n {
        let mut best = (0., usize::MAX);
        for prev in t.saturating_sub(far)..t.saturating_sub(near.max(1)).max(t.saturating_sub(far)) {
            let gap = (t - prev) as f64;
            let s = score[prev] - TIGHTNESS * (gap / period).ln().powi(2);
            if best.1 == usize::MAX || s > best.0 {
                best = (s, prev);
            }
        }
        // A beat may start the sequence without a predecessor.
        if best.1 != usize::MAX && best.0 > 0. {
            score[t] = onset[t] + best.0;
            back[t] = best.1;
        } else {
            score[t] = onset[t];
        }
    }
    // The sequence ends at the best score within the last period.
    let tail = n.saturating_sub(period.ceil() as usize);
    let Some(mut t) = (tail..n).max_by(|a, b| score[*a].total_cmp(&score[*b])) else {
        return vec![];
    };
    let mut beats = vec![t];
    while back[t] != usize::MAX {
        t = back[t];
        beats.push(t);
    }
    beats.reverse();
    // Leading and trailing beats on silence or near-silence go.
    let smooth = |i: usize| {
        let (lo, hi) = (i.saturating_sub(2), (i + 3).min(n));
        onset[lo..hi].iter().copied().fold(0., f64::max)
    };
    let strengths: Vec<f64> = beats.iter().map(|b| smooth(*b)).collect();
    let mut sorted = strengths.clone();
    sorted.sort_by(f64::total_cmp);
    let floor = 0.25 * sorted.get(sorted.len() / 2).copied().unwrap_or(0.);
    let first = strengths.iter().position(|s| *s > floor).unwrap_or(beats.len());
    let last = strengths.iter().rposition(|s| *s > floor).map_or(0, |i| i + 1);
    if first >= last {
        return vec![];
    }
    beats[first..last].to_vec()
}

/// A log-energy envelope of the samples per (about) millisecond, each the
/// mean energy of the 4 around it (a single millisecond of noise or of a
/// low note swings by several dB with its phase), and its exact step in
/// seconds.
fn attack_envelope(samples: &[f32], rate: f64) -> (Vec<f64>, f64) {
    let per = (rate / 1000.).round().max(1.) as usize;
    let ms: Vec<f64> = samples
        .chunks(per)
        .map(|c| c.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / c.len() as f64)
        .collect();
    let envelope = (0..ms.len())
        .map(|i| {
            let (lo, hi) = (i.saturating_sub(2), (i + 2).min(ms.len()));
            (ms[lo..hi].iter().sum::<f64>() / (hi - lo) as f64 + 1e-10).log10()
        })
        .collect();
    (envelope, per as f64 / rate)
}

/// The attack of the onset a spectral frame centred at `time` heard: the
/// loudest millisecond from 20 ms before to 40 ms after (a frame hears an
/// attack up to half a frame early), and from there back, where the level
/// was last 8 dB under that peak. Without such an edge (a swell, a pad),
/// `time + bias`, the frame's usual lead.
fn attack((envelope, step): &(Vec<f64>, f64), time: f64, bias: f64) -> f64 {
    let at = (time / step).round() as i64;
    let (lo, hi) = ((at - 20).max(0), (at + 40).min(envelope.len() as i64 - 1));
    if hi <= lo {
        return time + bias;
    }
    let peak = (lo..=hi).max_by(|a, b| envelope[*a as usize].total_cmp(&envelope[*b as usize])).unwrap_or(at);
    let level = envelope[peak as usize];
    let stop = (peak - 40).max(0);
    let mut front = peak;
    while front > stop && envelope[(front - 1) as usize] >= level - 0.8 {
        front -= 1;
    }
    if front == stop {
        return time + bias;
    }
    front as f64 * step
}

/// Beats, bars and onsets of `samples` (one channel at `rate` per second;
/// about 11 kHz is plenty). `tempo_hint`: beats per minute to prefer
/// instead of 120 (the reading still follows the sound).
pub fn beats(samples: &[f32], rate: f64, tempo_hint: Option<f64>) -> Beats {
    if samples.len() < (rate * 2.) as usize {
        return Beats::default();
    }
    let a = analyse(samples, rate);
    let fr = a.frame_rate;
    let envelope = attack_envelope(samples, rate);
    let to_time = |i: usize| i as f64 / fr;
    // A frame's flux peaks about a quarter frame before the attack.
    let bias = a.frame / 4.;
    // Onsets: local peaks of onset strength, at least 50 ms apart.
    let mut sorted = a.onset.clone();
    sorted.sort_by(f64::total_cmp);
    let top = sorted[(sorted.len() as f64 * 0.995) as usize].max(1e-9);
    let reach = (0.03 * fr).ceil() as usize;
    let mut onsets: Vec<(f64, f64)> = vec![];
    for i in 1..a.onset.len().saturating_sub(1) {
        let v = a.onset[i];
        if v < 1.5 {
            continue;
        }
        let (lo, hi) = (i.saturating_sub(reach), (i + reach + 1).min(a.onset.len()));
        if a.onset[lo..hi].iter().any(|w| *w > v) || a.onset[lo..i].contains(&v) {
            continue;
        }
        let t = attack(&envelope, to_time(i), bias);
        if onsets.last().is_some_and(|(p, _)| t - p < 0.05) {
            continue;
        }
        onsets.push((t, (v / top).min(1.)));
    }
    // Tempo.
    let max_lag = (60. * fr / MIN_BPM).ceil() as usize + 2;
    if a.onset.len() <= max_lag + 2 {
        return Beats { onsets, ..Default::default() };
    }
    let ac = autocorrelation(&a.onset, max_lag);
    let ac = match tempo_hint {
        // A hint moves the prior's centre: rescale lags so the hint reads 120.
        Some(bpm) if bpm > 0. => {
            let k = bpm / 120.;
            (0..ac.len())
                .map(|l| {
                    let x = l as f64 / k;
                    let (i, f) = (x.floor() as usize, x.fract());
                    if i + 1 < ac.len() { ac[i] * (1. - f) + ac[i + 1] * f } else { 0. }
                })
                .collect::<Vec<_>>()
        }
        _ => ac,
    };
    let scale = tempo_hint.filter(|b| *b > 0.).map_or(1., |b| 120. / b);
    let Some((lag, score)) = tempo_lag(&ac, fr) else {
        return Beats { onsets, ..Default::default() };
    };
    let lag = lag * scale;
    let raw = |l: f64| {
        let l = l / scale;
        let i = l.round() as usize;
        score.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.)
    };
    let best = raw(lag).max(1e-9);
    let alternatives: Vec<(f64, f64)> = [lag * 2., lag / 2., lag * 1.5, lag / 1.5]
        .into_iter()
        .filter(|l| {
            let bpm = 60. * fr / l;
            (MIN_BPM..=MAX_BPM).contains(&bpm)
        })
        .map(|l| ((60. * fr / l * 10.).round() / 10., ((raw(l) / best) * 100.).round() / 100.))
        .collect();
    // Confidence: the autocorrelation at the period (how repetitive) and how
    // far it stands above the lags around (how clear).
    let period_ac = ac.get((lag / scale).round() as usize).copied().unwrap_or(0.);
    let lo = (60. * fr / MAX_BPM) as usize;
    let hi = ((60. * fr / MIN_BPM) as usize).min(ac.len() - 1);
    let band: Vec<f64> = ac[lo..=hi].to_vec();
    let mean = band.iter().sum::<f64>() / band.len() as f64;
    let sd = (band.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / band.len() as f64).sqrt().max(1e-9);
    let z = (period_ac - mean) / sd;
    let tempo_confidence = ((period_ac / 0.35).clamp(0., 1.) * ((z - 1.) / 3.).clamp(0., 1.)).sqrt();
    // Beats.
    let frames = track(&a.onset, lag);
    let beats: Vec<f64> = frames.iter().map(|i| attack(&envelope, to_time(*i), bias)).collect();
    let beat_strength = frames
        .iter()
        .map(|i| {
            let (lo, hi) = (i.saturating_sub(2), (i + 3).min(a.onset.len()));
            ((a.onset[lo..hi].iter().copied().fold(0., f64::max) / top).min(1.) * 100.).round() / 100.
        })
        .collect();
    let tempo = if beats.len() >= 2 {
        60. * (beats.len() - 1) as f64 / (beats[beats.len() - 1] - beats[0])
    } else {
        60. * fr / lag
    };
    // Downbeats: per beat, the bass hit and the harmony's change from the
    // beat before; per phase of 3 and 4, their mean.
    let feature: Vec<f64> = frames
        .iter()
        .enumerate()
        .map(|(k, &i)| {
            let near = |x: &[f64]| {
                let (lo, hi) = (i.saturating_sub(3), (i + 4).min(x.len()));
                x[lo..hi].iter().copied().fold(0., f64::max)
            };
            let span = |from: usize, to: usize| {
                let mut c = [0f64; 12];
                for f in &a.chroma[from.min(a.chroma.len())..to.min(a.chroma.len())] {
                    for p in 0..12 {
                        c[p] += f[p];
                    }
                }
                let norm = c.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-12);
                c.map(|v| v / norm)
            };
            let change = if k == 0 || k + 1 >= frames.len() {
                0.
            } else {
                let before = span(frames[k - 1], i);
                let after = span(i, frames[k + 1]);
                1. - before.iter().zip(&after).map(|(x, y)| x * y).sum::<f64>()
            };
            near(&a.bass) + 0.5 * near(&a.onset) + 8. * change
        })
        .collect();
    let phase_means = |m: usize| -> Vec<f64> {
        (0..m)
            .map(|p| {
                let v: Vec<f64> = feature.iter().skip(p).step_by(m).copied().collect();
                v.iter().sum::<f64>() / v.len().max(1) as f64
            })
            .collect()
    };
    let contrast = |means: &[f64]| {
        let best = means.iter().copied().fold(f64::MIN, f64::max);
        let rest = (means.iter().sum::<f64>() - best) / (means.len() - 1) as f64;
        (best - rest) / best.abs().max(1e-9)
    };
    let (m3, m4) = (phase_means(3), phase_means(4));
    let meter = if beats.len() >= 12 && contrast(&m3) > 1.3 * contrast(&m4) { 3 } else { 4 };
    let means = if meter == 3 { m3 } else { m4 };
    let phase = (0..meter).max_by(|x, y| means[*x].total_cmp(&means[*y])).unwrap_or(0);
    let downbeat_confidence = if beats.len() >= 2 * meter { contrast(&means).clamp(0., 1.) } else { 0. };
    let downbeats = beats.iter().skip(phase).step_by(meter).copied().collect();
    Beats {
        tempo,
        tempo_confidence,
        alternatives,
        beats,
        beat_strength,
        meter,
        downbeats,
        downbeat_confidence,
        onsets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const RATE: f64 = 11025.;

    fn rng(seed: u64) -> impl FnMut() -> f64 {
        let mut s = seed;
        move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % 1_000_000) as f64 / 1_000_000.
        }
    }
    /// A drum loop at `bpm`: kick on beats 1 and 3, snare (noise) on 2 and
    /// 4, closed hats on eighths, a chord that changes each bar, noise under
    /// it all; starting `lead` seconds in. Returns samples and beat times.
    fn groove(bpm: f64, seconds: f64, lead: f64, seed: u64) -> (Vec<f32>, Vec<f64>) {
        let mut r = rng(seed);
        let n = (seconds * RATE) as usize;
        let mut out: Vec<f64> = (0..n).map(|_| (r() - 0.5) * 0.01).collect();
        let beat = 60. / bpm;
        let mut times = vec![];
        let mut t = lead;
        let mut k = 0usize;
        let roots = [110., 146.8, 130.8, 98.];
        while t < seconds - 0.2 {
            times.push(t);
            let at = (t * RATE) as usize;
            let bar = k / 4;
            let pos = k % 4;
            // Chord for the bar, from its downbeat.
            if pos == 0 {
                let f = roots[bar % 4];
                for i in 0..((4. * beat * RATE) as usize).min(n - at) {
                    let x = i as f64 / RATE;
                    out[at + i] += 0.05 * ((2. * std::f64::consts::PI * f * x).sin()
                        + (2. * std::f64::consts::PI * f * 1.26 * x).sin()
                        + (2. * std::f64::consts::PI * f * 1.5 * x).sin());
                }
            }
            if pos % 2 == 0 {
                for i in 0..((0.15 * RATE) as usize).min(n - at) {
                    let x = i as f64 / RATE;
                    let f = 50. + 80. * (-x * 30.).exp();
                    out[at + i] += 0.8 * (-x * 18.).exp() * (2. * std::f64::consts::PI * f * x).sin();
                }
            } else {
                for i in 0..((0.12 * RATE) as usize).min(n - at) {
                    let x = i as f64 / RATE;
                    out[at + i] += 0.4 * (-x * 30.).exp() * (r() - 0.5);
                }
            }
            for h in [0., 0.5] {
                let at = ((t + h * beat) * RATE) as usize;
                for i in 0..((0.03 * RATE) as usize).min(n.saturating_sub(at)) {
                    let x = i as f64 / RATE;
                    out[at + i] += 0.1 * (-x * 150.).exp() * (r() - 0.5);
                }
            }
            t += beat;
            k += 1;
        }
        (out.into_iter().map(|v| v as f32).collect(), times)
    }

    fn near(found: &[f64], truth: &[f64], tol: f64) -> f64 {
        let hits = truth.iter().filter(|t| found.iter().any(|f| (f - *t).abs() <= tol)).count();
        hits as f64 / truth.len() as f64
    }

    #[test]
    fn reads_tempo_beats_and_downbeats_of_a_groove() {
        for (bpm, lead, seed) in [(96., 0.37, 1), (124., 1.1, 2), (140., 0.05, 3), (78., 0.6, 4)] {
            let (s, truth) = groove(bpm, 30., lead, seed);
            let b = beats(&s, RATE, None);
            assert!((b.tempo - bpm).abs() < 1.5, "{bpm}: {} {:?}", b.tempo, b.alternatives);
            assert!(b.tempo_confidence > 0.6, "{bpm}: {}", b.tempo_confidence);
            let missed: Vec<_> = truth.iter().filter(|t| !b.beats.iter().any(|f| (f - **t).abs() <= 0.012)).map(|t| (*t, b.beats.iter().copied().min_by(|x, y| (x - t).abs().total_cmp(&(y - t).abs())))).collect();
            assert!(near(&b.beats, &truth, 0.012) > 0.9, "{bpm}: {} found, missed {missed:?}", b.beats.len());
            assert_eq!(b.meter, 4);
            let bars: Vec<f64> = truth.iter().step_by(4).copied().collect();
            assert!(near(&b.downbeats, &bars, 0.012) > 0.8, "{bpm}: {:?} vs {:?}", &b.downbeats[..4], &bars[..4]);
            assert!(near(&b.onsets.iter().map(|o| o.0).collect::<Vec<_>>(), &truth, 0.012) > 0.9);
        }
    }

    #[test]
    fn noise_and_talk_like_sound_read_low_confidence() {
        let mut r = rng(9);
        let mut s = vec![0f32; (20. * RATE) as usize];
        // Syllable-like bursts at irregular times.
        let mut t = 0.;
        while t < 19.5 {
            let at = (t * RATE) as usize;
            let len = ((0.08 + r() * 0.25) * RATE) as usize;
            let f = 120. + r() * 100.;
            for i in 0..len.min(s.len() - at) {
                let x = i as f64 / RATE;
                let env = (std::f64::consts::PI * i as f64 / len as f64).sin();
                s[at + i] += (0.3 * env * (2. * std::f64::consts::PI * f * x).sin()) as f32;
            }
            t += 0.1 + r() * 0.5;
        }
        let b = beats(&s, RATE, None);
        assert!(b.tempo_confidence < 0.4, "{}", b.tempo_confidence);
    }
}
