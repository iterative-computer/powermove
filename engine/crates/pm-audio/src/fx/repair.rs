//! Realtime repair: de-hum (cuts at the mains frequency and its harmonics)
//! and de-click (short impulses found in the prediction residual and
//! bridged by interpolation, 2 ms late).

use super::Values;
use super::biquad::{Coefs, State};

const MAX_HARMONICS: usize = 8;

#[derive(Clone, Debug)]
pub struct DeHum {
    coefs: Vec<Coefs>,
    states: Vec<[State; MAX_HARMONICS]>,
}

impl DeHum {
    pub fn new(channels: usize) -> DeHum {
        DeHum {
            coefs: Vec::with_capacity(MAX_HARMONICS),
            states: vec![[State::default(); MAX_HARMONICS]; channels],
        }
    }

    pub fn configure(&mut self, v: &Values, rate: f64) {
        let f0 = if v.get("frequency").round() as i64 == 0 { 50.0 } else { 60.0 };
        let harmonics = (v.get("harmonics").round() as usize).clamp(1, MAX_HARMONICS);
        let cut = -v.get("reduction").clamp(0.0, 60.0);
        let q = v.get("q").max(1.0);
        let before = self.coefs.len();
        self.coefs.clear();
        for k in 1..=harmonics {
            let f = f0 * k as f64;
            if f < rate * 0.45 {
                // Equal bandwidth in Hz at each harmonic, as hum's lines are.
                self.coefs.push(Coefs::peaking(f, q * k as f64, cut, rate));
            }
        }
        if self.coefs.len() != before {
            for s in &mut self.states {
                *s = [State::default(); MAX_HARMONICS];
            }
        }
    }

    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize) {
        for (ch, states) in buf.iter_mut().zip(&mut self.states) {
            for x in &mut ch[i0..i1] {
                let mut y = *x as f64;
                for (s, c) in states.iter_mut().zip(&self.coefs) {
                    y = s.run(c, y);
                }
                *x = y as f32;
            }
            for s in states.iter_mut() {
                s.settle();
            }
        }
    }
}

/// De-click's delay, seconds.
pub const DECLICK_LOOKAHEAD_S: f64 = 0.002;
/// Samples a detected click spans before and after its peak, seconds.
const BEFORE_S: f64 = 0.00015;
const AFTER_S: f64 = 0.0005;

#[derive(Clone, Debug)]
struct ClickChannel {
    /// The last `len` input samples.
    ring: Vec<f32>,
    /// Residual energy, smoothed (the background the clicks stand out of).
    background: f64,
    x1: f64,
    x2: f64,
    /// Ring positions (absolute sample counts) of marked spans `[a, b)`.
    spans: Vec<(u64, u64)>,
}

#[derive(Clone, Debug)]
pub struct DeClick {
    look: usize,
    before: u64,
    after: u64,
    len: usize,
    factor: f64,
    smooth: f64,
    /// Absolute count of samples seen.
    count: u64,
    channels: Vec<ClickChannel>,
    pub repaired: u32,
}

impl DeClick {
    pub fn new(channels: usize, rate: f64) -> DeClick {
        let before = (BEFORE_S * rate).round().max(1.0) as u64;
        let after = (AFTER_S * rate).round().max(2.0) as u64;
        // The delay outlasts a span, so its right neighbour has arrived when
        // the span leaves; the ring also keeps its left neighbour until then.
        let look = ((DECLICK_LOOKAHEAD_S * rate).round() as usize).max((before + after) as usize + 2);
        let len = look + (before + after) as usize + 6;
        DeClick {
            look,
            before,
            after,
            len,
            factor: 12.0,
            smooth: super::dynamics::coef(8.0, rate),
            count: 0,
            channels: (0..channels)
                .map(|_| ClickChannel {
                    ring: vec![0.0; len],
                    background: 0.0,
                    x1: 0.0,
                    x2: 0.0,
                    spans: Vec::with_capacity(32),
                })
                .collect(),
            repaired: 0,
        }
    }

    pub fn latency(&self) -> usize {
        self.look
    }

    pub fn configure(&mut self, v: &Values, _rate: f64) {
        // A click stands this many times over the residual's background:
        // 20× at no sensitivity, 4× at full.
        self.factor = 20.0 - 0.16 * v.get("sensitivity").clamp(0.0, 100.0);
    }

    /// `wet` 0 passes the input through the delay untouched.
    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize, wet: &[f32]) {
        let len = self.len as u64;
        let look = self.look as u64;
        for i in i0..i1 {
            let n = self.count;
            let w = wet[i - i0];
            for (ch, st) in buf.iter_mut().zip(&mut self.channels) {
                let x = ch[i] as f64;
                st.ring[(n % len) as usize] = ch[i];
                // Second-order prediction residual: what a smooth signal
                // would not have done.
                let e = x - (2.0 * st.x1 - st.x2);
                st.x2 = st.x1;
                st.x1 = x;
                let bg = st.background.sqrt();
                if bg > 1e-6 && e.abs() > self.factor * bg && w > 0.0 {
                    let a = n.saturating_sub(self.before);
                    let b = n + self.after;
                    let room = st.spans.len() < st.spans.capacity();
                    match st.spans.last_mut() {
                        Some(last) if a <= last.1 => last.1 = last.1.max(b),
                        _ if room => st.spans.push((a, b)),
                        _ => {}
                    }
                    // A click does not raise the background.
                } else {
                    st.background = st.background * self.smooth + (1.0 - self.smooth) * e * e;
                }
                // The sample leaving the delay.
                let o = n.wrapping_sub(look);
                let mut y = if n >= look { st.ring[(o % len) as usize] } else { 0.0 };
                if n >= look
                    && let Some(&(a, b)) = st.spans.iter().find(|&&(a, b)| o >= a && o < b)
                {
                    // Bridge the span with a cubic through its neighbours and
                    // their slopes (the delay holds the samples after the
                    // span once it has closed).
                    let at = |k: u64| st.ring[(k % len) as usize] as f64;
                    let (p0, p1) = (at(a.saturating_sub(1)), at(b));
                    let m0 = p0 - at(a.saturating_sub(2));
                    let m1 = at(b + 1) - p1;
                    let span = (b - a + 1) as f64;
                    let t = (o - a + 1) as f64 / span;
                    let (t2, t3) = (t * t, t * t * t);
                    let bridged = ((2.0 * t3 - 3.0 * t2 + 1.0) * p0
                        + (t3 - 2.0 * t2 + t) * m0 * span
                        + (-2.0 * t3 + 3.0 * t2) * p1
                        + (t3 - t2) * m1 * span) as f32;
                    y += (bridged - y) * w;
                }
                ch[i] = y;
                // Spans that have fully left the delay.
                while n >= look && st.spans.first().is_some_and(|&(_, b)| b <= o + 1) {
                    st.spans.remove(0);
                    self.repaired = self.repaired.saturating_add(1);
                }
            }
            self.count += 1;
        }
    }
}
