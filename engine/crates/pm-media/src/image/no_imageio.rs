//! ImageIO and ColorSync where there are none (Linux). The pictures only
//! they open are refused by name: the Mac opens those before it sends a
//! project. No previews either; every still is read whole.

use super::{Animation, ImageFormat, Rgba, StillImage, pool_rgba};
use crate::error::{MediaError, Result};
use crate::frame::{DecodedFrame, Layout};
use crate::pool::FramePool;
use image::AnimationDecoder;
use pm_protocol::color::AlphaMode;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

fn needs_mac<T>(what: &str) -> Result<T> {
    Err(MediaError::unsupported(format!("{what} needs a Mac")))
}

pub fn read_frame(_: &Path, _: usize, _: &FramePool, format: ImageFormat) -> Result<StillImage> {
    needs_mac(&format!("this {format:?} picture"))
}

pub fn read_still(
    path: &Path,
    pool: &FramePool,
    format: ImageFormat,
    _: bool,
) -> Result<StillImage> {
    if format == ImageFormat::Heif {
        return super::ffmpeg_picture(path, pool, format);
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
    // A JPEG with MPF is not necessarily a gain map. The parser below
    // only handles the item table in HEIF containers.
    let mut header = [0; 12];
    let n = File::open(path)?.read(&mut header)?;
    if header[..n].get(4..8) != Some(b"ftyp") {
        return Ok(false);
    }
    let file = std::fs::read(path)?;
    Ok(super::avif::heif_properties(&file).is_some_and(|(_, _, mapped)| mapped))
}

pub fn convert_to_linear_srgb(_: &StillImage, _: &FramePool, _: AlphaMode) -> Result<StillImage> {
    needs_mac("a picture with a colour profile of its own")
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
