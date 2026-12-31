//! OpenEXR through OpenEXRCore (OpenEXR's C library, section 13): scanline
//! and tiled single-part images, every compression the library supports
//! (including DWAA/DWAB, B44, and HTJ2K). RGB(A) or Y(A) channels decode to
//! RGBA16F when every used channel is half, else RGBA32F. EXR is
//! scene-linear with premultiplied alpha; the data window is placed in the
//! display window.

use super::{ImageBackend, ImageColor, ImageFormat, Rgba, StillImage, pool_rgba};
use crate::error::{MediaError, Result};
use crate::pool::FramePool;
use crate::sys::openexr::*;
use pm_protocol::color::{AlphaMode, Transfer};
use std::ffi::{CStr, CString, c_int};
use std::path::Path;

/// The most a file may declare per side (the JPEG reader's limit) and in
/// pixels (the AVIF reader's limit). A 16K plate (15360×8640) is half the
/// pixel limit, and a row of the widest float image is 2^20 bytes, far inside
/// the decoder's 32-bit row step.
const MAX_SIDE: usize = 1 << 16;
const MAX_PIXELS: usize = 1 << 28;

/// The width and height of a window from the file's header, refused when a
/// side or the pixel count is outside the limits.
fn window_size(b: &exr_attr_box2i_t, what: &str) -> Result<(usize, usize)> {
    let w = b.max.x as i64 - b.min.x as i64 + 1;
    let h = b.max.y as i64 - b.min.y as i64 + 1;
    let side = 1..=MAX_SIDE as i64;
    if !side.contains(&w) || !side.contains(&h) || w * h > MAX_PIXELS as i64 {
        return Err(MediaError::Image(format!(
            "OpenEXR {what} window of {w}×{h} is outside the {MAX_SIDE} per side and {MAX_PIXELS} pixel limits"
        )));
    }
    Ok((w as usize, h as usize))
}

/// The byte length of `rows` rows of `row` bytes, or an error when it does
/// not fit.
fn bytes(row: usize, rows: usize) -> Result<usize> {
    row.checked_mul(rows)
        .ok_or_else(|| MediaError::Image("OpenEXR image is too large".into()))
}

fn check(r: exr_result_t, what: &str) -> Result<()> {
    if r == EXR_ERR_SUCCESS as exr_result_t {
        return Ok(());
    }
    let message = unsafe { CStr::from_ptr(exr_get_default_error_message(r)) }
        .to_string_lossy()
        .into_owned();
    Err(MediaError::OpenExr {
        what: what.into(),
        code: r,
        message,
    })
}

struct Ctx(exr_context_t);

impl Drop for Ctx {
    fn drop(&mut self) {
        unsafe { exr_finish(&mut self.0) };
    }
}

/// Which output component each channel feeds: 0 R, 1 G, 2 B, 3 A; gray
/// (`Y`) feeds R, G, and B.
fn slot(name: &str, gray: bool) -> Option<&'static [usize]> {
    match (name, gray) {
        ("R", false) => Some(&[0]),
        ("G", false) => Some(&[1]),
        ("B", false) => Some(&[2]),
        ("Y", true) => Some(&[0, 1, 2]),
        ("A", _) => Some(&[3]),
        _ => None,
    }
}

pub fn read(path: &Path, pool: &FramePool) -> Result<StillImage> {
    crate::elsewhere::here()?;
    let cpath = CString::new(
        path.to_str()
            .ok_or_else(|| MediaError::invalid("path is not UTF-8"))?,
    )
    .map_err(|_| MediaError::invalid("path contains NUL"))?;
    let init = exr_context_initializer_t {
        size: std::mem::size_of::<exr_context_initializer_t>(),
        flags: EXR_CONTEXT_FLAG_SILENT_HEADER_PARSE as c_int,
        // The library refuses a larger image or tile while it reads the
        // header.
        max_image_width: MAX_SIDE as c_int,
        max_image_height: MAX_SIDE as c_int,
        max_tile_width: MAX_SIDE as c_int,
        max_tile_height: MAX_SIDE as c_int,
        ..Default::default()
    };
    let mut raw: exr_context_t = std::ptr::null_mut();
    check(
        unsafe { exr_start_read(&mut raw, cpath.as_ptr(), &init) },
        "open",
    )?;
    let ctx = Ctx(raw);
    let c = ctx.0 as exr_const_context_t;
    let part = 0;
    let mut storage: exr_storage_t = 0;
    check(unsafe { exr_get_storage(c, part, &mut storage) }, "storage")?;
    if storage != EXR_STORAGE_SCANLINE && storage != EXR_STORAGE_TILED {
        return Err(MediaError::unsupported("deep OpenEXR images"));
    }
    let mut dw = exr_attr_box2i_t::default();
    let mut disp = exr_attr_box2i_t::default();
    check(
        unsafe { exr_get_data_window(c, part, &mut dw) },
        "data window",
    )?;
    check(
        unsafe { exr_get_display_window(c, part, &mut disp) },
        "display window",
    )?;
    let (dx0, dy0, dy1) = (dw.min.x, dw.min.y, dw.max.y);
    let (w, h) = window_size(&dw, "data")?;
    let (vw, vh) = window_size(&disp, "display")?;
    let mut chl: *const exr_attr_chlist_t = std::ptr::null();
    check(unsafe { exr_get_channels(c, part, &mut chl) }, "channels")?;
    let entries =
        unsafe { std::slice::from_raw_parts((*chl).entries, (*chl).num_channels as usize) };
    let names: Vec<(String, exr_pixel_type_t, i32, i32)> = entries
        .iter()
        .map(|e| {
            let n = unsafe { CStr::from_ptr(e.name.str_) }
                .to_string_lossy()
                .into_owned();
            (n, e.pixel_type, e.x_sampling, e.y_sampling)
        })
        .collect();
    let has = |n: &str| names.iter().any(|e| e.0 == n);
    let gray = !has("R") && has("Y");
    let rgb = has("R") && has("G") && has("B");
    if !gray && !rgb {
        return Err(MediaError::unsupported(format!(
            "OpenEXR channels {:?} (RGB, RGBA, Y, or YA)",
            names.iter().map(|n| n.0.as_str()).collect::<Vec<_>>()
        )));
    }
    let used: Vec<&(String, exr_pixel_type_t, i32, i32)> = names
        .iter()
        .filter(|e| slot(&e.0, gray).is_some())
        .collect();
    if used.iter().any(|e| e.2 != 1 || e.3 != 1) {
        return Err(MediaError::unsupported("subsampled OpenEXR channels"));
    }
    let half = used.iter().all(|e| e.1 == EXR_PIXEL_HALF);
    let alpha = has("A");
    let elem = if half { 2usize } else { 4 };
    let px = 4 * elem;
    let line = bytes(w, px)?;
    let too_large = |_| MediaError::Image("OpenEXR image is too large".into());
    let pixel_stride = i32::try_from(px).map_err(too_large)?;
    let line_stride = i32::try_from(line).map_err(too_large)?;
    let mut buf = vec![0u8; bytes(line, h)?];
    // `origin` is the chunk's top-left pixel relative to the data window:
    // scanline chunks carry absolute coordinates, tile chunks carry tile
    // indices (OpenEXRCore `chunk.c`).
    let decode_chunk =
        |cinfo: &exr_chunk_info_t, origin: (i64, i64), buf: &mut Vec<u8>| -> Result<()> {
            // The chunk lies inside the image, so every row the decoder
            // writes for it is inside `buf`.
            let inside = |at: i64, len: i32, side: usize| {
                let at = usize::try_from(at).ok()?;
                let len = usize::try_from(len).ok()?;
                (at.checked_add(len)? <= side).then_some((at, len))
            };
            let (Some((col0, cw)), Some((row0, chh))) = (
                inside(origin.0, cinfo.width, w),
                inside(origin.1, cinfo.height, h),
            ) else {
                return Err(MediaError::Image(
                    "OpenEXR chunk lies outside the image".into(),
                ));
            };
            let mut dec: exr_decode_pipeline_t = unsafe { std::mem::zeroed() };
            check(
                unsafe { exr_decoding_initialize(c, part, cinfo, &mut dec) },
                "decode init",
            )?;
            let mut fits = true;
            for k in 0..dec.channel_count as usize {
                let ch = unsafe { &mut *dec.channels.add(k) };
                let name = unsafe { CStr::from_ptr(ch.channel_name) }.to_string_lossy();
                match slot(&name, gray) {
                    Some(targets) => {
                        // The decoder writes `ch.width` samples on each of
                        // `ch.height` rows.
                        fits &= ch.width == cinfo.width && ch.height == cinfo.height;
                        let off = (row0 * w + col0) * px + targets[0] * elem;
                        ch.__bindgen_anon_1.decode_to_ptr = unsafe { buf.as_mut_ptr().add(off) };
                        ch.user_pixel_stride = pixel_stride;
                        ch.user_line_stride = line_stride;
                        ch.user_data_type = if half {
                            EXR_PIXEL_HALF as u16
                        } else {
                            EXR_PIXEL_FLOAT as u16
                        };
                        ch.user_bytes_per_element = elem as i16;
                    }
                    None => ch.__bindgen_anon_1.decode_to_ptr = std::ptr::null_mut(),
                }
            }
            let r = (|| {
                if !fits {
                    return Err(MediaError::Image(
                        "OpenEXR channel does not match its chunk".into(),
                    ));
                }
                check(
                    unsafe { exr_decoding_choose_default_routines(c, part, &mut dec) },
                    "decode routines",
                )?;
                check(unsafe { exr_decoding_run(c, part, &mut dec) }, "decode")
            })();
            unsafe { exr_decoding_destroy(c, &mut dec) };
            r?;
            // Gray: copy Y into G and B for this chunk.
            if gray {
                for y in row0..row0 + chh {
                    for x in col0..col0 + cw {
                        let p = (y * w + x) * px;
                        let (r, rest) = buf[p..p + 3 * elem].split_at_mut(elem);
                        rest[..elem].copy_from_slice(r);
                        rest[elem..2 * elem].copy_from_slice(r);
                    }
                }
            }
            Ok(())
        };
    if storage == EXR_STORAGE_SCANLINE {
        let mut y = dy0;
        while y <= dy1 {
            let mut ci = exr_chunk_info_t::default();
            check(
                unsafe { exr_read_scanline_chunk_info(c, part, y, &mut ci) },
                "scanline chunk",
            )?;
            decode_chunk(
                &ci,
                (
                    ci.start_x as i64 - dx0 as i64,
                    ci.start_y as i64 - dy0 as i64,
                ),
                &mut buf,
            )?;
            y = ci.start_y + ci.height.max(1);
        }
    } else {
        let (mut tx, mut ty): (i32, i32) = (0, 0);
        check(
            unsafe { exr_get_tile_counts(c, part, 0, 0, &mut tx, &mut ty) },
            "tile counts",
        )?;
        let (mut tw, mut th) = (0u32, 0u32);
        let (mut lm, mut rm) = (0, 0);
        check(
            unsafe { exr_get_tile_descriptor(c, part, &mut tw, &mut th, &mut lm, &mut rm) },
            "tile descriptor",
        )?;
        for j in 0..ty {
            for i in 0..tx {
                let mut ci = exr_chunk_info_t::default();
                check(
                    unsafe { exr_read_tile_chunk_info(c, part, i, j, 0, 0, &mut ci) },
                    "tile chunk",
                )?;
                decode_chunk(&ci, (i as i64 * tw as i64, j as i64 * th as i64), &mut buf)?;
            }
        }
    }
    // Opaque alpha when the file has none. Filled after the decode, so a
    // file whose chunks are missing fails before its pixel memory is touched.
    if !alpha {
        for p in buf.chunks_exact_mut(px) {
            if half {
                p[6..8].copy_from_slice(&0x3C00u16.to_ne_bytes());
            } else {
                p[12..16].copy_from_slice(&1.0f32.to_ne_bytes());
            }
        }
    }
    // Place the data window in the display window.
    let (vx0, vy0) = (disp.min.x, disp.min.y);
    let (out, ow, oh) = if (vx0, vy0, vw, vh) == (dx0, dy0, w, h) {
        (buf, w, h)
    } else {
        let mut o = vec![0u8; bytes(bytes(vw, px)?, vh)?];
        for y in 0..h {
            let vy = dy0 as i64 + y as i64 - vy0 as i64;
            if vy < 0 || vy >= vh as i64 {
                continue;
            }
            for x in 0..w {
                let vx = dx0 as i64 + x as i64 - vx0 as i64;
                if vx < 0 || vx >= vw as i64 {
                    continue;
                }
                let s = (y * w + x) * px;
                let d = (vy as usize * vw + vx as usize) * px;
                o[d..d + px].copy_from_slice(&buf[s..s + px]);
            }
        }
        (o, vw, vh)
    };
    let label = format!(
        "OpenEXR {} {}",
        if half { "half" } else { "float" },
        if storage == EXR_STORAGE_TILED {
            "tiled"
        } else {
            "scanline"
        }
    );
    let frame = if half {
        let v: Vec<u16> = out
            .chunks_exact(2)
            .map(|b| u16::from_ne_bytes([b[0], b[1]]))
            .collect();
        pool_rgba(pool, ow, oh, Rgba::F16(&v), alpha, 16, label)?
    } else {
        let v: Vec<f32> = out
            .chunks_exact(4)
            .map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        pool_rgba(pool, ow, oh, Rgba::F32(&v), alpha, 32, label)?
    };
    let mut chroma = exr_attr_chromaticities_t::default();
    let name = CString::new("chromaticities").unwrap();
    let has_chroma = unsafe { exr_attr_get_chromaticities(c, part, name.as_ptr(), &mut chroma) }
        == EXR_ERR_SUCCESS as exr_result_t;
    let chromaticities = has_chroma.then(|| {
        let ch = chroma;
        [
            ch.red_x, ch.red_y, ch.green_x, ch.green_y, ch.blue_x, ch.blue_y, ch.white_x,
            ch.white_y,
        ]
    });
    Ok(StillImage {
        frame,
        format: ImageFormat::Exr,
        backend: ImageBackend::OpenExr,
        bit_depth: if half { 16 } else { 32 },
        float: true,
        color: ImageColor {
            chromaticities,
            ..ImageColor::plain(
                Transfer::Linear,
                if alpha {
                    AlphaMode::Premultiplied
                } else {
                    AlphaMode::Opaque
                },
            )
        },
        orientation: 1,
        oriented: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A single-part RGBA float file that ends after its header: no chunk
    /// table and no pixels, so nothing can be decoded from it.
    fn header_only(
        data: [i32; 4],
        display: [i32; 4],
        tile: Option<u32>,
    ) -> tempfile::NamedTempFile {
        fn attr(out: &mut Vec<u8>, name: &str, ty: &str, value: &[u8]) {
            for s in [name, ty] {
                out.extend(s.as_bytes());
                out.push(0);
            }
            out.extend((value.len() as i32).to_le_bytes());
            out.extend(value);
        }
        let window = |b: [i32; 4]| b.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let mut channels = Vec::new();
        for name in ["A", "B", "G", "R"] {
            channels.extend(name.as_bytes());
            channels.push(0);
            channels.extend((EXR_PIXEL_FLOAT as i32).to_le_bytes());
            channels.extend([0u8; 4]);
            channels.extend(1i32.to_le_bytes());
            channels.extend(1i32.to_le_bytes());
        }
        channels.push(0);
        let mut out = vec![
            0x76,
            0x2f,
            0x31,
            0x01,
            2,
            if tile.is_some() { 2 } else { 0 },
            0,
            0,
        ];
        attr(&mut out, "channels", "chlist", &channels);
        attr(&mut out, "compression", "compression", &[3]);
        attr(&mut out, "dataWindow", "box2i", &window(data));
        attr(&mut out, "displayWindow", "box2i", &window(display));
        attr(&mut out, "lineOrder", "lineOrder", &[0]);
        attr(&mut out, "pixelAspectRatio", "float", &1f32.to_le_bytes());
        attr(&mut out, "screenWindowCenter", "v2f", &[0; 8]);
        attr(&mut out, "screenWindowWidth", "float", &1f32.to_le_bytes());
        if let Some(side) = tile {
            let mut desc = Vec::new();
            desc.extend(side.to_le_bytes());
            desc.extend(side.to_le_bytes());
            desc.push(0);
            attr(&mut out, "tiles", "tiledesc", &desc);
        }
        out.push(0);
        let file = tempfile::Builder::new().suffix(".exr").tempfile().unwrap();
        std::fs::write(file.path(), out).unwrap();
        file
    }

    fn refusal(data: [i32; 4], display: [i32; 4], tile: Option<u32>) -> MediaError {
        let file = header_only(data, display, tile);
        read(file.path(), &FramePool::new(0))
            .err()
            .expect("refused")
    }

    /// The header alone is enough to refuse: the error names the open or the
    /// window, never a chunk read or a decode.
    #[test]
    fn oversized_headers_are_refused_before_any_chunk_is_read() {
        let small = [0, 0, 3, 3];
        let opened =
            |e: &MediaError| matches!(e, MediaError::OpenExr { what, .. } if what == "open");
        // A row of 2^27 float pixels is 2^31 bytes: past the row step.
        let wide = [0, 0, (1 << 27) - 1, 1];
        assert!(opened(&refusal(wide, wide, None)));
        let tall = [0, 0, 1, 1 << 16];
        assert!(opened(&refusal(tall, tall, None)));
        assert!(opened(&refusal(small, small, Some(1 << 20))));
        // Each side is allowed, the pixel count is not.
        let area = [0, 0, (1 << 16) - 1, 1 << 12];
        for (data, display) in [(area, area), (small, area), (small, [0, 0, 1 << 16, 3])] {
            let e = refusal(data, display, None);
            assert!(
                matches!(&e, MediaError::Image(m) if m.contains("window")),
                "{e}"
            );
        }
    }

    /// Without the limits the same header opens and fails later for its
    /// missing chunks, so the refusals above come from the limits.
    #[test]
    fn a_header_inside_the_limits_gets_as_far_as_its_chunks() {
        let e = refusal([0, 0, 3, 3], [0, 0, 3, 3], None);
        assert!(
            matches!(&e, MediaError::OpenExr { what, .. } if what == "scanline chunk"),
            "{e}"
        );
        let e = refusal([0, 0, 3, 3], [0, 0, 3, 3], Some(16));
        assert!(
            matches!(&e, MediaError::OpenExr { what, .. } if what == "tile chunk"),
            "{e}"
        );
    }

    #[test]
    fn window_limits_keep_large_plates() {
        let window = |w: i32, h: i32| exr_attr_box2i_t {
            min: exr_attr_v2i_t { x: -8, y: -8 },
            max: exr_attr_v2i_t { x: w - 9, y: h - 9 },
        };
        assert_eq!(
            window_size(&window(15360, 8640), "data").unwrap(),
            (15360, 8640)
        );
        assert_eq!(
            window_size(&window(16384, 16384), "data").unwrap(),
            (16384, 16384)
        );
        assert_eq!(
            window_size(&window(65536, 4096), "data").unwrap(),
            (65536, 4096)
        );
        assert!(window_size(&window(65537, 1), "data").is_err());
        assert!(window_size(&window(16385, 16384), "data").is_err());
        let all = exr_attr_box2i_t {
            min: exr_attr_v2i_t {
                x: i32::MIN,
                y: i32::MIN,
            },
            max: exr_attr_v2i_t {
                x: i32::MAX,
                y: i32::MAX,
            },
        };
        assert!(window_size(&all, "data").is_err());
    }
}
