//! Faces in sampled frames, by the system's face detector (Vision's face
//! rectangles): captions keep clear of them as they do of insets (w230: a
//! band moved clear of an inset landed on the guest's mouth).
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

/// What a Vision rectangle request (faces, text) finds in one RGBA8 frame:
/// `[x0, y0, x1, y1]` as fractions of the frame from the top left. Empty
/// when the detector isn't there or fails.
#[cfg(target_os = "macos")]
fn in_frame(pixels: &[u8], w: u32, h: u32, request: &std::ffi::CStr) -> Vec<[f64; 4]> {
    let (w, h) = (w as usize, h as usize);
    if w < 16 || h < 16 || pixels.len() < w * h * 4 {
        return vec![];
    }
    let mut copy = pixels[..w * h * 4].to_vec();
    let Some(space) = CGColorSpace::with_name(Some(unsafe { objc2_core_graphics::kCGColorSpaceSRGB })) else {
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
    let (Some(handler_class), Some(request_class)) = (
        AnyClass::get(c"VNImageRequestHandler"),
        AnyClass::get(request),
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
        let requests = NSArray::from_retained_slice(&[request.clone()]);
        let mut error: *mut AnyObject = std::ptr::null_mut();
        let ok: Bool = objc2::msg_send![&*handler, performRequests: &*requests, error: &mut error];
        if !ok.as_bool() {
            return vec![];
        }
        let results: Option<Retained<NSArray<AnyObject>>> = objc2::msg_send![&*request, results];
        let Some(results) = results else {
            return vec![];
        };
        results
            .iter()
            .map(|face| {
                // Normalized, origin at the bottom left.
                let b: NSRect = objc2::msg_send![&*face, boundingBox];
                let (x0, x1) = (b.origin.x, b.origin.x + b.size.width);
                let (y0, y1) = (1. - (b.origin.y + b.size.height), 1. - b.origin.y);
                [x0.clamp(0., 1.), y0.clamp(0., 1.), x1.clamp(0., 1.), y1.clamp(0., 1.)]
            })
            .filter(|r| r[2] > r[0] && r[3] > r[1])
            .collect()
    }
}

#[cfg(not(target_os = "macos"))]
fn in_frame(_: &[u8], _: u32, _: u32, _: &std::ffi::CStr) -> Vec<[f64; 4]> {
    vec![]
}

/// Faces across `frames` (RGBA8): one rectangle per face, the union of
/// where it sat in the frames it was found in, largest first.
/// Faces in one RGBA8 frame, as found (no merging across frames).
pub(crate) fn in_one(pixels: &[u8], w: u32, h: u32) -> Vec<[f64; 4]> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| in_frame(pixels, w, h, c"VNDetectFaceRectanglesRequest"))).unwrap_or_default()
}
/// People's upper bodies in one RGBA8 frame (head and shoulders): the
/// subject of a shot where no face is found (w260: a speaker turned side-on).
pub(crate) fn bodies_in_one(pixels: &[u8], w: u32, h: u32) -> Vec<[f64; 4]> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        in_frame(pixels, w, h, c"VNDetectHumanRectanglesRequest")
    }))
    .unwrap_or_default()
}
pub fn detect(frames: &[(Vec<u8>, u32, u32)]) -> Vec<[f64; 4]> {
    let found: Vec<[f64; 4]> = frames
        .iter()
        .flat_map(|(pixels, w, h)| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| in_frame(pixels, *w, *h, c"VNDetectFaceRectanglesRequest")))
                .unwrap_or_default()
        })
        .collect();
    merge(found)
}

/// Text in each frame (Vision's text rectangles): the lines of text found,
/// `[x0, y0, x1, y1]` fractions of the frame, per frame.
pub fn text(frames: &[(Vec<u8>, u32, u32)]) -> Vec<Vec<[f64; 4]>> {
    frames
        .iter()
        .map(|(pixels, w, h)| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| in_frame(pixels, *w, *h, c"VNDetectTextRectanglesRequest")))
                .unwrap_or_default()
        })
        .collect()
}

/// Overlapping rectangles become one (their union).
fn merge(found: Vec<[f64; 4]>) -> Vec<[f64; 4]> {
    let mut merged: Vec<[f64; 4]> = vec![];
    for r in found {
        let mut r = r;
        while let Some(i) = merged
            .iter()
            .position(|m| r[0] < m[2] && m[0] < r[2] && r[1] < m[3] && m[1] < r[3])
        {
            let m = merged.remove(i);
            r = [r[0].min(m[0]), r[1].min(m[1]), r[2].max(m[2]), r[3].max(m[3])];
        }
        merged.push(r);
    }
    merged.sort_by(|a, b| ((b[2] - b[0]) * (b[3] - b[1])).total_cmp(&((a[2] - a[0]) * (a[3] - a[1]))));
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_boxes_merge_and_a_blank_frame_has_no_faces() {
        let m = merge(vec![[0.1, 0.1, 0.3, 0.3], [0.2, 0.2, 0.4, 0.4], [0.7, 0.7, 0.8, 0.8]]);
        assert_eq!(m, vec![[0.1, 0.1, 0.4, 0.4], [0.7, 0.7, 0.8, 0.8]]);
        assert!(detect(&[(vec![0; 64 * 64 * 4], 64, 64)]).is_empty());
    }
}
