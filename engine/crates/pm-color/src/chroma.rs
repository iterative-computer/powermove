//! Chroma siting, upsampling, decimation, and pass-through (section 9,
//! "Chroma").
//!
//! Upsampling is siting-aware and keeps co-sited samples exact: Catmull-Rom
//! across for every horizontal subsampling (4:2:0, 4:2:2, 4:1:1), linear
//! between rows for 4:2:0. Catmull-Rom across is measured closer to 4:4:4
//! ground truth than linear for both 4:2:0 and 4:2:2, in natural and graphic
//! content and at edges (`pm-render/tests/chroma_truth.rs`). Rows stay linear:
//! [`VERTICAL_420`] decimation is its exact inverse, so 4:2:0 sources export
//! to 4:2:0 unchanged (section 2, invariant (1)). A luma pixel that lies exactly on a
//! chroma sample position gets that sample unchanged (every filter's weight
//! vector is a unit vector there).
//!
//! The encoder-input side decimates rendered frames band-limited: the tent
//! (bilinear) kernel of a 2:1 reduction, sited where the output's chroma
//! sits ([`TENT_COSITED`] across, [`TENT_CENTERED`] between rows). Both tap
//! sets weigh even and odd luma pixels equally, so thin detail keeps its
//! colour at either parity and does not flicker as it moves, and no tap is
//! negative, so edges get no complementary fringe. Only a frame that is
//! untouched footage, whose chroma the renderer upsampled at the output's
//! factors and siting, is decimated by the exact inverse instead (point
//! sampling at co-sited columns, [`VERTICAL_420`] between rows), so it
//! passes through unchanged.
//!
//! The functions here are the CPU reference; `pm-render`'s source pass
//! evaluates the same weights in WGSL and its tests compare the two.

use pm_protocol::color::ChromaSiting;

/// Chroma subsampling factors (luma pixels per chroma sample) from the
/// log2 factors a decoded frame reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Factors {
    pub x: u32,
    pub y: u32,
}

impl Factors {
    pub fn from_log2(log2_w: u8, log2_h: u8) -> Factors {
        Factors {
            x: 1 << log2_w,
            y: 1 << log2_h,
        }
    }

    /// Chroma plane size for a luma size (rounded up, as decoders allocate).
    pub fn chroma_size(&self, width: u32, height: u32) -> (u32, u32) {
        (width.div_ceil(self.x), height.div_ceil(self.y))
    }
}

/// Where chroma sample `(0, 0)` sits on the luma grid, in luma pixels from
/// luma sample `(0, 0)`.
pub fn sample_origin(siting: ChromaSiting, factors: Factors) -> (f64, f64) {
    let centered_x = f64::from(factors.x - 1) / 2.0;
    let x = if siting.horizontally_cosited() {
        0.0
    } else {
        centered_x
    };
    let y = if factors.y == 1 {
        0.0
    } else {
        match siting {
            ChromaSiting::TopLeft | ChromaSiting::Top => 0.0,
            ChromaSiting::BottomLeft | ChromaSiting::Bottom => f64::from(factors.y - 1),
            ChromaSiting::Left | ChromaSiting::Center => f64::from(factors.y - 1) / 2.0,
        }
    };
    (x, y)
}

/// The filter used along one axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// No subsampling along this axis.
    None,
    /// Two-tap linear.
    Linear,
    /// Four-tap Catmull-Rom (cubic, interpolating).
    CatmullRom,
}

/// The upsampling filters of section 9 for a subsampling: (horizontal,
/// vertical).
pub fn filters(factors: Factors) -> (Filter, Filter) {
    let vertical = if factors.y > 1 {
        Filter::Linear
    } else {
        Filter::None
    };
    let horizontal = if factors.x > 1 {
        Filter::CatmullRom
    } else {
        Filter::None
    };
    (horizontal, vertical)
}

/// Catmull-Rom weights for taps at −1, 0, +1, +2 around a fraction `t` in
/// 0..1. At `t = 0` the weights are exactly `[0, 1, 0, 0]`.
pub fn catmull_rom_weights(t: f64) -> [f64; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        (-t3 + 2.0 * t2 - t) * 0.5,
        (3.0 * t3 - 5.0 * t2 + 2.0) * 0.5,
        (-3.0 * t3 + 4.0 * t2 + t) * 0.5,
        (t3 - t2) * 0.5,
    ]
}

/// The chroma-plane coordinate (in chroma samples) of luma pixel `p` along
/// one axis.
pub fn chroma_coordinate(p: u32, origin: f64, factor: u32) -> f64 {
    (f64::from(p) - origin) / f64::from(factor)
}

/// Taps (chroma index, weight) for one axis at luma pixel `p`; indices are
/// clamped to the plane (edge samples repeat).
pub fn taps(p: u32, origin: f64, factor: u32, size: u32, filter: Filter) -> Vec<(u32, f64)> {
    let clamp = |i: i64| i.clamp(0, i64::from(size) - 1) as u32;
    match filter {
        Filter::None => vec![(p.min(size - 1), 1.0)],
        Filter::Linear => {
            let u = chroma_coordinate(p, origin, factor);
            let i = u.floor();
            let t = u - i;
            let i = i as i64;
            vec![(clamp(i), 1.0 - t), (clamp(i + 1), t)]
        }
        Filter::CatmullRom => {
            let u = chroma_coordinate(p, origin, factor);
            let i = u.floor();
            let w = catmull_rom_weights(u - i);
            let i = i as i64;
            (0..4).map(|k| (clamp(i - 1 + k as i64), w[k])).collect()
        }
    }
}

/// A chroma plane (one channel) at chroma resolution.
pub struct Plane<'a> {
    pub width: u32,
    pub height: u32,
    pub samples: &'a [f32],
}

/// Upsamples one chroma channel to luma resolution (CPU reference, f64
/// accumulation rounded to f32).
pub fn upsample(
    plane: &Plane<'_>,
    luma_width: u32,
    luma_height: u32,
    factors: Factors,
    siting: ChromaSiting,
) -> Vec<f32> {
    let (ox, oy) = sample_origin(siting, factors);
    let (fh, fv) = filters(factors);
    let mut out = Vec::with_capacity((luma_width * luma_height) as usize);
    for y in 0..luma_height {
        let ty = taps(y, oy, factors.y, plane.height, fv);
        for x in 0..luma_width {
            let tx = taps(x, ox, factors.x, plane.width, fh);
            let mut acc = 0.0f64;
            for &(j, wy) in &ty {
                for &(i, wx) in &tx {
                    if wx == 0.0 || wy == 0.0 {
                        continue;
                    }
                    acc += wx * wy * f64::from(plane.samples[(j * plane.width + i) as usize]);
                }
            }
            out.push(acc as f32);
        }
    }
    out
}

/// The declared 4:2:0 vertical decimation filter (section 9: "with a
/// declared filter for 4:2:0"): taps on luma rows `2y − 1, 2y, 2y + 1,
/// 2y + 2` for a chroma row centered between rows `2y` and `2y + 1`.
///
/// It is the exact inverse of the linear vertical upsampler: upsampled rows
/// are `r(2y) = ¼ c(y−1) + ¾ c(y)` and `r(2y+1) = ¾ c(y) + ¼ c(y+1)`, and
/// `(3 r(2y) − r(2y−1) + 3 r(2y+1) − r(2y+2)) / 4 = c(y)`, also at the
/// frame edges with clamped rows. A 4:2:0 source exported to 4:2:0
/// therefore keeps its chroma (section 2, invariant (1)); a two-row average
/// would blur it by `[1, 6, 1] / 8` on every round trip.
pub const VERTICAL_420: [(i64, f64); 4] = [(-1, -0.25), (0, 0.75), (1, 0.75), (2, -0.25)];

/// The tent kernel across for a co-sited 2:1 output (4:2:2, and 4:2:0 with
/// left or top-left siting): columns `2x − 1, 2x, 2x + 1`.
pub const TENT_COSITED: [(i64, f64); 3] = [(-1, 0.25), (0, 0.5), (1, 0.25)];

/// The tent kernel for a 2:1 output sample centred between luma rows `2y`
/// and `2y + 1` (4:2:0 siting types 0 and 1): rows `2y − 1` to `2y + 2`.
pub const TENT_CENTERED: [(i64, f64); 4] = [(-1, 0.125), (0, 0.375), (1, 0.375), (2, 0.125)];

/// The composition-level facts pass-through needs (section 9, "Pass-through").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameFacts {
    /// The output frame is exactly one source with nothing else drawn and no
    /// background showing.
    pub single_source: bool,
    /// The source is placed 1:1 at the output's origin and size: no
    /// transform, crop, or resampling.
    pub untransformed: bool,
    /// No effects, masks, mattes, transitions, or opacity below 1.
    pub effect_free: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: u32, h: u32) -> Vec<f32> {
        (0..w * h)
            .map(|i| ((i * 37 % 101) as f32) / 100.0 - 0.3)
            .collect()
    }

    #[test]
    fn origins_follow_h273() {
        let f420 = Factors { x: 2, y: 2 };
        assert_eq!(sample_origin(ChromaSiting::Left, f420), (0.0, 0.5));
        assert_eq!(sample_origin(ChromaSiting::Center, f420), (0.5, 0.5));
        assert_eq!(sample_origin(ChromaSiting::TopLeft, f420), (0.0, 0.0));
        assert_eq!(sample_origin(ChromaSiting::Top, f420), (0.5, 0.0));
        assert_eq!(sample_origin(ChromaSiting::BottomLeft, f420), (0.0, 1.0));
        assert_eq!(sample_origin(ChromaSiting::Bottom, f420), (0.5, 1.0));
        let f422 = Factors { x: 2, y: 1 };
        assert_eq!(sample_origin(ChromaSiting::Left, f422), (0.0, 0.0));
        let f411 = Factors::from_log2(2, 0);
        assert_eq!(sample_origin(ChromaSiting::Center, f411), (1.5, 0.0));
    }

    #[test]
    fn cosited_422_samples_are_exact() {
        let (cw, ch) = (17, 9);
        let samples = ramp(cw, ch);
        let plane = Plane {
            width: cw,
            height: ch,
            samples: &samples,
        };
        let f = Factors { x: 2, y: 1 };
        let up = upsample(&plane, 2 * cw, ch, f, ChromaSiting::Left);
        for y in 0..ch {
            for i in 0..cw {
                assert_eq!(
                    up[(y * 2 * cw + 2 * i) as usize],
                    samples[(y * cw + i) as usize]
                );
            }
            // Between samples: Catmull-Rom's midpoint (−1, 9, 9, −1) / 16,
            // edge samples repeated.
            let at =
                |i: i64| f64::from(samples[(y * cw) as usize + i.clamp(0, cw as i64 - 1) as usize]);
            for i in 0..cw as i64 - 1 {
                let want = (9.0 * (at(i) + at(i + 1)) - at(i - 1) - at(i + 2)) / 16.0;
                let v = f64::from(up[(y * 2 * cw) as usize + 2 * i as usize + 1]);
                assert!((v - want).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn cosited_420_columns_are_exact_on_cosited_rows() {
        let (cw, ch) = (11, 7);
        let samples = ramp(cw, ch);
        let plane = Plane {
            width: cw,
            height: ch,
            samples: &samples,
        };
        let f = Factors { x: 2, y: 2 };
        let up = upsample(&plane, 2 * cw, 2 * ch, f, ChromaSiting::TopLeft);
        for j in 0..ch {
            for i in 0..cw {
                assert_eq!(
                    up[(2 * j * 2 * cw + 2 * i) as usize],
                    samples[(j * cw + i) as usize]
                );
            }
        }
    }

    #[test]
    fn tent_kernels_weigh_both_parities_equally_without_negative_taps() {
        for taps in [&TENT_COSITED[..], &TENT_CENTERED[..]] {
            let phase = |p: i64| -> f64 {
                taps.iter()
                    .filter(|t| t.0.rem_euclid(2) == p)
                    .map(|t| t.1)
                    .sum()
            };
            assert_eq!((phase(0), phase(1)), (0.5, 0.5));
            assert!(taps.iter().all(|t| t.1 > 0.0));
        }
    }

    #[test]
    fn upsampling_constant_planes_is_exact() {
        for siting in [
            ChromaSiting::Left,
            ChromaSiting::Center,
            ChromaSiting::TopLeft,
            ChromaSiting::Bottom,
        ] {
            for f in [
                Factors { x: 2, y: 2 },
                Factors { x: 2, y: 1 },
                Factors { x: 1, y: 1 },
            ] {
                let (w, h) = (13, 9);
                let (cw, ch) = f.chroma_size(w, h);
                let samples = vec![0.3125f32; (cw * ch) as usize];
                let plane = Plane {
                    width: cw,
                    height: ch,
                    samples: &samples,
                };
                assert!(
                    upsample(&plane, w, h, f, siting)
                        .iter()
                        .all(|&v| v == 0.3125)
                );
            }
        }
    }

    #[test]
    fn catmull_rom_weights_sum_to_one() {
        for k in 0..=64 {
            let t = f64::from(k) / 64.0;
            let w = catmull_rom_weights(t);
            assert!((w.iter().sum::<f64>() - 1.0).abs() < 1e-15);
        }
        assert_eq!(catmull_rom_weights(0.0), [0.0, 1.0, 0.0, 0.0]);
    }
}
