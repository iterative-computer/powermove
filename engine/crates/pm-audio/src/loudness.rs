//! Programme loudness as ITU-R BS.1770-4 / EBU R128 measure it: integrated
//! loudness (LUFS, gated) and loudness range (LU) of what a clip plays, so an
//! agent can set dialogue and music levels by the number a mixer reads
//! instead of by sample peaks (a sustained music bed and a voice with pauses
//! read 6 dB apart by peak while both sat at −28 LUFS).

use std::path::Path;

use crate::error::Result;

/// The 100 ms sub-blocks the gated blocks are made of: K-weighted mean square
/// summed over channels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blocks {
    /// One per 100 ms of clip time from the clip's start.
    pub energy: Vec<f64>,
}

/// Integrated loudness and loudness range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loudness {
    /// LUFS; `None` when every block is under the −70 LUFS gate.
    pub integrated: Option<f64>,
    /// LU, from short-term (3 s) loudness, 10th to 95th percentile.
    pub range: Option<f64>,
}

/// ITU-R BS.1770-4 Annex 2 4× oversampling true-peak meter (windowed sinc
/// polyphase FIR, 16 taps per phase, unity DC gain per phase).
pub struct TruePeak {
    taps: [[f64; 16]; 4],
    history: Vec<[f64; 16]>,
    sample_peak: f64,
    true_peak: f64,
    /// The true peak since the last [`Self::take_block`].
    block_peak: f64,
}

impl TruePeak {
    pub fn new(channels: usize) -> Self {
        let mut taps = [[0.0f64; 16]; 4];
        taps[0][7] = 1.0;
        for (phase, row) in taps.iter_mut().enumerate().skip(1) {
            let f = phase as f64 / 4.0;
            let mut sum = 0.0;
            for (k, slot) in row.iter_mut().enumerate() {
                let x = f - (k as f64 - 7.0);
                let sinc = (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x);
                // 4-term Blackman-Harris window over [-8, +8].
                let u = (x + 8.0) / 16.0;
                let w = if (0.0..=1.0).contains(&u) {
                    let a = 2.0 * std::f64::consts::PI * u;
                    0.35875 - 0.48829 * a.cos() + 0.14128 * (2.0 * a).cos()
                        - 0.01168 * (3.0 * a).cos()
                } else {
                    0.0
                };
                *slot = sinc * w;
                sum += *slot;
            }
            for slot in row.iter_mut() {
                *slot /= sum;
            }
        }
        Self {
            taps,
            history: vec![[0.0; 16]; channels.max(1)],
            sample_peak: 0.0,
            true_peak: 0.0,
            block_peak: 0.0,
        }
    }

    /// The true peak since the last call (linear), and a fresh block.
    pub fn take_block(&mut self) -> f64 {
        std::mem::take(&mut self.block_peak)
    }

    pub fn push(&mut self, planar: &[&[f32]], frames: usize) {
        for (c, samples) in planar.iter().enumerate() {
            let Some(hist) = self.history.get_mut(c) else {
                break;
            };
            for &raw in &samples[..frames] {
                let x = f64::from(raw);
                self.sample_peak = self.sample_peak.max(x.abs());
                hist.copy_within(1..16, 0);
                hist[15] = x;
                for phase in &self.taps {
                    let mut acc = 0.0;
                    for (h, t) in hist.iter().zip(phase) {
                        acc += h * t;
                    }
                    self.true_peak = self.true_peak.max(acc.abs());
                    self.block_peak = self.block_peak.max(acc.abs()).max(x.abs());
                }
            }
        }
    }

    /// The true peak so far (linear).
    pub fn peak(&self) -> f64 {
        self.true_peak.max(self.sample_peak)
    }

    /// Flush the tail of the FIR delay line with zeros so peaks near the end
    /// of the stream are measured.
    pub fn finish(mut self) -> (f64, f64) {
        let zeros = vec![0.0f32; 8];
        let planar: Vec<&[f32]> = (0..self.history.len()).map(|_| zeros.as_slice()).collect();
        self.push(&planar, 8);
        (self.true_peak.max(self.sample_peak), self.sample_peak)
    }
}

/// Loudness of a rendered composition mix (BS.1770-4 / EBU R128).
#[derive(Clone, Debug, PartialEq)]
pub struct MixLoudness {
    /// Gated integrated loudness in LUFS (`None` when all blocks < −70 LUFS).
    pub integrated_lufs: Option<f64>,
    /// Loudness range (LRA) in LU.
    pub loudness_range_lu: Option<f64>,
    /// 4× oversampled true peak in dBTP (`None` when silent).
    pub true_peak_db: Option<f64>,
    /// Sample peak in dBFS (`None` when silent).
    pub sample_peak_db: Option<f64>,
    /// Whether true peak or sample peak reached 0 dBFS / 0 dBTP (linear ≥ 1.0).
    pub clipping: bool,
    /// The 95th percentile of the sounding 10 ms blocks' sample peaks in
    /// dBFS: how loud the body of the mix peaks, past its rare transients
    /// (`None` when silent).
    pub peak_p95_db: Option<f64>,
    /// The quietest tenth of the mix's 100 ms sub-blocks (LUFS, digital
    /// silence left out): the room, hiss or bed heard between the words
    /// (`None` when silent).
    pub noise_floor_lufs: Option<f64>,
    /// How loud the sibilant band (over 5 kHz) peaks against the body of
    /// the sound (dB, 10 ms RMS): its 99th percentile over the sounding
    /// blocks, less the broadband 95th percentile. Harsh esses come near 0
    /// or over (`None` when silent).
    pub sibilance_db: Option<f64>,
    /// Rendered voice errors, if any.
    pub errors: Vec<(String, String)>,
    /// The mix's 100 ms K-weighted sub-blocks from `first` (spans read from them).
    pub blocks: Blocks,
    /// The true peak (linear) of each 10 ms from `first`.
    pub peaks: Vec<f32>,
}

/// The `q` quantile of the blocks' peaks that sound (over −60 dBFS), in dB.
fn peak_percentile_db(mut peaks: Vec<f32>, q: f64) -> Option<f64> {
    peaks.retain(|p| *p > 1e-3);
    if peaks.is_empty() {
        return None;
    }
    peaks.sort_by(f32::total_cmp);
    let i = ((peaks.len() - 1) as f64 * q).round() as usize;
    peak_db(f64::from(peaks[i]))
}
/// The `q` quantile of `values` (unsorted).
fn quantile(mut values: Vec<f64>, q: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some(values[((values.len() - 1) as f64 * q).round() as usize])
}

/// A second-order high-pass (RBJ, Butterworth) at `hz`: the sibilant band.
struct HighPass {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}
impl HighPass {
    fn new(rate: u32, hz: f64) -> Self {
        let w = std::f64::consts::TAU * hz / f64::from(rate);
        let alpha = w.sin() / std::f64::consts::SQRT_2;
        let cos = w.cos();
        let a0 = 1. + alpha;
        HighPass {
            b: [(1. + cos) / 2. / a0, -(1. + cos) / a0, (1. + cos) / 2. / a0],
            a: [-2. * cos / a0, (1. - alpha) / a0],
            z: [0.; 2],
        }
    }
    fn step(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Where the sibilant band starts (Hz).
const SIBILANT_HZ: f64 = 5000.;
/// A 10 ms block sounds when its broadband RMS is within this of the body's
/// (the 95th percentile): pauses and room don't count.
const SOUNDING_DB: f64 = 30.;

/// The sibilant band's loudest bursts against the body of the sound (dB):
/// the band's 99th percentile 10 ms RMS over the blocks that sound (within
/// SOUNDING_DB of the body), less the body (the broadband 95th percentile).
fn sibilance(band_db: &[f64], broad_db: &[f64]) -> Option<f64> {
    let sounding = broad_db.iter().copied().filter(|d| *d > -90.).collect();
    let body = quantile(sounding, 0.95)?;
    let band: Vec<f64> = band_db
        .iter()
        .zip(broad_db)
        .filter(|(_, b)| **b > body - SOUNDING_DB)
        .map(|(s, _)| *s)
        .collect();
    quantile(band, 0.99).map(|s| ((s - body) * 10.).round() / 10.)
}

fn peak_db(linear: f64) -> Option<f64> {
    (linear > 1e-10).then(|| 20.0 * linear.log10())
}

/// Measures the rendered mix of project samples `[first, end)` through the
/// app's own offline audio render path (`offline::render`).
pub fn measure_mix(
    mixer: &mut crate::mixer::Mixer,
    first: i64,
    end: i64,
) -> Result<MixLoudness> {
    let format = mixer.format();
    let channels = format.channels();
    let mut meter = Meter::new(format.sample_rate, channels);
    let mut peak = TruePeak::new(channels);
    let mut scratch = vec![Vec::<f32>::new(); channels];
    let block = (format.sample_rate as usize / 100).max(1);
    let mut blocks_peak: Vec<f32> = vec![];
    let mut true_peaks: Vec<f32> = vec![];
    let (mut run, mut run_peak) = (0usize, 0f32);
    // The sibilant band of the mono sum and the broadband, 10 ms RMS each.
    let mut band = HighPass::new(format.sample_rate, SIBILANT_HZ);
    let (mut run_band, mut run_broad) = (0f64, 0f64);
    let (mut band_db, mut broad_db): (Vec<f64>, Vec<f64>) = (vec![], vec![]);
    let rms_db = |sum: f64, n: usize| 10. * (sum / n.max(1) as f64).max(1e-20).log10();
    let summary = crate::offline::render(mixer, first, end, 4096, |_, inter| {
        let frames = inter.len() / channels.max(1);
        for (c, buf) in scratch.iter_mut().enumerate() {
            buf.clear();
            buf.reserve(frames);
            for i in 0..frames {
                buf.push(inter[i * channels + c]);
            }
        }
        // 10 ms at a time, so each block's sample and true peak are kept.
        let mut at = 0;
        while at < frames {
            let take = (block - run).min(frames - at);
            let planar: Vec<&[f32]> = scratch.iter().map(|c| &c[at..at + take]).collect();
            for frame in &inter[at * channels..(at + take) * channels] {
                run_peak = run_peak.max(frame.abs());
            }
            for f in inter[at * channels..(at + take) * channels].chunks(channels.max(1)) {
                let mono = f.iter().map(|s| f64::from(*s)).sum::<f64>() / channels.max(1) as f64;
                let high = band.step(mono);
                run_band += high * high;
                run_broad += mono * mono;
            }
            meter.push(&planar, take);
            peak.push(&planar, take);
            run += take;
            at += take;
            if run == block {
                blocks_peak.push(run_peak);
                true_peaks.push(peak.take_block() as f32);
                band_db.push(rms_db(run_band, block));
                broad_db.push(rms_db(run_broad, block));
                (run, run_peak, run_band, run_broad) = (0, 0., 0., 0.);
            }
        }
        Ok(())
    })?;
    if run > 0 {
        true_peaks.push(peak.take_block() as f32);
    }
    let blocks = meter.finish();
    let measured = blocks.loudness(0, usize::MAX);
    let (true_peak, sample_peak) = peak.finish();
    let heard = blocks.energy.iter().copied().filter(|z| *z > 1e-10);
    let noise_floor_lufs = quantile(heard.map(lufs).collect(), 0.1);
    let sibilance_db = sibilance(&band_db, &broad_db);
    Ok(MixLoudness {
        noise_floor_lufs: noise_floor_lufs.map(|l| (l * 10.).round() / 10.),
        sibilance_db,
        peak_p95_db: peak_percentile_db(blocks_peak, 0.95),
        integrated_lufs: measured.integrated,
        loudness_range_lu: measured.range,
        true_peak_db: peak_db(true_peak),
        sample_peak_db: peak_db(sample_peak),
        clipping: true_peak >= 1.0 || sample_peak >= 1.0,
        errors: summary.errors,
        blocks,
        peaks: true_peaks,
    })
}

/// Loudness of a span of a measured programme.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpanLoudness {
    /// Gated integrated loudness (LUFS); a span under 400 ms reads from its
    /// 100 ms blocks (gated the same way).
    pub integrated: Option<f64>,
    /// The loudest 3 s (short-term) and 400 ms (momentary) windows inside
    /// it (LUFS); short-term needs 3 s.
    pub short_term_max: Option<f64>,
    pub momentary_max: Option<f64>,
}

impl Blocks {
    /// Loudness of several spans of sub-blocks (`[first, last)` each) read
    /// as one programme: their 400 ms windows gated together. One span is
    /// its own integrated loudness and maxima.
    pub fn spans(&self, spans: &[(usize, usize)]) -> SpanLoudness {
        let mut momentary = vec![];
        let mut short = vec![];
        let mut singles = vec![];
        for &(a, b) in spans {
            let span = &self.energy[a.min(self.energy.len())..b.min(self.energy.len())];
            singles.extend_from_slice(span);
            let mean = |w: &[f64]| w.iter().sum::<f64>() / w.len() as f64;
            if span.len() >= 4 {
                momentary.extend(span.windows(4).map(mean));
            }
            if span.len() >= 30 {
                short.extend(span.windows(30).map(mean));
            }
        }
        let gated = |blocks: &[f64]| -> Option<f64> {
            let loud: Vec<f64> = blocks.iter().copied().filter(|z| lufs(*z) > -70.).collect();
            if loud.is_empty() {
                return None;
            }
            let gate = lufs(loud.iter().sum::<f64>() / loud.len() as f64) - 10.;
            let kept: Vec<f64> = loud.into_iter().filter(|z| lufs(*z) > gate).collect();
            (!kept.is_empty()).then(|| lufs(kept.iter().sum::<f64>() / kept.len() as f64))
        };
        let max = |v: &[f64]| v.iter().copied().filter(|z| lufs(*z) > -70.).fold(None, |m: Option<f64>, z| Some(m.map_or(z, |m| m.max(z)))).map(lufs);
        SpanLoudness {
            integrated: if momentary.is_empty() { gated(&singles) } else { gated(&momentary) },
            short_term_max: max(&short),
            momentary_max: max(&momentary),
        }
    }
}

/// One biquad, transposed direct form II.
#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}
impl Biquad {
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}
/// The K-weighting pair (high shelf, then high pass) at `rate`, from the
/// analogue prototype BS.1770 specifies, so 44.1 and 96 kHz read as 48 does.
fn k_weighting(rate: f64) -> [Biquad; 2] {
    let shelf = {
        let (f0, gain, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
        let k = (std::f64::consts::PI * f0 / rate).tan();
        let vh = 10f64.powf(gain / 20.);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1. + k / q + k * k;
        Biquad {
            b: [
                (vh + vb * k / q + k * k) / a0,
                2. * (k * k - vh) / a0,
                (vh - vb * k / q + k * k) / a0,
            ],
            a: [2. * (k * k - 1.) / a0, (1. - k / q + k * k) / a0],
            z: [0.; 2],
        }
    };
    let high_pass = {
        let (f0, q) = (38.13547087602444, 0.5003270373238773);
        let k = (std::f64::consts::PI * f0 / rate).tan();
        let a0 = 1. + k / q + k * k;
        Biquad {
            b: [1., -2., 1.],
            a: [2. * (k * k - 1.) / a0, (1. - k / q + k * k) / a0],
            z: [0.; 2],
        }
    };
    [shelf, high_pass]
}

/// Accumulates planar samples into 100 ms K-weighted sub-blocks.
pub struct Meter {
    rate: f64,
    filters: Vec<[Biquad; 2]>,
    per_block: usize,
    filled: usize,
    sum: f64,
    blocks: Blocks,
}
impl Meter {
    pub fn new(rate: u32, channels: usize) -> Meter {
        let rate = f64::from(rate.max(1));
        Meter {
            rate,
            filters: (0..channels.max(1)).map(|_| k_weighting(rate)).collect(),
            per_block: (rate / 10.).round().max(1.) as usize,
            filled: 0,
            sum: 0.,
            blocks: Blocks::default(),
        }
    }
    /// `planar[c][i]` for `frames` samples. Channels past the second are
    /// summed with weight 1 (surround weights are not applied).
    pub fn push(&mut self, planar: &[&[f32]], frames: usize) {
        for i in 0..frames {
            for (c, samples) in planar.iter().enumerate() {
                let Some(filter) = self.filters.get_mut(c) else {
                    break;
                };
                let x = f64::from(samples[i]);
                let shelved = filter[0].run(x);
                let y = filter[1].run(shelved);
                self.sum += y * y;
            }
            self.filled += 1;
            if self.filled == self.per_block {
                self.blocks.energy.push(self.sum / self.per_block as f64);
                self.filled = 0;
                self.sum = 0.;
            }
        }
    }
    pub fn rate(&self) -> f64 {
        self.rate
    }
    pub fn finish(mut self) -> Blocks {
        if self.filled * 2 >= self.per_block {
            self.blocks.energy.push(self.sum / self.filled as f64);
        }
        self.blocks
    }
}

/// The loudness of a bus as it plays: integrated (gated BS.1770) and true
/// peak over the samples since the last jump (a render that does not follow
/// the previous one starts a new measurement: a seek, a loop, a restart).
pub struct Running {
    rate: u32,
    channels: usize,
    meter: Meter,
    peak: TruePeak,
    next: Option<i64>,
    /// Sub-blocks counted at the last integration, and its result.
    counted: usize,
    integrated: Option<f64>,
}
impl Running {
    pub fn new(rate: u32, channels: usize) -> Running {
        Running {
            rate,
            channels,
            meter: Meter::new(rate, channels),
            peak: TruePeak::new(channels),
            next: None,
            counted: 0,
            integrated: None,
        }
    }
    /// Project samples `[start, start + frames)` of the bus, as heard.
    pub fn push(&mut self, start: i64, planar: &[Vec<f32>], frames: usize) {
        if self.next != Some(start) {
            *self = Running::new(self.rate, self.channels);
        }
        let channels: Vec<&[f32]> = planar.iter().map(|c| &c[..frames.min(c.len())]).collect();
        let frames = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        self.meter.push(&channels, frames);
        self.peak.push(&channels, frames);
        self.next = Some(start + frames as i64);
        // Integrate again only when a 100 ms sub-block was added.
        let n = self.meter.blocks.energy.len();
        if n != self.counted {
            self.counted = n;
            self.integrated = self.meter.blocks.loudness(0, n).integrated;
        }
    }
    /// Integrated LUFS (`None` under the gate) and true peak dBTP, once
    /// anything has played.
    pub fn reading(&self) -> Option<(Option<f64>, f64)> {
        let peak = self.peak.peak();
        self.next
            .map(|_| (self.integrated.map(|l| (l * 10.).round() / 10.), (20. * peak.max(1e-10).log10() * 10.).round() / 10.))
    }
}

fn lufs(energy: f64) -> f64 {
    -0.691 + 10. * energy.max(1e-20).log10()
}

impl Blocks {
    /// Loudness of sub-blocks `first..last` (100 ms each): integrated from
    /// 400 ms blocks every 100 ms, gated at −70 LUFS and 10 LU under the
    /// ungated mean; range from 3 s blocks every 100 ms, gated at −70 LUFS
    /// and 20 LU under their mean, 10th to 95th percentile.
    pub fn loudness(&self, first: usize, last: usize) -> Loudness {
        let span = &self.energy[first.min(self.energy.len())..last.min(self.energy.len())];
        let windows = |n: usize| -> Vec<f64> {
            if span.len() < n {
                return Vec::new();
            }
            span.windows(n)
                .map(|w| w.iter().sum::<f64>() / n as f64)
                .collect()
        };
        let gated = |blocks: &[f64], relative: f64| -> Vec<f64> {
            let loud: Vec<f64> = blocks.iter().copied().filter(|z| lufs(*z) > -70.).collect();
            if loud.is_empty() {
                return loud;
            }
            let mean = loud.iter().sum::<f64>() / loud.len() as f64;
            let gate = lufs(mean) - relative;
            loud.into_iter().filter(|z| lufs(*z) > gate).collect()
        };
        let momentary = gated(&windows(4), 10.);
        let integrated = (!momentary.is_empty())
            .then(|| lufs(momentary.iter().sum::<f64>() / momentary.len() as f64));
        let mut short: Vec<f64> = gated(&windows(30), 20.).into_iter().map(lufs).collect();
        short.sort_by(f64::total_cmp);
        let range = (short.len() >= 2).then(|| {
            let at = |p: f64| short[((short.len() - 1) as f64 * p).round() as usize];
            at(0.95) - at(0.10)
        });
        Loudness { integrated, range }
    }
}

/// The 100 ms sub-blocks of what `streams` of `path` play as the asset's
/// `timing` places them (clip time from 0), summed over the streams heard.
pub fn clip_blocks(
    path: &Path,
    streams: &[Option<usize>],
    timing: pm_media::clip::ClipTiming,
) -> Result<Blocks> {
    const CHUNK: usize = 1 << 15;
    let cache = crate::source::SourceCache::new(8 << 20, 0);
    let result = (|| {
        let mut total = Blocks::default();
        for (stream, source) in cache.open_heard(path, streams, timing)? {
            let channels = source.channels();
            let mut meter = Meter::new(source.sample_rate(), channels);
            let end = match source.length() {
                Some(n) => n as i64,
                None => {
                    let mut d = pm_media::audio::AudioDecoder::open(path, stream)?;
                    (crate::waveform::count(&mut d)? as i64 + source.lead()).max(0)
                }
            };
            let mut scratch = vec![vec![0f32; CHUNK]; channels];
            let mut at = 0i64;
            while at < end {
                let len = CHUNK.min((end - at) as usize);
                let mut out: Vec<&mut [f32]> = scratch.iter_mut().map(|c| &mut c[..]).collect();
                cache.read(&source, at, len, &mut out, true)?;
                let planar: Vec<&[f32]> = scratch.iter().map(|c| &c[..len]).collect();
                meter.push(&planar, len);
                at += len as i64;
            }
            let blocks = meter.finish();
            if total.energy.len() < blocks.energy.len() {
                total.energy.resize(blocks.energy.len(), 0.);
            }
            for (sum, e) in total.energy.iter_mut().zip(blocks.energy) {
                *sum += e;
            }
        }
        Ok(total)
    })();
    cache.shutdown();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, freq: f64, amplitude: f64, seconds: f64) -> Vec<f32> {
        (0..(f64::from(rate) * seconds) as usize)
            .map(|i| {
                (amplitude * (2. * std::f64::consts::PI * freq * i as f64 / f64::from(rate)).sin())
                    as f32
            })
            .collect()
    }

    /// BS.1770's reference: a 1 kHz sine at 0 dBFS in one channel (stereo
    /// meter, the other silent) reads −3.01 LUFS; the K-weighting is the
    /// same at 44.1 and 48 kHz.
    #[test]
    fn a_full_scale_1k_sine_in_one_channel_reads_minus_3_lufs() {
        for rate in [44_100, 48_000] {
            let left = sine(rate, 997., 1., 5.);
            let right = vec![0f32; left.len()];
            let mut meter = Meter::new(rate, 2);
            meter.push(&[&left, &right], left.len());
            let blocks = meter.finish();
            let integrated = blocks.loudness(0, usize::MAX).integrated.unwrap();
            assert!((integrated + 3.01).abs() < 0.05, "{rate}: {integrated}");
        }
    }

    /// Gating: silence and quiet passages under the relative gate do not pull
    /// the integrated number down; a steady tone has no loudness range, and a
    /// tone 10 dB quieter for half the time has about 10 LU.
    #[test]
    fn pauses_are_gated_and_range_follows_level_changes() {
        let rate = 48_000;
        let mut tone = sine(rate, 997., 0.5, 6.);
        tone.extend(vec![0f32; rate as usize * 6]);
        let mut meter = Meter::new(rate, 1);
        meter.push(&[&tone], tone.len());
        let with_pause = meter.finish().loudness(0, usize::MAX);
        let mut meter = Meter::new(rate, 1);
        let steady = sine(rate, 997., 0.5, 12.);
        meter.push(&[&steady], steady.len());
        let steady = meter.finish().loudness(0, usize::MAX);
        assert!(
            (with_pause.integrated.unwrap() - steady.integrated.unwrap()).abs() < 0.2,
            "{with_pause:?} {steady:?}"
        );
        assert!(steady.range.unwrap() < 0.5, "{steady:?}");
        let mut stepped = sine(rate, 997., 0.5, 10.);
        stepped.extend(sine(rate, 997., 0.5 / 10f64.sqrt(), 10.));
        let mut meter = Meter::new(rate, 1);
        meter.push(&[&stepped], stepped.len());
        let range = meter.finish().loudness(0, usize::MAX).range.unwrap();
        assert!((range - 10.).abs() < 1.5, "{range}");
        assert_eq!(Blocks::default().loudness(0, 10).integrated, None);
    }

    /// 4× oversampling true peak catches inter-sample peaks: an fs/4 sine
    /// sampled at 45° has sample peak 0.7071 (−3.01 dBFS) but true peak 1.0
    /// (0.00 dBTP), while a well-sampled 1 kHz sine reads its true amplitude.
    #[test]
    fn spans_read_each_level_and_groups_read_together() {
        // 4 s at −6 dBFS then 4 s 10 dB down: each span reads its own level,
        // a short span reads from its 100 ms blocks, a group reads both.
        let rate = 48_000;
        let mut tone = sine(rate, 997., 0.5, 4.);
        tone.extend(sine(rate, 997., 0.5 / 10f64.sqrt(), 4.));
        let mut meter = Meter::new(rate, 1);
        meter.push(&[&tone], tone.len());
        let blocks = meter.finish();
        let loud = blocks.spans(&[(0, 40)]);
        let soft = blocks.spans(&[(40, 80)]);
        let gap = loud.integrated.unwrap() - soft.integrated.unwrap();
        assert!((gap - 10.).abs() < 0.3, "{loud:?} {soft:?}");
        assert!((loud.short_term_max.unwrap() - loud.integrated.unwrap()).abs() < 0.3);
        let short = blocks.spans(&[(10, 13)]);
        assert!((short.integrated.unwrap() - loud.integrated.unwrap()).abs() < 0.3, "{short:?}");
        assert_eq!(short.short_term_max, None);
        let both = blocks.spans(&[(0, 40), (40, 80)]);
        // The quieter half is under the relative gate's 10 LU only just: both count.
        assert!(both.integrated.unwrap() < loud.integrated.unwrap() && both.integrated.unwrap() > soft.integrated.unwrap());
        assert_eq!(blocks.spans(&[(200, 300)]).integrated, None);
    }

    #[test]
    fn true_peak_measures_intersample_peaks_and_bandlimited_sine() {
        let mut tp = TruePeak::new(1);
        for row in &tp.taps {
            let sum: f64 = row.iter().sum();
            assert!((sum - 1.0).abs() < 1e-12, "phase DC gain: {sum}");
        }
        let s1k = sine(48_000, 1000.0, 0.5, 0.1);
        tp.push(&[&s1k], s1k.len());
        let (true_p, sample_p) = tp.finish();
        assert!((sample_p - 0.5).abs() < 1e-3, "{sample_p}");
        assert!((true_p - 0.5).abs() < 5e-3, "{true_p}");

        let fs4: Vec<f32> = (0..4096)
            .map(|i| {
                let env = (i.min(4095 - i) as f64 / 32.0).min(1.0);
                (env * (std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4).sin())
                    as f32
            })
            .collect();
        let mut tp = TruePeak::new(1);
        tp.push(&[&fs4], fs4.len());
        let (true_p, sample_p) = tp.finish();
        let sample_db = peak_db(sample_p).unwrap();
        let true_db = peak_db(true_p).unwrap();
        assert!((sample_db + 3.01).abs() < 0.05, "{sample_db}");
        assert!(true_db.abs() < 0.05, "expected ~0 dBTP, got {true_db}");
    }
}

#[cfg(test)]
mod running_tests {
    use super::{HighPass, Running, sibilance};

    /// 10 ms RMS (dB) of a tone at `hz` after the sibilant band's filter.
    fn through(hz: f64) -> f64 {
        let mut band = HighPass::new(48_000, super::SIBILANT_HZ);
        let n = 48_000;
        let sum: f64 = (0..n)
            .map(|i| band.step((std::f64::consts::TAU * hz * i as f64 / 48_000.).sin()))
            .skip(n / 2)
            .map(|y| y * y)
            .sum();
        10. * (sum / (n / 2) as f64).log10() + 3.01
    }

    #[test]
    fn the_sibilant_band_keeps_esses_and_drops_the_voice() {
        assert!(through(9_000.).abs() < 1., "{}", through(9_000.));
        assert!(through(500.) < -35., "{}", through(500.));
        // Vowels at −20 dB with esses 12 dB under them, then esses as loud.
        let broad: Vec<f64> = (0..1000).map(|i| if i % 10 == 0 { -24. } else { -20. }).collect();
        let soft: Vec<f64> = (0..1000).map(|i| if i % 10 == 0 { -32. } else { -50. }).collect();
        let harsh: Vec<f64> = (0..1000).map(|i| if i % 10 == 0 { -19. } else { -50. }).collect();
        assert_eq!(sibilance(&soft, &broad), Some(-12.));
        assert_eq!(sibilance(&harsh, &broad), Some(1.));
        assert_eq!(sibilance(&[], &[]), None);
    }

    fn tone(amplitude: f32, start: usize, frames: usize) -> Vec<Vec<f32>> {
        let wave: Vec<f32> = (start..start + frames)
            .map(|i| amplitude * (std::f32::consts::TAU * 1000. * i as f32 / 48_000.).sin())
            .collect();
        vec![wave.clone(), wave]
    }

    #[test]
    fn the_running_reading_integrates_what_played_and_starts_over_on_a_jump() {
        let mut running = Running::new(48_000, 2);
        assert_eq!(running.reading(), None);
        let block = 4_800;
        for n in 0..30 {
            running.push((n * block) as i64, &tone(0.1, n * block, block), block);
        }
        // A 1 kHz tone at −20 dBFS on both channels: −20 LUFS (the K filter
        // lifts 1 kHz by the 0.691 the formula takes off), −20 dBTP.
        let (lufs, peak) = running.reading().unwrap();
        assert!((lufs.unwrap() + 20.).abs() < 0.2, "{lufs:?}");
        assert!((peak + 20.).abs() < 0.2, "{peak}");
        // A seek: the next render does not follow, so it measures anew.
        running.push(10 * 48_000, &tone(0.5, 0, block), block);
        let (_, peak) = running.reading().unwrap();
        assert!((peak + 6.).abs() < 0.2, "{peak}");
    }
}
