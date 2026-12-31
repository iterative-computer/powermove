//! A picture as the Mac opened it, for a machine that can't: the exact
//! samples of what ImageIO or ColorSync gave, with the colour facts they are
//! read by. It is a file of its own kind (docs/engine/sent-folder.md), and
//! every reader here takes it for a still like any other.
//!
//! Eight bytes `PMSTILL1`, a little-endian `u32` length and that much JSON
//! ([`Head`]), then a raw deflate stream of the RGBA rows, without padding.

use super::{ImageBackend, ImageColor, ImageFormat, Rgba, StillImage, pool_rgba};
use crate::error::{MediaError, Result};
use crate::frame::{Layout, PlaneFormat};
use crate::pool::FramePool;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub const MAGIC: &[u8; 8] = b"PMSTILL1";

/// The longest side, and the most a picture may unpack to: a file from a
/// stranger can claim any size.
pub const MAX_SIDE: usize = 32_768;
pub const MAX_BYTES: usize = 2 << 30;
const MAX_HEAD: usize = 64 << 10;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Head {
    width: usize,
    height: usize,
    samples: PlaneFormat,
    bits: u8,
    premultiplied: bool,
    bit_depth: u8,
    float: bool,
    color: ImageColor,
}

/// `still` as a file. Only packed RGBA: what ImageIO and ColorSync give.
pub fn write(still: &StillImage) -> Result<Vec<u8>> {
    let format = &still.frame.format;
    if format.layout != Layout::Rgba || !still.oriented {
        return Err(MediaError::unsupported("a still that isn't packed RGBA"));
    }
    let head = Head {
        width: format.width,
        height: format.height,
        samples: format.planes[0].format,
        bits: format.bits,
        premultiplied: format.rgba_premultiplied,
        bit_depth: still.bit_depth,
        float: still.float,
        color: ImageColor {
            icc: None,
            icc_bytes: None,
            ..still.color.clone()
        },
    };
    let json = serde_json::to_vec(&head).map_err(|e| MediaError::Image(e.to_string()))?;
    let mut out = MAGIC.to_vec();
    out.extend((json.len() as u32).to_le_bytes());
    out.extend(json);
    let row = head.width * head.samples.bytes();
    let mut packer = flate2::write::DeflateEncoder::new(out, flate2::Compression::fast());
    still.frame.with_planes(|planes| {
        (0..head.height).try_for_each(|y| {
            // SAFETY: the plane holds `height` rows of `stride` bytes.
            let bytes = unsafe {
                std::slice::from_raw_parts(planes[0].ptr.add(y * planes[0].stride), row)
            };
            packer.write_all(bytes)
        })
    })??;
    Ok(packer.finish()?)
}

/// The still in the file at `path`.
pub fn read(path: &std::path::Path, pool: &FramePool) -> Result<StillImage> {
    let broken = |why: &str| MediaError::Image(format!("an opened picture {why}"));
    let mut file = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut start = [0u8; 12];
    file.read_exact(&mut start)?;
    let length = u32::from_le_bytes([start[8], start[9], start[10], start[11]]) as usize;
    if &start[..8] != MAGIC || length > MAX_HEAD {
        return Err(broken("without its head"));
    }
    let mut json = vec![0; length];
    file.read_exact(&mut json)?;
    let head: Head =
        serde_json::from_slice(&json).map_err(|e| broken(&format!("with a broken head: {e}")))?;
    let (w, h) = (head.width, head.height);
    if !(1..=MAX_SIDE).contains(&w)
        || !(1..=MAX_SIDE).contains(&h)
        || w * h * head.samples.bytes() > MAX_BYTES
        || !(1..=16).contains(&head.bits)
    {
        return Err(broken("of an impossible size"));
    }
    let size = w * h * head.samples.bytes();
    let mut bytes = Vec::new();
    flate2::read::DeflateDecoder::new(file)
        .take(size as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() != size {
        return Err(broken("with other samples than its size"));
    }
    let halves = || {
        let pairs = bytes.chunks_exact(2);
        pairs.map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()
    };
    let (two, four);
    let samples = match head.samples {
        PlaneFormat::Rgba8 => Rgba::U8(&bytes),
        PlaneFormat::Rgba16 => {
            two = halves();
            Rgba::U16(&two)
        }
        PlaneFormat::Rgba16Float => {
            two = halves();
            Rgba::F16(&two)
        }
        PlaneFormat::Rgba32Float => {
            four = bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect::<Vec<_>>();
            Rgba::F32(&four)
        }
        _ => return Err(broken("that isn't RGBA")),
    };
    let label = "opened on a Mac".to_owned();
    Ok(StillImage {
        frame: pool_rgba(pool, w, h, samples, head.premultiplied, head.bits, label)?,
        format: ImageFormat::Opened,
        backend: ImageBackend::Opened,
        bit_depth: head.bit_depth,
        float: head.float,
        color: head.color,
        orientation: 1,
        oriented: true,
    })
}

/// Whether only a Mac answers for the still at `path`: ImageIO read it, or
/// has to be asked whether it carries a gain map.
#[cfg(target_os = "macos")]
pub fn needs_mac(path: &std::path::Path, still: &StillImage) -> Result<bool> {
    Ok(still.backend == ImageBackend::ImageIo
        || match still.format {
            ImageFormat::Jpeg => super::jpeg_mpf(path)?,
            ImageFormat::Avif => {
                let mut head = Vec::new();
                std::fs::File::open(path)?.take(4096).read_to_end(&mut head)?;
                head.windows(4).any(|w| w == b"tmap")
            }
            _ => false,
        })
}
