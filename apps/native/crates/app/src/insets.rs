//! Picture-in-picture insets: a rectangle laid over the footage (a phone
//! call's face, a screen recording's webcam) keeps its edges in place while
//! the picture around it moves. Across frames sampled over a clip, those
//! edges are the ones that are there in nearly every frame. A rectangle whose
//! sides are mostly such edges (three of them at least; the fourth may be
//! the frame's own edge) is an inset. Captions keep clear of what this finds.

/// An edge counts at a pixel when the brightness steps by this much.
const STEP: i32 = 22;
/// The share of frames an inset's edge is there in.
const STEADY: f32 = 0.7;
/// The fewest frames that tell steady edges from a still shot's.
const FEWEST_FRAMES: usize = 4;

/// Insets across `frames` (RGBA8, all the same size): `[x0, y0, x1, y1]` as
/// fractions of the frame, largest first, at most two.
pub fn detect(frames: &[(Vec<u8>, u32, u32)]) -> Vec<[f64; 4]> {
    let Some(&(_, w, h)) = frames.first() else {
        return vec![];
    };
    let (w, h) = (w as usize, h as usize);
    let frames: Vec<&Vec<u8>> = frames
        .iter()
        .filter(|(p, fw, fh)| *fw as usize == w && *fh as usize == h && p.len() >= w * h * 4)
        .map(|(p, _, _)| p)
        .collect();
    if frames.len() < FEWEST_FRAMES || w < 16 || h < 16 {
        return vec![];
    }
    // How often each pixel sits on a vertical (x step) or horizontal (y
    // step) edge.
    let mut vertical = vec![0u16; w * h];
    let mut horizontal = vec![0u16; w * h];
    for pixels in &frames {
        let luma = |x: usize, y: usize| {
            let i = (y * w + x) * 4;
            (pixels[i] as i32 * 77 + pixels[i + 1] as i32 * 150 + pixels[i + 2] as i32 * 29) >> 8
        };
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                if (luma(x + 1, y) - luma(x - 1, y)).abs() >= STEP {
                    vertical[y * w + x] += 1;
                }
                if (luma(x, y + 1) - luma(x, y - 1)).abs() >= STEP {
                    horizontal[y * w + x] += 1;
                }
            }
        }
    }
    let need = (frames.len() as f32 * STEADY).ceil() as u16;
    // A steady edge at (x, y), allowing a pixel of drift across.
    let steady_v = |x: usize, y: usize| {
        (x.saturating_sub(1)..=(x + 1).min(w - 1)).any(|x| vertical[y * w + x] >= need)
    };
    let steady_h = |x: usize, y: usize| {
        (y.saturating_sub(1)..=(y + 1).min(h - 1)).any(|y| horizontal[y * w + x] >= need)
    };
    // How much of each column (from the top) and each row (from the left)
    // is a steady edge, as prefix sums, so any side's share is two reads.
    let mut down = vec![vec![0u32; h + 1]; w];
    for (x, column) in down.iter_mut().enumerate() {
        for y in 0..h {
            column[y + 1] = column[y] + u32::from(steady_v(x, y));
        }
    }
    let mut across = vec![vec![0u32; w + 1]; h];
    for (y, row) in across.iter_mut().enumerate() {
        for x in 0..w {
            row[x + 1] = row[x] + u32::from(steady_h(x, y));
        }
    }
    // Candidate sides: the columns and rows with the most steady edge (a
    // few pixels apart), and the frame's own edges.
    let peaks = |totals: Vec<u32>, least: u32| {
        let mut order: Vec<usize> = (0..totals.len()).collect();
        order.sort_by(|a, b| totals[*b].cmp(&totals[*a]));
        let mut out: Vec<(usize, bool)> = vec![];
        for i in order {
            if totals[i] < least || out.len() == 14 {
                break;
            }
            if out.iter().all(|(j, _)| j.abs_diff(i) > 3) {
                out.push((i, true));
            }
        }
        out
    };
    let mut xs = peaks(down.iter().map(|c| c[h]).collect(), (h / 10) as u32);
    let mut ys = peaks(across.iter().map(|r| r[w]).collect(), (w / 10) as u32);
    xs.extend([(0, false), (w - 1, false)]);
    ys.extend([(0, false), (h - 1, false)]);
    let mut found: Vec<([usize; 4], f64)> = vec![];
    for &(x0, real_left) in &xs {
        for &(x1, real_right) in &xs {
            if x1 <= x0 || x1 - x0 < w / 8 || x1 - x0 > w * 3 / 4 {
                continue;
            }
            for &(y0, real_top) in &ys {
                for &(y1, real_bottom) in &ys {
                    if y1 <= y0 || y1 - y0 < h / 8 || y1 - y0 > h * 3 / 4 || (x1 - x0) * (y1 - y0) * 2 > w * h {
                        continue;
                    }
                    // At most one side may be the frame's own edge.
                    let sides = [
                        (real_left, f64::from(down[x0][y1] - down[x0][y0]) / (y1 - y0) as f64),
                        (real_right, f64::from(down[x1][y1] - down[x1][y0]) / (y1 - y0) as f64),
                        (real_top, f64::from(across[y0][x1] - across[y0][x0]) / (x1 - x0) as f64),
                        (real_bottom, f64::from(across[y1][x1] - across[y1][x0]) / (x1 - x0) as f64),
                    ];
                    let real: Vec<f64> = sides.iter().filter(|s| s.0).map(|s| s.1).collect();
                    if real.len() < 3 || real.iter().any(|c| *c < 0.45) {
                        continue;
                    }
                    let score = real.iter().sum::<f64>() / real.len() as f64;
                    if score >= 0.65 {
                        found.push(([x0, y0, x1, y1], score));
                    }
                }
            }
        }
    }
    // Best covered first; among near-equal, the larger.
    found.sort_by(|a, b| {
        let key = |r: &([usize; 4], f64)| ((r.1 * 100.).round() as i64, (r.0[2] - r.0[0]) * (r.0[3] - r.0[1]));
        key(b).cmp(&key(a))
    });
    let mut kept: Vec<[usize; 4]> = vec![];
    for (r, _) in found {
        let overlaps = kept
            .iter()
            .any(|k| r[0] < k[2] && k[0] < r[2] && r[1] < k[3] && k[1] < r[3]);
        if !overlaps {
            kept.push(r);
        }
        if kept.len() == 2 {
            break;
        }
    }
    let (fw, fh) = (w as f64, h as f64);
    kept.iter()
        .map(|r| [r[0] as f64 / fw, r[1] as f64 / fh, (r[2] + 1) as f64 / fw, (r[3] + 1) as f64 / fh])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames of moving noise-like texture, `inset` (fractions) drawn on
    /// each as a block of its own changing picture with a hard edge.
    fn frames(inset: Option<[f64; 4]>, n: usize) -> Vec<(Vec<u8>, u32, u32)> {
        let (w, h) = (96usize, 170usize);
        (0..n)
            .map(|f| {
                let mut p = vec![0u8; w * h * 4];
                let mut seed = 977u32.wrapping_mul(f as u32 + 1);
                for y in 0..h {
                    for x in 0..w {
                        // A walking camera: soft texture that moves each frame.
                        let v = (((x + f * 7) / 5 + (y + f * 3) / 7) % 2) as u8 * 60 + 70;
                        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                        let noise = (seed >> 27) as u8;
                        let mut c = v + noise;
                        if let Some([x0, y0, x1, y1]) = inset {
                            let inside = x as f64 >= x0 * w as f64
                                && (x as f64) < x1 * w as f64
                                && y as f64 >= y0 * h as f64
                                && (y as f64) < y1 * h as f64;
                            if inside {
                                // A face in the call: bright, changing too.
                                c = 200 + ((x + y + f * 5) % 9) as u8 * 4;
                            }
                        }
                        let i = (y * w + x) * 4;
                        p[i..i + 4].copy_from_slice(&[c, c, c, 255]);
                    }
                }
                (p, w as u32, h as u32)
            })
            .collect()
    }

    #[test]
    fn a_call_inset_in_the_lower_right_is_found() {
        let inset = [0.66, 0.68, 0.97, 0.96];
        let found = detect(&frames(Some(inset), 8));
        assert_eq!(found.len(), 1, "{found:?}");
        for (a, b) in found[0].iter().zip(inset) {
            assert!((a - b).abs() < 0.04, "{found:?} vs {inset:?}");
        }
    }

    #[test]
    fn an_inset_on_the_frames_bottom_edge_is_found() {
        let inset = [0.6, 0.7, 0.95, 1.0];
        let found = detect(&frames(Some(inset), 8));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!((found[0][1] - 0.7).abs() < 0.04, "{found:?}");
        assert!(found[0][3] > 0.97, "{found:?}");
    }

    #[test]
    fn an_inset_flush_with_the_frames_side_is_found() {
        let found = detect(&frames(Some([0.0, 0.1, 0.4, 0.35]), 8));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0][0] < 0.03 && (found[0][2] - 0.4).abs() < 0.04, "{found:?}");
    }

    #[test]
    fn moving_footage_alone_has_no_inset() {
        assert!(detect(&frames(None, 8)).is_empty());
        // Too few frames to tell.
        assert!(detect(&frames(Some([0.6, 0.6, 0.9, 0.9]), 2)).is_empty());
    }
}
