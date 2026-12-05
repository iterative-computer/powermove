//! Picture-in-picture insets: a rectangle laid over the footage (a phone
//! call's face, a screen recording's webcam) that plays video of its own.
//! Across frames sampled over a clip, its edges are there in nearly every
//! frame. A rectangle whose sides are mostly such edges (three of them at
//! least; the fourth may be the frame's own edge) is a candidate; it is an
//! inset only when what plays inside it moves on its own, apart from the
//! picture just outside it (w258: in a still selfie shot every edge of the
//! room is steady, and a plant pot was taken for an inset that squeezed the
//! captions to 39 px; w260: on a real hand-held selfie a shed and its plant
//! pot were still taken, because the camera's own shake and the speaker
//! beside it read as "moving"). It plays video of its own when, on every side
//! seen, the picture just inside and just outside do not move as one
//! picture. Captions keep clear of what this finds.

/// An edge counts at a pixel when the brightness steps by this much.
const STEP: i32 = 22;
/// The share of frames an inset's edge is there in.
const STEADY: f32 = 0.7;
/// The fewest frames that tell steady edges from a still shot's.
const FEWEST_FRAMES: usize = 4;
/// A mean luma step per frame under this is a still picture (the codec's
/// own flicker).
const STILL: f64 = 2.;
/// A strip's mean luma step, past the best shift, over this is new picture,
/// not the same one moved.
const NEW: f64 = 16.;
/// …and under this it held (the codec's flicker, a breath of light).
const HOLDS: f64 = 3.;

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
    // Each frame's luma, once.
    let planes: Vec<Vec<u8>> = frames
        .iter()
        .map(|p| {
            (0..w * h)
                .map(|i| {
                    ((p[i * 4] as u32 * 77 + p[i * 4 + 1] as u32 * 150 + p[i * 4 + 2] as u32 * 29)
                        >> 8) as u8
                })
                .collect()
        })
        .collect();
    let reach = (w.min(h) / 96).max(2) as i32;
    // The mean luma step over a strip `[x0, y0, x1, y1)` from one frame to
    // the next with the next moved by `s`, for every `s` within reach.
    // Candidates share their sides' strips: each read once.
    let memo: std::cell::RefCell<
        std::collections::HashMap<(usize, [usize; 4]), std::rc::Rc<Vec<f64>>>,
    > = Default::default();
    let steps_of = |a: &[u8], b: &[u8], r: [usize; 4]| -> Vec<f64> {
        let mut out = vec![];
        for sy in -reach..=reach {
            for sx in -reach..=reach {
                let (mut sum, mut n) = (0u64, 0u64);
                for y in r[1]..r[3] {
                    let by = y as i32 + sy;
                    if by < 0 || by >= h as i32 {
                        continue;
                    }
                    for x in r[0]..r[2] {
                        let bx = x as i32 + sx;
                        if bx < 0 || bx >= w as i32 {
                            continue;
                        }
                        sum += u64::from(a[y * w + x].abs_diff(b[by as usize * w + bx as usize]));
                        n += 1;
                    }
                }
                out.push(if n == 0 {
                    f64::MAX
                } else {
                    sum as f64 / n as f64
                });
            }
        }
        out
    };
    let steps = |pair: usize, r: [usize; 4]| -> std::rc::Rc<Vec<f64>> {
        if let Some(v) = memo.borrow().get(&(pair, r)) {
            return v.clone();
        }
        let v = std::rc::Rc::new(steps_of(&planes[pair], &planes[pair + 1], r));
        memo.borrow_mut().insert((pair, r), v.clone());
        v
    };
    let zero = ((2 * reach + 1) * reach + reach) as usize;
    // Whether a side's straight edge is there in one frame: one line
    // (within reach of where the steady edges put it, the same line all
    // along) with a step along at least half of it. A cut to another shot
    // has none. Read once per frame and line.
    let seen_at: std::cell::RefCell<
        std::collections::HashMap<(usize, (bool, usize, usize, usize)), bool>,
    > = Default::default();
    let present = |f: usize, line: (bool, usize, usize, usize)| -> bool {
        if let Some(v) = seen_at.borrow().get(&(f, line)) {
            return *v;
        }
        let (vertical, at, from, to) = line;
        let l = &planes[f];
        let px = |x: usize, y: usize| i32::from(l[y * w + x]);
        let to = to.min(if vertical { h - 1 } else { w - 1 });
        let n = (to - from + 1) as f64;
        let cover = |a: usize| {
            (from..=to)
                .filter(|&t| {
                    if vertical {
                        a >= 1 && a + 1 < w && (px(a + 1, t) - px(a - 1, t)).abs() >= STEP
                    } else {
                        a >= 1 && a + 1 < h && (px(t, a + 1) - px(t, a - 1)).abs() >= STEP
                    }
                })
                .count() as f64
                / n
        };
        let r = reach as usize;
        let best = (at.saturating_sub(r)..=at + r)
            .map(cover)
            .fold(0., f64::max);
        // …and it stands out from the lines beside it: busy texture (a
        // patterned dress under subtitles, w260) steps on every line alike.
        let beside: Vec<f64> = [
            at.checked_sub(r + 3),
            at.checked_sub(r + 2),
            Some(at + r + 2),
            Some(at + r + 3),
        ]
        .into_iter()
        .flatten()
        .filter(|&a| a >= 1 && a + 1 < if vertical { w } else { h })
        .map(cover)
        .collect();
        let around = if beside.is_empty() {
            0.
        } else {
            beside.iter().sum::<f64>() / beside.len() as f64
        };
        let v = best >= 0.5 && best >= around + 0.2;
        seen_at.borrow_mut().insert((f, line), v);
        v
    };
    // Its own video (w260): on every side of it that isn't the frame's edge,
    // what plays just inside and just outside do not move as one picture.
    // Between two frames, one picture (a still room, a hand-held shot, a
    // speaker beside a pot) is matched on both sides by one shift; an inset
    // is not: its picture shifts apart from the one around it, or changes on
    // its own while that holds still, or both change past any shift while
    // its edge holds where it was. A speaker moving beside a still object
    // shows on one side only, never all round.
    let own_video = |r: &[usize; 4]| {
        let [x0, y0, x1, y1] = *r;
        let pad = 2usize;
        let ring = ((x1 - x0).min(y1 - y0) / 6).max(4);
        if x1 - x0 < 2 * (pad + ring) || y1 - y0 < 2 * (pad + ring) {
            return false;
        }
        // (inside, outside) strips along each side with room beyond it, and
        // the side's line (vertical, at, from, to).
        let mut sides: Vec<([usize; 4], [usize; 4], (bool, usize, usize, usize))> = vec![];
        if x0 >= ring + pad {
            sides.push((
                [x0 + pad, y0, x0 + pad + ring, y1],
                [x0 - pad - ring, y0, x0 - pad, y1],
                (true, x0, y0, y1),
            ));
        }
        if x1 + pad + ring < w {
            sides.push((
                [x1 - pad - ring, y0, x1 - pad, y1],
                [x1 + pad, y0, x1 + pad + ring, y1],
                (true, x1, y0, y1),
            ));
        }
        if y0 >= ring + pad {
            sides.push((
                [x0, y0 + pad, x1, y0 + pad + ring],
                [x0, y0 - pad - ring, x1, y0 - pad],
                (false, y0, x0, x1),
            ));
        }
        if y1 + pad + ring < h {
            sides.push((
                [x0, y1 - pad - ring, x1, y1 - pad],
                [x0, y1 + pad, x1, y1 + pad + ring],
                (false, y1, x0, x1),
            ));
        }
        // Every side: its edge there in most pairs of frames (it persists),
        // and across those the two sides apart in most.
        let pairs = planes.len() - 1;
        sides.len() >= 2
            && sides.iter().all(|(inner, outer, line)| {
                let seen: Vec<usize> = (0..pairs)
                    .filter(|&k| present(k, *line) && present(k + 1, *line))
                    .collect();
                if 2 * seen.len() < pairs {
                    return false;
                }
                let apart = seen
                    .iter()
                    .filter(|&&k| {
                        let (si, so) = (steps(k, *inner), steps(k, *outer));
                        // Both sides holding still is one still picture.
                        if si[zero].max(so[zero]) < STILL {
                            return false;
                        }
                        // One shift doesn't match both sides as well as each
                        // its own (they move apart); or each changed past any
                        // shift (a new picture on both sides of an edge that
                        // held); or one changed while the other all but held.
                        let best = |v: &[f64]| v.iter().copied().fold(f64::MAX, f64::min);
                        let (bi, bo) = (best(&si), best(&so));
                        let joint = si
                            .iter()
                            .zip(so.iter())
                            .map(|(a, b)| (a + b) / 2.)
                            .fold(f64::MAX, f64::min);
                        let sep = (bi + bo) / 2.;
                        let (more, less) = (bi.max(bo), bi.min(bo).max(HOLDS));
                        joint > sep + (0.15 * sep).max(0.5)
                            || (bi > NEW && bo > NEW)
                            || (more > NEW / 2. && more > 2.5 * less)
                    })
                    .count();
                2 * apart > seen.len()
            })
    };
    // Best first, the ones overlapping one kept passed over before the
    // (costlier) read of what plays in them.
    let mut kept: Vec<[usize; 4]> = vec![];
    for (r, _) in found {
        let overlaps = kept
            .iter()
            .any(|k| r[0] < k[2] && k[0] < r[2] && r[1] < k[3] && k[1] < r[3]);
        if !overlaps && own_video(&r) {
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

    /// Eight frames of a real-footage set: the repo's public ones by name,
    /// or a folder of private ones (private clips stay out of the repo).
    fn real(dir: &std::path::Path) -> Vec<(Vec<u8>, u32, u32)> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "jpg"))
            .collect();
        names.sort();
        names
            .iter()
            .map(|p| {
                let image = image::open(p).unwrap().to_rgba8();
                let (w, h) = image.dimensions();
                (image.into_raw(), w, h)
            })
            .collect()
    }
    fn public(set: &str) -> Vec<(Vec<u8>, u32, u32)> {
        real(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/real-footage")
                .join(set),
        )
    }
    fn near(found: &[f64; 4], want: [f64; 4], by: f64) -> bool {
        found.iter().zip(want).all(|(a, b)| (a - b).abs() <= by)
    }

    /// A real call laid over real footage is found where it sits: one with
    /// its own cuts over a still studio, one still over a film that cuts
    /// and moves around it.
    #[test]
    fn a_real_inset_is_found_where_it_sits() {
        let found = detect(&public("inset-cuts"));
        assert_eq!(found.len(), 1, "{found:?}");
        // Laid at 1300–1860 × 685–1000 of 1920×1080; its right side is
        // within reach of the frame's edge.
        assert!(
            near(&found[0], [0.677, 0.634, 0.969, 0.926], 0.035),
            "{found:?}"
        );
        let found = detect(&public("inset-still"));
        assert_eq!(found.len(), 1, "{found:?}");
        // Laid at 60–700 × 60–420: its top is 16 px from the frame's.
        assert!(
            near(&found[0], [0.031, 0.056, 0.365, 0.389], 0.06),
            "{found:?}"
        );
    }

    /// Real footage with no inset has none (w260): a hand-held space
    /// station interview with a suit beside the speaker, a still webcam
    /// room with a framed picture and a cut to a title card, and an
    /// interview with burnt-in subtitles (text, kept clear of as text).
    #[test]
    fn real_footage_without_an_inset_has_none() {
        for set in ["none-station", "none-wall-photo", "none-subtitles"] {
            assert_eq!(detect(&public(set)), Vec::<[f64; 4]>::new(), "{set}");
        }
    }

    /// Private clips, when their frames are on this machine
    /// (`PM_PRIVATE_FRAMES`, folders `selfie-deck` and `inset-overlay`): a selfie on
    /// a roof deck has none (a shed and a plant pot were taken for one), a
    /// walking street piece with a call at the lower right has it.
    #[test]
    fn private_clips_read_right() {
        let Some(root) = std::env::var_os("PM_PRIVATE_FRAMES").map(std::path::PathBuf::from) else {
            eprintln!("PM_PRIVATE_FRAMES unset: private clips are not checked");
            return;
        };
        assert_eq!(
            detect(&real(&root.join("selfie-deck"))),
            Vec::<[f64; 4]>::new()
        );
        let found = detect(&real(&root.join("inset-overlay")));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(near(&found[0], [0.64, 0.67, 0.944, 1.0], 0.03), "{found:?}");
    }

    #[test]
    fn too_few_frames_tell_nothing() {
        assert!(detect(&public("inset-cuts")[..3]).is_empty());
    }
}
