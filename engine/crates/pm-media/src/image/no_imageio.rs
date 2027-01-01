//! ImageIO and ColorSync where there are none (Linux). The pictures only
//! they open are refused by name: the Mac opens those before it sends a
//! project. No previews either; every still is read whole.

use super::{Animation, ImageFormat, StillImage};
use crate::error::{MediaError, Result};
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

pub fn read_still(path: &Path, pool: &FramePool, format: ImageFormat, _: bool) -> Result<StillImage> {
    match format {
        ImageFormat::Psd | ImageFormat::Tga => super::ffmpeg_picture(path, pool, format),
        _ => needs_mac(&format!("this {format:?} picture")),
    }
}

pub fn has_gain_map(_: &Path) -> Result<bool> {
    needs_mac("a picture that may carry a gain map")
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

/// Two when the picture has more than one frame: the renderer refuses those.
pub fn animation(path: &Path) -> Result<Option<Animation>> {
    let open = || File::open(path).map(BufReader::new);
    let broken = |e: image::ImageError| MediaError::Image(e.to_string());
    let mut head = [0u8; 512];
    let n = File::open(path)?.read(&mut head)?;
    let moves = match super::sniff(&head[..n]) {
        ImageFormat::Gif => {
            let decoder = image::codecs::gif::GifDecoder::new(open()?).map_err(broken)?;
            decoder.into_frames().take(2).count() > 1
        }
        ImageFormat::Png => image::codecs::png::PngDecoder::new(open()?)
            .and_then(|d| d.is_apng())
            .map_err(broken)?,
        ImageFormat::WebP => image::codecs::webp::WebPDecoder::new(open()?)
            .map_err(broken)?
            .has_animation(),
        ImageFormat::Avif => super::avif_moves(&head[..n]),
        _ => false,
    };
    Ok(moves.then(|| Animation { frames: 2, delays: vec![0.1; 2], loop_count: None }))
}

pub fn pixel_size(path: &Path) -> Result<(u32, u32)> {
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
