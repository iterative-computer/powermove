//! The master peak limiter: an opt-in last stage of the mix (`audioLimit`
//! on the open composition, a true-peak ceiling in dBFS), so a loudness
//! target is reachable for speech whose peaks would otherwise stop it.
//!
//! Gain follows the loudest channel of each frame (channels stay linked):
//! it drops at once to keep a frame under a soft-knee curve that bends from
//! [`KNEE_DB`] below the ceiling towards it, and recovers over
//! [`RELEASE_S`]. The ceiling it holds samples to sits [`MARGIN_DB`] under
//! the requested one, which keeps the 4× oversampled true peak there too.
//!
//! The limiter's only state is its gain, carried from one render to the
//! next when the next starts where the last ended (playback, export,
//! measurement). A render elsewhere starts from unity gain, so it differs
//! from a render through that sample only within a release time after a
//! limited peak; with the limiter off the mix stays a pure function of the
//! sample range.

/// Where the knee starts, below the ceiling.
pub const KNEE_DB: f64 = 4.0;
/// How long the gain takes to recover (time constant), in seconds.
pub const RELEASE_S: f64 = 0.08;
/// The sample ceiling under the requested true-peak one.
pub const MARGIN_DB: f64 = 0.6;
/// The lowest and highest ceiling a composition may ask for.
pub const CEILING_RANGE: (f64, f64) = (-24.0, 0.0);

/// The limiter's state between renders.
#[derive(Clone, Debug, Default)]
pub struct Limiter {
    /// The gain at the end of the last committed render (unity when none).
    gain: Option<f32>,
    /// Where the last committed render ended.
    next: Option<i64>,
}

impl Limiter {
    /// Limits `out` (planar, `frames` long) starting at project sample
    /// `start` to `ceiling_db`. The state moves on only when `commit`
    /// (a render retried after a starved source keeps its state).
    pub fn apply(
        &mut self,
        start: i64,
        frames: usize,
        out: &mut [Vec<f32>],
        ceiling_db: f64,
        sample_rate: u32,
        commit: bool,
    ) {
        let ceiling = 10f64.powf((ceiling_db - MARGIN_DB) / 20.0) as f32;
        let knee = ceiling * 10f64.powf(-KNEE_DB / 20.0) as f32;
        let span = ceiling - knee;
        let recover = (-1.0 / (RELEASE_S * f64::from(sample_rate.max(1)))).exp() as f32;
        let mut g = match self.next {
            Some(n) if n == start => self.gain.unwrap_or(1.0),
            _ => 1.0,
        };
        for i in 0..frames {
            let peak = out
                .iter()
                .filter_map(|c| c.get(i))
                .fold(0f32, |m, v| m.max(v.abs()));
            // Recover towards unity, then never above what this frame allows.
            g = 1.0 - (1.0 - g) * recover;
            let shaped = peak * g;
            if shaped > knee {
                let bent = knee + span * ((shaped - knee) / span).tanh();
                g *= bent / shaped;
            }
            if g < 1.0 {
                for c in out.iter_mut() {
                    if let Some(v) = c.get_mut(i) {
                        *v *= g;
                    }
                }
            }
        }
        if commit {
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
        assert_eq!(whole, pieces);
        assert_eq!(ceiling_of(Some(-1.0)), Some(-1.0));
        assert_eq!(ceiling_of(Some(3.0)), Some(0.0));
        assert_eq!(ceiling_of(Some(f64::NAN)), None);
        assert_eq!(ceiling_of(None), None);
    }
}
