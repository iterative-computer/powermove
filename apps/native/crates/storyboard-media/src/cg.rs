//! CoreGraphics and ImageIO helpers: pictures drawn into BGRA bitmaps in
//! sRGB (ColorSync converts from whatever space the picture is in), and the
//! JPEG and PNG files the disk cache keeps.
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGInterpolationQuality, kCGColorSpaceSRGB,
};
use objc2_image_io::{CGImageDestination, CGImageSource};
use std::io;
use std::path::Path;

/// The largest bitmap any picture is drawn into (16384², 1 GiB of BGRA):
/// past this a file is refused rather than allowed to exhaust memory.
const MAX_PIXELS: usize = 16384 * 16384;

/// Pixels in memory: BGRA, premultiplied, display-encoded sRGB, top-down,
/// `width * 4` bytes a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bitmap {
    pub width: usize,
    pub height: usize,
    pub bytes: Vec<u8>,
}

impl Bitmap {
    pub fn new(width: usize, height: usize) -> Option<Self> {
        (width > 0 && height > 0 && width.checked_mul(height)? <= MAX_PIXELS).then(|| Self {
            width,
            height,
            bytes: vec![0; width * height * 4],
        })
    }

    /// The pixel at `(x, y)` as `[b, g, r, a]`.
    #[cfg(test)]
    pub fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.width + x) * 4;
        [
            self.bytes[i],
            self.bytes[i + 1],
            self.bytes[i + 2],
            self.bytes[i + 3],
        ]
    }

    /// Draws `f` into these pixels through a CoreGraphics context in sRGB.
    pub fn draw(&mut self, f: impl FnOnce(&CGContext)) -> Option<()> {
        let space = srgb()?;
        // SAFETY: `bytes` is width * height * 4 bytes and outlives the
        // context, which is dropped before this returns.
        let context = unsafe {
            CGBitmapContextCreate(
                self.bytes.as_mut_ptr().cast(),
                self.width,
                self.height,
                8,
                self.width * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
        }?;
        CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
        f(&context);
        Some(())
    }

    /// A CoreGraphics image of these pixels (a copy), for encoding.
    pub fn image(&self) -> Option<CFRetained<CGImage>> {
        let space = srgb()?;
        let mut bytes = self.bytes.clone();
        // SAFETY: as in `draw`; the image copies the pixels before the
        // buffer is dropped.
        let context = unsafe {
            CGBitmapContextCreate(
                bytes.as_mut_ptr().cast(),
                self.width,
                self.height,
                8,
                self.width * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
        }?;
        CGBitmapContextCreateImage(Some(&context))
    }
}

pub(crate) fn srgb() -> Option<CFRetained<CGColorSpace>> {
    // SAFETY: a constant colour space name.
    CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
}

pub(crate) fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}

/// `image` drawn at `size` (its own when `None`) into a new bitmap.
pub(crate) fn bitmap(image: &CGImage, size: Option<(usize, usize)>) -> Option<Bitmap> {
    let (w, h) = size.unwrap_or((CGImage::width(Some(image)), CGImage::height(Some(image))));
    let mut bitmap = Bitmap::new(w, h)?;
    bitmap.draw(|context| {
        CGContext::draw_image(Some(context), rect(0., 0., w as f64, h as f64), Some(image));
    })?;
    Some(bitmap)
}

/// A CoreFoundation dictionary of options.
pub(crate) fn options(
    pairs: &[(&CFString, &CFType)],
) -> CFRetained<CFDictionary<CFString, CFType>> {
    let keys: Vec<&CFString> = pairs.iter().map(|(k, _)| *k).collect();
    let values: Vec<&CFType> = pairs.iter().map(|(_, v)| *v).collect();
    CFDictionary::from_slices(&keys, &values)
}

pub(crate) fn yes() -> &'static CFType {
    CFBoolean::new(true)
}

pub(crate) fn no() -> &'static CFType {
    CFBoolean::new(false)
}

pub(crate) fn number(value: f64) -> CFRetained<CFNumber> {
    CFNumber::new_f64(value)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Format {
    Jpeg,
    Png,
}

/// Encodes `image` to `path` (JPEG at quality 0.85, or PNG).
pub(crate) fn write(image: &CGImage, path: &Path, format: Format) -> io::Result<()> {
    let url = CFURL::from_file_path(path).ok_or_else(|| io::Error::other("bad path"))?;
    let kind = CFString::from_static_str(match format {
        Format::Jpeg => "public.jpeg",
        Format::Png => "public.png",
    });
    // SAFETY: a file URL and a type identifier.
    let destination = unsafe { CGImageDestination::with_url(&url, &kind, 1, None) }
        .ok_or_else(|| io::Error::other("ImageIO can't write this file"))?;
    let quality = number(0.85);
    // SAFETY: a constant key.
    let properties = options(&[(
        unsafe { objc2_image_io::kCGImageDestinationLossyCompressionQuality },
        &quality,
    )]);
    // SAFETY: a live image and a dictionary of ImageIO properties.
    unsafe { destination.add_image(image, Some(properties.as_ref())) };
    // SAFETY: one image was added.
    if unsafe { destination.finalize() } {
        Ok(())
    } else {
        Err(io::Error::other("ImageIO couldn't finish the file"))
    }
}

/// The first picture in an image file, decoded whole.
pub(crate) fn read(path: &Path) -> Option<CFRetained<CGImage>> {
    let url = CFURL::from_file_path(path)?;
    // SAFETY: a file URL, no options.
    let source = unsafe { CGImageSource::with_url(&url, None) }?;
    // SAFETY: index 0 of a source; ImageIO answers None for an empty one.
    unsafe { source.image_at_index(0, None) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmaps_are_bgra_premultiplied_srgb_and_survive_the_cache_formats() {
        let mut picture = Bitmap::new(4, 2).unwrap();
        picture
            .draw(|c| {
                CGContext::set_rgb_fill_color(Some(c), 1., 0., 0., 1.);
                CGContext::fill_rect(Some(c), rect(0., 0., 2., 2.));
                CGContext::set_rgb_fill_color(Some(c), 0., 0., 1., 0.5);
                CGContext::fill_rect(Some(c), rect(2., 0., 2., 2.));
            })
            .unwrap();
        assert_eq!(picture.at(0, 0), [0, 0, 255, 255]);
        let blue = picture.at(3, 1);
        assert!(
            blue[0].abs_diff(128) <= 1
                && blue[1] == 0
                && blue[2] == 0
                && blue[3].abs_diff(128) <= 1,
            "{blue:?}"
        );
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("p.png");
        write(&picture.image().unwrap(), &png, Format::Png).unwrap();
        let back = bitmap(&read(&png).unwrap(), None).unwrap();
        assert_eq!(back.at(0, 0), [0, 0, 255, 255]);
        let half = back.at(3, 1);
        assert!(
            half[0].abs_diff(128) <= 1 && half[3].abs_diff(128) <= 1,
            "{half:?}"
        );
        let jpeg = dir.path().join("p.jpg");
        write(&picture.image().unwrap(), &jpeg, Format::Jpeg).unwrap();
        assert!(read(&jpeg).is_some());
        assert!(Bitmap::new(0, 4).is_none());
        assert!(Bitmap::new(100_000, 100_000).is_none());
    }
}
