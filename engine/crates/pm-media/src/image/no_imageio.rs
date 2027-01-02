//! ImageIO and ColorSync where there are none (Linux). The pictures only
//! they open are refused by name: the Mac opens those before it sends a
//! project.

use super::icc::IccClass;
use super::raster::{tiff_icc, tiff_short};
use super::{
    Animation, ImageBackend, ImageColor, ImageFormat, Rgba, StillImage, orient, pool_rgba,
};
use crate::error::{MediaError, Result};
use crate::frame::{DecodedFrame, Layout, PlaneFormat};
use crate::pool::FramePool;
use image::{AnimationDecoder, ImageDecoder};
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

/// A still no longer than `max_edge` on a side, its colours and depth as the
/// whole has them. A JPEG is decoded near that size; the others have no
/// smaller decode.
pub fn read_preview(path: &Path, pool: &FramePool, max_edge: u32) -> Result<StillImage> {
    let edge = max_edge.max(1) as usize;
    let whole = FramePool::new(0);
    let still = match format_of(path)? {
        ImageFormat::Jpeg => super::jpeg::read_at_least(path, &whole, edge)?,
        format => super::read_native(path, &whole, format, false)?,
    };
    reduced(still, pool, edge)
}

/// `still` no longer than `edge` on a side, each pixel the mean of the area
/// it stands for.
fn reduced(still: StillImage, pool: &FramePool, edge: usize) -> Result<StillImage> {
    let f = &still.frame.format;
    if f.layout != Layout::Rgba {
        return Err(MediaError::unsupported("a preview of a planar still"));
    }
    let (w, h) = (f.width, f.height);
    let scale = edge as f64 / w.max(h) as f64;
    if scale >= 1.0 {
        return Ok(still);
    }
    let small = |n: usize| ((n as f64 * scale).round() as usize).max(1);
    let (sw, sh) = (small(w), small(h));
    let (columns, rows) = (shares(w, sw), shares(h, sh));
    // What a clear pixel holds is not in the picture.
    let straight = still.color.alpha == AlphaMode::Straight;
    let mut out = vec![0f32; sw * sh * 4];
    let (mut y, mut line) = (0, vec![[0f32; 4]; sw]);
    super::rgba_unit_rows(&still.frame, |row| {
        let mut pixels = row.chunks_exact(4).zip(&columns);
        line.fill([0.0; 4]);
        for (px, &(x, here, next)) in &mut pixels {
            let shown = if straight { px[3] } else { 1.0 };
            let px = [px[0] * shown, px[1] * shown, px[2] * shown, px[3]];
            for c in 0..4 {
                line[x][c] += px[c] * here;
            }
            if next > 0.0 {
                for c in 0..4 {
                    line[x + 1][c] += px[c] * next;
                }
            }
        }
        let (to, here, next) = rows[y];
        for (to, part) in [(to, here), (to + 1, next)] {
            if part > 0.0 {
                let out = &mut out[to * sw * 4..][..sw * 4];
                for (o, v) in out.iter_mut().zip(line.as_flattened()) {
                    *o += v * part;
                }
            }
        }
        y += 1;
    })?;
    if straight {
        for px in out.chunks_exact_mut(4).filter(|px| px[3] > 0.0) {
            for c in 0..3 {
                px[c] /= px[3];
            }
        }
    }
    let max = ((1u32 << f.bits.clamp(1, 16)) - 1) as f32;
    let (bytes, words): (Vec<u8>, Vec<u16>);
    let px = match f.planes[0].format {
        PlaneFormat::Rgba8 => {
            bytes = out.iter().map(|v| (v * max).round() as u8).collect();
            Rgba::U8(&bytes)
        }
        PlaneFormat::Rgba16 => {
            words = out.iter().map(|v| (v * max).round() as u16).collect();
            Rgba::U16(&words)
        }
        PlaneFormat::Rgba16Float => {
            words = out.iter().map(|&v| half::f16::from_f32(v).to_bits()).collect();
            Rgba::F16(&words)
        }
        _ => Rgba::F32(&out),
    };
    let label = f.label.clone();
    let frame = pool_rgba(pool, sw, sh, px, f.rgba_premultiplied, f.bits, label)?;
    Ok(StillImage { frame, ..still })
}

/// Where each of `from` samples goes among `to` fewer: the first it falls
/// in, its share of that one's mean, and its share of the next one's.
fn shares(from: usize, to: usize) -> Vec<(usize, f32, f32)> {
    (0..from)
        .map(|i| {
            // In units of 1 / (from · to) of the side: whole numbers.
            let (start, end) = (i * to, (i + 1) * to);
            let (at, edge) = (start / from, (start / from + 1) * from);
            let part = |n: usize| (n as f64 / from as f64) as f32;
            (at, part(end.min(edge) - start), part(end.saturating_sub(edge)))
        })
        .collect()
}

/// The size it is shown at and its depth, from the header, where there is
/// one picture and no gain map.
pub fn preview_probe(path: &Path) -> Option<(u32, u32, u8)> {
    let ((w, h), sample) = described(path).ok()?;
    let single = matches!(animation(path), Ok(None)) && !super::has_gain_map(path).ok()?;
    (single && w > 0 && h > 0).then_some((w, h, sample as u8 * 8))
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

fn format_of(path: &Path) -> Result<ImageFormat> {
    let mut head = [0u8; 4096];
    let n = File::open(path)?.read(&mut head)?;
    Ok(super::sniff(&head[..n]))
}

/// The size a still is shown at and the bytes one of its samples takes here,
/// from its header.
fn described(path: &Path) -> Result<((u32, u32), usize)> {
    let broken = |e: image::ImageError| MediaError::Image(e.to_string());
    let turned = |(w, h): (u32, u32), turned: bool| if turned { (h, w) } else { (w, h) };
    let format = format_of(path)?;
    match format {
        ImageFormat::Jpeg => {
            let (info, orientation) = super::jpeg::info(path)?;
            let eight = info.precision <= 8 && super::jpeg::handles(&info);
            let size = turned((info.width as u32, info.height as u32), orientation >= 5);
            Ok((size, if eight { 1 } else { 2 }))
        }
        ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Psd => {
            if format != ImageFormat::Psd {
                let file = std::fs::read(path)?;
                if let Ok((w, h)) = super::avif::size(&file) {
                    return Ok(((w as u32, h as u32), 1 + usize::from(super::avif::deep(&file)?)));
                }
            }
            let input = crate::ff::Input::open(path)?;
            let stream = input.best_video().ok_or_else(|| MediaError::invalid("no image stream"))?;
            let info = input.codec_info(stream);
            if info.width <= 0 || info.height <= 0 {
                return Err(MediaError::invalid("invalid picture size"));
            }
            let size = (info.width as u32, info.height as u32);
            Ok((size, 1 + usize::from(info.bit_depth > 8)))
        }
        _ => {
            let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
            if format == ImageFormat::Tga {
                reader.set_format(image::ImageFormat::Tga);
            }
            let mut decoder = reader.into_decoder().map_err(broken)?;
            let color = decoder.color_type();
            let mut sample = color.bytes_per_pixel() / color.channel_count();
            // Ink becomes half float (`inked`) or 16 bits (`read_frame`).
            if format == ImageFormat::Tiff
                && !matches!(super::raster::tiff_photometric(path)?, Some(0..=2))
            {
                sample = 2;
            }
            // As `raster::read` shows it.
            let quarter = format != ImageFormat::WebP
                && decoder.orientation().is_ok_and(|o| o.to_exif() >= 5);
            Ok((turned(decoder.dimensions(), quarter), sample.into()))
        }
    }
}

/// The pixel size an image is drawn at, after its orientation.
pub fn pixel_size(path: &Path) -> Result<(u32, u32)> {
    Ok(described(path)?.0)
}

/// The bytes a whole decode holds at most: RGBA at the depth it is read at.
pub fn decoded_bytes_estimate(path: &Path) -> Result<usize> {
    let ((w, h), sample) = described(path)?;
    Ok(w as usize * h as usize * 4 * sample)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stills of the repository, one file of each kind and depth.
    fn fixtures() -> Vec<std::path::PathBuf> {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR"));
        ["../../fixtures", "../../fixtures/hdr-stills", "../pm-render/tests/fixtures/stills2"]
            .iter()
            .flat_map(|dir| std::fs::read_dir(crates.join(dir)).unwrap())
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .collect()
    }

    /// The header gives the size and the bytes the decode then has, for
    /// every kind of still: too much refuses a large one, too little lets
    /// memory run over.
    #[test]
    fn the_header_says_what_the_decode_holds() {
        let mut seen = std::collections::BTreeMap::new();
        for path in fixtures() {
            let name = path.display();
            let (Ok(bytes), Ok(still)) =
                (decoded_bytes_estimate(&path), super::super::read(&path, &FramePool::new(0)))
            else {
                continue;
            };
            let f = &still.frame.format;
            let turned = !still.oriented && still.orientation >= 5;
            let shown = if turned { (f.height, f.width) } else { (f.width, f.height) };
            let (w, h) = pixel_size(&path).unwrap();
            assert_eq!((w as usize, h as usize), shown, "{name}");
            if f.layout == Layout::Rgba {
                assert_eq!(bytes, f.visible_bytes(), "{name}");
            } else {
                assert!(bytes >= f.visible_bytes(), "{name}");
            }
            *seen.entry(format!("{:?} {}", still.format, still.bit_depth)).or_insert(0) += 1;
        }
        println!("{seen:?}");
        assert!(seen.len() >= 10, "{seen:?}");
    }

    /// A preview shows what the whole does, turned and coloured the same.
    #[test]
    fn a_preview_is_the_whole_made_smaller() {
        use super::super::Rendition;
        let mut seen = std::collections::BTreeMap::new();
        for path in fixtures() {
            let name = path.display();
            let pool = FramePool::new(0);
            let Ok(whole) = super::super::read_with(&path, &pool, Rendition::SdrBase) else {
                continue;
            };
            let (w, h) = (whole.frame.format.width, whole.frame.format.height);
            let edge = w.max(h) / 3;
            if whole.frame.format.layout != Layout::Rgba || edge < 8 {
                continue;
            }
            let preview = read_preview(&path, &pool, edge as u32).unwrap();
            let f = &preview.frame.format;
            assert_eq!(f.width.max(f.height), edge, "{name}");
            assert!((f.width * h).abs_diff(f.height * w) <= w.max(h), "{name}: its shape");
            assert_eq!(
                (preview.bit_depth, preview.float, preview.orientation, preview.color.alpha),
                (whole.bit_depth, whole.float, whole.orientation, whole.color.alpha),
                "{name}"
            );
            assert_eq!(preview.color.icc, whole.color.icc, "{name}");
            let expected = reduced(whole, &pool, edge).unwrap();
            let a = super::super::rgba_unit(&preview.frame).unwrap();
            let b = super::super::rgba_unit(&expected.frame).unwrap();
            let off = a.iter().zip(&b).map(|(a, b)| (a - b).abs()).sum::<f32>() / a.len() as f32;
            assert!(off < 0.02, "{name}: {off} off on average");
            *seen.entry(format!("{:?}", preview.format)).or_insert(0) += 1;
        }
        println!("{seen:?}");
        assert!(seen.len() >= 3, "{seen:?}");
    }

    /// Every sample is in the means whole, and a clear pixel's hidden colour
    /// in none.
    #[test]
    fn each_pixel_is_the_mean_of_its_area() {
        for (from, to) in [(5, 2), (7, 3), (9, 8), (1000, 333), (4, 1)] {
            let mut sums = vec![0f32; to];
            for (at, here, next) in shares(from, to) {
                sums[at] += here;
                if next > 0. {
                    sums[at + 1] += next;
                }
            }
            assert!(sums.iter().all(|s| (s - 1.).abs() < 1e-4), "{from} to {to}: {sums:?}");
        }
        let pool = FramePool::new(0);
        let px = [255, 0, 0, 255, 0, 255, 0, 0, 255, 0, 0, 255, 0, 255, 0, 0];
        let still = StillImage {
            frame: pool_rgba(&pool, 2, 2, Rgba::U8(&px), false, 8, "test".into()).unwrap(),
            format: ImageFormat::Png,
            backend: ImageBackend::ImageCrate,
            bit_depth: 8,
            float: false,
            color: ImageColor::plain(Transfer::DisplayE, AlphaMode::Straight),
            orientation: 1,
            oriented: true,
        };
        let one = reduced(still, &pool, 1).unwrap();
        let one = super::super::rgba_unit(&one.frame).unwrap();
        assert_eq!(one.iter().map(|v| (v * 255.) as u8).collect::<Vec<_>>(), [255, 0, 0, 128]);
    }

    /// Every reduced size libjpeg is asked for is one it has.
    #[test]
    fn a_jpeg_is_read_at_every_size() {
        for path in fixtures().iter().filter(|p| format_of(p).unwrap() == ImageFormat::Jpeg) {
            let Ok((w, h)) = pixel_size(path) else { continue };
            for edge in (1..=8).map(|n| (w.max(h) * n / 8).max(1)) {
                let still = read_preview(path, &FramePool::new(0), edge).unwrap();
                let f = &still.frame.format;
                assert_eq!(f.width.max(f.height), edge as usize, "{}", path.display());
            }
        }
    }
}
