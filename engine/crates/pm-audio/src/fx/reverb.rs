//! A small room: eight damped feedback combs into four allpasses per side
//! (the classic Schroeder–Moorer network, tuned at 44.1 kHz and scaled to
//! the project rate), after a pre-delay and a low cut on the send.

use super::Values;
use super::biquad::{Coefs, State};

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;
const MAX_PREDELAY_S: f64 = 0.2;

#[derive(Clone, Debug)]
struct Comb {
    buf: Vec<f32>,
    pos: usize,
    store: f32,
}

impl Comb {
    #[inline]
    fn run(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let y = self.buf[self.pos];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.pos] = x + self.store * feedback;
        self.pos = (self.pos + 1) % self.buf.len();
        y
    }
}

#[derive(Clone, Debug)]
struct Allpass {
    buf: Vec<f32>,
    pos: usize,
}

impl Allpass {
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let b = self.buf[self.pos];
        let y = b - x;
        self.buf[self.pos] = x + b * 0.5;
        self.pos = (self.pos + 1) % self.buf.len();
        y
    }
}

#[derive(Clone, Debug)]
pub struct Reverb {
    sides: [(Vec<Comb>, Vec<Allpass>); 2],
    pre: Vec<f32>,
    pre_pos: usize,
    pre_len: usize,
    low_cut: Coefs,
    low_state: State,
    feedback: f32,
    damp: f32,
    width: f32,
}

impl Reverb {
    pub fn new(rate: f64) -> Reverb {
        let scale = rate / 44_100.0;
        let side = |spread: usize| {
            (
                COMBS
                    .iter()
                    .map(|&n| Comb {
                        buf: vec![0.0; (((n + spread) as f64 * scale) as usize).max(1)],
                        pos: 0,
                        store: 0.0,
                    })
                    .collect::<Vec<_>>(),
                ALLPASSES
                    .iter()
                    .map(|&n| Allpass {
                        buf: vec![0.0; (((n + spread) as f64 * scale) as usize).max(1)],
                        pos: 0,
                    })
                    .collect::<Vec<_>>(),
            )
        };
        Reverb {
            sides: [side(0), side(SPREAD)],
            pre: vec![0.0; (MAX_PREDELAY_S * rate) as usize + 1],
            pre_pos: 0,
            pre_len: 1,
            low_cut: Coefs::UNITY,
            low_state: State::default(),
            feedback: 0.84,
            damp: 0.2,
            width: 1.0,
        }
    }

    pub fn configure(&mut self, v: &Values, rate: f64) {
        let size = v.get("size").clamp(0.0, 100.0) / 100.0;
        self.feedback = (0.7 + 0.28 * size) as f32;
        self.damp = (0.4 * v.get("damping").clamp(0.0, 100.0) / 100.0) as f32;
        self.width = (v.get("width").clamp(0.0, 100.0) / 100.0) as f32;
        self.pre_len = ((v.get("predelay").clamp(0.0, 200.0) * 0.001 * rate) as usize + 1).min(self.pre.len());
        self.low_cut = Coefs::highpass(v.get("lowCut"), std::f64::consts::FRAC_1_SQRT_2, rate);
    }

    /// Replaces `buf` with the wet signal (the chain blends it with the dry
    /// by the effect's mix).
    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize) {
        let channels = buf.len();
        if channels == 0 {
            return;
        }
        let w1 = self.width / 2.0 + 0.5;
        let w2 = (1.0 - self.width) / 2.0;
        for i in i0..i1 {
            let sum: f32 = buf.iter().map(|c| c[i]).sum::<f32>() / channels as f32;
            let send = self.low_state.run(&self.low_cut, sum as f64) as f32;
            self.pre[self.pre_pos] = send;
            let read = (self.pre_pos + self.pre.len() + 1 - self.pre_len) % self.pre.len();
            let x = self.pre[read] * 0.03;
            self.pre_pos = (self.pre_pos + 1) % self.pre.len();
            let mut out = [0f32; 2];
            for (o, (combs, allpasses)) in out.iter_mut().zip(self.sides.iter_mut()) {
                let mut acc = 0.0;
                for c in combs.iter_mut() {
                    acc += c.run(x, self.feedback, self.damp);
                }
                for a in allpasses.iter_mut() {
                    acc = a.run(acc);
                }
                *o = acc;
            }
            let (l, r) = (out[0] * w1 + out[1] * w2, out[1] * w1 + out[0] * w2);
            for (c, ch) in buf.iter_mut().enumerate() {
                ch[i] = if channels == 1 {
                    (l + r) * 0.5
                } else if c % 2 == 0 {
                    l
                } else {
                    r
                };
            }
        }
        self.low_state.settle();
    }
}
