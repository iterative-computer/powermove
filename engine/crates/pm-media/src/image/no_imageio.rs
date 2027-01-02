//! ImageIO and ColorSync where there are none (Linux). The pictures only
//! they open are refused by name: the Mac opens those before it sends a
//! project. No previews either; every still is read whole.

use super::icc::IccClass;
use super::raster::{tiff_icc, tiff_short};
use super::{
    Animation, ImageBackend, ImageColor, ImageFormat, Rgba, StillImage, orient, pool_rgba,
};
use crate::error::{MediaError, Result};
use crate::frame::{DecodedFrame, Layout};
use crate::pool::FramePool;
use image::AnimationDecoder;
use pm_protocol::color::{AlphaMode, Transfer};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

fn needs_mac<T>(what: &str) -> Result<T> {
    Err(MediaError::unsupported(format!("{what} needs a Mac")))
}

/// The TIFFs the `image` crate leaves: gray with alpha, and CMYK.
pub fn read_frame(
    path: &Path,
    _: usize,
    pool: &FramePool,
    format: ImageFormat,
) -> Result<StillImage> {
    use tiff::ColorType;
    use tiff::decoder::{Decoder, DecodingResult, Limits};
    if format != ImageFormat::Tiff {
        return needs_mac(&format!("this {format:?} picture"));
    }
    let broken = |e: tiff::TiffError| MediaError::Image(e.to_string());
    let mut file = Decoder::new(BufReader::new(File::open(path)?))
        .map_err(broken)?
        .with_limits(Limits::unlimited());
    let (w, h) = file.dimensions().map_err(broken)?;
    let (w, h) = (w as usize, h as usize);
    let kind = file.colortype().map_err(|_| refused(path))?;
    let channels = match kind {
        ColorType::Multiband { num_samples: 2, .. } => 2,
        ColorType::CMYK(_) => 4,
        _ => return Err(refused(path)),
    };
    // Planes one after the other come out as the first alone.
    if tiff_short(path, 284)? == Some(2) || w * h * channels > super::opened::MAX_BYTES / 2 {
        return Err(refused(path));
    }
    let profile = tiff_icc(path)?;
    let orientation = match tiff_short(path, 274)? {
        Some(o @ 1..=8) => o as u8,
        _ => 1,
    };
    let bits = kind.bit_depth();
    let samples = match file.read_image().map_err(broken)? {
        // 255 · 257 = 65535: the same value in 16 bits.
        DecodingResult::U8(v) => v.iter().map(|&v| u16::from(v) * 257).collect::<Vec<_>>(),
        DecodingResult::U16(v) => v,
        _ => return Err(refused(path)),
    };
    if channels == 4 {
        if let Some(profile) = profile.filter(|p| p.get(16..20) == Some(b"CMYK")) {
            let ink = samples.iter().map(|&v| f32::from(v) / 65535.0).collect();
            let backend = ImageBackend::ImageCrate;
            return inked(ink, (w, h), profile, format, backend, orientation, pool);
        }
        // Device CMYK: R = (1 − C)(1 − K), likewise G and B, read as sRGB.
        let rgba: Vec<u16> = samples
            .chunks_exact(4)
            .flat_map(|p| {
                let left = |v: u16| u64::from(65535 - v);
                let v = |c| ((left(c) * left(p[3]) + 32767) / 65535) as u16;
                [v(p[0]), v(p[1]), v(p[2]), u16::MAX]
            })
            .collect();
        let (rgba, w, h) = orient(&rgba, w, h, 4, orientation);
        let label = "device CMYK TIFF".into();
        return Ok(StillImage {
            frame: pool_rgba(pool, w, h, Rgba::U16(&rgba), false, 16, label)?,
            format,
            backend: ImageBackend::ImageCrate,
            bit_depth: 16,
            float: false,
            color: ImageColor::plain(Transfer::DisplayE, AlphaMode::Opaque),
            orientation,
            oriented: true,
        });
    }
    let rgba: Vec<u16> = samples.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect();
    let (rgba, w, h) = orient(&rgba, w, h, 4, orientation);
    let label = format!("tiff gray and alpha {bits}-bit");
    let frame = if bits == 8 {
        let eight: Vec<u8> = rgba.iter().map(|v| (v >> 8) as u8).collect();
        pool_rgba(pool, w, h, Rgba::U8(&eight), false, 8, label)?
    } else {
        pool_rgba(pool, w, h, Rgba::U16(&rgba), false, 16, label)?
    };
    let alpha = if tiff_short(path, 338)? == Some(1) {
        AlphaMode::Premultiplied
    } else {
        AlphaMode::Straight
    };
    Ok(StillImage {
        frame,
        format,
        backend: ImageBackend::ImageCrate,
        bit_depth: bits,
        float: false,
        color: ImageColor::plain(Transfer::DisplayE, alpha).with_icc(profile),
        orientation,
        oriented: true,
    })
}

/// A TIFF's size as it is shown, from its header.
pub fn tiff_size(file: &[u8]) -> Option<(usize, usize)> {
    let mut file = tiff::decoder::Decoder::new(std::io::Cursor::new(file)).ok()?;
    let (w, h) = file.dimensions().ok()?;
    let turned = matches!(file.find_tag_unsigned::<u32>(tiff::tags::Tag::Orientation), Ok(Some(5..=8)));
    Some(if turned { (h as usize, w as usize) } else { (w as usize, h as usize) })
}

/// A TIFF nobody here reads (a palette, Lab, planes), by name.
fn refused(path: &Path) -> MediaError {
    let what = match tiff_short(path, 262) {
        Ok(Some(3)) => "a TIFF with a colour table",
        Ok(Some(8..=10)) => "a Lab TIFF",
        _ => "this TIFF",
    };
    MediaError::unsupported(format!("{what} needs a Mac"))
}

/// Ink (C, M, Y, K, 1 for full) through its CMYK profile, as ImageIO's
/// drawing gives it: opaque linear sRGB in half float, nothing clipped, the
/// profile kept for the facts only.
pub(super) fn inked(
    mut ink: Vec<f32>,
    (w, h): (usize, usize),
    profile: Vec<u8>,
    format: ImageFormat,
    backend: ImageBackend,
    orientation: u8,
    pool: &FramePool,
) -> Result<StillImage> {
    super::profile::to_linear_srgb(&profile, &mut ink)?;
    let half: Vec<u16> = ink.iter().map(|&v| half::f16::from_f32(v).to_bits()).collect();
    let (half, w, h) = orient(&half, w, h, 4, orientation);
    let label = format!("{format:?} cmyk").to_lowercase();
    Ok(StillImage {
        frame: pool_rgba(pool, w, h, Rgba::F16(&half), false, 16, label)?,
        format,
        backend,
        bit_depth: 16,
        float: true,
        color: ImageColor {
            icc_bytes: Some(profile.len()),
            icc: Some(profile),
            icc_class: Some(IccClass::ConvertedToSrgb),
            ..ImageColor::plain(Transfer::Linear, AlphaMode::Opaque)
        },
        orientation,
        oriented: true,
    })
}

pub fn read_still(
    path: &Path,
    pool: &FramePool,
    format: ImageFormat,
    _: bool,
) -> Result<StillImage> {
    if format == ImageFormat::Heif {
        return super::avif::heic(path, pool)?.map_or_else(|| super::ffmpeg_picture(path, pool, format), Ok);
    }
    if format == ImageFormat::Tga {
        return super::raster::read(path, pool, format);
    }
    if format != ImageFormat::Psd {
        return needs_mac(&format!("this {format:?} picture"));
    }
    let mut still = super::ffmpeg_picture(path, pool, format)?;
    let f = &still.frame;
    let (w, h, bits) = (f.format.width, f.format.height, f.format.bits);
    let label = format!("{format:?} rgba{bits}").to_lowercase();
    still.frame = match bits {
        1..=8 => pool_rgba(
            pool,
            w,
            h,
            Rgba::U8(&pack(f, 255u8 >> (8 - bits), |v| v[0])?),
            false,
            bits,
            label,
        )?,
        9..=16 => pool_rgba(
            pool,
            w,
            h,
            Rgba::U16(&pack(f, 65535u16 >> (16 - bits), |v| {
                u16::from_le_bytes([v[0], v[1]])
            })?),
            false,
            bits,
            label,
        )?,
        _ => return needs_mac(&format!("this {bits}-bit picture")),
    };
    Ok(still)
}

/// FFmpeg gives us G, B, R and optional alpha in separate planes. The
/// still reader expects packed RGBA. Keep the original integer samples.
fn pack<T: Copy>(frame: &DecodedFrame, opaque: T, read: impl Fn(&[u8]) -> T) -> Result<Vec<T>> {
    let fmt = &frame.format;
    let (w, h) = (fmt.width, fmt.height);
    let order = match fmt.layout {
        Layout::PlanarRgb => [2, 0, 1, 3],
        // Monochrome PSD files have their gray values in the first plane.
        Layout::Planar => [0, 0, 0, 3],
        _ => return Err(MediaError::decode("unexpected picture layout")),
    };
    frame.with_planes(|planes| {
        let mut out = vec![opaque; w * h * 4];
        for (channel, index) in order.into_iter().enumerate() {
            if channel == 3 && !fmt.has_alpha() {
                break;
            }
            let plane = planes.get(index).ok_or_else(|| MediaError::decode("missing picture plane"))?;
            let bytes = plane.desc.format.bytes();
            if bytes != size_of::<T>() || plane.desc.width < w || plane.desc.height < h {
                return Err(MediaError::decode("unexpected picture plane"));
            }
            for y in 0..h {
                // SAFETY: these full-size FFmpeg pool planes hold w samples
                // per row, one byte through 8 bits, two bytes above.
                let row = unsafe {
                    std::slice::from_raw_parts(plane.ptr.add(y * plane.stride), w * bytes)
                };
                for (x, sample) in row.chunks_exact(bytes).enumerate() {
                    out[(y * w + x) * 4 + channel] = read(sample);
                }
            }
        }
        Ok(out)
    })?
}

pub fn has_gain_map(path: &Path) -> Result<bool> {
    let mut header = [0; 12];
    let n = File::open(path)?.read(&mut header)?;
    if header.starts_with(&[0xff, 0xd8]) {
        // Not every second picture of a JPEG is a gain map: one names itself
        // as ISO 21496-1, Adobe and Google, or Apple do.
        let file = std::fs::read(path)?;
        let names: [&[u8]; 3] = [
            b"urn:iso:std:iso:ts:21496:-1",
            b"http://ns.adobe.com/hdr-gain-map/",
            b"urn:com:apple:photo:2020:aux:hdrgainmap",
        ];
        return Ok(names
            .iter()
            .any(|name| file.windows(name.len()).any(|w| w == *name)));
    }
    if header[..n].get(4..8) != Some(b"ftyp") {
        return Ok(false);
    }
    let file = std::fs::read(path)?;
    Ok(super::avif::has_tone_map(&file))
}

/// A still through its own profile into premultiplied linear sRGB.
pub fn convert_to_linear_srgb(
    still: &StillImage,
    pool: &FramePool,
    alpha: AlphaMode,
) -> Result<StillImage> {
    super::linear::through(still, pool, alpha, |profile, _, mut color| {
        super::profile::to_linear_srgb(profile, &mut color)?;
        Ok(color)
    })
}

pub fn read_preview(_: &Path, _: &FramePool, _: u32) -> Result<StillImage> {
    needs_mac("a preview")
}

pub fn preview_probe(_: &Path) -> Option<(u32, u32, u8)> {
    None
}

/// Count every frame and keep its own duration. Only the current decoded
/// picture is needed, even for a long animation.
fn timing<'a>(decoder: impl AnimationDecoder<'a>) -> Result<Option<Animation>> {
    let loops = match decoder.loop_count() {
        image::metadata::LoopCount::Infinite => 0,
        image::metadata::LoopCount::Finite(n) => n.get(),
    };
    let mut delays = Vec::new();
    for frame in decoder.into_frames() {
        let delay = frame.map_err(|e| MediaError::Image(e.to_string()))?.delay();
        let (n, d) = delay.numer_denom_ms();
        delays.push(if n == 0 {
            0.1
        } else {
            f64::from(n) / f64::from(d) / 1000.
        });
    }
    Ok((delays.len() > 1).then_some(Animation {
        frames: delays.len(),
        delays,
        loop_count: Some(loops),
    }))
}

pub fn animation(path: &Path) -> Result<Option<Animation>> {
    let open = || File::open(path).map(BufReader::new);
    let broken = |e: image::ImageError| MediaError::Image(e.to_string());
    let mut head = [0u8; 512];
    let n = File::open(path)?.read(&mut head)?;
    match super::sniff(&head[..n]) {
        ImageFormat::Gif => timing(image::codecs::gif::GifDecoder::new(open()?).map_err(broken)?),
        ImageFormat::Png => {
            let png = image::codecs::png::PngDecoder::new(open()?).map_err(broken)?;
            if png.is_apng().map_err(broken)? {
                return timing(png.apng().map_err(broken)?);
            }
            Ok(None)
        }
        ImageFormat::WebP => {
            let webp = image::codecs::webp::WebPDecoder::new(open()?).map_err(broken)?;
            if webp.has_animation() {
                return timing(webp);
            }
            Ok(None)
        }
        // No sequence decoder for AVIF. Still reject an animation where a
        // single picture is required.
        ImageFormat::Avif if super::avif_moves(&head[..n]) => Ok(Some(Animation {
            frames: 2,
            delays: vec![0.1; 2],
            loop_count: None,
        })),
        _ => Ok(None),
    }
}

pub fn pixel_size(path: &Path) -> Result<(u32, u32)> {
    let mut head = [0u8; 512];
    let n = File::open(path)?.read(&mut head)?;
    let format = super::sniff(&head[..n]);
    if format == ImageFormat::Tga {
        let mut reader = image::ImageReader::open(path)?;
        reader.set_format(image::ImageFormat::Tga);
        return reader.into_dimensions().map_err(|e| MediaError::Image(e.to_string()));
    }
    if matches!(format, ImageFormat::Heif | ImageFormat::Psd) {
        let input = crate::ff::Input::open(path)?;
        let stream = input.best_video().ok_or_else(|| MediaError::invalid("no image stream"))?;
        let info = input.codec_info(stream);
        if info.width <= 0 || info.height <= 0 {
            return Err(MediaError::invalid("invalid picture size"));
        }
        return Ok((info.width as u32, info.height as u32));
    }
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    reader.into_dimensions().map_err(|e| MediaError::Image(e.to_string()))
}

/// The most a whole decode can hold: float RGBA.
pub fn decoded_bytes_estimate(path: &Path) -> Result<usize> {
    let (w, h) = pixel_size(path)?;
    Ok(w as usize * h as usize * 16)
}

pub fn preview_bytes_estimate(path: &Path, _: u32) -> Result<usize> {
    decoded_bytes_estimate(path)
}
