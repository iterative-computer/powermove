//! The parametric EQ: high pass (12, 24 or 48 dB/oct Butterworth), low
//! shelf, four bells, high shelf, low pass, output gain. Minimum phase, no
//! latency.

use super::Values;
use super::biquad::{Coefs, State, butterworth_qs};

/// Up to 4 + 1 + 4 + 1 + 4 sections.
const MAX_SECTIONS: usize = 14;

#[derive(Clone, Debug)]
pub struct Eq {
    coefs: Vec<Coefs>,
    /// `[channel][section]`.
    states: Vec<[State; MAX_SECTIONS]>,
    output: f64,
}

const BANDS: [[&str; 4]; 4] = [
    ["b1On", "b1Freq", "b1Gain", "b1Q"],
    ["b2On", "b2Freq", "b2Gain", "b2Q"],
    ["b3On", "b3Freq", "b3Gain", "b3Q"],
    ["b4On", "b4Freq", "b4Gain", "b4Q"],
];

/// The sections a setting makes, in processing order, into `out` (cleared;
/// no allocation once it holds [`MAX_SECTIONS`]); returns the output gain.
pub fn sections(v: &Values, rate: f64, out: &mut Vec<Coefs>) -> f64 {
    out.clear();
    let slope = |k: &str| match v.get(k).round() as i64 {
        1 => 2,
        2 => 4,
        _ => 1,
    };
    if v.flag("hpOn") {
        for &q in butterworth_qs(slope("hpSlope")) {
            out.push(Coefs::highpass(v.get("hpFreq"), q, rate));
        }
    }
    if v.flag("lsOn") && v.get("lsGain") != 0.0 {
        out.push(Coefs::low_shelf(v.get("lsFreq"), v.get("lsGain"), rate));
    }
    for [on, f, g, q] in BANDS {
        let gain = v.get(g);
        if v.flag(on) && gain != 0.0 {
            out.push(Coefs::peaking(v.get(f), v.get(q).max(0.05), gain, rate));
        }
    }
    if v.flag("hsOn") && v.get("hsGain") != 0.0 {
        out.push(Coefs::high_shelf(v.get("hsFreq"), v.get("hsGain"), rate));
    }
    if v.flag("lpOn") {
        for &q in butterworth_qs(slope("lpSlope")) {
            out.push(Coefs::lowpass(v.get("lpFreq"), q, rate));
        }
    }
    10f64.powf(v.get("output") / 20.0)
}

/// The response of a setting in dB at each of `freqs` (the inspector's curve).
pub fn response_db(v: &Values, rate: f64, freqs: &[f64]) -> Vec<f64> {
    let mut sections_ = Vec::with_capacity(MAX_SECTIONS);
    let output = sections(v, rate, &mut sections_);
    let sections = sections_;
    let out_db = 20.0 * output.log10();
    freqs
        .iter()
        .map(|&f| out_db + sections.iter().map(|c| c.magnitude_db(f, rate)).sum::<f64>())
        .collect()
}

impl Eq {
    pub fn new(channels: usize) -> Eq {
        Eq {
            coefs: Vec::with_capacity(MAX_SECTIONS),
            states: vec![[State::default(); MAX_SECTIONS]; channels],
            output: 1.0,
        }
    }

    pub fn configure(&mut self, v: &Values, rate: f64) {
        let before = self.coefs.len();
        self.output = sections(v, rate, &mut self.coefs);
        // A band switched on or off changes which state each section owns:
        // start the moved sections fresh.
        if self.coefs.len() != before {
            for s in &mut self.states {
                *s = [State::default(); MAX_SECTIONS];
            }
        }
    }

    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize) {
        for (c, ch) in buf.iter_mut().enumerate() {
            let Some(states) = self.states.get_mut(c) else {
                break;
            };
            for x in &mut ch[i0..i1] {
                let mut y = *x as f64;
                for (s, k) in states.iter_mut().zip(&self.coefs) {
                    y = s.run(k, y);
                }
                *x = (y * self.output) as f32;
            }
            for s in states.iter_mut() {
                s.settle();
            }
        }
    }
}
