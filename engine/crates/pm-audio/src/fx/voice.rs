//! Voice enhance: speech isolated from noise by an on-device recurrent
//! denoiser (RNNoise via `nnnoiseless`, BSD-3-Clause code and weights), then
//! the room's late reverberation taken down by spectral suppression, blended
//! with the dry signal by `amount`.
//!
//! The denoiser works on 10 ms frames of 48 kHz i16-scale samples; the
//! de-reverb on a 1024-point STFT with a 256 hop. Both run streaming with a
//! fixed delay ([`Voice::latency`]) so a chain stays sample-exact whatever
//! the render size, and the dry signal is delayed to match before blending.
//!
//! De-reverb follows the classic late-reverberation estimate: the late tail
//! in a band is the band's smoothed power some 50 ms earlier, decayed at the
//! rate a room of `RT60` would decay it; the suppression gain is floored and
//! smoothed so speech never pumps or turns metallic.
use super::Values;
use nnnoiseless::{DenoiseState, RnnModel};
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex32};
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

const FRAME: usize = DenoiseState::FRAME_SIZE;
/// The denoiser's own delay (its analysis window overlaps one frame).
const MODEL_DELAY: usize = FRAME;
const N: usize = 1024;
const HOP: usize = 256;
/// Assumed reverberation time of a typical untreated room (s).
const RT60: f32 = 0.5;
/// Delay between the direct sound and the late tail (s).
const LATE_S: f32 = 0.05;
/// Most a band is lowered by de-reverb (dB, at full strength).
const FLOOR_DB: f32 = -12.0;
const I16: f32 = 32768.0;
/// While the denoiser hears speech, this much of its change is held back:
/// speech keeps its detail (a recogniser hears every word) and the pauses
/// get the whole clean-up.
const SPEECH_KEEP: f32 = 0.5;
/// Smoothing of the speech presence (s).
const PRESENCE_S: f32 = 0.03;

fn model() -> &'static RnnModel {
    static MODEL: OnceLock<RnnModel> = OnceLock::new();
    MODEL.get_or_init(RnnModel::default)
}

#[derive(Clone)]
struct Fft {
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    window: Arc<[f32]>,
}

fn fft() -> Fft {
    static FFT: OnceLock<Fft> = OnceLock::new();
    FFT.get_or_init(|| {
        let mut planner = RealFftPlanner::<f32>::new();
        // sqrt-Hann analysis and synthesis: overlap-adds to a constant at 4x.
        let window: Vec<f32> = (0..N)
            .map(|i| (std::f32::consts::PI * i as f32 / N as f32).sin())
            .collect();
        Fft {
            fwd: planner.plan_fft_forward(N),
            inv: planner.plan_fft_inverse(N),
            window: window.into(),
        }
    })
    .clone()
}

/// One channel's streaming state.
#[derive(Clone)]
struct Lane {
    /// None only in tests: frames pass through, delayed as the model would.
    denoise: Option<Box<DenoiseState<'static>>>,
    /// Input waiting for a whole denoiser frame.
    frame_in: Vec<f32>,
    /// Denoised samples waiting to be read, with the speech presence of
    /// their frame.
    denoised: VecDeque<(f32, f32)>,
    /// Smoothed speech presence, and its delay through the STFT.
    presence: f32,
    presence_q: VecDeque<f32>,
    /// The last N denoised samples (STFT input), a ring at `pos`.
    hist: Vec<f32>,
    pos: usize,
    since_hop: usize,
    /// Overlap-add accumulator; its first HOP samples are ready each hop.
    ola: Vec<f32>,
    out: VecDeque<f32>,
    /// Smoothed power per bin, and a ring of it for the late estimate
    /// (`past[filled % len]` is the oldest once full).
    power: Vec<f32>,
    past: Vec<Vec<f32>>,
    filled: usize,
    gain: Vec<f32>,
    /// The dry signal, delayed by the whole latency.
    dry: VecDeque<f32>,
}

impl Lane {
    fn new(latency: usize, late_hops: usize, model: bool) -> Lane {
        let bins = N / 2 + 1;
        let mut denoised = VecDeque::with_capacity(4 * FRAME);
        denoised.extend(std::iter::repeat_n((0.0, 0.0), if model { FRAME } else { FRAME + MODEL_DELAY }));
        let mut presence_q = VecDeque::with_capacity(N + 1);
        presence_q.extend(std::iter::repeat_n(0.0, N));
        let mut out = VecDeque::with_capacity(2 * HOP);
        out.extend(std::iter::repeat_n(0.0, HOP));
        Lane {
            denoise: model.then(|| DenoiseState::with_model(self::model())),
            frame_in: Vec::with_capacity(FRAME),
            // One frame of silence keeps a sample ready while the next
            // frame fills.
            denoised,
            presence: 0.0,
            presence_q,
            hist: vec![0.0; N],
            pos: 0,
            since_hop: 0,
            ola: vec![0.0; N],
            out,
            power: vec![0.0; bins],
            past: vec![vec![0.0; bins]; late_hops],
            filled: 0,
            gain: vec![1.0; bins],
            dry: std::iter::repeat_n(0.0, latency).collect(),
        }
    }
}

#[derive(Clone)]
pub struct Voice {
    lanes: Vec<Lane>,
    fft: Fft,
    rate: f64,
    late_hops: usize,
    /// De-reverb strength 0–1.
    dereverb: f32,
    scratch: Vec<f32>,
    spectrum: Vec<Complex32>,
    denoised_frame: Vec<f32>,
}

impl std::fmt::Debug for Voice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Voice")
            .field("channels", &self.lanes.len())
            .field("dereverb", &self.dereverb)
            .finish()
    }
}

impl Voice {
    pub fn new(channels: usize, rate: f64) -> Voice {
        Self::build(channels, rate, true)
    }

    /// The streaming plumbing without the model (tests: alignment).
    #[cfg(test)]
    pub(crate) fn without_model(channels: usize, rate: f64) -> Voice {
        Self::build(channels, rate, false)
    }

    fn build(channels: usize, rate: f64, model: bool) -> Voice {
        let latency = Self::latency_at();
        let fft = fft();
        let late_hops = ((LATE_S as f64 * rate / HOP as f64).round() as usize).max(1);
        Voice {
            lanes: (0..channels).map(|_| Lane::new(latency, late_hops, model)).collect(),
            spectrum: fft.fwd.make_output_vec(),
            fft,
            rate,
            late_hops,
            dereverb: 0.5,
            scratch: vec![0.0; N],
            denoised_frame: vec![0.0; FRAME],
        }
    }

    fn latency_at() -> usize {
        // Frame buffering, the denoiser's window, then the STFT: a hop's
        // samples leave once the window that ends on them has passed (N).
        FRAME + MODEL_DELAY + N
    }

    /// Samples the output trails the input.
    pub fn latency(&self) -> usize {
        Self::latency_at()
    }

    pub fn latency_for() -> usize {
        Self::latency_at()
    }

    pub fn configure(&mut self, v: &Values) {
        self.dereverb = (v.get("dereverb") / 100.0).clamp(0.0, 1.0) as f32;
    }

    /// Enhances `buf[..][i0..i1]` in place, blended with the delayed dry
    /// signal by `wet` (one value per sample).
    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize, wet: &[f32]) {
        let hops_per_s = self.rate as f32 / HOP as f32;
        let late_hops = self.late_hops;
        // Power decay over the late delay for a room of RT60 (60 dB in RT60).
        let decay = 10f32.powf(-6.0 * LATE_S / RT60);
        let floor = 10f32.powf(FLOOR_DB * self.dereverb / 20.0);
        let smooth = (-1.0 / (0.02 * hops_per_s)).exp();
        let gain_smooth = (-1.0 / (0.03 * hops_per_s)).exp();
        let presence_k = 1.0 - (-1.0 / (PRESENCE_S * self.rate as f32)).exp();
        for (lane, ch) in self.lanes.iter_mut().zip(buf.iter_mut()) {
            for (j, x) in ch[i0..i1].iter_mut().enumerate() {
                let input = *x;
                lane.dry.push_back(input);
                let dry = lane.dry.pop_front().unwrap_or(0.0);
                lane.frame_in.push(input * I16);
                if lane.frame_in.len() == FRAME {
                    let speech = match &mut lane.denoise {
                        Some(d) => d.process_frame(&mut self.denoised_frame, &lane.frame_in),
                        None => {
                            self.denoised_frame.copy_from_slice(&lane.frame_in);
                            0.0
                        }
                    };
                    lane.frame_in.clear();
                    lane.denoised
                        .extend(self.denoised_frame.iter().map(|s| (s / I16, speech)));
                }
                let (d, speech) = lane.denoised.pop_front().unwrap_or((0.0, 0.0));
                lane.presence += (speech - lane.presence) * presence_k;
                lane.presence_q.push_back(lane.presence);
                let presence = lane.presence_q.pop_front().unwrap_or(0.0);
                lane.hist[lane.pos] = d;
                lane.pos = (lane.pos + 1) % N;
                lane.since_hop += 1;
                if lane.since_hop == HOP {
                    lane.since_hop = 0;
                    let w = &self.fft.window;
                    let (old, new) = lane.hist.split_at(lane.pos);
                    for ((s, h), w) in self.scratch.iter_mut().zip(new.iter().chain(old)).zip(w.iter()) {
                        *s = h * w;
                    }
                    let _ = self.fft.fwd.process(&mut self.scratch, &mut self.spectrum);
                    for (k, c) in self.spectrum.iter().enumerate() {
                        lane.power[k] = smooth * lane.power[k] + (1.0 - smooth) * c.norm_sqr();
                    }
                    // The ring slot about to be overwritten holds the power
                    // `late_hops` hops ago.
                    let slot = lane.filled % late_hops;
                    let late = (lane.filled >= late_hops).then(|| &lane.past[slot]);
                    for (k, c) in self.spectrum.iter_mut().enumerate() {
                        let now = lane.power[k];
                        let target = match late {
                            Some(late) if self.dereverb > 0.0 && now > 1e-20 => {
                                (1.0 - decay * late[k] * self.dereverb / now).max(floor)
                            }
                            _ => 1.0,
                        };
                        lane.gain[k] = gain_smooth * lane.gain[k] + (1.0 - gain_smooth) * target;
                        *c *= lane.gain[k];
                    }
                    lane.past[slot].copy_from_slice(&lane.power);
                    lane.filled += 1;
                    // DC and Nyquist bins must be real for the inverse.
                    self.spectrum[0].im = 0.0;
                    if let Some(last) = self.spectrum.last_mut() {
                        last.im = 0.0;
                    }
                    let _ = self.fft.inv.process(&mut self.spectrum, &mut self.scratch);
                    // sqrt-Hann twice at 4x overlap sums to 2; realfft's
                    // inverse is unnormalised (N).
                    let norm = 1.0 / (N as f32 * 2.0);
                    for ((o, s), w) in lane.ola.iter_mut().zip(&self.scratch).zip(w.iter()) {
                        *o += s * w * norm;
                    }
                    lane.out.extend(lane.ola[..HOP].iter().copied());
                    lane.ola.copy_within(HOP.., 0);
                    lane.ola[N - HOP..].fill(0.0);
                }
                let y = lane.out.pop_front().unwrap_or(0.0);
                let w = wet[j] * (1.0 - SPEECH_KEEP * presence);
                *x = dry + (y - dry) * w;
            }
        }
    }
}
