//! The images a request follows, as every image model takes them: PNG,
//! JPEG or WebP, at most 2048 px on the long edge, and 19 MiB of base64 in
//! all (Nano Banana's limit, which every model is held to). A larger image
//! is sent scaled down: a PNG stays PNG, so a sketch keeps its lines, and a
//! photo is sent as JPEG. While they are still too large together, the
//! largest is made smaller. The same images always come out the same, so a
//! request sent again is the same request.
use super::{Code, Failure};
use image::{DynamicImage, ImageFormat, imageops::FilterType};
use std::borrow::Cow;

/// The longest edge a reference keeps.
const LONG_EDGE: u32 = 2048;
/// The long edge a reference is never made smaller than.
const SMALLEST_EDGE: u32 = 512;
/// The base64 one request's references may come to.
const BUDGET: usize = 19 << 20;
const JPEG_QUALITY: u8 = 90;

pub(crate) struct Reference {
    pub(crate) mime: &'static str,
    pub(crate) bytes: Vec<u8>,
}
impl std::fmt::Debug for Reference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reference")
            .field("mime", &self.mime)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

pub(crate) fn prepare(images: &[Vec<u8>]) -> Result<Vec<Reference>, Failure> {
    prepare_within(images, BUDGET)
}
fn prepare_within(images: &[Vec<u8>], budget: usize) -> Result<Vec<Reference>, Failure> {
    let mut sources = images
        .iter()
        .map(|bytes| Source::read(bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let mut sent = sources
        .iter_mut()
        .map(Source::first)
        .collect::<Result<Vec<_>, _>>()?;
    while sent
        .iter()
        .map(|r| r.bytes.len().div_ceil(3) * 4)
        .sum::<usize>()
        > budget
    {
        let largest = (0..sent.len())
            .max_by_key(|&i| sent[i].bytes.len())
            .unwrap_or_default();
        sent[largest] = sources[largest].smaller()?.ok_or_else(|| {
            Failure::new(
                Code::InvalidRequest,
                "These images are too large to send together. Use fewer or smaller images.",
            )
        })?;
    }
    Ok(sent)
}

/// One image as it was given, and how it is sent now.
struct Source<'a> {
    bytes: &'a [u8],
    format: ImageFormat,
    long: u32,
    decoded: Option<(DynamicImage, bool)>,
    /// The long edge it is sent at, and whether as JPEG.
    edge: u32,
    jpeg: bool,
}
impl<'a> Source<'a> {
    fn read(bytes: &'a [u8]) -> Result<Self, Failure> {
        let format = match image::guess_format(bytes) {
            Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) => format,
            _ => {
                return Err(Failure::new(
                    Code::InvalidRequest,
                    "Use PNG, JPEG or WebP images.",
                ));
            }
        };
        let (width, height) = image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
            .into_dimensions()
            .ok()
            .filter(|&(w, h)| w > 0 && h > 0)
            .ok_or_else(unreadable)?;
        let long = width.max(height);
        Ok(Self {
            bytes,
            format,
            long,
            decoded: None,
            edge: long.min(LONG_EDGE),
            jpeg: format == ImageFormat::Jpeg,
        })
    }
    /// The image as first sent: its own bytes when they fit.
    fn first(&mut self) -> Result<Reference, Failure> {
        if self.long <= LONG_EDGE {
            return Ok(Reference {
                mime: self.format.to_mime_type(),
                bytes: self.bytes.to_vec(),
            });
        }
        let opaque = self.decode()?.1;
        self.jpeg =
            self.format == ImageFormat::Jpeg || (self.format == ImageFormat::WebP && opaque);
        self.render()
    }
    /// The image one step smaller: as JPEG when nothing in it is
    /// transparent, then a quarter smaller at a time. None at the smallest.
    fn smaller(&mut self) -> Result<Option<Reference>, Failure> {
        let opaque = self.decode()?.1;
        if !self.jpeg && opaque {
            self.jpeg = true;
        } else if self.edge > SMALLEST_EDGE {
            self.edge = (self.edge * 3 / 4).max(SMALLEST_EDGE);
        } else {
            return Ok(None);
        }
        self.render().map(Some)
    }
    fn decode(&mut self) -> Result<&(DynamicImage, bool), Failure> {
        if self.decoded.is_none() {
            let image = image::load_from_memory_with_format(self.bytes, self.format)
                .map_err(|_| unreadable())?;
            let opaque = !image.color().has_alpha()
                || image.to_rgba8().pixels().all(|pixel| pixel.0[3] == u8::MAX);
            self.decoded = Some((image, opaque));
        }
        Ok(self.decoded.as_ref().expect("decoded above"))
    }
    fn render(&mut self) -> Result<Reference, Failure> {
        let (edge, jpeg) = (self.edge, self.jpeg);
        let (image, _) = self.decode()?;
        let sized = if image.width().max(image.height()) > edge {
            Cow::Owned(image.resize(edge, edge, FilterType::CatmullRom))
        } else {
            Cow::Borrowed(image)
        };
        let mut bytes = Vec::new();
        let written = if jpeg {
            DynamicImage::ImageRgb8(sized.to_rgb8()).write_with_encoder(
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY),
            )
        } else {
            sized.write_with_encoder(image::codecs::png::PngEncoder::new(&mut bytes))
        };
        written.map_err(|_| unreadable())?;
        Ok(Reference {
            mime: if jpeg { "image/jpeg" } else { "image/png" },
            bytes,
        })
    }
}

fn unreadable() -> Failure {
    Failure::new(Code::InvalidRequest, "One of the images couldn’t be read.")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A `width` by `height` PNG of a grainy gradient (which compresses
    /// as badly as a photo does), opaque unless `alpha`.
    pub(crate) fn noise(width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let mut seed = 0x2545_f491_u32;
        let image = image::RgbaImage::from_fn(width, height, |x, y| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let [r, g, b, a] = seed.to_le_bytes();
            let grain =
                |base: u32, n: u8| (base as i32 + i32::from(n % 49) - 24).clamp(0, 255) as u8;
            image::Rgba([
                grain(x * 255 / width, r),
                grain(y * 255 / height, g),
                grain(128, b),
                if alpha { 28 + a % 200 } else { u8::MAX },
            ])
        });
        let mut bytes = Vec::new();
        let image = if alpha {
            DynamicImage::ImageRgba8(image)
        } else {
            DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(image).to_rgb8())
        };
        image
            .write_with_encoder(image::codecs::png::PngEncoder::new(&mut bytes))
            .unwrap();
        bytes
    }
    pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb([240, 96, 25]),
        ))
        .write_with_encoder(image::codecs::png::PngEncoder::new(&mut bytes))
        .unwrap();
        bytes
    }
    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb([20, 30, 40]),
        ))
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut bytes, 80,
        ))
        .unwrap();
        bytes
    }
    fn size(reference: &Reference) -> (u32, u32) {
        image::load_from_memory(&reference.bytes)
            .map(|image| (image.width(), image.height()))
            .unwrap()
    }

    #[test]
    fn an_image_that_fits_is_sent_as_it_is() {
        let sketch = png(1600, 900);
        let photo = jpeg(2048, 1536);
        let sent = prepare(&[sketch.clone(), photo.clone()]).unwrap();
        assert_eq!((sent[0].mime, &sent[0].bytes), ("image/png", &sketch));
        assert_eq!((sent[1].mime, &sent[1].bytes), ("image/jpeg", &photo));
    }

    #[test]
    fn a_large_image_is_scaled_to_2048_keeping_a_sketch_png_and_a_photo_jpeg() {
        let sent = prepare(&[png(3000, 1500), jpeg(1800, 3600)]).unwrap();
        assert_eq!(sent[0].mime, "image/png");
        assert_eq!(size(&sent[0]), (2048, 1024));
        assert_eq!(sent[1].mime, "image/jpeg");
        assert_eq!(size(&sent[1]), (1024, 2048));
        // The same images come out the same: a request sent again matches.
        let again = prepare(&[png(3000, 1500), jpeg(1800, 3600)]).unwrap();
        assert_eq!(sent[0].bytes, again[0].bytes);
        assert_eq!(sent[1].bytes, again[1].bytes);
    }

    #[test]
    fn images_too_large_together_shrink_the_largest_until_they_fit() {
        let (photo, cutout, sketch) =
            (noise(900, 600, false), noise(700, 700, true), png(400, 300));
        let budget = 2500 << 10;
        let given = [photo.clone(), cutout.clone(), sketch.clone()];
        assert!(given.iter().map(|b| b.len().div_ceil(3) * 4).sum::<usize>() > budget);
        let sent = prepare_within(&given, budget).unwrap();
        assert!(
            sent.iter()
                .map(|r| r.bytes.len().div_ceil(3) * 4)
                .sum::<usize>()
                <= budget
        );
        // The opaque photo went to JPEG at its own size; the cutout keeps
        // its transparency as a smaller PNG; the small sketch is untouched.
        assert_eq!((sent[0].mime, size(&sent[0])), ("image/jpeg", (900, 600)));
        assert_eq!((sent[1].mime, size(&sent[1])), ("image/png", (525, 525)));
        assert!(
            image::load_from_memory(&sent[1].bytes)
                .unwrap()
                .color()
                .has_alpha()
        );
        assert_eq!(sent[2].bytes, sketch);
        // Nothing fits a budget this small, even at the smallest size.
        let refused = prepare_within(&[noise(600, 600, true)], 1024).unwrap_err();
        assert_eq!(refused.code, Code::InvalidRequest);
    }

    #[test]
    fn only_png_jpeg_and_webp_images_are_sent() {
        let gif = b"GIF89a\x20\x00\x10\x00\x00\x00\x00".to_vec();
        assert_eq!(prepare(&[gif]).unwrap_err().code, Code::InvalidRequest);
        let cut = png(64, 64)[..24].to_vec();
        let refused = prepare(&[cut]).unwrap_err();
        assert_eq!(refused.reason, "One of the images couldn’t be read.");
        assert!(prepare(&[]).unwrap().is_empty());
    }
}
