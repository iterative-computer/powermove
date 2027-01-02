//! The subject cut out of a still: a PNG of the same size with the same
//! colours, everything but the subject transparent.

use std::io::{BufWriter, Write};
use std::path::Path;

use objc2_core_video::kCVPixelFormatType_32BGRA;
use pm_media::frame::Layout;
use pm_media::image::icc::IccClass;
use pm_media::image::{self, ImageColor, StillImage, imageio};
use pm_media::interpret::{AlphaChoice, Interpretation};
use pm_media::pool::FramePool;
use pm_protocol::color::{AlphaMode, Transfer};

use super::{Cutout, NOTHING, Reading, Subject, fail};
use crate::Error;
use crate::mac::cutout::Finder;
use crate::mac::pixbuf::{PixelBuffer, Pool};

/// The file gamma linear light is stored with (`gAMA`).
const GAMMA: f32 = 0.45455;
/// Linear light this far above white still counts as white.
const WHITE: f32 = 1.001;
/// Linear Rec.709 to BT.2020, and BT.2020's chromaticities with D65: wide
/// enough for the inks and Lab colours that sRGB leaves out.
const TO_2020: [[f32; 3]; 3] =
    [[0.627_404, 0.329_283, 0.043_313], [0.069_097, 0.919_540, 0.011_362], [0.016_391, 0.088_013, 0.895_595]];
const BT2020: [f32; 8] = [0.708, 0.292, 0.17, 0.797, 0.131, 0.046, 0.3127, 0.329];

/// Cuts the subject out of the picture at `source` and writes it to `out`, a
/// `.png` that must not exist yet. [`Subject::Auto`] is what the system's own
/// Copy Subject takes, people or not. The picture is read as `interp` says,
/// its alpha and gain map for good: the cutout has neither choice left. A
/// failed cutout leaves no file.
pub fn cut_out_still(
    source: &Path,
    out: &Path,
    subject: Subject,
    interp: &Interpretation,
    stop: &dyn Fn() -> bool,
) -> Result<Cutout, Error> {
    let picture = Picture::read(source, interp)?;
    let frame = picture.frame()?;
    let tried: &[Subject] = match subject {
        Subject::Auto => &[Subject::Object, Subject::Person],
        Subject::Person => &[Subject::Person],
        Subject::Object => &[Subject::Object],
    };
    for &subject in tried {
        if stop() {
            return Err(Error::Cancelled);
        }
        let mask = Finder::new(subject, 1)?.mask(&frame)?;
        let coverage = mask.coverage();
        if coverage < NOTHING {
            continue;
        }
        if stop() {
            return Err(Error::Cancelled);
        }
        let written = picture.write(out, &mask.scaled(picture.w, picture.h));
        if written.is_err() {
            let _ = std::fs::remove_file(out);
        }
        written?;
        return Ok(Cutout { path: out.to_path_buf(), frames: 1, subject, coverage, reading: Reading::default() });
    }
    Err(super::nothing_found("picture"))
}

/// A still, upright, as straight RGBA in the encoding its file stores.
struct Picture {
    rgba: Codes,
    w: usize,
    h: usize,
    color: ImageColor,
}

/// The samples at the depth the cutout is written with: a large photo would
/// take gigabytes as floats.
enum Codes {
    Eight(Vec<u8>),
    /// For more than eight bits a sample.
    Sixteen(Vec<u16>),
}

impl Codes {
    fn push(&mut self, samples: &[f32]) {
        let code = |v: f32, max: f32| v.clamp(0.0, 1.0).mul_add(max, 0.5);
        match self {
            Self::Eight(codes) => codes.extend(samples.iter().map(|&v| code(v, 255.0) as u8)),
            Self::Sixteen(codes) => codes.extend(samples.iter().map(|&v| code(v, 65535.0) as u16)),
        }
    }

    fn oriented(self, w: usize, h: usize, orientation: u8) -> (Self, usize, usize) {
        match self {
            Self::Eight(codes) => {
                let (codes, w, h) = image::orient(&codes, w, h, 4, orientation);
                (Self::Eight(codes), w, h)
            }
            Self::Sixteen(codes) => {
                let (codes, w, h) = image::orient(&codes, w, h, 4, orientation);
                (Self::Sixteen(codes), w, h)
            }
        }
    }

    /// Sample `i` from 0 to 1.
    fn unit(&self, i: usize) -> f32 {
        match self {
            Self::Eight(codes) => f32::from(codes[i]) / 255.0,
            Self::Sixteen(codes) => f32::from(codes[i]) / 65535.0,
        }
    }
}

impl Picture {
    fn read(source: &Path, interp: &Interpretation) -> Result<Self, Error> {
        let unread = |e| fail("reading the image", e);
        let pool = FramePool::new(0);
        let mut still = image::read_with(source, &pool, interp.gain_map.unwrap_or_default()).map_err(unread)?;
        if still.frame.format.layout != Layout::Rgba {
            still = imageio::read_still(source, &pool, still.format, false).map_err(unread)?;
        }
        Self::of(&still, interp)
    }

    fn of(still: &StillImage, interp: &Interpretation) -> Result<Self, Error> {
        // A picture without alpha is opaque whatever was chosen for it.
        let alpha = match interp.alpha.filter(|_| still.color.alpha != AlphaMode::Opaque) {
            None => still.color.alpha,
            Some(AlphaChoice::Ignore) => AlphaMode::Opaque,
            Some(AlphaChoice::Straight) => AlphaMode::Straight,
            Some(AlphaChoice::Premultiplied) => AlphaMode::Premultiplied,
            Some(AlphaChoice::PremultipliedWithColor) => {
                AlphaMode::PremultipliedWithColor { matte: interp.alpha_matte }
            }
        };
        let matte = match alpha {
            AlphaMode::PremultipliedWithColor { matte } => matte.map(|v| v as f32),
            _ => [0.0; 3],
        };
        let mut color = still.color.clone();
        // Converted to linear light as it was read; the profile is spent.
        let converted = color.icc_class == Some(IccClass::ConvertedToSrgb);
        let widened = converted && interp.primaries.is_none() && interp.transfer.is_none();
        if converted {
            (color.icc, color.icc_class) = (None, None);
        }
        if widened {
            color.chromaticities = Some(BT2020);
        }
        // A curve chosen for the samples is read into them as they are.
        let linear = color.transfer == Transfer::Linear
            && color.icc.is_none()
            && color.cicp.is_none()
            && interp.transfer.is_none();
        if linear {
            color.gamma = Some(GAMMA);
        }
        let (mut w, mut h) = (still.frame.format.width, still.frame.format.height);
        let mut rgba = if still.float || still.bit_depth > 8 {
            Codes::Sixteen(Vec::with_capacity(w * h * 4))
        } else {
            Codes::Eight(Vec::with_capacity(w * h * 4))
        };
        let mut too_bright = false;
        image::rgba_unit_rows(&still.frame, |row| {
            for px in row.chunks_exact_mut(4) {
                match alpha {
                    AlphaMode::Opaque => px[3] = 1.0,
                    AlphaMode::Straight => {}
                    _ if px[3] > 0.0 => {
                        let a = px[3];
                        px[..3].iter_mut().zip(matte).for_each(|(v, m)| *v = (*v - m * (1.0 - a)) / a);
                    }
                    _ => {}
                }
                if widened {
                    let light = [px[0], px[1], px[2]];
                    for (to, row) in px.iter_mut().zip(TO_2020) {
                        *to = row.iter().zip(light).map(|(m, v)| m * v).sum();
                    }
                }
                if linear {
                    too_bright |= !converted && px[3] > 0.0 && px[..3].iter().any(|&v| v > WHITE);
                    px[..3].iter_mut().for_each(|v| *v = v.max(0.0).powf(GAMMA));
                }
            }
            rgba.push(row);
        })
        .map_err(|e| fail("reading the image", e))?;
        if too_bright {
            return Err(Error::InvalidSpec(
                "this image is brighter than white in places, which a cutout can’t keep".into(),
            ));
        }
        if !still.oriented {
            (rgba, w, h) = rgba.oriented(w, h, still.orientation);
        }
        Ok(Self { rgba, w, h, color })
    }

    /// The picture as Vision looks at it, over black.
    fn frame(&self) -> Result<PixelBuffer, Error> {
        let (w, h) = (self.w, self.h);
        let out = Pool::of(kCVPixelFormatType_32BGRA, w as u32, h as u32)?.buffer()?;
        out.with_lock(false, |pb| {
            let (base, stride, _) = PixelBuffer::geometry(pb, false, 0);
            for y in 0..h {
                // SAFETY: the buffer is locked and has `h` rows of `stride` bytes.
                let row = unsafe { std::slice::from_raw_parts_mut(base.add(y * stride), w * 4) };
                for (x, to) in row.chunks_exact_mut(4).enumerate() {
                    let px = |c: usize| self.rgba.unit((y * w + x) * 4 + c);
                    let code = |c: usize| (px(c) * px(3)).clamp(0.0, 1.0).mul_add(255.0, 0.5) as u8;
                    to.copy_from_slice(&[code(2), code(1), code(0), 255]);
                }
            }
            Ok(())
        })?;
        Ok(out)
    }

    fn write(&self, path: &Path, mask: &[u8]) -> Result<(), Error> {
        let bad = |e: png::EncodingError| fail("writing the cutout", e);
        let file = std::fs::File::create_new(path).map_err(|e| fail("writing the cutout", e))?;
        let mut file = BufWriter::new(file);
        let mut info = png::Info::with_size(self.w as u32, self.h as u32);
        // A gray profile describes gray samples only.
        let gray = self.color.icc.as_ref().is_some_and(|icc| icc.get(16..20) == Some(b"GRAY"));
        info.color_type = if gray { png::ColorType::GrayscaleAlpha } else { png::ColorType::Rgba };
        info.bit_depth = match self.rgba {
            Codes::Eight(_) => png::BitDepth::Eight,
            Codes::Sixteen(_) => png::BitDepth::Sixteen,
        };
        if self.color.cicp.is_none() {
            info.icc_profile = self.color.icc.as_deref().map(Into::into);
            info.source_gamma = self.color.gamma.map(png::ScaledFloat::new);
            info.source_chromaticities = self.color.chromaticities.map(|c| {
                png::SourceChromaticities::new((c[6], c[7]), (c[0], c[1]), (c[2], c[3]), (c[4], c[5]))
            });
        }
        let mut encoder = png::Encoder::with_info(&mut file, info).map_err(bad)?;
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(bad)?;
        if let Some([primaries, transfer, ..]) = self.color.cicp {
            // RGB, full range: what the samples are by now.
            writer
                .write_chunk(png::chunk::ChunkType(*b"cICP"), &[primaries, transfer, 0, 1])
                .map_err(bad)?;
        }
        if let Some(peak) = self.color.mastering_peak {
            // BT.2020 primaries and D65; only the peak is the picture's.
            let mut body: Vec<u8> = [35400u16, 14600, 8500, 39850, 6550, 2300, 15635, 16450]
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect();
            body.extend(((peak * 10_000.0) as u32).to_be_bytes());
            body.extend(1u32.to_be_bytes());
            writer.write_chunk(png::chunk::ChunkType(*b"mDCV"), &body).map_err(bad)?;
        }
        let samples = if gray { 1 } else { 3 };
        let mut image = writer.stream_writer().map_err(bad)?;
        let mut bytes = Vec::new();
        for (y, mask) in mask.chunks_exact(self.w).enumerate() {
            bytes.clear();
            for (x, &inside) in mask.iter().enumerate() {
                let at = (y * self.w + x) * 4;
                let alpha = self.rgba.unit(at + 3) * f32::from(inside) / 255.0;
                match &self.rgba {
                    Codes::Eight(codes) => {
                        bytes.extend_from_slice(&codes[at..at + samples]);
                        bytes.push(alpha.mul_add(255.0, 0.5) as u8);
                    }
                    Codes::Sixteen(codes) => {
                        let alpha = alpha.mul_add(65535.0, 0.5) as u16;
                        bytes.extend(codes[at..at + samples].iter().chain([&alpha]).flat_map(|v| v.to_be_bytes()));
                    }
                }
            }
            image.write_all(&bytes).map_err(|e| fail("writing the cutout", e))?;
        }
        image.finish().map_err(bad)?;
        writer.finish().map_err(bad)?;
        file.flush().map_err(|e| fail("writing the cutout", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_media::image::Rgba;

    fn still(px: Rgba<'_>, bits: u8, float: bool, color: ImageColor) -> StillImage {
        let premultiplied = color.alpha == AlphaMode::Premultiplied;
        StillImage {
            frame: image::pool_rgba(&FramePool::new(0), 2, 1, px, premultiplied, bits, "test".into()).unwrap(),
            format: image::ImageFormat::Png,
            backend: image::ImageBackend::ImageCrate,
            bit_depth: bits,
            float,
            color,
            orientation: 1,
            oriented: true,
        }
    }

    /// `still` cut out with `mask`, as the app then reads it.
    fn round_trip(still: &StillImage, mask: &[u8]) -> (StillImage, Vec<f32>) {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("pm-cutout-{}-{n}.png", std::process::id()));
        Picture::of(still, &Interpretation::default()).unwrap().write(&path, mask).unwrap();
        let read = image::read(&path, &FramePool::new(0)).unwrap();
        std::fs::remove_file(&path).unwrap();
        let px = image::rgba_unit(&read.frame).unwrap();
        (read, px)
    }

    #[test]
    fn a_cutout_keeps_every_colour_code_and_only_changes_alpha() {
        let plain = |alpha| ImageColor::plain(Transfer::DisplayE, alpha);
        let codes = [10u8, 128, 250, 255, 7, 8, 9, 128];
        let (read, px) = round_trip(&still(Rgba::U8(&codes), 8, false, plain(AlphaMode::Straight)), &[255, 128]);
        assert_eq!(read.bit_depth, 8);
        let got: Vec<u8> = px.iter().map(|v| (v * 255.0).round() as u8).collect();
        assert_eq!(got, [10, 128, 250, 255, 7, 8, 9, 64]);

        // Sixteen bits stay sixteen, and an opaque picture's fourth sample is not alpha.
        let codes = [1u16, 300, 65535, 0, 40_000, 2, 3, 0];
        let hdr = ImageColor { cicp: Some([1, 16, 0, 1]), mastering_peak: Some(1000.0), ..plain(AlphaMode::Opaque) };
        let (read, px) = round_trip(&still(Rgba::U16(&codes), 16, false, hdr), &[255, 0]);
        assert_eq!(read.bit_depth, 16);
        assert_eq!((read.color.cicp, read.color.mastering_peak), (Some([1, 16, 0, 1]), Some(1000.0)));
        let got: Vec<u16> = px.iter().map(|v| (v * 65535.0).round() as u16).collect();
        assert_eq!(got, [1, 300, 65535, 65535, 40_000, 2, 3, 0]);
    }

    /// A phone's photo is stored on its side.
    #[test]
    fn a_turned_picture_is_cut_out_upright() {
        for bits in [8, 16] {
            let px = [1.0f32, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];
            let color = ImageColor::plain(Transfer::DisplayE, AlphaMode::Opaque);
            let mut turned = still(Rgba::F32(&px), 32, bits > 8, color);
            (turned.bit_depth, turned.oriented, turned.orientation) = (bits, false, 6);
            let picture = Picture::of(&turned, &Interpretation::default()).unwrap();
            assert_eq!((picture.w, picture.h), (1, 2));
            assert_eq!(matches!(picture.rgba, Codes::Eight(_)), bits == 8);
            let (read, px) = round_trip(&turned, &[255, 0]);
            assert_eq!(read.bit_depth, bits);
            assert_eq!(px, [1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0]);
        }
    }

    #[test]
    fn linear_light_reads_back_as_it_was_up_to_white() {
        let p3 = [0.68, 0.32, 0.265, 0.69, 0.15, 0.06, 0.3127, 0.329];
        let color = |alpha| ImageColor { chromaticities: Some(p3), ..ImageColor::plain(Transfer::Linear, alpha) };
        let light = [0.18f32, 0.5, 1.0, 1.0, 0.1, 0.2, 0.05, 0.5];
        let (read, px) = round_trip(&still(Rgba::F32(&light), 32, true, color(AlphaMode::Premultiplied)), &[255, 255]);
        let gamma = read.color.gamma.unwrap();
        for (c, kept) in read.color.chromaticities.unwrap().iter().zip(p3) {
            assert!((c - kept).abs() < 1e-4);
        }
        // Straight now: the second pixel is brighter by its alpha.
        for (v, was) in px.iter().zip([0.18f32, 0.5, 1.0, 1.0, 0.2, 0.4, 0.1, 0.5]).enumerate().filter(|(i, _)| i % 4 != 3).map(|(_, p)| p) {
            assert!((v.powf(1.0 / gamma) - was).abs() < 1e-4, "{v} {was}");
        }
        let bright = [4.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        assert!(Picture::of(&still(Rgba::F32(&bright), 32, true, color(AlphaMode::Opaque)), &Interpretation::default()).is_err());
    }
}

#[cfg(test)]
mod reading {
    use super::*;
    use pm_media::image::Rgba;

    fn picture(px: [f32; 4], alpha: AlphaMode, class: Option<IccClass>, interpret: serde_json::Value) -> Picture {
        let color = ImageColor {
            icc: class.map(|_| vec![0; 128]),
            icc_class: class,
            ..ImageColor::plain(Transfer::Linear, alpha)
        };
        let still = StillImage {
            frame: image::pool_rgba(&FramePool::new(0), 1, 1, Rgba::F32(&px), false, 32, "test".into()).unwrap(),
            format: image::ImageFormat::Tiff,
            backend: image::ImageBackend::ImageCrate,
            bit_depth: 32,
            float: true,
            color,
            orientation: 1,
            oriented: true,
        };
        Picture::of(&still, &Interpretation::from_json(&interpret).0).unwrap()
    }

    #[test]
    fn a_picture_converted_from_inks_drops_its_profile_and_keeps_its_light() {
        let gray = [0.2, 0.2, 0.2, 1.0];
        let made = picture(gray, AlphaMode::Opaque, Some(IccClass::ConvertedToSrgb), serde_json::json!({}));
        assert!(made.color.icc.is_none() && made.color.chromaticities == Some(BT2020));
        let light: Vec<f32> = (0..3).map(|i| made.rgba.unit(i).powf(1.0 / GAMMA)).collect();
        assert!(light.iter().all(|v| (v - 0.2).abs() < 1e-3), "{light:?}");
    }

    #[test]
    fn a_chosen_curve_and_alpha_are_read_into_the_samples() {
        let px = [0.25, 0.5, 0.125, 0.5];
        // As sixteen-bit codes hold them.
        let read = |interpret| {
            let rgba = picture(px, AlphaMode::Straight, None, interpret).rgba;
            [0, 1, 2, 3].map(|i| (rgba.unit(i) * 1000.0).round() / 1000.0)
        };
        assert_eq!(read(serde_json::json!({"transfer":"displayE"})), px);
        assert_eq!(read(serde_json::json!({"transfer":"linear","alpha":"ignore"}))[3], 1.0);
        assert_eq!(read(serde_json::json!({"transfer":"linear","alpha":"premultiplied"})), [0.5, 1.0, 0.25, 0.5]);
    }
}

/// Cut out a real picture: `PM_CUTOUT_IN=photo.jpg PM_CUTOUT_OUT=new.png`.
#[cfg(test)]
#[test]
#[ignore = "needs a picture"]
fn cuts_out_a_picture() {
    let path = |name| std::path::PathBuf::from(std::env::var_os(name).expect(name));
    let made = cut_out_still(&path("PM_CUTOUT_IN"), &path("PM_CUTOUT_OUT"), Subject::Auto, &Interpretation::default(), &|| false);
    println!("{made:?}");
    made.unwrap();
}
