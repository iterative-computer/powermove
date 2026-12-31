//! What is drawn over footage, read from sampled frames (w252: a 9:16 fill
//! cut burnt-in subtitles, a name banner and a location tag in half, and our
//! captions landed on top of them).
//!
//! - Text: the system's text-rectangle detector (Vision), which finds lines
//!   of text in any script without reading them; boxes on one line are joined.
//! - Graphics: across frames where the picture changes, the pixels that hold
//!   still and carry edges (a logo, a channel bug, a tag's icon). A shot that
//!   never changes tells nothing apart, so it finds none there.
#[cfg(target_os = "macos")]
use objc2::{
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool},
};
#[cfg(target_os = "macos")]
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSArray, NSDictionary, NSRect};

#[cfg(target_os = "macos")]
#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

/// Text boxes in one RGBA8 frame, joined into lines: `[x0, y0, x1, y1]`
/// fractions of the frame from the top left. Empty when the detector isn't
/// there or fails.
pub fn text_lines(pixels: &[u8], w: u32, h: u32) -> Vec<[f64; 4]> {
    let boxes = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| detect_text(pixels, w, h)))
        .unwrap_or_default();
    join_lines(boxes)
}

#[cfg(not(target_os = "macos"))]
fn detect_text(_: &[u8], _: u32, _: u32) -> Vec<[f64; 4]> {
    vec![]
}
#[cfg(target_os = "macos")]
fn detect_text(pixels: &[u8], w: u32, h: u32) -> Vec<[f64; 4]> {
    let (w, h) = (w as usize, h as usize);
    if w < 16 || h < 16 || pixels.len() < w * h * 4 {
        return vec![];
    }
    let mut copy = pixels[..w * h * 4].to_vec();
    let Some(space) =
        CGColorSpace::with_name(Some(unsafe { objc2_core_graphics::kCGColorSpaceSRGB }))
    else {
        return vec![];
    };
    // The buffer outlives the context; the image copies it.
    let Some(context) = (unsafe {
        CGBitmapContextCreate(
            copy.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }) else {
        return vec![];
    };
    let Some(image) = CGBitmapContextCreateImage(Some(&context)) else {
        return vec![];
    };
    // Both detectors (w252: the rectangle detector alone missed burnt-in
    // subtitles in most frames; the recognizer finds the lines it can read,
    // the rectangle detector lines in any script).
    let (Some(handler_class), Some(request_class), recognize_class) = (
        AnyClass::get(c"VNImageRequestHandler"),
        AnyClass::get(c"VNDetectTextRectanglesRequest"),
        AnyClass::get(c"VNRecognizeTextRequest"),
    ) else {
        return vec![];
    };
    unsafe {
        let options = NSDictionary::<AnyObject, AnyObject>::new();
        let alloc: Allocated<AnyObject> = objc2::msg_send![handler_class, alloc];
        let handler: Option<Retained<AnyObject>> =
            objc2::msg_send![alloc, initWithCGImage: &*image, options: &*options];
        let Some(handler) = handler else {
            return vec![];
        };
        let request: Option<Retained<AnyObject>> = objc2::msg_send![request_class, new];
        let Some(request) = request else {
            return vec![];
        };
        let mut all = vec![request.clone()];
        if let Some(class) = recognize_class {
            let read: Option<Retained<AnyObject>> = objc2::msg_send![class, new];
            if let Some(read) = read {
                // Fast: where lines are, not every letter right.
                let _: () = objc2::msg_send![&*read, setRecognitionLevel: 1isize];
                let _: () = objc2::msg_send![&*read, setUsesLanguageCorrection: Bool::NO];
                all.push(read);
            }
        }
        let requests = NSArray::from_retained_slice(&all);
        let mut error: *mut AnyObject = std::ptr::null_mut();
        let ok: Bool = objc2::msg_send![&*handler, performRequests: &*requests, error: &mut error];
        if !ok.as_bool() {
            return vec![];
        }
        let mut out = vec![];
        for request in &all {
            let results: Option<Retained<NSArray<AnyObject>>> = objc2::msg_send![&**request, results];
            let Some(results) = results else { continue };
            out.extend(
                results
                    .iter()
                    .map(|t| {
                        // Normalized, origin at the bottom left.
                        let b: NSRect = objc2::msg_send![&*t, boundingBox];
                        let (x0, x1) = (b.origin.x, b.origin.x + b.size.width);
                        let (y0, y1) = (1. - (b.origin.y + b.size.height), 1. - b.origin.y);
                        [x0.clamp(0., 1.), y0.clamp(0., 1.), x1.clamp(0., 1.), y1.clamp(0., 1.)]
                    })
                    .filter(|r| r[2] > r[0] && r[3] > r[1]),
            );
        }
        out
    }
}

/// Boxes that share a line (they overlap by half the shorter one's height)
/// and sit within a line's height of each other become one box.
pub fn join_lines(mut boxes: Vec<[f64; 4]>) -> Vec<[f64; 4]> {
    boxes.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut lines: Vec<[f64; 4]> = vec![];
    for b in boxes {
        let hit = lines.iter().position(|l| {
            let overlap = l[3].min(b[3]) - l[1].max(b[1]);
            let shorter = (l[3] - l[1]).min(b[3] - b[1]);
            let height = (l[3] - l[1]).max(b[3] - b[1]);
            overlap >= 0.5 * shorter && b[0] - l[2] <= 1.2 * height && l[0] - b[2] <= 1.2 * height
        });
        match hit {
            Some(i) => {
                let l = &mut lines[i];
                *l = [l[0].min(b[0]), l[1].min(b[1]), l[2].max(b[2]), l[3].max(b[3])];
            }
            None => lines.push(b),
        }
    }
    lines.sort_by(|a, b| a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0])));
    lines
}

/// The side of the grid graphics are found on (the longer edge).
const GRID: usize = 160;
/// A pixel holds still when its level moves less than this (0–255) across
/// the frames.
const STILL: f32 = 5.;
/// The picture changes when its pixels move this much on average.
const CHANGING: f32 = 18.;
/// An edge in the mean picture: a step of this much (0–255).
const EDGE: f32 = 28.;
/// The fewest frames that tell a still graphic from a still picture.
const FEWEST: usize = 4;

/// Graphics over the footage across `frames` (RGBA8, all one size): boxes
/// of pixels that hold still with edges in them while the rest of the
/// picture changes, as fractions of the frame, largest first.
pub fn graphics(frames: &[(Vec<u8>, u32, u32)]) -> Vec<[f64; 4]> {
    let Some(&(_, w, h)) = frames.first() else {
        return vec![];
    };
    let (w, h) = (w as usize, h as usize);
    let frames: Vec<&Vec<u8>> = frames
        .iter()
        .filter(|(p, fw, fh)| *fw as usize == w && *fh as usize == h && p.len() >= w * h * 4)
        .map(|(p, _, _)| p)
        .collect();
    if frames.len() < FEWEST || w < 16 || h < 16 {
        return vec![];
    }
    let (gw, gh) = if w >= h { (GRID, (GRID * h / w).max(8)) } else { ((GRID * w / h).max(8), GRID) };
    // Each frame's luma on the grid (box-averaged).
    let grids: Vec<Vec<f32>> = frames
        .iter()
        .map(|p| {
            let mut g = vec![0f32; gw * gh];
            let mut n = vec![0f32; gw * gh];
            for y in 0..h {
                let gy = y * gh / h;
                for x in 0..w {
                    let i = (y * w + x) * 4;
                    let l = 0.299 * p[i] as f32 + 0.587 * p[i + 1] as f32 + 0.114 * p[i + 2] as f32;
                    let c = gy * gw + x * gw / w;
                    g[c] += l;
                    n[c] += 1.;
                }
            }
            g.iter().zip(&n).map(|(s, c)| s / c.max(1.)).collect()
        })
        .collect();
    let k = grids.len() as f32;
    let mean: Vec<f32> = (0..gw * gh).map(|c| grids.iter().map(|g| g[c]).sum::<f32>() / k).collect();
    // How far each cell moves from its mean (the largest move across frames).
    let spread: Vec<f32> = (0..gw * gh)
        .map(|c| grids.iter().map(|g| (g[c] - mean[c]).abs()).fold(0., f32::max))
        .collect();
    let changing = spread.iter().sum::<f32>() / spread.len() as f32;
    if changing < CHANGING {
        return vec![];
    }
    let edge = |x: usize, y: usize| {
        let at = |x: usize, y: usize| mean[y * gw + x];
        let dx = (at((x + 1).min(gw - 1), y) - at(x.saturating_sub(1), y)).abs();
        let dy = (at(x, (y + 1).min(gh - 1)) - at(x, y.saturating_sub(1))).abs();
        dx.max(dy)
    };
    let mut on = vec![false; gw * gh];
    for y in 0..gh {
        for x in 0..gw {
            on[y * gw + x] = spread[y * gw + x] < STILL && edge(x, y) >= EDGE;
        }
    }
    // Close small gaps (a graphic's edges, not its flat inside), then group.
    let mut grown = on.clone();
    for y in 0..gh {
        for x in 0..gw {
            if on[y * gw + x] {
                for yy in y.saturating_sub(2)..=(y + 2).min(gh - 1) {
                    for xx in x.saturating_sub(2)..=(x + 2).min(gw - 1) {
                        grown[yy * gw + xx] = true;
                    }
                }
            }
        }
    }
    let mut seen = vec![false; gw * gh];
    let mut out = vec![];
    for start in 0..gw * gh {
        if !grown[start] || seen[start] {
            continue;
        }
        let (mut x0, mut y0, mut x1, mut y1, mut cells, mut edges) = (gw, gh, 0, 0, 0usize, 0usize);
        let mut stack = vec![start];
        seen[start] = true;
        while let Some(c) = stack.pop() {
            let (x, y) = (c % gw, c / gw);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            cells += 1;
            edges += on[c] as usize;
            for (nx, ny) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                if nx < gw && ny < gh && grown[ny * gw + nx] && !seen[ny * gw + nx] {
                    seen[ny * gw + nx] = true;
                    stack.push(ny * gw + nx);
                }
            }
        }
        let (bw, bh) = (x1 + 1 - x0, y1 + 1 - y0);
        // Big enough to be a graphic, small enough not to be the scenery
        // (a fifth of the frame at most), with real edges in it.
        if bw < 3 || bh < 3 || edges < 6 || bw * bh * 5 > gw * gh || cells * 3 < bw * bh {
            continue;
        }
        // The grown margin comes back off.
        let pad = 2.;
        let r = [
            ((x0 as f64 + pad) / gw as f64).clamp(0., 1.),
            ((y0 as f64 + pad) / gh as f64).clamp(0., 1.),
            ((x1 as f64 + 1. - pad) / gw as f64).clamp(0., 1.),
            ((y1 as f64 + 1. - pad) / gh as f64).clamp(0., 1.),
        ];
        if r[2] > r[0] && r[3] > r[1] {
            out.push(r);
        }
    }
    out.sort_by(|a, b| ((b[2] - b[0]) * (b[3] - b[1])).total_cmp(&((a[2] - a[0]) * (a[3] - a[1]))));
    out.truncate(8);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of `w`×`h` filled by `f(x, y) -> luma`.
    fn frame(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> (Vec<u8>, u32, u32) {
        let mut p = vec![255u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let v = f(x, y);
                let i = ((y * w + x) * 4) as usize;
                p[i..i + 3].copy_from_slice(&[v, v, v]);
            }
        }
        (p, w, h)
    }

    #[test]
    fn boxes_on_one_line_join_and_lines_apart_stay_apart() {
        let lines = join_lines(vec![
            [0.30, 0.80, 0.40, 0.85],
            [0.41, 0.805, 0.55, 0.85],
            [0.56, 0.80, 0.70, 0.852],
            [0.35, 0.88, 0.65, 0.93],
            [0.05, 0.05, 0.10, 0.08],
        ]);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[1], [0.30, 0.80, 0.70, 0.852]);
    }

    #[test]
    fn a_still_logo_over_a_changing_picture_is_found_and_a_still_shot_finds_nothing() {
        let (w, h) = (320, 180);
        // A bright square with a dark ring at the top right, over pictures
        // whose content moves frame to frame.
        let logo = |x: u32, y: u32| (260..300).contains(&x) && (10..40).contains(&y);
        let ring = |x: u32, y: u32| (255..305).contains(&x) && (5..45).contains(&y) && !logo(x, y);
        let frames: Vec<_> = (0..6u32)
            .map(|k| {
                frame(w, h, |x, y| {
                    if logo(x, y) {
                        250
                    } else if ring(x, y) {
                        10
                    } else {
                        (((x / 20 + y / 20 + k) % 2) * 180 + 30) as u8
                    }
                })
            })
            .collect();
        let found = graphics(&frames);
        assert!(!found.is_empty(), "the logo");
        let g = found[0];
        assert!(g[0] > 0.7 && g[1] < 0.15 && g[2] > 0.88 && g[3] < 0.3, "{found:?}");
        let still: Vec<_> = (0..6).map(|_| frame(w, h, |x, y| ((x / 20 + y / 20) % 2 * 200) as u8)).collect();
        assert!(graphics(&still).is_empty(), "a picture that never changes tells nothing apart");
    }
}
