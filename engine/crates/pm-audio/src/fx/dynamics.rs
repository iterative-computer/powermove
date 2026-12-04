//! Dynamics: compressor (with a sidechain from another layer), gate and
//! expander, de-esser, de-plosive, and a lookahead peak limiter.
//!
//! The compressor and gate follow the log-domain, smooth decoupled design:
//! a static gain curve on each sample's linked peak, then attack and release
//! smoothing of the gain. The split-band repairs (de-esser, de-plosive) move
//! only one band: `low = x − high` reconstructs the input exactly when no
//! reduction is applied.

use super::Values;
use super::biquad::{Coefs, State};

/// One-pole coefficient for a time constant in milliseconds.
pub fn coef(ms: f64, rate: f64) -> f64 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (ms * 0.001 * rate)).exp()
    }
}

#[inline]
fn to_db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

#[inline]
fn from_db(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// The compressor's static curve: output level for an input level (dB).
pub fn compress_curve(x: f64, threshold: f64, ratio: f64, knee: f64) -> f64 {
    let over = x - threshold;
    if knee > 0.0 && 2.0 * over.abs() <= knee {
        x + (1.0 / ratio - 1.0) * (over + knee / 2.0).powi(2) / (2.0 * knee)
    } else if over > 0.0 {
        threshold + over / ratio
    } else {
        x
    }
}

#[derive(Clone, Debug)]
pub struct Compressor {
    threshold: f64,
    ratio: f64,
    knee: f64,
    attack: f64,
    release: f64,
    makeup: f64,
    side_hp: Option<Coefs>,
    side_state: Vec<State>,
    /// The detector: the linked peak, falling at the release rate.
    level: f64,
    /// Smoothed gain reduction (dB, ≤ 0).
    env: f64,
    primed: bool,
    pub reduction: f32,
}

impl Compressor {
    pub fn new(channels: usize) -> Compressor {
        Compressor {
            threshold: -18.0,
            ratio: 3.0,
            knee: 6.0,
            attack: 0.0,
            release: 0.0,
            makeup: 1.0,
            side_hp: None,
            side_state: vec![State::default(); channels.max(2)],
            level: 0.0,
            env: 0.0,
            primed: false,
            reduction: 0.0,
        }
    }

    pub fn configure(&mut self, v: &Values, rate: f64) {
        self.threshold = v.get("threshold");
        self.ratio = v.get("ratio").max(1.0);
        self.knee = v.get("knee").max(0.0);
        self.attack = coef(v.get("attack"), rate);
        self.release = coef(v.get("release"), rate);
        self.makeup = from_db(v.get("makeup"));
        let hp = v.get("sidechainHp");
        self.side_hp = (hp > 20.5).then(|| Coefs::highpass(hp, std::f64::consts::FRAC_1_SQRT_2, rate));
    }

    /// `key`: the detector's input (a sidechain, else the signal itself).
    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize, key: Option<&[Vec<f32>]>) {
        let mut most = 0.0f64;
        for i in i0..i1 {
            let src = key.unwrap_or(buf);
            let mut peak = 0.0f64;
            for (c, ch) in src.iter().enumerate() {
                let mut x = ch.get(i).copied().unwrap_or(0.0) as f64;
                if let (Some(k), Some(s)) = (&self.side_hp, self.side_state.get_mut(c)) {
                    x = s.run(k, x);
                }
                peak = peak.max(x.abs());
            }
            self.level = if peak > self.level { peak } else { self.level * self.release + peak * (1.0 - self.release) };
            let level = to_db(self.level);
            let target = compress_curve(level, self.threshold, self.ratio, self.knee) - level;
            if !self.primed {
                // A fresh start takes the first sample's reduction as it is,
                // so a render that starts mid-phrase does not overshoot.
                self.env = target;
                self.primed = true;
            }
            let a = if target < self.env { self.attack } else { self.release };
            self.env = a * self.env + (1.0 - a) * target;
            most = most.min(self.env);
            let g = (from_db(self.env) * self.makeup) as f32;
            for ch in buf.iter_mut() {
                ch[i] *= g;
            }
        }
        for s in &mut self.side_state {
            s.settle();
        }
        self.reduction = most as f32;
    }
}

/// A downward expander; a gate is one with a high ratio. `range` limits how
/// far it attenuates.
#[derive(Clone, Debug)]
pub struct Gate {
    threshold: f64,
    range: f64,
    ratio: f64,
    attack: f64,
    release: f64,
    hold: usize,
    detect: f64,
    env: f64,
    held: usize,
    /// Smoothed gain (dB, ≤ 0).
    gain: f64,
    primed: bool,
    pub reduction: f32,
}

impl Gate {
    pub fn new() -> Gate {
        Gate {
            threshold: -50.0,
            range: 40.0,
            ratio: 20.0,
            attack: 0.0,
            release: 0.0,
            hold: 0,
            detect: 0.0,
            env: 0.0,
            held: 0,
            gain: 0.0,
            primed: false,
            reduction: 0.0,
        }
    }

    pub fn configure(&mut self, v: &Values, rate: f64) {
        self.threshold = v.get("threshold");
        self.range = v.get("range").max(0.0);
        self.ratio = v.get("ratio").max(1.0);
        self.attack = coef(v.get("attack"), rate);
        self.release = coef(v.get("release"), rate);
        self.hold = (v.get("hold").max(0.0) * 0.001 * rate) as usize;
        // The level detector falls over 10 ms (a peak envelope).
        self.detect = coef(10.0, rate);
    }

    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize) {
        let mut most = 0.0f64;
        for i in i0..i1 {
            let peak = buf.iter().fold(0.0f64, |m, ch| m.max((ch[i] as f64).abs()));
            self.env = if peak > self.env { peak } else { self.env * self.detect };
            let level = to_db(self.env);
            let target = if level >= self.threshold {
                self.held = self.hold;
                0.0
            } else if self.held > 0 {
                self.held -= 1;
                0.0
            } else {
                ((level - self.threshold) * (self.ratio - 1.0)).max(-self.range)
            };
            if !self.primed {
                self.gain = target;
                self.primed = true;
            }
            // Opening is the attack; closing the release.
            let a = if target > self.gain { self.attack } else { self.release };
            self.gain = a * self.gain + (1.0 - a) * target;
            most = most.min(self.gain);
            let g = from_db(self.gain) as f32;
            for ch in buf.iter_mut() {
                ch[i] *= g;
            }
        }
        self.reduction = most as f32;
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

/// Which band a split-band repair moves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Band {
    /// De-esser: the band above the frequency, keyed on its own level.
    High,
    /// De-plosive: the band below, keyed on how far it rises over the rest.
    Low,
}

/// Samples between updates of the dynamic shelf.
const SHELF_STEP: usize = 16;

/// A dynamic shelf (de-esser, de-plosive): a detector on one band sets the
/// gain of a shelf over that band, so a reduction takes the band down whole
/// (a minimum-phase shelf, not a subtraction that leaks with phase).
#[derive(Clone, Debug)]
pub struct SplitBand {
    band: Band,
    rate: f64,
    freq: f64,
    detect: Coefs,
    detect_states: Vec<State>,
    shelf: Coefs,
    shelf_gain: f64,
    shelf_states: Vec<State>,
    threshold: f64,
    max_reduction: f64,
    attack: f64,
    release: f64,
    env: f64,
    rest_env: f64,
    gain: f64,
    step: usize,
    pub reduction: f32,
}

impl SplitBand {
    fn new(band: Band, channels: usize) -> SplitBand {
        SplitBand {
            band,
            rate: 48_000.0,
            freq: 1000.0,
            detect: Coefs::UNITY,
            detect_states: vec![State::default(); channels],
            shelf: Coefs::UNITY,
            shelf_gain: 0.0,
            shelf_states: vec![State::default(); channels],
            threshold: 0.0,
            max_reduction: 0.0,
            attack: 0.0,
            release: 0.0,
            env: 0.0,
            rest_env: 0.0,
            gain: 0.0,
            step: 0,
            reduction: 0.0,
        }
    }

    pub fn deesser(channels: usize) -> SplitBand {
        Self::new(Band::High, channels)
    }

    pub fn deplosive(channels: usize) -> SplitBand {
        Self::new(Band::Low, channels)
    }

    pub fn configure(&mut self, v: &Values, rate: f64) {
        self.rate = rate;
        self.freq = v.get("frequency");
        let q = std::f64::consts::FRAC_1_SQRT_2;
        self.max_reduction = v.get("reduction").max(0.0);
        match self.band {
            Band::High => {
                self.detect = Coefs::highpass(self.freq, q, rate);
                self.threshold = v.get("threshold");
                self.attack = coef(0.5, rate);
                self.release = coef(60.0, rate);
            }
            Band::Low => {
                self.detect = Coefs::lowpass(self.freq, q, rate);
                // How far (dB) the low band must rise over the rest before it
                // is taken down: 18 dB at no sensitivity, 2 dB at full.
                self.threshold = 18.0 - 0.16 * v.get("sensitivity").clamp(0.0, 100.0);
                self.attack = coef(0.3, rate);
                self.release = coef(40.0, rate);
            }
        }
        self.shelf_gain = f64::NAN;
    }

    fn update_shelf(&mut self) {
        if (self.gain - self.shelf_gain).abs() < 0.01 {
            return;
        }
        self.shelf_gain = self.gain;
        self.shelf = if self.gain > -0.01 {
            Coefs::UNITY
        } else {
            match self.band {
                // The shelf's midpoint sits half an octave under the band.
                Band::High => Coefs::high_shelf(self.freq * 0.7, self.gain, self.rate),
                Band::Low => Coefs::low_shelf(self.freq, self.gain, self.rate),
            }
        };
    }

    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize) {
        let mut most = 0.0f64;
        let channels = buf.len().min(self.detect_states.len());
        for i in i0..i1 {
            let (mut band_peak, mut rest_peak) = (0.0f64, 0.0f64);
            for c in 0..channels {
                let x = buf[c][i] as f64;
                let b = self.detect_states[c].run(&self.detect, x);
                band_peak = band_peak.max(b.abs());
                rest_peak = rest_peak.max((x - b).abs());
            }
            let a = if band_peak > self.env { self.attack } else { self.release };
            self.env = a * self.env + (1.0 - a) * band_peak;
            let target = match self.band {
                Band::High => {
                    let over = to_db(self.env) - self.threshold;
                    -(over * 0.75).clamp(0.0, self.max_reduction)
                }
                Band::Low => {
                    let a = if rest_peak > self.rest_env { self.attack } else { self.release };
                    self.rest_env = a * self.rest_env + (1.0 - a) * rest_peak;
                    let low = to_db(self.env);
                    // Below −50 dBFS nothing is a pop.
                    if low < -50.0 {
                        0.0
                    } else {
                        let over = low - to_db(self.rest_env) - self.threshold;
                        -over.clamp(0.0, self.max_reduction)
                    }
                }
            };
            let k = if target < self.gain { self.attack } else { self.release };
            self.gain = k * self.gain + (1.0 - k) * target;
            most = most.min(self.gain);
            if self.step == 0 {
                self.update_shelf();
            }
            self.step = (self.step + 1) % SHELF_STEP;
            for c in 0..channels {
                buf[c][i] = self.shelf_states[c].run(&self.shelf, buf[c][i] as f64) as f32;
            }
        }
        for s in self.detect_states.iter_mut().chain(&mut self.shelf_states) {
            s.settle();
        }
        self.reduction = most as f32;
    }
}

/// Lookahead of the limiter, seconds.
pub const LIMITER_LOOKAHEAD_S: f64 = 0.0015;

/// A lookahead peak limiter: the gain each sample needs, held as the
/// minimum over the lookahead window, released exponentially, and averaged
/// over the window, so it is already down at every peak (no overshoot) and
/// never steps. Its output is late by [`Limiter::latency`] samples.
#[derive(Clone, Debug)]
pub struct Limiter {
    look: usize,
    input: f64,
    ceiling: f64,
    release: f64,
    /// Delayed input, `[channel][look + 1]`.
    delay: Vec<Vec<f32>>,
    /// Required gains of the last `look + 1` samples.
    need: Vec<f64>,
    /// Released gains of the last `look + 1` samples and their sum.
    held: Vec<f64>,
    sum: f64,
    pos: usize,
    last: f64,
    pub reduction: f32,
}

impl Limiter {
    pub fn new(channels: usize, rate: f64) -> Limiter {
        let look = (LIMITER_LOOKAHEAD_S * rate).round().max(1.0) as usize;
        Limiter {
            look,
            input: 1.0,
            ceiling: 1.0,
            release: 0.0,
            delay: vec![vec![0.0; look + 1]; channels],
            need: vec![1.0; look + 1],
            held: vec![1.0; look + 1],
            sum: (look + 1) as f64,
            pos: 0,
            last: 1.0,
            reduction: 0.0,
        }
    }

    pub fn latency(&self) -> usize {
        self.look
    }

    pub fn configure(&mut self, v: &Values, rate: f64) {
        self.input = from_db(v.get("input"));
        self.ceiling = from_db(v.get("ceiling").min(0.0));
        self.release = coef(v.get("release"), rate);
    }

    /// `wet` 0 passes the input through the delay untouched (bypass keeps
    /// the chain's timing).
    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize, wet: &[f32]) {
        let n = self.look + 1;
        let mut most = 1.0f64;
        for i in i0..i1 {
            let w = wet[i - i0] as f64;
            let gain_in = 1.0 + (self.input - 1.0) * w;
            let mut peak = 0.0f64;
            for (c, ch) in buf.iter().enumerate() {
                if c < self.delay.len() {
                    peak = peak.max((ch[i] as f64 * gain_in).abs());
                }
            }
            let need = if peak > self.ceiling { self.ceiling / peak } else { 1.0 };
            self.need[self.pos] = need;
            let window = self.need.iter().fold(1.0f64, |m, &g| m.min(g));
            let released = self.last + (1.0 - self.last) * (1.0 - self.release);
            let g = window.min(released);
            self.last = g;
            self.sum += g - self.held[self.pos];
            self.held[self.pos] = g;
            let gain = (self.sum / n as f64).min(1.0);
            most = most.min(gain);
            let applied = 1.0 + (gain_in * gain - 1.0) * w;
            let out = (self.pos + 1) % n;
            for (c, ch) in buf.iter_mut().enumerate() {
                let Some(line) = self.delay.get_mut(c) else {
                    break;
                };
                line[self.pos] = ch[i];
                ch[i] = (line[out] as f64 * applied) as f32;
            }
            self.pos = out;
        }
        // The running sum drifts by rounding: recount it now and then.
        self.sum = self.held.iter().sum();
        self.reduction = to_db(most) as f32;
    }
}
