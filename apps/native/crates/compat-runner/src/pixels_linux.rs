//! Pictures and clip frames as an extension holds them, where the system
//! decodes none: the engine's readers and colour maths in place of ImageIO
//! and AVFoundation. What comes out is upright, straight-alpha sRGB in 8 bits,
//! in the colours the viewer shows.
use image::ImageDecoder;
use image::metadata::Orientation;
use pm_color::primaries::{Chromaticities, Mat3, apply, chromaticities, conversion, conversion_between};
use pm_color::tonemap::HdrSignal;
use pm_color::transfer::{display_encode, to_linear};
use pm_color::{chroma, reference, tonemap, ycbcr};
use pm_media::decode::DecodePurpose;
use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
use pm_media::frame::{DecodedFrame, Layout, PlaneFormat};
use pm_media::image::{ImageFormat, Rgba, orient, pool_rgba, rgba_unit, sniff};
use pm_media::interpret::{Interpretation, VideoReading, interpret_still, resolve_video, still_cicp};
use pm_media::pool::FramePool;
use pm_protocol::color::{AlphaMode, ChromaSiting, MatrixCoefficients, Primaries, Transfer};
use pm_recorder::ImageData;
use pm_time::TICKS_PER_SECOND;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

/// How a picture's stored R′G′B′ becomes sRGB.
enum Colour {
    AsStored,
    /// A power or a known curve, then the primaries.
    Light { curve: Transfer, gamma: Option<f64>, to_709: Mat3 },
    Hdr { signal: HdrSignal, peak: f64, still: bool, to_709: Mat3 },
}

impl Colour {
    fn of(curve: Transfer, primaries: Primaries, hdr: Option<f64>, still: bool) -> Option<Self> {
        let to_709 = conversion(primaries, Primaries::Bt709)?;
        let peak = hdr.unwrap_or(1000.);
        Some(match curve {
            Transfer::Pq => Self::Hdr { signal: HdrSignal::Pq, peak, still, to_709 },
            Transfer::Hlg => Self::Hdr { signal: HdrSignal::Hlg, peak, still, to_709 },
            Transfer::DisplayE if primaries == Primaries::Bt709 => Self::AsStored,
            _ => Self::Light { curve, gamma: None, to_709 },
        })
    }
    /// `px` is straight RGBA in 0..1.
    fn convert(&self, px: &mut [f32]) {
        match self {
            Self::AsStored => {}
            Self::Light { curve, gamma, to_709 } => each(px, |rgb| {
                let light = rgb.map(|v| match gamma {
                    Some(gamma) => v.max(0.).powf(1. / gamma),
                    None => to_linear(*curve, v).unwrap_or(v),
                });
                apply(to_709, light).map(|v| display_encode(v.clamp(0., 1.)))
            }),
            Self::Hdr { signal, peak, still: true, to_709 } => each(px, |rgb| {
                tonemap::to_sdr(*signal, rgb, *peak, to_709).map(display_encode)
            }),
            Self::Hdr { signal, to_709, .. } => each(px, |rgb| reference::code(*signal, rgb, to_709)),
        }
    }
}

fn each(px: &mut [f32], convert: impl Fn([f64; 3]) -> [f64; 3]) {
    for px in px.chunks_exact_mut(4) {
        let rgb = convert([px[0], px[1], px[2]].map(f64::from));
        (0..3).for_each(|c| px[c] = rgb[c] as f32);
    }
}

/// The frame's RGBA values in 0..1 as they are stored, Y′CbCr made R′G′B′.
fn stored(frame: &DecodedFrame, matrix: MatrixCoefficients, siting: ChromaSiting) -> Option<Vec<f32>> {
    let format = &frame.format;
    if format.layout == Layout::Rgba {
        return rgba_unit(frame).ok();
    }
    let size = (format.width as u32, format.height as u32);
    let (luma, colour) = frame.reference().ok()?;
    let factors = chroma::Factors::from_log2(format.log2_chroma_w, format.log2_chroma_h);
    let colour = spread(colour, size, factors, siting);
    let to_rgb = ycbcr::Matrix::of(matrix);
    let mut out = Vec::with_capacity(luma.len() * 4);
    for ([y, a], [cb, cr]) in luma.into_iter().zip(colour) {
        let rgb = if format.layout == Layout::PlanarRgb {
            [cr, y, cb]
        } else {
            let value = [y, cb, cr].map(f64::from);
            match &to_rgb {
                Some(matrix) => matrix.ycbcr_to_rgb(value),
                None => ycbcr::bt2020_cl_to_rgb(value),
            }
            .map(|v| v as f32)
        };
        out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
    }
    Some(out)
}

/// The chroma planes at the size of the luma's, as the renderer reads between
/// their samples: first along the rows, then between them.
fn spread(from: Vec<[f32; 2]>, (w, h): (u32, u32), factors: chroma::Factors, siting: ChromaSiting) -> Vec<[f32; 2]> {
    if factors.x == 1 && factors.y == 1 {
        return from;
    }
    let (cw, ch) = factors.chroma_size(w, h);
    let (ox, oy) = chroma::sample_origin(siting, factors);
    let (across, between) = chroma::filters(factors);
    let sum = |taps: &[(u32, f64)], at: &dyn Fn(u32) -> [f32; 2]| {
        taps.iter().fold([0f32; 2], |sum, &(i, part)| {
            let v = at(i);
            [sum[0] + v[0] * part as f32, sum[1] + v[1] * part as f32]
        })
    };
    let columns: Vec<_> = (0..w).map(|x| chroma::taps(x, ox, factors.x, cw, across)).collect();
    let mut wide = Vec::with_capacity((w * ch) as usize);
    for y in 0..ch {
        wide.extend(columns.iter().map(|taps| sum(taps, &|i| from[(y * cw + i) as usize])));
    }
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let taps = chroma::taps(y, oy, factors.y, ch, between);
        out.extend((0..w).map(|x| sum(&taps, &|i| wide[(i * w + x) as usize])));
    }
    out
}

/// 8-bit straight RGBA of a decoded frame.
fn bytes(
    frame: &DecodedFrame,
    matrix: MatrixCoefficients,
    siting: ChromaSiting,
    alpha: AlphaMode,
    colour: &Colour,
) -> Option<Vec<u8>> {
    let format = &frame.format;
    let plain = matches!(colour, Colour::AsStored) && matches!(alpha, AlphaMode::Opaque | AlphaMode::Straight);
    let mut out = if plain && format.layout == Layout::Rgba && format.planes[0].format == PlaneFormat::Rgba8 {
        let row = format.width * 4;
        frame
            .with_planes(|planes| {
                (0..format.height)
                    // SAFETY: the plane holds `height` rows of `stride` bytes.
                    .flat_map(|y| unsafe { std::slice::from_raw_parts(planes[0].ptr.add(y * planes[0].stride), row) })
                    .copied()
                    .collect::<Vec<u8>>()
            })
            .ok()?
    } else {
        let mut px = stored(frame, matrix, siting)?;
        if !matches!(alpha, AlphaMode::Opaque | AlphaMode::Straight) {
            for px in px.chunks_exact_mut(4).filter(|px| px[3] > 0.) {
                let a = px[3];
                px[..3].iter_mut().for_each(|c| *c /= a);
            }
        }
        colour.convert(&mut px);
        px.iter().map(|v| (v.clamp(0., 1.) * 255.).round() as u8).collect()
    };
    if alpha == AlphaMode::Opaque {
        out.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    }
    Some(out)
}

/// A picture's size as it is shown, from its header.
pub(crate) fn size(file: &[u8]) -> Option<(u64, u64)> {
    let format = sniff(&file[..file.len().min(4096)]);
    let own = match format {
        ImageFormat::Avif | ImageFormat::Heif => pm_media::image::avif::size(file).ok(),
        // Gray with alpha and CMYK, which `image` has no reader for, too.
        ImageFormat::Tiff => pm_media::image::imageio::tiff_size(file),
        _ => None,
    };
    if let Some((w, h)) = own {
        return (w > 0 && h > 0).then_some((w as u64, h as u64));
    }
    let reader = image::ImageReader::new(Cursor::new(file)).with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    // A WebP is shown as it is stored (pm-media's `raster`).
    let turned = format != ImageFormat::WebP
        && decoder.orientation().is_ok_and(|o| {
            matches!(
                o,
                Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH
            )
        });
    let (w, h) = (u64::from(w), u64::from(h));
    (w > 0 && h > 0).then_some(if turned { (h, w) } else { (w, h) })
}

pub(crate) fn picture(file: &[u8]) -> Option<ImageData> {
    let pool = FramePool::new(0);
    let mut still = pm_media::image::read_bytes(file, &pool).ok()?;
    let mut read = interpret_still(&still.color, still.float, &Interpretation::default());
    let matrix = still_cicp([1, 13, still.color.cicp.map_or(2, |c| c[2]), 1])?.2;
    let siting = match still.color.chroma_location {
        Some(1) => ChromaSiting::Center,
        Some(2) => ChromaSiting::TopLeft,
        Some(3) => ChromaSiting::Top,
        Some(4) => ChromaSiting::BottomLeft,
        Some(5) => ChromaSiting::Bottom,
        _ => ChromaSiting::Left,
    };
    if read.colorsync {
        let format = &still.frame.format;
        if format.layout != Layout::Rgba {
            let (w, h) = (format.width, format.height);
            let px = stored(&still.frame, matrix, siting)?;
            still.frame = pool_rgba(&pool, w, h, Rgba::F32(&px), false, 32, "R′G′B′".into()).ok()?;
        }
        // A profile that can't be read leaves the values as sRGB.
        match pm_media::image::imageio::convert_to_linear_srgb(&still, &pool, read.reading.alpha.value) {
            Ok(lit) => still = lit,
            Err(_) => still.color.icc_class = None,
        }
        read = interpret_still(&still.color, still.float, &Interpretation::default());
    }
    let color = &still.color;
    let (curve, primaries) = (read.reading.transfer.value, read.reading.primaries.value);
    let colour = match (&color.icc, color.chromaticities) {
        (None, from) if color.cicp.is_none() && (from.is_some() || color.gamma.is_some()) => {
            let srgb = chromaticities(Primaries::Bt709)?;
            let from = from.map_or(srgb, |c| {
                let at = |i: usize| [f64::from(c[i]), f64::from(c[i + 1])];
                Chromaticities { r: at(0), g: at(2), b: at(4), w: at(6) }
            });
            Colour::Light { curve, gamma: color.gamma.map(f64::from), to_709: conversion_between(&from, &srgb) }
        }
        _ => Colour::of(curve, primaries, read.reading.tone_map.map(|t| t.peak_nits), true)?,
    };
    let px = bytes(&still.frame, matrix, siting, read.reading.alpha.value, &colour)?;
    let (w, h) = (still.frame.format.width, still.frame.format.height);
    let turn = if still.oriented { 1 } else { still.orientation };
    upright(px, w, h, turn)
}

fn upright(px: Vec<u8>, w: usize, h: usize, turn: u8) -> Option<ImageData> {
    let (px, w, h) = if turn == 1 { (px, w, h) } else { orient(&px, w, h, 4, turn) };
    ImageData::from_rgba(w as u32, h as u32, px).ok()
}

/// A clip open for its frames.
pub(crate) struct Clip {
    service: DecodeService,
    source: Arc<MediaSource>,
    reading: VideoReading,
    colour: Colour,
    pub duration: f64,
    /// The size its frames come in.
    pub size: (u32, u32),
}

impl Clip {
    /// Its frames come no larger than `side`.
    pub fn open(path: &Path, side: Option<u32>) -> Result<Self, String> {
        let source = MediaSource::open(path).map_err(|e| e.to_string())?;
        let video = source.probe.video.as_ref().ok_or("It has no picture.")?;
        let reading = resolve_video(video, &Interpretation::default());
        let hdr = reading.tone_map.as_ref().map(|t| t.peak_nits);
        let colour = Colour::of(reading.transfer.value, reading.primaries.value, hdr, false)
            .ok_or("Its colours are of a kind Powermove doesn't know.")?;
        let (w, h) = reading.display_size((video.width, video.height));
        let most = w.max(h);
        let size = match side.filter(|side| *side < most) {
            Some(side) => [w, h].map(|n| ((f64::from(n) * f64::from(side) / f64::from(most)).round() as u32).max(1)),
            None => [w, h],
        };
        Ok(Self {
            service: DecodeService::new(ServiceConfig::default()),
            duration: source.duration() as f64 / TICKS_PER_SECOND as f64,
            size: (size[0], size[1]),
            reading,
            colour,
            source,
        })
    }
    /// The frame shown at `seconds`; before the first and after the last,
    /// those.
    pub fn frame(&self, seconds: f64) -> Result<ImageData, String> {
        let at = (seconds * TICKS_PER_SECOND as f64).round() as i64;
        let frame = self
            .service
            .session(&self.source, 0, DecodePurpose::Display)
            .and_then(|mut session| session.frame(self.source.select(at).unwrap_or(0)))
            .map_err(|e| e.to_string())?;
        self.shown(&frame).ok_or_else(|| "Its picture is of a kind Powermove can't read.".into())
    }
    fn shown(&self, frame: &DecodedFrame) -> Option<ImageData> {
        let r = &self.reading;
        let px = bytes(frame, r.matrix.value, r.siting.value, r.alpha.value, &self.colour)?;
        let (w, h) = (frame.format.width as u32, frame.format.height as u32);
        let mut picture = image::RgbaImage::from_raw(w, h, px)?;
        if let Some(clean) = &r.clean_aperture.value {
            let (x, y, w, h) = clean.rect;
            picture = image::imageops::crop_imm(&picture, x, y, w, h).to_image();
        }
        // Counterclockwise quarter turns, as the EXIF orientation that undoes them.
        let turn = [1, 8, 3, 6][r.quarter_turns() as usize];
        let size = if turn == 8 || turn == 6 { (self.size.1, self.size.0) } else { self.size };
        if picture.dimensions() != size {
            picture = image::imageops::resize(&picture, size.0, size.1, image::imageops::FilterType::Triangle);
        }
        upright(picture.into_raw(), size.0 as usize, size.1 as usize, turn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(size: (u32, u32), px: &[u8], icc: Option<Vec<u8>>) -> Vec<u8> {
        let mut out = vec![];
        let mut info = png::Info::with_size(size.0, size.1);
        info.color_type = png::ColorType::Rgba;
        info.icc_profile = icc.map(Into::into);
        let mut writer = png::Encoder::with_info(&mut out, info).unwrap().write_header().unwrap();
        writer.write_image_data(px).unwrap();
        writer.finish().unwrap();
        out
    }
    fn near(px: &[u8], expected: [u8; 4]) {
        let near = px.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1);
        assert!(near, "{px:?}, expected {expected:?}");
    }
    #[test]
    fn every_picture_decodes_to_the_size_its_header_states() {
        let stills = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../engine/fixtures");
        let mut read = 0;
        for file in std::fs::read_dir(stills).unwrap().map(|f| f.unwrap().path()) {
            let kind = file.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !["png", "jpg", "gif", "webp", "tiff", "avif", "heic"].contains(&kind) {
                continue;
            }
            let bytes = std::fs::read(&file).unwrap();
            let size = size(&bytes).unwrap_or_else(|| panic!("no size: {file:?}"));
            let picture = picture(&bytes).unwrap_or_else(|| panic!("not read: {file:?}"));
            assert_eq!((u64::from(picture.width()), u64::from(picture.height())), size, "{file:?}");
            read += 1;
        }
        assert!(read > 20, "{read}");
    }
    #[test]
    fn plain_pixels_stay_and_a_profiles_colours_become_srgb() {
        let px = [200, 50, 50, 255, 200, 50, 50, 128];
        assert_eq!(picture(&png((2, 1), &px, None)).unwrap().bytes(), px);
        // Adobe RGB's red is outside sRGB's: by its curve (2.2) and primaries.
        let adobe = moxcms::ColorProfile::new_adobe_rgb().encode().unwrap();
        let shown = picture(&png((2, 1), &px, Some(adobe))).unwrap();
        near(&shown.bytes()[..4], [232, 46, 46, 255]);
        near(&shown.bytes()[4..], [232, 46, 46, 128]);
    }
    /// A phone's HEIC: one picture of its tiles, upright, in sRGB.
    #[test]
    fn a_heic_in_tiles_comes_out_whole_and_in_srgb() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../engine/fixtures/still-tiles.heic");
        let shown = picture(&std::fs::read(file).unwrap()).unwrap();
        assert_eq!((shown.width(), shown.height()), (70, 100));
        // Display P3's C03030 and 30A040, and white's D0 as it was.
        let at = |x: usize, y: usize| &shown.bytes()[(y * 70 + x) * 4..][..4];
        assert!(at(38, 32)[0] >= 205 && at(38, 32)[1] < 40, "{:?}", at(38, 32));
        assert!(at(38, 80)[0] < 20 && at(38, 80)[1] >= 160, "{:?}", at(38, 80));
        assert!(at(2, 80)[..3].iter().all(|v| v.abs_diff(0xD0) < 4), "{:?}", at(2, 80));
    }
    /// An AVIF holds Y′CbCr, and goes through its Adobe RGB profile all the same.
    #[test]
    fn an_avif_goes_through_its_profile() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../engine/fixtures/still-avif-icc-adobe-alpha.avif");
        let file = std::fs::read(file).unwrap();
        let still = pm_media::image::read_bytes(&file, &FramePool::new(0)).unwrap();
        let shown = picture(&file).unwrap();
        // The same values with no profile are less vivid: Adobe RGB is wider.
        let bare = stored(&still.frame, MatrixCoefficients::Bt601, ChromaSiting::Left).unwrap();
        let spread = |px: [f32; 3]| px.iter().fold(0f32, |a, v| a.max(*v)) - px.iter().fold(1f32, |a, v| a.min(*v));
        let sum = |px: &mut dyn Iterator<Item = [f32; 3]>| px.map(spread).sum::<f32>();
        let was = sum(&mut bare.chunks_exact(4).map(|p| [p[0], p[1], p[2]].map(|v| v.clamp(0., 1.))));
        let is = sum(&mut shown.bytes().chunks_exact(4).map(|p| [p[0], p[1], p[2]].map(|v| f32::from(v) / 255.)));
        assert!(is > was * 1.02, "{is} {was}");
    }
    /// The pictures of the folder `PICTURES`, each beside itself as PNG.
    #[test]
    #[ignore = "needs PICTURES, a folder of files to look at"]
    fn pictures_to_look_at() {
        for file in std::fs::read_dir(std::env::var("PICTURES").unwrap()).unwrap().map(|f| f.unwrap().path()) {
            if file.extension().is_some_and(|e| e == "out") {
                continue;
            }
            let bytes = std::fs::read(&file).unwrap();
            let started = std::time::Instant::now();
            let shown = picture(&bytes);
            println!("{:?} {:?} in {:?}", file.file_name().unwrap(), size(&bytes), started.elapsed());
            if let Some(shown) = shown {
                let png = png((shown.width(), shown.height()), shown.bytes(), None);
                std::fs::write(file.with_extension("out"), png).unwrap();
            }
        }
    }
    #[test]
    fn a_photo_taken_on_its_side_stands_upright() {
        // Two by one: red, then blue, to be turned clockwise by its EXIF.
        let mut jpeg = vec![];
        let px: Vec<u8> = (0..16 * 8).flat_map(|i| if i % 16 < 8 { [255, 0, 0] } else { [0, 0, 255] }).collect();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 100)
            .encode(&px, 16, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec();
        let mut marker = vec![0xff, 0xe1];
        marker.extend(((exif.len() + 2) as u16).to_be_bytes());
        marker.append(&mut exif);
        jpeg.splice(2..2, marker);
        assert_eq!(size(&jpeg), Some((8, 16)));
        let shown = picture(&jpeg).unwrap();
        assert_eq!((shown.width(), shown.height()), (8, 16));
        let at = |y: usize| &shown.bytes()[(y * 8 + 4) * 4..][..3];
        assert!(at(2)[0] > 230 && at(2)[2] < 30, "{:?}", at(2));
        assert!(at(13)[2] > 230 && at(13)[0] < 30, "{:?}", at(13));
    }
    /// A clip comes in the size asked for and holds its last frame.
    #[test]
    fn a_clip_is_read_small_and_to_its_end() {
        let clip = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../engine/fixtures/h264-aac.mp4");
        let small = Clip::open(&clip, Some(80)).unwrap();
        assert_eq!(small.size, (80, 45));
        let last = small.frame(small.duration).unwrap();
        assert_eq!((last.width(), last.height()), (80, 45));
        let px = &last.bytes()[(22 * 80 + 40) * 4..][..4];
        assert!(px[1] > 200 && px[0] < 100 && px[3] == 255, "{px:?}");
    }
}
