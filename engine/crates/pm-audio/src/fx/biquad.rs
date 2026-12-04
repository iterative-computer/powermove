//! Second-order sections (the cookbook formulas), transposed direct form II
//! in f64, so low corners at high sample rates stay exact.

use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coefs {
    pub const UNITY: Coefs = Coefs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    fn norm(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Coefs {
        Coefs {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// The corner kept inside (0, Nyquist).
    fn w0(f: f64, rate: f64) -> f64 {
        2.0 * PI * f.clamp(1.0, rate * 0.49) / rate
    }

    pub fn lowpass(f: f64, q: f64, rate: f64) -> Coefs {
        let w = Self::w0(f, rate);
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        Self::norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    pub fn highpass(f: f64, q: f64, rate: f64) -> Coefs {
        let w = Self::w0(f, rate);
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        Self::norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    pub fn peaking(f: f64, q: f64, gain_db: f64, rate: f64) -> Coefs {
        let w = Self::w0(f, rate);
        let (s, c) = w.sin_cos();
        let a = 10f64.powf(gain_db / 40.0);
        let alpha = s / (2.0 * q);
        Self::norm(1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a)
    }

    /// Shelves with slope 1 (Q = 1/√2).
    pub fn low_shelf(f: f64, gain_db: f64, rate: f64) -> Coefs {
        let w = Self::w0(f, rate);
        let (s, c) = w.sin_cos();
        let a = 10f64.powf(gain_db / 40.0);
        let alpha = s / 2.0 * std::f64::consts::SQRT_2;
        let k = 2.0 * a.sqrt() * alpha;
        Self::norm(
            a * ((a + 1.0) - (a - 1.0) * c + k),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - k),
            (a + 1.0) + (a - 1.0) * c + k,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - k,
        )
    }

    pub fn high_shelf(f: f64, gain_db: f64, rate: f64) -> Coefs {
        let w = Self::w0(f, rate);
        let (s, c) = w.sin_cos();
        let a = 10f64.powf(gain_db / 40.0);
        let alpha = s / 2.0 * std::f64::consts::SQRT_2;
        let k = 2.0 * a.sqrt() * alpha;
        Self::norm(
            a * ((a + 1.0) + (a - 1.0) * c + k),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - k),
            (a + 1.0) - (a - 1.0) * c + k,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - k,
        )
    }

    /// |H(e^{jw})| in dB at `f`.
    pub fn magnitude_db(&self, f: f64, rate: f64) -> f64 {
        let w = 2.0 * PI * f / rate;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).max(1e-30).log10()
    }
}

/// Q of each section of a Butterworth filter of `sections` second-order
/// sections (orders 2, 4, 8).
pub fn butterworth_qs(sections: usize) -> &'static [f64] {
    match sections {
        1 => &[std::f64::consts::FRAC_1_SQRT_2],
        2 => &[0.541_196_100_146_197, 1.306_562_964_876_377],
        _ => &[0.509_795_579_104_159, 0.601_344_886_935_045, 0.899_976_223_136_416, 2.562_915_447_741_505],
    }
}

/// One section's state for one channel.
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    z1: f64,
    z2: f64,
}

impl State {
    #[inline]
    pub fn run(&mut self, c: &Coefs, x: f64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    /// Flushes denormals and a filter that has blown up (a NaN input).
    #[inline]
    pub fn settle(&mut self) {
        if !self.z1.is_finite() || !self.z2.is_finite() {
            *self = State::default();
        } else {
            if self.z1.abs() < 1e-25 {
                self.z1 = 0.0;
            }
            if self.z2.abs() < 1e-25 {
                self.z2 = 0.0;
            }
        }
    }
}
