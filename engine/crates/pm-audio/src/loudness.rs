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
        for &stream in streams {
            let source = cache.open_as(path, stream, timing)?;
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
}
