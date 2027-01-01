//! One HEVC picture as it lies in a HEIC file (an `hvc1` item, or one tile of
//! a grid of them), by its own configuration: FFmpeg's demuxer leaves the
//! tiles apart.

use super::check;
use crate::dav1d::{Av1Image, MAX_FRAME_PIXELS};
use crate::error::{MediaError, Result};
use crate::pool::ceil_rshift;
use crate::sys::ffmpeg as ff;
use std::ptr;

struct Decoder {
    ctx: *mut ff::AVCodecContext,
    packet: *mut ff::AVPacket,
    frame: *mut ff::AVFrame,
}
impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: each is this decoder's own, or null, which they take.
        unsafe {
            ff::av_frame_free(&mut self.frame);
            ff::av_packet_free(&mut self.packet);
            ff::avcodec_free_context(&mut self.ctx);
        }
    }
}

/// `config` is the item's `hvcC`, `data` its length-prefixed NAL units.
pub(crate) fn decode(config: &[u8], data: &[u8]) -> Result<Av1Image> {
    crate::elsewhere::here()?;
    // SAFETY: FFmpeg's documented order of calls, every pointer checked; the
    // frame's planes are read within the sizes its format gives them.
    unsafe {
        let codec = ff::avcodec_find_decoder(ff::AV_CODEC_ID_HEVC);
        if codec.is_null() {
            return Err(MediaError::unsupported("no FFmpeg decoder for HEVC"));
        }
        let d = Decoder {
            ctx: ff::avcodec_alloc_context3(codec),
            packet: ff::av_packet_alloc(),
            frame: ff::av_frame_alloc(),
        };
        let room = ff::AV_INPUT_BUFFER_PADDING_SIZE as usize;
        if d.ctx.is_null() || d.packet.is_null() || d.frame.is_null() {
            return Err(MediaError::OutOfMemory(0));
        }
        let extra = ff::av_mallocz(config.len() + room).cast::<u8>();
        if extra.is_null() {
            return Err(MediaError::OutOfMemory(config.len()));
        }
        ptr::copy_nonoverlapping(config.as_ptr(), extra, config.len());
        // The context frees it.
        (*d.ctx).extradata = extra;
        (*d.ctx).extradata_size = config.len() as _;
        (*d.ctx).thread_count = 1;
        (*d.ctx).max_pixels = MAX_FRAME_PIXELS as i64;
        check(ff::avcodec_open2(d.ctx, codec, ptr::null_mut()), "open decoder")?;
        let size = i32::try_from(data.len()).map_err(|_| MediaError::invalid("a HEIC item"))?;
        check(ff::av_new_packet(d.packet, size), "allocate packet")?;
        ptr::copy_nonoverlapping(data.as_ptr(), (*d.packet).data, data.len());
        check(ff::avcodec_send_packet(d.ctx, d.packet), "decode")?;
        check(ff::avcodec_send_packet(d.ctx, ptr::null()), "decode")?;
        check(ff::avcodec_receive_frame(d.ctx, d.frame), "decode")?;
        picture(&*d.frame)
    }
}

/// The frame's planes, tightly packed.
///
/// # Safety
/// `f` is a decoded frame in memory.
unsafe fn picture(f: &ff::AVFrame) -> Result<Av1Image> {
    unsafe {
        let unknown = || MediaError::unsupported(format!("HEVC pictures in format {}", f.format));
        // SAFETY: libavutil's own descriptor of a format, or null.
        let d = ff::av_pix_fmt_desc_get(f.format as ff::AVPixelFormat).as_ref().ok_or_else(unknown)?;
        let (n, flags) = (d.nb_components as usize, d.flags as u32);
        let other = ff::AV_PIX_FMT_FLAG_HWACCEL | ff::AV_PIX_FMT_FLAG_BE | ff::AV_PIX_FMT_FLAG_ALPHA;
        let apart = (0..n).all(|i| d.comp[i].plane as usize == (if flags & ff::AV_PIX_FMT_FLAG_RGB != 0 { [2, 0, 1][i] } else { i }));
        if !matches!(n, 1 | 3) || flags & other != 0 || !apart || d.comp[0].shift != 0 {
            return Err(unknown());
        }
        let known = |v: u32, default: u8| if v == 2 { default } else { u8::try_from(v).unwrap_or(255) };
        let mut image = Av1Image {
            width: f.width as usize,
            height: f.height as usize,
            bits: d.comp[0].depth as u8,
            log2_chroma: (n == 3).then_some((d.log2_chroma_w, d.log2_chroma_h)),
            full_range: f.color_range == ff::AVCOL_RANGE_JPEG,
            // What the picture leaves out is as HEIF has it: sRGB, BT.601.
            cicp: Some([known(f.color_primaries, 1), known(f.color_trc, 13), known(f.colorspace, 6)]),
            chroma_location: u8::try_from(f.chroma_location).ok().and_then(|at| at.checked_sub(1)),
            planes: vec![],
        };
        for i in 0..n {
            let (w, h) = match (i, image.log2_chroma) {
                (1.., Some((x, y))) => (ceil_rshift(image.width, x), ceil_rshift(image.height, y)),
                _ => (image.width, image.height),
            };
            let row = w * image.bytes_per_sample();
            let mut plane = Vec::with_capacity(row * h);
            for y in 0..h {
                let from = f.data[i].offset(y as isize * f.linesize[i] as isize);
                plane.extend_from_slice(std::slice::from_raw_parts(from, row));
            }
            image.planes.push(plane);
        }
        Ok(image)
    }
}
