//! Still and animated image readers (section 13 "Images"): libjpeg-turbo for
//! JPEG (8 and 12-bit, lossless 2 to 16, arithmetic); the `image` crate for
//! PNG (1 to 16-bit), TIFF, BMP, ICO, GIF, and WebP; dav1d for AVIF;
//! ImageIO for HEIF/HEIC, CMYK with a profile, the TIFF models the `image`
//! crate does not read, animation frames, and anything else macOS reads;
//! OpenEXR's C library for EXR; FFmpeg for DPX; resvg for SVG; and pictures
//! the Mac opened for a machine that can't ([`opened`]). Off the Mac
//! (`no_imageio.rs`) FFmpeg, the `tiff` crate and `profile.rs` stand in for
//! ImageIO and ColorSync; what they don't read is refused by name.
//!
//! Pixels are returned as they are stored, at the file's depth: an RGBA
//! plane in pool memory (8 or 16-bit integer, half or float), or AVIF's
//! Y′CbCr planes. Color facts are returned as the file states them
//! ([`ImageColor`]); only models with no RGB reading (CMYK, Lab, indexed
//! TIFF) are converted, by ColorSync through their profile. Orientation is
//! applied as Chromium shows it (WebP EXIF ignored; AVIF by the consumer).

pub mod avif;
pub mod exr;
pub mod icc;
#[cfg(target_os = "macos")]
pub mod imageio;
#[cfg(not(target_os = "macos"))]
#[path = "no_imageio.rs"]
pub mod imageio;
pub mod jpeg;
mod linear;
pub mod opened;
pub mod png_color;
#[cfg(any(test, not(target_os = "macos")))]
mod profile;
pub mod raster;
pub mod sequence;
pub mod svg;
mod svg_broken;

use crate::error::{MediaError, Result};
use crate::frame::{
    DecodedFrame, Layout, PixelFormat, Pixels, PlaneDesc, PlaneFormat, PoolFrame, PoolPlane,
};
use crate::pool::{FramePool, ROW_ALIGN};
use icc::IccClass;
use pm_protocol::color::{AlphaMode, Range, SampleAlignment, Transfer};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImageBackend {
    LibjpegTurbo,
    ImageCrate,
    ImageIo,
    OpenExr,
    Ffmpeg,
    Resvg,
    Dav1d,
    /// The Mac's own samples ([`opened`]).
    Opened,
}

/// Formats recognized from the first bytes of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImageFormat {
    Png,
    Jpeg,
    Tiff,
    Bmp,
    Ico,
    Gif,
    WebP,
    Exr,
    Dpx,
    /// Truevision TGA, read by ImageIO.
    Tga,
    /// A Photoshop document's flattened image (PSD, PSB), read by ImageIO.
    Psd,
    Heif,
    Avif,
    Svg,
    /// A picture the Mac opened ([`opened`]).
    Opened,
    Other,
}

pub fn sniff(head: &[u8]) -> ImageFormat {
    let at = |o: usize, m: &[u8]| head.get(o..o + m.len()) == Some(m);
    if at(0, b"\x89PNG\r\n\x1a\n") {
        ImageFormat::Png
    } else if at(0, &[0xFF, 0xD8, 0xFF]) {
        ImageFormat::Jpeg
    } else if at(0, b"II*\0") || at(0, b"MM\0*") || at(0, b"II+\0") || at(0, b"MM\0+") {
        ImageFormat::Tiff
    } else if at(0, opened::MAGIC) {
        ImageFormat::Opened
    } else if at(0, b"BM") {
        ImageFormat::Bmp
    } else if at(0, &[0, 0, 1, 0]) {
        ImageFormat::Ico
    } else if at(0, b"GIF87a") || at(0, b"GIF89a") {
        ImageFormat::Gif
    } else if at(0, b"RIFF") && at(8, b"WEBP") {
        ImageFormat::WebP
    } else if at(0, &[0x76, 0x2F, 0x31, 0x01]) {
        ImageFormat::Exr
    } else if at(0, b"SDPX") || at(0, b"XPDS") {
        ImageFormat::Dpx
    } else if at(0, b"8BPS\0\x01") || at(0, b"8BPS\0\x02") {
        ImageFormat::Psd
    } else if at(4, b"ftyp") {
        // Only image brands: MOV and MP4 movies carry `ftyp` too.
        let any = |set: &[&[u8; 4]]| has_brand(head, set);
        if any(&[b"avif", b"avis"]) {
            ImageFormat::Avif
        } else if any(&[
            b"mif1", b"msf1", b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis",
        ]) {
            ImageFormat::Heif
        } else {
            ImageFormat::Other
        }
    } else if svg::sniff(head) {
        ImageFormat::Svg
    } else if tga(head) {
        ImageFormat::Tga
    } else {
        ImageFormat::Other
    }
}

/// Whether the file's `ftyp` box names one of `set`.
fn has_brand(head: &[u8], set: &[&[u8; 4]]) -> bool {
    let size = head
        .get(..4)
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let brand = head.get(8..12).unwrap_or(&[]);
    let mut compat = head
        .get(16..size.clamp(16, head.len().max(16)))
        .unwrap_or(&[])
        .chunks_exact(4);
    set.iter().any(|b| brand == &b[..]) || compat.any(|c| set.iter().any(|b| c == &b[..]))
}

/// An AVIF with a sequence of pictures in it (`avis`), whatever its main one.
#[cfg(any(test, not(target_os = "macos")))]
fn avif_moves(head: &[u8]) -> bool {
    has_brand(head, &[b"avis"])
}

/// A Truevision TGA header. The format has no signature (the TGA 2.0
/// footer is at the end of the file), so all 18 header bytes must describe
/// an image: a color map exactly when the type is paletted, a depth its
/// type takes, attribute bits a depth can carry, a size, and the reserved
/// interleave bits clear. Other media's first bytes fail it.
fn tga(head: &[u8]) -> bool {
    let Some(h) = head.get(..18) else {
        return false;
    };
    let le = |i: usize| u16::from_le_bytes([h[i], h[i + 1]]);
    let no_map = h[1] == 0 && h[3..8] == [0; 5];
    let image = match h[2] {
        1 | 9 => h[1] == 1 && le(5) > 0 && matches!(h[7], 15 | 16 | 24 | 32) && h[16] == 8,
        2 | 10 => no_map && matches!(h[16], 15 | 16 | 24 | 32),
        3 | 11 => no_map && matches!(h[16], 8 | 16),
        _ => false,
    };
    let attribute = h[17] & 0x0f;
    let attributes = attribute == 0 || matches!(h[16], 16 | 32) && attribute <= 8;
    image && attributes && h[17] & 0xc0 == 0 && le(12) > 0 && le(14) > 0
}

/// How a still's values relate to light and to its alpha: the file's own
/// color facts, as stored. Which of them applies is decided by the reader
/// (PNG's chunk precedence, AVIF's `colr` boxes); the renderer turns them
/// into a conversion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageColor {
    #[serde(skip)]
    pub icc: Option<Vec<u8>>,
    pub icc_bytes: Option<usize>,
    /// The embedded profile's class; None without a profile (read as sRGB).
    pub icc_class: Option<IccClass>,
    pub transfer: Transfer,
    pub alpha: AlphaMode,
    /// Chromaticities (red, green, blue, white x/y): OpenEXR
    /// `chromaticities`, PNG `cHRM`. Absent means the primaries come from
    /// `cicp`, the profile, or Rec.709.
    pub chromaticities: Option<[f32; 8]>,
    /// H.273 colour primaries, transfer characteristics, matrix
    /// coefficients and full-range flag: PNG `cICP`, AVIF `colr nclx` (or
    /// the AV1 sequence header). An ICC profile overrides its primaries and
    /// transfer (AVIF); a PNG `cICP` overrides everything else.
    pub cicp: Option<[u8; 4]>,
    /// PNG `gAMA` when it is the transfer (no `cICP`, `iCCP` or `sRGB`):
    /// the file gamma `g`, stored samples being linear light to the power
    /// `g`.
    pub gamma: Option<f32>,
    /// Maximum luminance of the mastering display in cd/m² (PNG `mDCV`),
    /// the content peak of a PQ still's tone map.
    pub mastering_peak: Option<f64>,
    /// H.273 `chroma_sample_loc_type` of Y′CbCr samples (AVIF), when known.
    pub chroma_location: Option<u8>,
    /// The file carries a gain map (ISO 21496-1 or Apple's), whichever
    /// rendition was read ([`Rendition`]).
    pub gain_map: bool,
    /// The samples went through the profile already
    /// ([`imageio::convert_to_linear_srgb`]): linear Rec.709, their colour
    /// times `alpha`. Interpret Footage's say went into them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub converted: bool,
}

impl ImageColor {
    /// No profile or color description: read as sRGB.
    pub fn plain(transfer: Transfer, alpha: AlphaMode) -> ImageColor {
        ImageColor {
            icc: None,
            icc_bytes: None,
            icc_class: None,
            transfer,
            alpha,
            chromaticities: None,
            cicp: None,
            gamma: None,
            mastering_peak: None,
            chroma_location: None,
            gain_map: false,
            converted: false,
        }
    }

    /// With an embedded ICC profile, classified.
    pub fn with_icc(mut self, icc: Option<Vec<u8>>) -> ImageColor {
        self.icc_class = icc.as_deref().map(icc::classify);
        self.icc_bytes = icc.as_ref().map(Vec::len);
        self.icc = icc;
        self
    }
}

/// A decoded still (or one animation frame).
#[derive(Clone, Debug)]
pub struct StillImage {
    /// The samples in pool memory: one RGBA plane (`Layout::Rgba`), or
    /// Y′CbCr planes with an optional alpha plane (`Layout::Planar`: AVIF).
    pub frame: DecodedFrame,
    pub format: ImageFormat,
    pub backend: ImageBackend,
    /// Bits per stored component (8, 16, 32 for float; 16 for half).
    pub bit_depth: u8,
    pub float: bool,
    pub color: ImageColor,
    /// EXIF orientation (1 to 8) the image is shown with.
    pub orientation: u8,
    /// Whether `frame` already shows `orientation` (packed RGBA readers
    /// permute their pixels). Planar AVIF samples are stored unoriented; the
    /// consumer applies `orientation` after conversion.
    pub oriented: bool,
}

/// Animation facts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Animation {
    pub frames: usize,
    /// Each frame's delay in seconds.
    pub delays: Vec<f64>,
    pub loop_count: Option<u32>,
}

/// Which picture of a still with a gain map is read (Interpret Footage's
/// `gainMap`: `"hdr"`, `"sdrBase"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Rendition {
    /// The HDR picture: the base with its gain map applied at the headroom
    /// the map describes (BT.709 PQ, SDR white at 203 cd/m²).
    #[default]
    Hdr,
    /// The SDR base image only, as its own decoder reads it.
    SdrBase,
}

/// Reads a still (the first frame of an animation); a still with a gain
/// map as HDR.
pub fn read(path: &Path, pool: &FramePool) -> Result<StillImage> {
    read_with(path, pool, Rendition::Hdr)
}

/// [`read`] for a picture inside another file, a model's texture. The readers
/// take files, so it is one for as long as that takes.
pub fn read_bytes(bytes: &[u8], pool: &FramePool) -> Result<StillImage> {
    use std::sync::atomic::{AtomicU64, Ordering};
    if let Some(opener) = crate::elsewhere::opener() {
        return opener.still_of(bytes, pool);
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("powermove-{}-{number}.img", std::process::id()));
    let still = std::fs::write(&path, bytes).map_err(Into::into).and_then(|()| read(&path, pool));
    let _ = std::fs::remove_file(&path);
    still
}

/// [`read`], choosing the rendition of a still with a gain map. JPEG and
/// AVIF stills are asked of ImageIO only when their headers carry the
/// structure a gain map needs (a JPEG's MPF segment, an AVIF's `tmap`), so
/// others keep their own decoders.
pub fn read_with(path: &Path, pool: &FramePool, rendition: Rendition) -> Result<StillImage> {
    if let Some(opener) = crate::elsewhere::opener() {
        return opener.still(path, pool, rendition);
    }
    let mut head = [0u8; 4096];
    let n = {
        use std::io::Read;
        std::fs::File::open(path)?.read(&mut head)?
    };
    let format = sniff(&head[..n]);
    let hdr = rendition == Rendition::Hdr;
    let mapped = !matches!(format, ImageFormat::Heif) && gain_map(path, format, &head[..n])?;
    #[cfg(target_os = "macos")]
    if mapped && hdr {
        return imageio::read_still(path, pool, format, true);
    }
    let mut still = read_native(path, pool, format, hdr)?;
    still.color.gain_map |= mapped;
    Ok(still)
}

/// Whether the still at `path` carries a gain map (Interpret Footage offers
/// its SDR base then).
pub fn has_gain_map(path: &Path) -> Result<bool> {
    if let Some(opener) = crate::elsewhere::opener() {
        return opener.has_gain_map(path);
    }
    let mut head = [0u8; 512];
    let n = {
        use std::io::Read;
        std::fs::File::open(path)?.read(&mut head)?
    };
    gain_map(path, sniff(&head[..n]), &head[..n])
}

/// A JPEG, AVIF or HEIF still with a gain map, asking ImageIO only when the
/// header has the structure one needs.
fn gain_map(path: &Path, format: ImageFormat, head: &[u8]) -> Result<bool> {
    Ok(match format {
        ImageFormat::Jpeg => jpeg_mpf(path)? && imageio::has_gain_map(path)?,
        ImageFormat::Avif => head.windows(4).any(|w| w == b"tmap") && imageio::has_gain_map(path)?,
        ImageFormat::Heif => imageio::has_gain_map(path)?,
        _ => false,
    })
}

/// Whether a JPEG has an MPF segment (APP2 `MPF\0`) before its scan: where
/// gain-map JPEGs (ISO 21496-1, Apple's, Adobe's) keep their second image.
fn jpeg_mpf(path: &Path) -> Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut at = 2u64;
    for _ in 0..64 {
        file.seek(SeekFrom::Start(at))?;
        let mut marker = [0u8; 8];
        if file.read_exact(&mut marker).is_err() || marker[0] != 0xFF {
            return Ok(false);
        }
        let length = u64::from(u16::from_be_bytes([marker[2], marker[3]]));
        match marker[1] {
            0xDA | 0xD9 => return Ok(false),
            0xE2 if &marker[4..8] == b"MPF\0" => return Ok(true),
            _ => at += 2 + length,
        }
    }
    Ok(false)
}

fn read_native(
    path: &Path,
    pool: &FramePool,
    format: ImageFormat,
    hdr: bool,
) -> Result<StillImage> {
    match format {
        ImageFormat::Exr => exr::read(path, pool),
        ImageFormat::Jpeg => jpeg::read(path, pool),
        ImageFormat::Svg => svg::read(path, pool),
        ImageFormat::Dpx => ffmpeg_still(path, pool),
        ImageFormat::Avif => avif::read(path, pool),
        ImageFormat::Opened => opened::read(path, pool),
        ImageFormat::Heif | ImageFormat::Tga | ImageFormat::Psd | ImageFormat::Other => {
            imageio::read_still(path, pool, format, hdr)
        }
        // The `image` crate reads RGB and gray TIFFs only: it fails on
        // palette, YCbCr, and Lab, and turns CMYK into RGB without its
        // profile. ImageIO converts those through their profile.
        ImageFormat::Tiff if !matches!(raster::tiff_photometric(path)?, Some(0..=2)) => {
            imageio::read_frame(path, 0, pool, format)
        }
        // Gray+alpha TIFF is a valid app import that image's TIFF adapter
        // cannot expand. ImageIO preserves its source precision and alpha.
        ImageFormat::Tiff => {
            raster::read(path, pool, format).or_else(|_| imageio::read_frame(path, 0, pool, format))
        }
        _ => raster::read(path, pool, format),
    }
}

/// Animation frame count and delays (GIF, APNG, animated WebP and AVIF,
/// HEIF sequences), through ImageIO. None for stills.
pub fn animation(path: &Path) -> Result<Option<Animation>> {
    match crate::elsewhere::opener() {
        Some(opener) => opener.animation(path),
        None => imageio::animation(path),
    }
}

/// [`imageio::decoded_bytes_estimate`] of the preview
/// [`imageio::read_preview`] makes at `edge` (its longest side), never more
/// than the whole image's.
pub fn preview_bytes_estimate(path: &Path, edge: u32) -> Result<usize> {
    let whole = imageio::decoded_bytes_estimate(path)?;
    let (w, h) = imageio::pixel_size(path)?;
    let ratio = (f64::from(edge) / f64::from(w.max(h).max(1))).min(1.0);
    Ok((whole as f64 * ratio * ratio).ceil() as usize)
}

/// Packed RGBA samples ready to place in pool memory.
pub enum Rgba<'a> {
    U8(&'a [u8]),
    U16(&'a [u16]),
    F16(&'a [u16]),
    F32(&'a [f32]),
}

/// The samples of a packed RGBA frame as 0..1 RGBA (integers over their
/// maximum code; floats as stored).
pub fn rgba_unit(f: &DecodedFrame) -> Result<Vec<f32>> {
    let mut out = Vec::with_capacity(f.format.width * f.format.height * 4);
    rgba_unit_rows(f, |row| out.extend_from_slice(row))?;
    Ok(out)
}

/// [`rgba_unit`] a row at a time, top to bottom: a large picture is never held
/// whole as floats.
pub fn rgba_unit_rows(f: &DecodedFrame, mut each: impl FnMut(&mut [f32])) -> Result<()> {
    let (w, h) = (f.format.width, f.format.height);
    let format = f.format.planes[0].format;
    let max = ((1u32 << f.format.bits.clamp(1, 16)) - 1) as f32;
    f.with_planes(|pl| {
        let p = &pl[0];
        let mut out = Vec::with_capacity(w * 4);
        for y in 0..h {
            // SAFETY: the plane holds `height` rows of `stride` bytes.
            let row = |n: usize| unsafe { std::slice::from_raw_parts(p.ptr.add(y * p.stride), n) };
            out.clear();
            match format {
                PlaneFormat::Rgba8 => out.extend(row(w * 4).iter().map(|&v| f32::from(v) / max)),
                PlaneFormat::Rgba16 => out.extend(
                    row(w * 8)
                        .chunks_exact(2)
                        .map(|c| f32::from(u16::from_le_bytes([c[0], c[1]])) / max),
                ),
                PlaneFormat::Rgba16Float => out.extend(
                    row(w * 8)
                        .chunks_exact(2)
                        .map(|c| half::f16::from_bits(u16::from_le_bytes([c[0], c[1]])).to_f32()),
                ),
                _ => out.extend(
                    row(w * 16)
                        .chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])),
                ),
            }
            each(&mut out);
        }
    })
}

/// Copies packed RGBA rows into a pool frame (Metal-aligned rows).
pub fn pool_rgba(
    pool: &FramePool,
    w: usize,
    h: usize,
    px: Rgba<'_>,
    premultiplied: bool,
    bits: u8,
    label: String,
) -> Result<DecodedFrame> {
    let (pf, bpp) = match px {
        Rgba::U8(_) => (PlaneFormat::Rgba8, 4),
        Rgba::U16(_) => (PlaneFormat::Rgba16, 8),
        Rgba::F16(_) => (PlaneFormat::Rgba16Float, 8),
        Rgba::F32(_) => (PlaneFormat::Rgba32Float, 16),
    };
    let stride = (w * bpp).div_ceil(ROW_ALIGN) * ROW_ALIGN;
    let slot = pool.acquire(stride * h.max(1))?;
    let src: &[u8] = match px {
        Rgba::U8(v) => v,
        Rgba::U16(v) | Rgba::F16(v) => unsafe {
            std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2)
        },
        Rgba::F32(v) => unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 4) },
    };
    if src.len() < w * h * bpp {
        return Err(MediaError::Image(format!(
            "{} bytes for a {w}×{h} image",
            src.len()
        )));
    }
    for y in 0..h {
        unsafe {
            std::ptr::copy_nonoverlapping(
                src.as_ptr().add(y * w * bpp),
                slot.ptr().add(y * stride),
                w * bpp,
            )
        };
    }
    let float = matches!(pf, PlaneFormat::Rgba16Float | PlaneFormat::Rgba32Float);
    Ok(DecodedFrame {
        pts: 0,
        format: Arc::new(PixelFormat {
            layout: Layout::Rgba,
            bits: if float { 16 } else { bits },
            alignment: SampleAlignment::Lsb,
            range: Range::Full,
            log2_chroma_w: 0,
            log2_chroma_h: 0,
            alpha_bits: if float { 16 } else { bits },
            planes: vec![PlaneDesc {
                format: pf,
                width: w,
                height: h,
            }],
            width: w,
            height: h,
            label,
            rgba_premultiplied: premultiplied,
        }),
        pixels: Pixels::Pool(Arc::new(PoolFrame {
            planes: vec![PoolPlane {
                decoder_ptr: slot.ptr() as usize,
                slot,
                offset: 0,
                stride,
            }],
            owner: None,
            copied: true,
        })),
        color: None,
    })
}

/// Applies EXIF orientation (1 to 8) to packed pixels of `c` components.
pub fn orient<T: Copy>(
    px: &[T],
    w: usize,
    h: usize,
    c: usize,
    orientation: u8,
) -> (Vec<T>, usize, usize) {
    let swap = matches!(orientation, 5..=8);
    let (ow, oh) = if swap { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(px.len());
    for oy in 0..oh {
        for ox in 0..ow {
            // Source coordinates for each output pixel (EXIF definitions).
            let (sx, sy) = match orientation {
                2 => (w - 1 - ox, oy),
                3 => (w - 1 - ox, h - 1 - oy),
                4 => (ox, h - 1 - oy),
                5 => (oy, ox),
                6 => (oy, h - 1 - ox),
                7 => (w - 1 - oy, h - 1 - ox),
                8 => (w - 1 - oy, ox),
                _ => (ox, oy),
            };
            let i = (sy * w + sx) * c;
            out.extend_from_slice(&px[i..i + c]);
        }
    }
    (out, ow, oh)
}

/// DPX and other single-image formats FFmpeg reads: the first frame,
/// decoded into pool memory (planar RGB or Y′CbCr at native depth).
pub fn ffmpeg_still(path: &Path, pool: &FramePool) -> Result<StillImage> {
    ffmpeg_picture(path, pool, ImageFormat::Dpx)
}

fn ffmpeg_picture(path: &Path, pool: &FramePool, format: ImageFormat) -> Result<StillImage> {
    let input = crate::ff::Input::open(path)?;
    let v = input
        .best_video()
        .ok_or_else(|| MediaError::invalid("no image stream"))?;
    let info = input.codec_info(v);
    let mut dec = crate::ff::decoder::FfDecoder::new(&input, v, None, pool.clone(), 1)?;
    let mut out = Vec::new();
    dec.send(Some(&input.image_packet(v)?), &mut out)?;
    dec.send(None, &mut out)?;
    let frame = out
        .into_iter()
        .next()
        .ok_or_else(|| MediaError::decode("FFmpeg output no image"))?;
    let bits = frame.format.bits;
    // Preserve explicit DPX/FFmpeg color metadata. Still defaults are sRGB,
    // not the SD-video heuristic; unknown explicit codes stay visible to
    // the interpreted-image capability check instead of becoming sRGB.
    let tagged = |value: u32, default: u8| match value {
        0 | 2 => default,
        v => u8::try_from(v).unwrap_or(255),
    };
    let planar = format == ImageFormat::Heif && frame.format.layout == Layout::Planar;
    let cicp = [
        tagged(info.color_primaries, 1),
        tagged(info.color_trc, 13),
        if planar { tagged(info.color_space, 6) } else { 0 },
        u8::from(!planar || frame.format.range == Range::Full),
    ];
    let transfer = crate::interpret::still_cicp(cicp).map_or(Transfer::DisplayE, |c| c.1);
    let mut color = ImageColor::plain(transfer, AlphaMode::Straight);
    color.cicp = Some(cicp);
    if format == ImageFormat::Heif {
        if !frame.format.has_alpha() {
            color.alpha = AlphaMode::Opaque;
        }
        color.chroma_location = u8::try_from(info.chroma_location).ok().and_then(|n| n.checked_sub(1));
    }
    Ok(StillImage {
        format,
        backend: ImageBackend::Ffmpeg,
        bit_depth: bits,
        float: false,
        color,
        orientation: 1,
        oriented: true,
        frame,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_rotates_and_flips() {
        // 3×2 image, one component: 1 2 3 / 4 5 6.
        let px = [1, 2, 3, 4, 5, 6];
        assert_eq!(orient(&px, 3, 2, 1, 1), (px.to_vec(), 3, 2));
        assert_eq!(orient(&px, 3, 2, 1, 2).0, vec![3, 2, 1, 6, 5, 4]);
        assert_eq!(orient(&px, 3, 2, 1, 3).0, vec![6, 5, 4, 3, 2, 1]);
        // 6: rotate 90° clockwise to display.
        assert_eq!(orient(&px, 3, 2, 1, 6), (vec![4, 1, 5, 2, 6, 3], 2, 3));
        // 8: rotate 90° counterclockwise.
        assert_eq!(orient(&px, 3, 2, 1, 8), (vec![3, 6, 2, 5, 1, 4], 2, 3));
    }

    #[test]
    fn sniffs_formats() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), ImageFormat::Png);
        assert_eq!(
            sniff(b"\0\0\0\x1cftypheic\0\0\0\0mif1heic"),
            ImageFormat::Heif
        );
        assert_eq!(sniff(b"\0\0\0\x1cftypavif\0\0\0\0"), ImageFormat::Avif);
        assert!(!avif_moves(b"\0\0\0\x1cftypavif\0\0\0\0mif1avifmiaf"));
        assert!(avif_moves(b"\0\0\0\x1cftypavis\0\0\0\0avifavismsf1"));
        assert!(avif_moves(b"\0\0\0\x1cftypavif\0\0\0\0mif1avismsf1"));
        // Movies are not images.
        assert_eq!(
            sniff(b"\0\0\0\x14ftypqt  \0\0\x02\0qt  \0\0\0\x08wide"),
            ImageFormat::Other
        );
        assert_eq!(
            sniff(b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2avc1mp41"),
            ImageFormat::Other
        );
        assert_eq!(
            sniff(&[0x76, 0x2F, 0x31, 0x01, 2, 0, 0, 0]),
            ImageFormat::Exr
        );
    }
}
