//! Picture-in-picture insets: a rectangle laid over the footage (a phone
//! call's face, a screen recording's webcam) keeps its edges in place while
//! the picture around it moves. Across frames sampled over a clip, those
//! edges are the ones that are there in nearly every frame and run straight
//! for a good part of the frame; four of them (or three and the frame's own
//! edge) close a rectangle. Captions keep clear of what this finds.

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
    // Long straight runs: vertical lines (x, y0..y1), horizontal (y, x0..x1).
    let runs = |len: usize, across: usize, on: &dyn Fn(usize, usize) -> bool, least: usize| {
        let mut out = vec![];
        for a in 1..across - 1 {
            let (mut start, mut gap) = (None::<usize>, 0);
            for t in 0..=len {
                let hit = t < len && on(a, t);
                match (hit, start) {
                    (true, None) => (start, gap) = (Some(t), 0),
                    (true, Some(_)) => gap = 0,
                    (false, Some(s)) => {
                        gap += 1;
                        if gap > 3 || t == len {
                            let end = t + 1 - gap;
                            if end - s >= least {
                                out.push((a, s, end));
                            }
                            start = None;
                        }
                    }
                    (false, None) => {}
                }
            }
        }
        out
    };
    let mut columns = runs(h, w, &|x, y| steady_v(x, y), h / 8);
    // The frame's own sides close an inset set flush against them; such an
    // inset needs a real top and bottom.
    let flush = columns.len();
    columns.push((0, 0, h - 1));
    columns.push((w - 1, 0, h - 1));
    let rows = runs(w, h, &|y, x| steady_h(x, y), w / 8);
    // A side is there when a run covers most of it, or it lies on the
    // frame's edge.
    let near = 3;
    let side_h = |y: usize, x0: usize, x1: usize| {
        y <= near
            || y + near >= h - 1
            || rows.iter().any(|&(ry, a, b)| {
                ry.abs_diff(y) <= near && a.min(x1) < b.max(x0) && (b.min(x1).saturating_sub(a.max(x0))) * 10 >= (x1 - x0) * 7
            })
    };
    let real_h = |y: usize| y > near && y + near < h - 1;
    let mut found: Vec<([usize; 4], usize)> = vec![];
    for (i, &(xa, ya0, ya1)) in columns.iter().enumerate() {
        for (j, &(xb, yb0, yb1)) in columns.iter().enumerate().skip(i + 1) {
            let edge = i >= flush || j >= flush;
            if i >= flush && j >= flush {
                continue;
            }
            let (x0, x1) = (xa.min(xb), xa.max(xb));
            if x1 - x0 < w / 8 || x1 - x0 > w * 3 / 4 {
                continue;
            }
            let (y0, y1) = (ya0.max(yb0), ya1.min(yb1));
            if y1 <= y0 || y1 - y0 < h / 8 || y1 - y0 > h * 3 / 4 {
                continue;
            }
            // Both sides run the same span (a rectangle, not two posts).
            let overlap = (y1 - y0) as f64;
            let longer = if edge {
                overlap
            } else {
                (ya1 - ya0).max(yb1 - yb0) as f64
            };
            if overlap / longer < 0.8 {
                continue;
            }
            let (top, bottom) = (side_h(y0, x0, x1), side_h(y1, x0, x1));
            let real = if edge {
                real_h(y0) && real_h(y1)
            } else {
                real_h(y0) || real_h(y1)
            };
            if !(top && bottom) || !real {
                continue;
            }
            let area = (x1 - x0) * (y1 - y0);
            if area * 2 > w * h {
                continue;
            }
            found.push(([x0, y0, x1, y1], area));
        }
    }
    found.sort_by(|a, b| b.1.cmp(&a.1));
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
