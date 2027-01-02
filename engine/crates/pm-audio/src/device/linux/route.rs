//! A direct ALSA PCM can change its only supported format underneath a
//! running transport. Keep the producer and its media tags in their original
//! units. Only a replacement PCM at a different rate needs another sinc.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Resampler, Resizable, SincInterpolationParameters, SincInterpolationType,
};

use super::{AudioError, Result};
use crate::kernel;

const BLOCK: usize = 1024;

pub(super) struct Route {
    source: usize,
    target: usize,
    rate: u64,
    resampler: Option<Async<f32>>,
    input: Vec<f32>,
    mapped: Vec<f32>,
}

impl Route {
    pub(super) fn new(from: u32, source: usize, to: u32, target: usize) -> Result<Self> {
        let resampler = if from == to {
            None
        } else {
            let params = SincInterpolationParameters::new(kernel::TAPS, kernel::WINDOW)
                .oversampling_factor(256)
                .interpolation(SincInterpolationType::Cubic);
            Some(
                Async::new_sinc(
                    f64::from(to) / f64::from(from),
                    1.,
                    &params,
                    BLOCK,
                    source,
                    FixedAsync::Output,
                )
                .map_err(|e| AudioError::Device(e.to_string()))?,
            )
        };
        let frames = resampler.as_ref().map_or(0, Resampler::input_frames_max);
        Ok(Self {
            source,
            target,
            rate: u64::from(to),
            resampler,
            input: vec![0.; frames * source],
            mapped: if source == target {
                Vec::new()
            } else {
                vec![0.; BLOCK * source]
            },
        })
    }

    pub(super) fn render(
        &mut self,
        out: &mut [f32],
        host_us: u64,
        callback: &mut impl FnMut(&mut [f32], usize, u64),
    ) {
        if self.resampler.is_none() && self.source == self.target {
            return callback(out, self.source, host_us);
        }
        for (index, block) in out.chunks_mut(BLOCK * self.target).enumerate() {
            let frames = block.len() / self.target;
            let at = host_us + (index * BLOCK) as u64 * 1_000_000 / self.rate;
            let samples = if self.source == self.target {
                &mut *block
            } else {
                &mut self.mapped[..frames * self.source]
            };
            if let Some(rs) = &mut self.resampler {
                rs.set_chunk_size(frames).expect("bounded output chunk");
                let n = rs.input_frames_next();
                let input = &mut self.input[..n * self.source];
                // The first frame we consume reaches the PCM after the filter delay.
                let delay = rs.output_delay() as u64 * 1_000_000 / self.rate;
                if n != 0 {
                    callback(input, self.source, at + delay);
                }
                let src = InterleavedSlice::new(input, self.source, n).unwrap();
                let mut dst = InterleavedSlice::new_mut(samples, self.source, frames).unwrap();
                rs.process_into_buffer(&src, &mut dst, None)
                    .expect("sized route buffers");
            } else {
                callback(samples, self.source, at);
            }
            if self.source != self.target {
                for (dst, src) in block
                    .chunks_exact_mut(self.target)
                    .zip(self.mapped.chunks_exact(self.source))
                {
                    dst.fill(0.);
                    match (self.source, self.target) {
                        (1, _) => dst[..2].fill(src[0]),
                        (_, 1) => dst[0] = (src[0] + src[1]) * 0.5,
                        (a, b) => dst[..a.min(b)].copy_from_slice(&src[..a.min(b)]),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_changes_keep_both_sides_of_the_edit() {
        let mut mono = Route::new(48_000, 2, 48_000, 1).unwrap();
        let mut six = Route::new(48_000, 2, 48_000, 6).unwrap();
        let mut left_right = |s: &mut [f32], channels, _| {
            assert_eq!(channels, 2);
            for pair in s.chunks_exact_mut(2) {
                pair.copy_from_slice(&[0.25, -0.75]);
            }
        };
        let mut out = [1.; 12];
        mono.render(&mut out, 0, &mut left_right);
        assert_eq!(out, [-0.25; 12]);
        six.render(&mut out, 0, &mut left_right);
        for frame in out.chunks_exact(6) {
            assert_eq!(frame, [0.25, -0.75, 0., 0., 0., 0.]);
        }
    }

    #[test]
    fn a_new_device_rate_keeps_the_click_on_the_callback_clock() {
        for (from, to) in [(48_000, 96_000), (96_000, 44_100), (44_100, 48_000)] {
            let mut route = Route::new(from, 2, to, 1).unwrap();
            let mut index = 0;
            let mut click_at = None;
            let mut out = vec![0.; to as usize / 5];
            for (i, block) in out.chunks_mut(1271).enumerate() {
                let us = i as u64 * 1271 * 1_000_000 / u64::from(to);
                route.render(block, us, &mut |samples, channels, at| {
                    for (offset, frame) in samples.chunks_exact_mut(channels).enumerate() {
                        frame.fill(0.);
                        if index == from / 10 {
                            frame[1] = 1.;
                            click_at = Some(at + offset as u64 * 1_000_000 / u64::from(from));
                        }
                        index += 1;
                    }
                });
            }
            let (peak, &value) = out
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap();
            assert!(value > 0.1);
            let audible = peak as u64 * 1_000_000 / u64::from(to);
            assert!(audible.abs_diff(click_at.unwrap()) < 100);
            assert!(index.abs_diff(from / 5) <= 2);
        }
    }
}
