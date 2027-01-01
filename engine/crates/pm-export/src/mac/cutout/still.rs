//! The subject cut out of a still: a PNG of the same size with the same
//! colours, everything but the subject transparent.

use std::io::{BufWriter, Write};
use std::path::Path;

use objc2_core_video::kCVPixelFormatType_32BGRA;
use pm_media::frame::Layout;
use pm_media::image::{self, ImageColor, Rendition, StillImage, imageio};
use pm_media::pool::FramePool;
use pm_protocol::color::{AlphaMode, Transfer};

use super::{Cutout, Finder, NOTHING, Subject, fail};
use crate::Error;
use crate::mac::pixbuf::{PixelBuffer, Pool};

/// The file gamma linear light is stored with (`gAMA`).
const GAMMA: f32 = 0.45455;
/// Linear light this far above white still counts as white.
const WHITE: f32 = 1.001;

/// Cuts the subject out of the picture at `source` and writes it to `out`, a
/// `.png` that must not exist yet. [`Subject::Auto`] is what the system's own
/// Copy Subject takes, people or not. A failed cutout leaves no file.
pub fn cut_out_still(
    source: &Path,
    out: &Path,
    subject: Subject,
    rendition: Rendition,
    stop: &dyn Fn() -> bool,
) -> Result<Cutout, Error> {
    let picture = Picture::read(source, rendition)?;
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
        return Ok(Cutout { path: out.to_path_buf(), frames: 1, subject, coverage });
    }
    Err(super::nothing_found("picture"))
}

/// A still, upright, as straight RGBA in the encoding its file stores.
struct Picture {
    rgba: Vec<f32>,
    w: usize,
    h: usize,
    /// More than eight bits a sample.
    deep: bool,
    color: ImageColor,
}

impl Picture {
    fn read(source: &Path, rendition: Rendition) -> Result<Self, Error> {
        let unread = |e| fail("reading the image", e);
        let pool = FramePool::new(0);
        let mut still = image::read_with(source, &pool, rendition).map_err(unread)?;
        if still.frame.format.layout != Layout::Rgba {
            still = imageio::read_still(source, &pool, still.format, false).map_err(unread)?;
        }
        Self::of(&still)
    }

    fn of(still: &StillImage) -> Result<Self, Error> {
        let mut rgba = imageio::rgba_unit(&still.frame).map_err(|e| fail("reading the image", e))?;
        let (mut w, mut h) = (still.frame.format.width, still.frame.format.height);
        if !still.oriented {
            (rgba, w, h) = image::orient(&rgba, w, h, 4, still.orientation);
        }
        for px in rgba.chunks_exact_mut(4) {
            match still.color.alpha {
                AlphaMode::Opaque => px[3] = 1.0,
                AlphaMode::Straight => {}
                _ if px[3] > 0.0 => {
                    let a = px[3];
                    px[..3].iter_mut().for_each(|v| *v /= a);
                }
                _ => {}
            }
        }
        let mut color = still.color.clone();
        if color.transfer == Transfer::Linear && color.icc.is_none() && color.cicp.is_none() {
            if rgba.chunks_exact(4).any(|px| px[3] > 0.0 && px[..3].iter().any(|&v| v > WHITE)) {
                return Err(Error::InvalidSpec(
                    "this image is brighter than white in places, which a cutout can’t keep".into(),
                ));
            }
            for px in rgba.chunks_exact_mut(4) {
                px[..3].iter_mut().for_each(|v| *v = v.max(0.0).powf(GAMMA));
            }
            color.gamma = Some(GAMMA);
        }
        Ok(Self { rgba, w, h, deep: still.float || still.bit_depth > 8, color })
    }

    /// The picture as Vision looks at it, over black.
    fn frame(&self) -> Result<PixelBuffer, Error> {
        let (w, h) = (self.w, self.h);
        let out = Pool::of(kCVPixelFormatType_32BGRA, w as u32, h as u32)?.buffer()?;
        out.with_lock(false, |pb| {
            let (base, stride, _) = PixelBuffer::geometry(pb, false, 0);
            for (y, from) in self.rgba.chunks_exact(w * 4).enumerate() {
                // SAFETY: the buffer is locked and has `h` rows of `stride` bytes.
                let row = unsafe { std::slice::from_raw_parts_mut(base.add(y * stride), w * 4) };
                for (to, px) in row.chunks_exact_mut(4).zip(from.chunks_exact(4)) {
                    let code = |c: usize| (px[c] * px[3]).clamp(0.0, 1.0).mul_add(255.0, 0.5) as u8;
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
        info.bit_depth = if self.deep { png::BitDepth::Sixteen } else { png::BitDepth::Eight };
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
        let mut bytes = Vec::with_capacity(self.w * self.h * (samples + 1) * if self.deep { 2 } else { 1 });
        for (px, &inside) in self.rgba.chunks_exact(4).zip(mask) {
            let alpha = px[3] * f32::from(inside) / 255.0;
            for &v in px[..samples].iter().chain([&alpha]) {
                let v = v.clamp(0.0, 1.0);
                if self.deep {
                    bytes.extend_from_slice(&(v.mul_add(65535.0, 0.5) as u16).to_be_bytes());
                } else {
                    bytes.push(v.mul_add(255.0, 0.5) as u8);
                }
            }
        }
        writer.write_image_data(&bytes).map_err(bad)?;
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
        Picture::of(still).unwrap().write(&path, mask).unwrap();
        let read = image::read(&path, &FramePool::new(0)).unwrap();
        std::fs::remove_file(&path).unwrap();
        let px = imageio::rgba_unit(&read.frame).unwrap();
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
        assert!(Picture::of(&still(Rgba::F32(&bright), 32, true, color(AlphaMode::Opaque))).is_err());
    }
}

/// Cut out a real picture: `PM_CUTOUT_IN=photo.jpg PM_CUTOUT_OUT=new.png`.
#[cfg(test)]
#[test]
#[ignore = "needs a picture"]
fn cuts_out_a_picture() {
    let path = |name| std::path::PathBuf::from(std::env::var_os(name).expect(name));
    let made = cut_out_still(&path("PM_CUTOUT_IN"), &path("PM_CUTOUT_OUT"), Subject::Auto, Rendition::Hdr, &|| false);
    println!("{made:?}");
    made.unwrap();
}
