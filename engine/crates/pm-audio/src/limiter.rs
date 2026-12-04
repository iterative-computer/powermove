//! The master peak limiter: an opt-in last stage of the mix (`audioLimit`
//! on the open composition, a true-peak ceiling in dBFS), so a loudness
//! target is reachable for speech whose peaks would otherwise stop it.
//!
//! It limits the true peak, not the samples (w252: a −1 dBTP ceiling
//! measured −0.4 dBTP, because peaks between samples ran past a limiter that
//! only watched the samples). Each frame's peak is read 4× oversampled (the
//! same interpolation the loudness meter's true peak uses), channels linked.
//! The gain a frame needs to stay under a soft-knee curve that bends from
//! [`KNEE_DB`] below the ceiling towards it is reached ahead of the peak
//! ([`LOOKAHEAD_S`], an eased ramp rather than a step), and recovers over
//! [`RELEASE_S`]. What still reads over the ceiling after that (a peak right
//! at the end of a render) is taken down where it is.
//!
//! The limiter's state is its gain and the last few input samples, carried
//! from one render to the next when the next starts where the last ended
//! (playback, export, measurement). A render elsewhere starts from unity
//! gain, so it differs from a render through that sample only within a
//! release time after a limited peak; with the limiter off the mix stays a
//! pure function of the sample range.

/// Where the knee starts, below the ceiling.
pub const KNEE_DB: f64 = 4.0;
/// How long the gain takes to recover (time constant), in seconds.
pub const RELEASE_S: f64 = 0.08;
/// How far ahead of a peak the gain starts coming down, in seconds.
pub const LOOKAHEAD_S: f64 = 0.0015;
/// The true-peak ceiling held under the requested one (what 4×
/// oversampling can still miss between its own points).
pub const MARGIN_DB: f64 = 0.15;
/// The lowest and highest ceiling a composition may ask for.
pub const CEILING_RANGE: (f64, f64) = (-24.0, 0.0);

/// The interpolation taps between samples: phases 1–3 of a 4× oversampler
/// (16-tap windowed sinc, centred between taps 7 and 8).
fn phases() -> [[f32; 16]; 3] {
    let mut taps = [[0f32; 16]; 3];
    for (n, row) in taps.iter_mut().enumerate() {
        let f = (n + 1) as f64 / 4.0;
        let mut v = [0f64; 16];
        let mut sum = 0.0;
        for (k, slot) in v.iter_mut().enumerate() {
            let x = f - (k as f64 - 7.0);
            let sinc = (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x);
            let u = (x + 8.0) / 16.0;
            let w = if (0.0..=1.0).contains(&u) {
                let a = 2.0 * std::f64::consts::PI * u;
                0.35875 - 0.48829 * a.cos() + 0.14128 * (2.0 * a).cos() - 0.01168 * (3.0 * a).cos()
            } else {
                0.0
            };
            *slot = sinc * w;
            sum += *slot;
        }
        for (k, slot) in row.iter_mut().enumerate() {
            *slot = (v[k] / sum) as f32;
        }
    }
    taps
}

/// Input samples kept from the last render for the interpolation.
const HISTORY: usize = 8;

/// The limiter's state between renders.
#[derive(Clone, Debug, Default)]
pub struct Limiter {
    /// The gain at the end of the last committed render (unity when none).
    gain: Option<f32>,
    /// Where the last committed render ended.
    next: Option<i64>,
    /// Its last input samples per channel.
    history: Vec<[f32; HISTORY]>,
}

/// Each frame's linked peak, 4× oversampled: the largest of its samples and
/// the points between it and the next frame, over the channels. `before`
/// holds the samples ahead of the block (zeros at a fresh start); past the
/// block's end the signal is taken as held at its last sample.
fn true_peaks(out: &[Vec<f32>], frames: usize, before: &[[f32; HISTORY]], taps: &[[f32; 16]; 3]) -> Vec<f32> {
    let mut peaks = vec![0f32; frames];
    for (c, ch) in out.iter().enumerate() {
        let prior = before.get(c).copied().unwrap_or([0.; HISTORY]);
        let last = ch.get(frames.saturating_sub(1)).copied().unwrap_or(0.);
        let at = |i: isize| -> f32 {
            if i < 0 {
                prior[(HISTORY as isize + i).max(0) as usize]
            } else if (i as usize) < frames {
                ch[i as usize]
            } else {
                last
            }
        };
        for (i, peak) in peaks.iter_mut().enumerate() {
            let mut p = ch[i].abs();
            let i = i as isize;
            // The points between sample i and i + 1: taps 0..16 over i-7..=i+8.
            for row in taps {
                let mut acc = 0f32;
                for (k, t) in row.iter().enumerate() {
                    acc += at(i - 7 + k as isize) * t;
                }
                p = p.max(acc.abs());
            }
            *peak = peak.max(p);
        }
    }
    peaks
}

impl Limiter {
    /// Limits `out` (planar, `frames` long) starting at project sample
    /// `start` so its true peak stays under `ceiling_db`. The state moves on
    /// only when `commit` (a render retried after a starved source keeps its
    /// state).
    pub fn apply(
        &mut self,
        start: i64,
        frames: usize,
        out: &mut [Vec<f32>],
        ceiling_db: f64,
        sample_rate: u32,
        commit: bool,
    ) {
        let frames = frames.min(out.iter().map(Vec::len).min().unwrap_or(0));
        let contiguous = self.next == Some(start);
        let before: Vec<[f32; HISTORY]> = if contiguous && self.history.len() == out.len() {
            self.history.clone()
        } else {
            vec![[0.; HISTORY]; out.len()]
        };
        let ceiling = 10f64.powf((ceiling_db - MARGIN_DB) / 20.0) as f32;
        let knee = ceiling * 10f64.powf(-KNEE_DB / 20.0) as f32;
        let span = ceiling - knee;
        let rate = f64::from(sample_rate.max(1));
        let recover = (-1.0 / (RELEASE_S * rate)).exp() as f32;
        let ahead = ((LOOKAHEAD_S * rate).round() as usize).max(1);
        let taps = phases();
        let peaks = true_peaks(out, frames, &before, &taps);
        // The gain each frame needs on its own.
        let need: Vec<f32> = peaks
            .iter()
            .map(|&p| {
                if p <= knee {
                    1.0
                } else {
                    (knee + span * ((p - knee) / span).tanh()) / p
                }
            })
            .collect();
        // The least gain needed from here to `ahead` frames on, then eased
        // in over those frames: every frame of the ramp is at or under the
        // gain the peak it leads to needs.
        let mut lowest = vec![1f32; frames];
        {
            let mut q: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
            for j in (0..frames).rev() {
                while q.back().is_some_and(|&k| need[k] >= need[j]) {
                    q.pop_back();
                }
                q.push_back(j);
                while q.front().is_some_and(|&k| k > j + ahead) {
                    q.pop_front();
                }
                lowest[j] = need[*q.front().unwrap()];
            }
        }
        let mut g = if contiguous { self.gain.unwrap_or(1.0) } else { 1.0 };
        let mut window: std::collections::VecDeque<f32> = std::iter::repeat_n(g.min(lowest.first().copied().unwrap_or(1.)), ahead).collect();
        let mut sum: f32 = window.iter().sum();
        let mut gains = vec![1f32; frames];
        for i in 0..frames {
            sum += lowest[i] - window.pop_front().unwrap_or(1.);
            window.push_back(lowest[i]);
            let eased = (sum / ahead as f32).min(lowest[i]).min(need[i]);
            g = eased.min(1.0 - (1.0 - g) * recover);
            gains[i] = g;
        }
        for c in out.iter_mut() {
            for (v, k) in c.iter_mut().zip(&gains) {
                *v *= k;
            }
        }
        // What still reads over the ceiling (a peak at the block's edge) is
        // taken down where it is, with its neighbours.
        for _ in 0..2 {
            let after = true_peaks(out, frames, &before, &taps);
            let over: Vec<usize> = (0..frames).filter(|&i| after[i] > ceiling).collect();
            if over.is_empty() {
                break;
            }
            for &i in &over {
                let k = ceiling / after[i];
                for j in i.saturating_sub(8)..(i + 9).min(frames) {
                    let d = (j as isize - i as isize).unsigned_abs() as f32 / 9.0;
                    let f = k + (1.0 - k) * d;
                    for c in out.iter_mut() {
                        c[j] *= f;
                    }
                    gains[j] *= f;
                }
            }
            g = g.min(*gains.last().unwrap_or(&g));
        }
        if commit {
            // The input's last samples (the output undone by its gain).
            self.history = out
                .iter()
                .map(|c| {
                    let mut h = [0f32; HISTORY];
                    for (k, slot) in h.iter_mut().enumerate() {
                        let idx = frames as isize - HISTORY as isize + k as isize;
                        *slot = if idx >= 0 {
                            let idx = idx as usize;
                            if gains[idx] > 0. { c[idx] / gains[idx] } else { 0. }
                        } else {
                            before.first().map_or(0., |b| b[(HISTORY as isize + idx).max(0) as usize])
                        };
                    }
                    h
                })
                .collect();
            self.gain = Some(g);
            self.next = Some(start + frames as i64);
        }
    }
}

/// The ceiling a document value asks for: a finite number, clamped to
/// [`CEILING_RANGE`]; anything else leaves the limiter off.
pub fn ceiling_of(value: Option<f64>) -> Option<f64> {
    value
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(CEILING_RANGE.0, CEILING_RANGE.1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loudness::TruePeak;

    fn speechy(rate: u32, seconds: f64, level: f32) -> Vec<f32> {
        // Bursts of a few partials with sharp onsets, like syllables.
        let n = (f64::from(rate) * seconds) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / f64::from(rate);
                let env = ((t * 4.0).fract() < 0.6) as u8 as f64 * (1.0 - (t * 4.0).fract() / 0.6);
                let s = (t * 2.0 * std::f64::consts::PI * 180.0).sin()
                    + 0.6 * (t * 2.0 * std::f64::consts::PI * 540.0).sin()
                    + 0.3 * (t * 2.0 * std::f64::consts::PI * 1370.0).sin();
                (s * env) as f32 * level
            })
            .collect()
    }

    fn true_peak_db(out: &[Vec<f32>]) -> f64 {
        let mut tp = TruePeak::new(out.len());
        let planar: Vec<&[f32]> = out.iter().map(Vec::as_slice).collect();
        tp.push(&planar, out[0].len());
        20.0 * tp.finish().0.log10()
    }

    #[test]
    fn peaks_far_over_the_ceiling_stay_under_it_as_true_peak() {
        let rate = 48_000;
        // About +8 dBFS sample peaks: far over a −1 dBTP ceiling.
        let x = speechy(rate, 2.0, 1.4);
        let mut out = vec![x.clone(), x.iter().map(|v| v * 0.7).collect()];
        assert!(true_peak_db(&out) > 6.0);
        let mut limiter = Limiter::default();
        for (n, chunk) in (0..out[0].len()).step_by(512).enumerate() {
            let len = 512.min(out[0].len() - chunk);
            let mut block: Vec<Vec<f32>> = out.iter().map(|c| c[chunk..chunk + len].to_vec()).collect();
            limiter.apply(chunk as i64, len, &mut block, -1.0, rate, true);
            for (c, b) in out.iter_mut().zip(&block) {
                c[chunk..chunk + len].copy_from_slice(b);
            }
            let _ = n;
        }
        let tp = true_peak_db(&out);
        assert!(tp <= -1.0, "true peak {tp:.2} dBTP");
        assert!(tp > -3.0, "it limits, it does not duck: {tp:.2}");
    }

    /// w252: peaks between the samples (a tone near a quarter of the rate,
    /// sampled off its crests) read up to 3 dB over the samples: the
    /// ceiling holds for the true peak, rendered in blocks as playback and
    /// export render.
    #[test]
    fn peaks_between_samples_stay_under_the_ceiling() {
        let rate = 48_000;
        let n = rate as usize;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / f64::from(rate);
                let env = 0.5 + 0.5 * (t * 2.0 * std::f64::consts::PI * 3.0).sin().abs();
                ((2.0 * std::f64::consts::PI * 11_990.0 * t + std::f64::consts::FRAC_PI_4).sin() * 1.3 * env
                    + 0.3 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()) as f32
            })
            .collect();
        let mut out = vec![x.clone(), x.clone()];
        assert!(true_peak_db(&out) > 2.0, "{}", true_peak_db(&out));
        let mut limiter = Limiter::default();
        for chunk in (0..n).step_by(4096) {
            let len = 4096.min(n - chunk);
            let mut block: Vec<Vec<f32>> = out.iter().map(|c| c[chunk..chunk + len].to_vec()).collect();
            limiter.apply(chunk as i64, len, &mut block, -1.0, rate, true);
            for (c, b) in out.iter_mut().zip(&block) {
                c[chunk..chunk + len].copy_from_slice(b);
            }
        }
        let tp = true_peak_db(&out);
        assert!(tp <= -1.0, "true peak {tp:.2} dBTP over the −1 dBTP ceiling");
        assert!(tp > -2.5, "it limits, it does not duck: {tp:.2}");
    }

    #[test]
    fn quiet_audio_passes_untouched_and_a_retried_render_keeps_its_state() {
        let rate = 48_000;
        let x = speechy(rate, 0.5, 0.3);
        let mut out = vec![x.clone()];
        let mut limiter = Limiter::default();
        limiter.apply(0, x.len(), &mut out, -1.0, rate, true);
        assert_eq!(out[0], x, "under the knee nothing changes");

        let loud = speechy(rate, 0.5, 2.0);
        let mut a = vec![loud.clone()];
        let mut b = vec![loud.clone()];
        let mut l = Limiter::default();
        l.apply(0, loud.len(), &mut a, -1.0, rate, false);
        l.apply(0, loud.len(), &mut b, -1.0, rate, true);
        assert_eq!(a, b, "an uncommitted render leaves the state where it was");
    }

    #[test]
    fn a_contiguous_render_matches_one_render_and_a_seek_starts_fresh() {
        let rate = 48_000;
        let x = speechy(rate, 1.0, 1.5);
        let mut whole = vec![x.clone()];
        Limiter::default().apply(0, x.len(), &mut whole, -1.0, rate, true);
        let mut pieces = vec![x.clone()];
        let mut l = Limiter::default();
        let half = x.len() / 2;
        let mut a = vec![x[..half].to_vec()];
        let mut b = vec![x[half..].to_vec()];
        l.apply(0, half, &mut a, -1.0, rate, true);
        l.apply(half as i64, x.len() - half, &mut b, -1.0, rate, true);
        pieces[0] = [a[0].clone(), b[0].clone()].concat();
        // The first render is the whole one's start but for its last few
        // frames (its lookahead can't see past its own end); the second
        // comes back to the whole one within a few release times; both
        // stay under the ceiling.
        let edge = (LOOKAHEAD_S * f64::from(rate)).round() as usize + 24;
        for i in 0..half - edge {
            assert!((whole[0][i] - pieces[0][i]).abs() < 1e-6, "frame {i}: {} vs {}", whole[0][i], pieces[0][i]);
        }
        let settled = half + (6.0 * RELEASE_S * f64::from(rate)) as usize;
        for i in settled..x.len() {
            assert!((whole[0][i] - pieces[0][i]).abs() < 2e-3, "frame {i}: {} vs {}", whole[0][i], pieces[0][i]);
        }
        assert!(true_peak_db(&pieces) <= -1.0 && true_peak_db(&whole) <= -1.0);
        assert_eq!(ceiling_of(Some(-1.0)), Some(-1.0));
        assert_eq!(ceiling_of(Some(3.0)), Some(0.0));
        assert_eq!(ceiling_of(Some(f64::NAN)), None);
        assert_eq!(ceiling_of(None), None);
    }
}
