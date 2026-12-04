//! The picture behind a caption (w260): how light, dark and busy a region of
//! the frames is, so captions get a shadow or a backplate only where the text
//! would not read without one (cinematic captions were faint over a grey
//! jacket; white words over a white spacesuit vanish).

/// Per region of each frame: `[lo, hi, mean, spread]` of the WCAG relative
/// luminance (0–1) inside it; lo and hi are the 10th and 90th percentiles,
/// spread the standard deviation (how busy the picture is). Regions are
/// `[x0, y0, x1, y1]` fractions of the frame; one that falls outside the
/// frame reads as black (the composition's background).
pub fn regions(frames: &[(Vec<u8>, u32, u32)], regions: &[[f64; 4]]) -> Vec<Vec<[f64; 4]>> {
    let table: Vec<f64> = (0..256)
        .map(|v| {
            let c = f64::from(v) / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
        .collect();
    frames
        .iter()
        .map(|(pixels, w, h)| {
            let (w, h) = (*w as usize, *h as usize);
            regions
                .iter()
                .map(|r| {
                    let x0 = ((r[0].clamp(0., 1.) * w as f64) as usize).min(w);
                    let x1 = ((r[2].clamp(0., 1.) * w as f64).ceil() as usize).min(w);
                    let y0 = ((r[1].clamp(0., 1.) * h as f64) as usize).min(h);
                    let y1 = ((r[3].clamp(0., 1.) * h as f64).ceil() as usize).min(h);
                    let mut all =
                        Vec::with_capacity((x1.saturating_sub(x0)) * (y1.saturating_sub(y0)));
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let i = (y * w + x) * 4;
                            let Some(p) = pixels.get(i..i + 3) else {
                                continue;
                            };
                            all.push(
                                0.2126 * table[p[0] as usize]
                                    + 0.7152 * table[p[1] as usize]
                                    + 0.0722 * table[p[2] as usize],
                            );
                        }
                    }
                    if all.is_empty() {
                        return [0.; 4];
                    }
                    all.sort_by(f64::total_cmp);
                    let n = all.len();
                    let mean = all.iter().sum::<f64>() / n as f64;
                    let spread =
                        (all.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
                    [all[n / 10], all[(9 * n / 10).min(n - 1)], mean, spread]
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(name: &str) -> (Vec<u8>, u32, u32) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/real-footage/backdrops")
            .join(name);
        let image = image::open(path).unwrap().to_rgba8();
        let (w, h) = image.dimensions();
        (image.into_raw(), w, h)
    }

    /// The cinematic preset's band on a 1920×1080 frame.
    const BAND: [f64; 4] = [0.16, 0.796, 0.84, 0.91];

    #[test]
    fn the_picture_under_a_caption_reads_light_dark_or_busy() {
        let read = |name: &str| regions(&[frame(name)], &[BAND])[0][0];
        // A white spacesuit and stowage bags: light.
        let suit = read("light-suit.jpg");
        assert!(suit[1] > 0.35, "{suit:?}");
        // A grey tweed jacket in a lit studio: light enough to wash out thin
        // white words (the cinematic preset's).
        let jacket = read("mid-jacket.jpg");
        assert!(jacket[1] > 0.18 && jacket[1] < 0.3, "{jacket:?}");
        // A dim room: dark.
        let room = read("dark-room.jpg");
        assert!(room[1] < 0.13, "{room:?}");
        // People on a sunlit tarmac: busy.
        let tarmac = read("busy-tarmac.jpg");
        assert!(
            tarmac[3] > 0.15 && tarmac[3] > 4. * room[3],
            "{tarmac:?} {room:?}"
        );
    }

    /// A name banner wiping in from the left over the same camera (the
    /// Iskander interview, source 120.06–120.50 s): read under the box the
    /// text reader gives, to the frame's left edge, the picture leaves how it
    /// was on the frame the plate first shows (120.18 s), the reframer's
    /// threshold (4% of the change, at least 0.005) catches that frame, and
    /// nothing before it. The reader's own box alone catches it later.
    #[test]
    fn a_banner_wiping_in_shows_under_its_box_from_its_first_frame() {
        let frames: Vec<_> = (0..8)
            .map(|k| {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(format!("tests/fixtures/real-footage/banner-wipe/{k:02}.jpg"));
                let image = image::open(path).unwrap().to_rgba8();
                let (w, h) = image.dimensions();
                (image.into_raw(), w, h)
            })
            .collect();
        let first = |region: [f64; 4]| {
            let v: Vec<f64> = regions(&frames, &[region]).iter().map(|r| r[0][2]).collect();
            let step = (v[7] - v[0]).abs();
            let tol = (0.04 * step).max(0.005);
            (v.iter().position(|x| (x - v[0]).abs() > tol), v)
        };
        let (edge, v) = first([0., 0.621, 0.501, 0.804]);
        assert_eq!(edge, Some(2), "{v:?}");
        let (text_only, v) = first([0.124, 0.621, 0.501, 0.804]);
        assert!(text_only.is_some_and(|k| k > 2), "{v:?}");
    }

    #[test]
    fn a_region_off_the_frame_reads_black() {
        let r = regions(&[frame("light-suit.jpg")], &[[1.2, 0.5, 1.5, 0.9]]);
        assert_eq!(r[0][0], [0.; 4]);
    }
}
