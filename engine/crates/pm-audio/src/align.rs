//! Where two recordings of the same sound line up: the offset between them
//! (a camera's scratch track against a separate recorder, two cameras of one
//! take), from the cross-correlation of their loudness contours. A contour
//! (log energy over a few milliseconds, its slow level taken out) is what two
//! microphones in one room share however differently they colour and hear the
//! room, so it lines up where the waveforms themselves may not.
//!
//! Coarse first, over every lag the search allows, at 10 ms; then each of a
//! few windows across the overlap to the millisecond around it, which gives
//! the offset (their median) and the drift (how it changes along the take).
use realfft::RealFftPlanner;

/// What [`align`] found. Times are seconds of each recording's own timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Alignment {
    /// A sound at `t` in `a` is at `t + offset` in `b`.
    pub offset: f64,
    /// 0–1: how alike the two contours are at the offset (normalised
    /// correlation) times how far that peak stands above the next best lag.
    pub confidence: f64,
    /// The normalised correlation at the offset (1: the same contour).
    pub correlation: f64,
    /// The next best lag over a second away, and its correlation.
    pub runner_up: Option<(f64, f64)>,
    /// How the offset changes along the take, in parts per million (a clock
    /// running fast in `b` reads positive), from the windows' offsets.
    pub drift_ppm: Option<f64>,
    /// Where the two overlap, in `a`'s seconds.
    pub overlap: (f64, f64),
    /// Each fine window: its middle (in `a`'s seconds), its offset and its
    /// correlation.
    pub windows: Vec<(f64, f64, f64)>,
}

/// A contour from an RMS envelope at `rate` per second: log energy with its
/// level over `slow` seconds taken out, so loudness steps and the room's
/// noise floor don't decide the match.
fn contour(rms: &[f32], rate: f64, slow: f64) -> Vec<f32> {
    let log: Vec<f64> = rms.iter().map(|v| (f64::from(*v).max(1e-5)).ln()).collect();
    let half = ((slow * rate) / 2.).round().max(1.) as usize;
    let mut prefix = vec![0f64; log.len() + 1];
    for (i, v) in log.iter().enumerate() {
        prefix[i + 1] = prefix[i] + v;
    }
    (0..log.len())
        .map(|i| {
            let (lo, hi) = (i.saturating_sub(half), (i + half + 1).min(log.len()));
            let mean = (prefix[hi] - prefix[lo]) / (hi - lo) as f64;
            // Quiet under the local level carries no timing: clipped at −1.
            ((log[i] - mean).max(-1.)) as f32
        })
        .collect()
}
/// Mean of every `n` values.
fn decimate(v: &[f32], n: usize) -> Vec<f32> {
    v.chunks(n).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect()
}

/// Normalised cross-correlation of `a` and `b` for every lag in
/// `[lo, hi]` (b index = a index + lag), over their overlap; lags whose
/// overlap is under `min_overlap` samples read as None.
fn ncc(a: &[f32], b: &[f32], lo: i64, hi: i64, min_overlap: usize) -> Vec<Option<f64>> {
    let n = (a.len() + b.len()).next_power_of_two().max(2);
    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let spectrum = |x: &[f32]| {
        let mut buf = vec![0f64; n];
        for (d, s) in buf.iter_mut().zip(x) {
            *d = f64::from(*s);
        }
        let mut out = fwd.make_output_vec();
        fwd.process(&mut buf, &mut out).expect("fft");
        out
    };
    let (fa, fb) = (spectrum(a), spectrum(b));
    let mut prod: Vec<_> = fa.iter().zip(&fb).map(|(x, y)| x.conj() * y).collect();
    let mut corr = vec![0f64; n];
    inv.process(&mut prod, &mut corr).expect("ifft");
    let scale = 1. / n as f64;
    // Energies over each overlap from prefix sums of squares.
    let squares = |x: &[f32]| {
        let mut p = vec![0f64; x.len() + 1];
        for (i, v) in x.iter().enumerate() {
            p[i + 1] = p[i] + f64::from(*v) * f64::from(*v);
        }
        p
    };
    let (pa, pb) = (squares(a), squares(b));
    (lo..=hi)
        .map(|lag| {
            // a[i] meets b[i + lag]: i from max(0, −lag) to min(len a, len b − lag).
            let i0 = (-lag).max(0) as usize;
            let i1 = (a.len() as i64).min(b.len() as i64 - lag);
            if i1 <= i0 as i64 || (i1 as usize - i0) < min_overlap {
                return None;
            }
            let i1 = i1 as usize;
            let (j0, j1) = ((i0 as i64 + lag) as usize, (i1 as i64 + lag) as usize);
            let ea = pa[i1] - pa[i0];
            let eb = pb[j1] - pb[j0];
            let k = lag.rem_euclid(n as i64) as usize;
            let c = corr[k] * scale;
            (ea > 1e-9 && eb > 1e-9).then(|| c / (ea * eb).sqrt())
        })
        .collect()
}

/// The lag of the highest value and its parabola-refined position.
fn peak(values: &[Option<f64>]) -> Option<(usize, f64, f64)> {
    let (i, v) = values
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.map(|v| (i, v)))
        .max_by(|x, y| x.1.total_cmp(&y.1))?;
    let at = |j: usize| values.get(j).copied().flatten();
    let refined = match (i.checked_sub(1).and_then(at), at(i + 1)) {
        (Some(l), Some(r)) => {
            let d = l - 2. * v + r;
            if d.abs() > 1e-12 { i as f64 + (0.5 * (l - r) / d).clamp(-0.5, 0.5) } else { i as f64 }
        }
        _ => i as f64,
    };
    Some((i, refined, v))
}

/// Aligns `b` to `a` from their RMS envelopes at `rate` per second (1000
/// gives millisecond offsets). `search`: the largest |offset| tried (None:
/// every lag with enough overlap). None when they share too little sound.
pub fn align(a: &[f32], b: &[f32], rate: f64, search: Option<f64>) -> Option<Alignment> {
    const COARSE: f64 = 100.;
    let step = (rate / COARSE).round().max(1.) as usize;
    let ca = decimate(&contour(a, rate, 1.), step);
    let cb = decimate(&contour(b, rate, 1.), step);
    let min_len = ca.len().min(cb.len());
    // At least 3 s (or 60% of the shorter, if shorter) must overlap.
    let min_overlap = ((3. * COARSE) as usize).min((min_len as f64 * 0.6) as usize).max(20);
    if min_len < 20 {
        return None;
    }
    let reach = search.map_or(i64::MAX, |s| (s * COARSE).ceil() as i64);
    let lo = (-(ca.len() as i64) + 1).max(-reach);
    let hi = (cb.len() as i64 - 1).min(reach);
    let coarse = ncc(&ca, &cb, lo, hi, min_overlap);
    let (best, refined, value) = peak(&coarse)?;
    let lag0 = lo as f64 + refined;
    // The next best lag over a second away: how much the peak stands out.
    let runner = coarse
        .iter()
        .enumerate()
        .filter(|(i, _)| (*i as f64 - best as f64).abs() > COARSE)
        .filter_map(|(i, v)| v.map(|v| (i, v)))
        .max_by(|x, y| x.1.total_cmp(&y.1));
    let runner_up = runner.map(|(i, v)| ((lo + i as i64) as f64 / COARSE, v));
    // Fine: windows across the overlap, each to the sample of `rate`.
    let fa = contour(a, rate, 1.);
    let fb = contour(b, rate, 1.);
    let lag = (lag0 * step as f64).round() as i64;
    let a0 = (-lag).max(0) as usize;
    let a1 = (fa.len() as i64).min(fb.len() as i64 - lag).max(a0 as i64) as usize;
    let span = a1 - a0;
    let window = ((8. * rate) as usize).min(span);
    let count = (span / window.max(1)).clamp(1, 8);
    let slack = (0.05 * rate) as i64 + step as i64;
    let mut windows = vec![];
    for k in 0..count {
        let start = a0 + if count == 1 { 0 } else { k * (span - window) / (count - 1) };
        let wa = &fa[start..start + window];
        // b's stretch around where this window should land.
        let b_from = start as i64 + lag - slack;
        let b0 = b_from.max(0) as usize;
        let b1 = ((start + window) as i64 + lag + slack).min(fb.len() as i64).max(b0 as i64) as usize;
        let wb = &fb[b0..b1];
        // Lags relative to this slice: b index (in wb) = a index (in wa) + l.
        let base = start as i64 + lag - b0 as i64;
        let (llo, lhi) = (base - slack, base + slack);
        let values = ncc(wa, wb, llo, lhi, (window as f64 * 0.8) as usize);
        if let Some((_, r, v)) = peak(&values) {
            if v >= 0.3 {
                let offset = (llo as f64 + r + b0 as f64 - start as f64) / rate;
                windows.push(((start as f64 + window as f64 / 2.) / rate, offset, v));
            }
        }
    }
    let offset = if windows.is_empty() {
        lag0 / COARSE
    } else {
        let mut o: Vec<f64> = windows.iter().map(|w| w.1).collect();
        o.sort_by(f64::total_cmp);
        o[o.len() / 2]
    };
    // Drift: the windows' offsets against their times (least squares).
    let drift_ppm = (windows.len() >= 3).then(|| {
        let n = windows.len() as f64;
        let (mt, mo) = (windows.iter().map(|w| w.0).sum::<f64>() / n, windows.iter().map(|w| w.1).sum::<f64>() / n);
        let (num, den) = windows.iter().fold((0., 0.), |(x, y), w| (x + (w.0 - mt) * (w.1 - mo), y + (w.0 - mt).powi(2)));
        if den > 1e-9 { num / den * 1e6 } else { 0. }
    });
    let distinct = runner_up.map_or(1., |(_, v)| ((value - v.max(0.)) / value.max(1e-9)).clamp(0., 1.));
    let fine_value = if windows.is_empty() { value } else { windows.iter().map(|w| w.2).sum::<f64>() / windows.len() as f64 };
    Some(Alignment {
        offset,
        confidence: (fine_value.clamp(0., 1.) * (0.5 + 0.5 * distinct)).clamp(0., 1.),
        correlation: value,
        runner_up,
        drift_ppm,
        overlap: (a0 as f64 / rate, a1 as f64 / rate),
        windows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A speech-like envelope at 1 kHz: syllables of varying loudness and
    /// pauses, from a fixed seed.
    fn talk(seconds: f64, seed: u64) -> Vec<f32> {
        let mut s = seed;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % 10_000) as f64 / 10_000.
        };
        let n = (seconds * 1000.) as usize;
        let mut out = vec![0.002f32; n];
        let mut t = 0usize;
        while t < n {
            let len = 80 + (rnd() * 220.) as usize;
            let level = 0.02 + rnd() * 0.3;
            for i in t..(t + len).min(n) {
                let x = (i - t) as f64 / len as f64;
                out[i] = (level * (std::f64::consts::PI * x).sin()) as f32 + 0.002;
            }
            t += len + if rnd() < 0.2 { 300 + (rnd() * 700.) as usize } else { 20 + (rnd() * 60.) as usize };
        }
        out
    }
    fn noisy(v: &[f32], gain: f32, noise: f32, seed: u64) -> Vec<f32> {
        let mut s = seed;
        v.iter()
            .map(|x| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                let n = (s % 1000) as f32 / 1000. * noise;
                x * gain + n
            })
            .collect()
    }

    #[test]
    fn finds_a_known_offset_with_noise_and_partial_overlap() {
        let take = talk(60., 7);
        // b starts 3.217 s into the take and runs past a's end by nothing:
        // a sound at t in a is at t − 3.217 in b.
        let a = take[..50_000].to_vec();
        let b = noisy(&take[3_217..], 0.4, 0.01, 99);
        let found = align(&a, &b, 1000., None).unwrap();
        assert!((found.offset + 3.217).abs() < 0.002, "{found:?}");
        assert!(found.confidence > 0.6, "{found:?}");
        assert!(found.drift_ppm.unwrap().abs() < 50., "{found:?}");
        // And the other way round.
        let back = align(&b, &a, 1000., None).unwrap();
        assert!((back.offset - 3.217).abs() < 0.002, "{back:?}");
    }

    #[test]
    fn a_search_window_limits_the_lags_tried_and_unrelated_sound_reads_low() {
        let take = talk(40., 3);
        let b = noisy(&take[12_000..], 1., 0.005, 5);
        // The true offset (−12 s) is outside a 5 s search.
        let near = align(&take, &b, 1000., Some(5.));
        assert!(near.as_ref().is_none_or(|f| f.offset.abs() <= 5.01 && f.confidence < 0.5), "{near:?}");
        let found = align(&take, &b, 1000., Some(15.)).unwrap();
        assert!((found.offset + 12.).abs() < 0.002, "{found:?}");
        let other = talk(30., 11);
        let unrelated = align(&take, &other, 1000., None).unwrap();
        assert!(unrelated.confidence < 0.45, "{unrelated:?}");
    }

    #[test]
    fn drift_reads_from_a_recorder_running_fast() {
        // b runs 200 ppm fast: 1 s of a lasts 1.0002 s in b.
        let take = talk(120., 21);
        let b: Vec<f32> = (0..119_000)
            .map(|i| {
                let t = i as f64 / 1.0002;
                take[(t as usize).min(take.len() - 1)]
            })
            .collect();
        let found = align(&take, &b, 1000., None).unwrap();
        let drift = found.drift_ppm.unwrap();
        assert!((drift - 200.).abs() < 60., "{found:?}");
    }
}
