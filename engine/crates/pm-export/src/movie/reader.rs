//! Reading a finished movie back: every frame and every sample decoded on the
//! processor, whatever encoded them.

use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use pm_media::sys::ffmpeg as ff;

use super::encoder::ON_A_CARD;
use crate::Error;
use crate::convert::{EncoderInput, Plane, PlaneData};
use crate::ff::{Decoder, Demuxer, EAGAIN, file_url, rational};
use crate::settings::{ChromaLocation, ExportSpec, InputFormat};
use crate::verify::Decoded;

fn check(what: &str, e: i32) -> Result<i32, Error> {
    crate::ff::check(what, e).map_err(|e| Error::Verify(e.to_string()))
}

struct Packet(*mut ff::AVPacket);

impl Drop for Packet {
    fn drop(&mut self) {
        unsafe { ff::av_packet_free(&mut self.0) };
    }
}

struct Frame(*mut ff::AVFrame);

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { ff::av_frame_free(&mut self.0) };
    }
}

/// One stream of the file and its decoder.
struct Stream {
    index: i32,
    unit: ff::AVRational,
    decoder: Decoder,
}

impl Stream {
    unsafe fn open(
        fmt: *mut ff::AVFormatContext,
        kind: ff::AVMediaType,
    ) -> Result<Option<Self>, Error> {
        unsafe {
            for i in 0..(*fmt).nb_streams as usize {
                let st = *(*fmt).streams.add(i);
                if (*(*st).codecpar).codec_type != kind {
                    continue;
                }
                let decoder = crate::ff::open_decoder(st, None)?;
                return Ok(Some(Self {
                    index: (*st).index,
                    unit: (*st).time_base,
                    decoder,
                }));
            }
        }
        Ok(None)
    }

    /// Feeds `packet` (null ends the stream) and hands on each frame.
    fn decode(
        &self,
        packet: *mut ff::AVPacket,
        frame: &Frame,
        mut each: impl FnMut(&ff::AVFrame) -> Result<(), Error>,
    ) -> Result<(), Error> {
        unsafe {
            check("decode", ff::avcodec_send_packet(self.decoder.0, packet))?;
            loop {
                let got = ff::avcodec_receive_frame(self.decoder.0, frame.0);
                if got == -EAGAIN || got == ff::AVERROR_EOF {
                    return Ok(());
                }
                check("decode", got)?;
                each(&*frame.0)?;
            }
        }
    }
}

/// Decodes the whole file at `path`: its frames, each at its exact time, and
/// how many sample frames of sound it holds, the first at the start.
pub fn decode(
    path: &Path,
    spec: &ExportSpec,
    cancel: &AtomicBool,
    checked: &AtomicU64,
) -> Result<(Decoded, u64), Error> {
    let mut decoded = Decoded::default();
    let (mut frames, mut samples) = (0u64, 0u64);
    let format = spec.input_format();
    let rate = rational(spec.rate.den(), spec.rate.num());
    unsafe {
        let mut fmt = ptr::null_mut();
        let url = file_url(path);
        check(
            "open the file",
            ff::avformat_open_input(&mut fmt, url.as_ptr(), ptr::null(), ptr::null_mut()),
        )?;
        let input = Demuxer(fmt);
        check(
            "read the file",
            ff::avformat_find_stream_info(input.0, ptr::null_mut()),
        )?;
        let video = Stream::open(input.0, ff::AVMEDIA_TYPE_VIDEO)?
            .ok_or_else(|| Error::Verify("the file has no video track".into()))?;
        let sound = Stream::open(input.0, ff::AVMEDIA_TYPE_AUDIO)?;
        let (packet, frame) = (Packet(ff::av_packet_alloc()), Frame(ff::av_frame_alloc()));
        let mut picture = |f: &ff::AVFrame| {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let broken = f.flags & ff::AV_FRAME_FLAG_CORRUPT as i32 != 0;
            if broken || f.decode_error_flags != 0 {
                return Err(Error::Verify(format!("frame {frames} does not decode")));
            }
            if ff::av_compare_ts(f.pts, video.unit, frames as i64, rate) != 0 {
                return Err(Error::Verify(format!("frame {frames} is not at its time")));
            }
            // A stream that does not say means the left.
            let place = match f.chroma_location {
                ff::AVCHROMA_LOC_LEFT | ff::AVCHROMA_LOC_UNSPECIFIED => ChromaLocation::Left,
                ff::AVCHROMA_LOC_TOPLEFT => ChromaLocation::TopLeft,
                _ => return Err(Error::Verify("the chroma sits nowhere known".into())),
            };
            if ON_A_CARD && place != spec.tags.chroma_location() {
                return Err(Error::Verify("the chroma sits elsewhere".into()));
            }
            decoded.add(frames, spec.frames, planes(f, format, (spec.width, spec.height))?);
            frames += 1;
            checked.store(frames, Ordering::Release);
            Ok(())
        };
        let mut heard = |f: &ff::AVFrame| {
            if samples == 0 && f.pts != 0 {
                return Err(Error::Verify(format!(
                    "the sound starts at {} instead of 0",
                    f.pts
                )));
            }
            samples += f.nb_samples as u64;
            Ok(())
        };
        loop {
            let read = ff::av_read_frame(input.0, packet.0);
            if read == ff::AVERROR_EOF {
                break;
            }
            check("read the file", read)?;
            let index = (*packet.0).stream_index;
            if index == video.index {
                video.decode(packet.0, &frame, &mut picture)?;
            } else if let Some(sound) = sound.as_ref().filter(|s| s.index == index) {
                sound.decode(packet.0, &frame, &mut heard)?;
            }
            ff::av_packet_unref(packet.0);
        }
        video.decode(ptr::null_mut(), &frame, &mut picture)?;
        if let Some(sound) = &sound {
            sound.decode(ptr::null_mut(), &frame, &mut heard)?;
        }
    }
    decoded.complete = true;
    Ok((decoded, samples))
}

/// A decoded picture as an encoder takes it: chroma in one plane, ten bits high.
fn planes(f: &ff::AVFrame, format: InputFormat, size: (u32, u32)) -> Result<EncoderInput, Error> {
    let ten = format == InputFormat::X420;
    let want = if ten {
        ff::AV_PIX_FMT_YUV420P10LE
    } else {
        ff::AV_PIX_FMT_YUV420P
    };
    if f.format != want || (f.width as u32, f.height as u32) != size {
        return Err(Error::Verify(format!(
            "decoded to format {} of {}x{}",
            f.format, f.width, f.height
        )));
    }
    let (width, height) = (size.0 as usize, size.1 as usize);
    let row = |k: usize, y: usize| unsafe { f.data[k].offset(y as isize * f.linesize[k] as isize) };
    let gather = |rows: usize, parts: std::ops::Range<usize>| {
        let mut eight = Vec::with_capacity(if ten { 0 } else { width * rows });
        let mut high = Vec::with_capacity(if ten { width * rows } else { 0 });
        for y in 0..rows {
            for x in 0..width / parts.len() {
                for k in parts.clone() {
                    unsafe {
                        if ten {
                            high.push(*row(k, y).cast::<u16>().add(x) << 6);
                        } else {
                            eight.push(*row(k, y).add(x));
                        }
                    }
                }
            }
        }
        Plane {
            data: if ten {
                PlaneData::U16(high)
            } else {
                PlaneData::U8(eight)
            },
            row_samples: width,
            rows,
        }
    };
    Ok(EncoderInput {
        format,
        width: size.0,
        height: size.1,
        planes: vec![gather(height, 0..1), gather(height / 2, 1..3)],
        light: None,
    })
}
