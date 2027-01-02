//! The movie a cutout is off the Mac: VP9 with alpha in a WebM, from libvpx.
//! Both systems read it with their own decoders' pair (`pm_media::ff::alpha`).
//!
//! Eight-bit 4:2:0 stays that; whatever holds more is kept as ten bits with
//! the chroma it has. Colour samples are the source's own, in limited range.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::ptr;

use pm_media::frame::Layout;
use pm_media::probe::VideoProbe;
use pm_media::sys::ffmpeg as ff;
use pm_protocol::color::{MatrixCoefficients, Range};

use super::linux::{Frame, Samples, Source, Time, components};
use super::{Mask, Played, fail};
use crate::ff::{Dict, EAGAIN, check, file_url, rational};
use crate::movie::mux::describe_light;
use crate::settings::HdrMetadata;
use crate::webm::{Encoder, threads};
use crate::{Error, par};

/// The movie's times count in this many a second, so that none of the
/// source's moves by more than a few microseconds. A WebM's usual milliseconds
/// would show some of its pictures a frame early beside the source.
const UNITS: i64 = 100_000;
/// What comes before a WebM's `TimestampScale`, nanoseconds in a unit, and
/// before the words for how long its video is, as FFmpeg writes them.
const SCALE: &[u8] = &[0x2A, 0xD7, 0xB1, 0x83];
const LONG: &[u8] = b"DURATION\x44\x87\x93";
/// libvpx's constant quality, 0 to 63: no steps in a sky or on skin that the
/// source hasn't got.
const QUALITY: u32 = 14;

pub(crate) struct Writer<'a> {
    path: &'a Path,
    fmt: *mut ff::AVFormatContext,
    video: Encoder,
    frame: *mut ff::AVFrame,
    /// The last packet, until the next one says how long its picture stays.
    held: *mut ff::AVPacket,
    next: *mut ff::AVPacket,
    picture: Picture,
    /// How much earlier than the source's its pictures start ([`leeway`]).
    early: Time,
}

/// A picture shows from half a unit of its file's times before its own, as
/// those are rounded ([`pm_media::time::select_frame`]). The movie's units are
/// smaller than most, so its pictures start earlier by the difference.
fn leeway(media: &pm_media::decode::service::MediaSource) -> Time {
    let (num, den) = pm_media::time::selection_quantum(media.index.timebase, media.rate());
    Time::at(((num as f64 / den as f64 - 1.0 / UNITS as f64) / 2.0).max(0.0))
}

/// How a source's samples become the movie's.
struct Picture {
    /// What of the source's picture is shown: x, y, width and height.
    shown: [usize; 4],
    rgb: bool,
    /// The source's own alpha shows.
    alpha: bool,
    /// Ten bits a sample instead of eight.
    deep: bool,
    /// The source's chroma planes, and the movie's: the power of two they are
    /// smaller by, across and down.
    from: (u8, u8),
    to: (u8, u8),
    /// The movie's code for each of the source's, for Y′ and for Cb and Cr.
    codes: [Vec<u16>; 2],
}

impl Picture {
    fn of(frame: &Frame, played: &Played, range: Range) -> Self {
        let format = &frame.format;
        let rgb = matches!(format.layout, Layout::PlanarRgb | Layout::Rgba);
        let from = (format.log2_chroma_w, format.log2_chroma_h);
        let to = match from {
            (1 | 2, 1 | 2) => (1, 1),
            (0, _) => (0, 0),
            _ => (1, 0),
        };
        let deep = format.bits > 8 || rgb || to != (1, 1);
        let shown = played.aperture.map_or([0, 0, format.width, format.height], |clean| {
            let (x, y, w, h) = clean.rect;
            [x, y, w, h].map(|v| v as usize)
        });
        let (bits, scale) = (u32::from(format.bits), if deep { 4.0 } else { 1.0 });
        let most = f64::from((1u32 << bits) - 1);
        let code = |v: f64| (v * scale).round().clamp(0.0, 256.0 * scale - 1.0) as u16;
        let all = |one: &dyn Fn(f64) -> f64| (0..1u32 << bits).map(|v| code(one(f64::from(v)))).collect();
        let codes = match range {
            _ if rgb => [vec![], vec![]],
            Range::Limited => [(); 2].map(|()| all(&|v| v * 256.0 / f64::from(1u32 << bits))),
            Range::Full => [
                all(&|v| 16.0 + 219.0 * v / most),
                all(&|v| 128.0 + 224.0 * (v - f64::from(1u32 << (bits - 1))) / most),
            ],
        };
        Self { shown, rgb, alpha: played.alpha, deep, from, to, codes }
    }

    fn format(&self) -> ff::AVPixelFormat {
        match (self.deep, self.to) {
            (false, _) => ff::AV_PIX_FMT_YUVA420P,
            (true, (1, 1)) => ff::AV_PIX_FMT_YUVA420P10LE,
            (true, (1, 0)) => ff::AV_PIX_FMT_YUVA422P10LE,
            (true, _) => ff::AV_PIX_FMT_YUVA444P10LE,
        }
    }

    /// The movie's Y′, Cb or Cr (`plane`) at `x`, `y` of that plane.
    ///
    /// # Safety
    /// `parts` are those of a frame that is still borrowed.
    unsafe fn code(&self, parts: &[Samples], plane: usize, x: usize, y: usize) -> u16 {
        let [left, top, ..] = self.shown;
        if self.rgb {
            let at = |part: usize| f64::from(unsafe { parts[part].code(x + left, y + top) });
            let most = if parts[0].wide() { 1023.0 } else { 255.0 };
            return rgb_code([at(0), at(1), at(2)].map(|v| v / most), plane);
        }
        let part = &parts[plane];
        if plane == 0 {
            return self.codes[0][usize::from(unsafe { part.code(x + left, y + top) })];
        }
        let (x, y) = (x + (left >> self.to.0), y + (top >> self.to.1));
        let (finer, lower) = (self.from.0 - self.to.0, self.from.1 - self.to.1);
        let at = |x: usize| u32::from(unsafe { part.code(x.min(part.w - 1), (y >> lower).min(part.h - 1)) });
        // DV's chroma is four samples wide: the one between two is both's.
        let code = if finer > 0 && x % 2 == 1 { (at(x / 2) + at(x / 2 + 1)).div_ceil(2) } else { at(x >> finer) };
        self.codes[1][code as usize]
    }
}

/// Ten-bit limited BT.709 Y′, Cb or Cr of an R′G′B′ from 0 to 1.
fn rgb_code([r, g, b]: [f64; 3], plane: usize) -> u16 {
    let (kr, kb) = MatrixCoefficients::Bt709.kr_kb().expect("linear");
    let luma = kr * r + (1.0 - kr - kb) * g + kb * b;
    let v = match plane {
        0 => 16.0 + 219.0 * luma,
        1 => 128.0 + 224.0 * (b - luma) / (2.0 * (1.0 - kb)),
        _ => 128.0 + 224.0 * (r - luma) / (2.0 * (1.0 - kr)),
    };
    (v * 4.0).round() as u16
}

/// The light the file says its pictures hold, when it says all of it.
fn light(video: &VideoProbe) -> Option<HdrMetadata> {
    let screen = video.color.mastering.as_ref()?;
    let fine = |v: f64, parts: f64| (v * parts).round();
    let at = |(x, y): (f64, f64)| [x, y].map(|v| fine(v, 50_000.0) as u16);
    let level = video.color.content_light;
    Some(HdrMetadata {
        primaries: [at(screen.green?), at(screen.blue?), at(screen.red?)],
        white: at(screen.white?),
        max_luminance: fine(screen.max_luminance?, 10_000.0) as u32,
        min_luminance: fine(screen.min_luminance?, 10_000.0) as u32,
        max_cll: level.map_or(0, |l| l.max_cll as u16),
        max_fall: level.map_or(0, |l| l.max_fall as u16),
    })
}

impl<'a> Writer<'a> {
    pub fn new(path: &'a Path, source: &Source, frame: &Frame) -> Result<Self, Error> {
        let Source { played, rate, .. } = source;
        let video = source.media.probe.video.as_ref();
        pm_media::ff::init();
        let range = video.map_or(Range::Limited, |v| v.color.interpreted.range);
        let picture = Picture::of(frame, played, range);
        let mut this = Self {
            path,
            fmt: ptr::null_mut(),
            video: Encoder { ctx: ptr::null_mut(), stream: 0 },
            frame: ptr::null_mut(),
            held: ptr::null_mut(),
            next: ptr::null_mut(),
            picture,
            early: leeway(&source.media),
        };
        let [_, _, w, h] = this.picture.shown;
        let url = file_url(path);
        // SAFETY: FFmpeg's own objects, each freed by `Writer` from where it is made.
        unsafe {
            let made =
                ff::avformat_alloc_output_context2(&mut this.fmt, ptr::null(), c"webm".as_ptr(), url.as_ptr());
            check("writing the cutout", made)?;
            (*this.fmt).flags |= ff::AVFMT_FLAG_BITEXACT as i32;
            let codec = ff::avcodec_find_encoder_by_name(c"libvpx-vp9".as_ptr());
            if codec.is_null() {
                return Err(fail("writing the cutout", "this FFmpeg has no VP9"));
            }
            this.video.ctx = ff::avcodec_alloc_context3(codec);
            let c = &mut *this.video.ctx;
            (c.width, c.height, c.pix_fmt) = (w as i32, h as i32, this.picture.format());
            c.time_base = rational(1, UNITS);
            c.framerate = rational((rate * 1000.0).round() as i64, 1000);
            // Easy to step through and scrub.
            c.gop_size = 30;
            let [primaries, transfer, matrix] = played.codes;
            c.color_primaries = primaries.into();
            c.color_trc = transfer.into();
            c.colorspace = if played.rgb { ff::AVCOL_SPC_BT709 } else { matrix.into() };
            c.color_range = ff::AVCOL_RANGE_MPEG;
            // FFmpeg counts H.273's places from 1.
            let place = video.and_then(|v| v.color.tagged.chroma_location).filter(|_| this.picture.to == (1, 1));
            c.chroma_sample_location = place.map_or(ff::AVCHROMA_LOC_UNSPECIFIED, |place| (place + 1).into());
            c.sample_aspect_ratio = rational(played.aspect.0, played.aspect.1);
            c.thread_count = threads(w as u32, h as u32) as i32;
            // Ten bits with alpha are FFmpeg's to try.
            c.strict_std_compliance = ff::FF_COMPLIANCE_EXPERIMENTAL;
            let mut options = Dict::new(&[
                ("crf", QUALITY.to_string()),
                ("b", "0".into()),
                ("deadline", "good".into()),
                ("cpu-used", "4".into()),
                ("row-mt", "1".into()),
                ("tile-columns", w.div_ceil(256).ilog2().min(4).to_string()),
                // Each picture comes out as it goes in, with its alpha.
                ("lag-in-frames", "0".into()),
                ("auto-alt-ref", "0".into()),
            ]);
            check("writing the cutout", ff::avcodec_open2(c, codec, &mut options.0))?;

            let st = ff::avformat_new_stream(this.fmt, ptr::null()).as_mut();
            let st = st.ok_or_else(|| fail("writing the cutout", "out of memory"))?;
            check("writing the cutout", ff::avcodec_parameters_from_context(st.codecpar, c))?;
            this.video.stream = st.index;
            st.time_base = c.time_base;
            st.sample_aspect_ratio = c.sample_aspect_ratio;
            // Without it FFmpeg leaves out how long each picture stays.
            st.avg_frame_rate = c.framerate;
            ff::av_dict_set(&mut st.metadata, c"alpha_mode".as_ptr(), c"1".as_ptr(), 0);
            let par = &mut *st.codecpar;
            if let Some(turn) = video.and_then(|v| v.rotation) {
                let matrix = ff::av_packet_side_data_new(
                    &mut par.coded_side_data,
                    &mut par.nb_coded_side_data,
                    ff::AV_PKT_DATA_DISPLAYMATRIX,
                    9 * size_of::<i32>(),
                    0,
                );
                let matrix = matrix.as_mut().ok_or_else(|| fail("writing the cutout", "out of memory"))?;
                ff::av_display_rotation_set(matrix.data.cast(), -(turn / 90.0).round() * 90.0);
            }
            if let Some(light) = video.and_then(light) {
                describe_light(par, light)?;
            }
            check("writing the cutout", ff::avio_open(&mut (*this.fmt).pb, url.as_ptr(), ff::AVIO_FLAG_WRITE as i32))?;
            // A block counts its units from its cluster's start in sixteen bits.
            let mut options = Dict::new(&[("cluster_time_limit", "30000".into())]);
            check("writing the cutout", ff::avformat_write_header(this.fmt, &mut options.0))?;

            (this.frame, this.held, this.next) = (ff::av_frame_alloc(), ff::av_packet_alloc(), ff::av_packet_alloc());
            if this.frame.is_null() || this.held.is_null() || this.next.is_null() {
                return Err(fail("writing the cutout", "out of memory"));
            }
            let f = &mut *this.frame;
            (f.width, f.height, f.format) = (c.width, c.height, c.pix_fmt);
            (f.color_primaries, f.color_trc, f.colorspace) = (c.color_primaries, c.color_trc, c.colorspace);
            (f.color_range, f.chroma_location) = (c.color_range, c.chroma_sample_location);
            check("writing the cutout", ff::av_frame_get_buffer(f, 0))?;
        }
        Ok(this)
    }

    /// Writes `frame` with `mask` for its alpha; without one it is empty.
    /// What is transparent in `frame` already stays so.
    pub fn append(&mut self, frame: &Frame, mask: Option<&Mask>, at: Time, _: &dyn Fn() -> bool) -> Result<(), Error> {
        let format = &frame.format;
        let alpha = mask.map(|mask| mask.scaled(format.width, format.height));
        let (picture, [left, top, w, h]) = (&self.picture, self.picture.shown);
        // SAFETY: the encoder's frame, made for these planes.
        let f = unsafe {
            check("writing the cutout", ff::av_frame_make_writable(self.frame))?;
            &mut *self.frame
        };
        frame
            .with_planes(|planes| {
                let parts = components(format.layout, planes)?;
                let own = parts.get(3).filter(|_| picture.alpha);
                let clear = f64::from((1u32 << format.alpha_bits) - 1);
                let most = if picture.deep { 1023.0 } else { 255.0 };
                for plane in 0..4 {
                    let small = plane == 1 || plane == 2;
                    let (pw, ph) =
                        if small { (w.div_ceil(1 << picture.to.0), h.div_ceil(1 << picture.to.1)) } else { (w, h) };
                    // SAFETY: inside the plane: its rows of this frame, and the samples of `parts`, borrowed here.
                    let code = |x: usize, y: usize| unsafe {
                        if plane < 3 {
                            return picture.code(&parts, plane, x, y);
                        }
                        let Some(alpha) = &alpha else { return 0 };
                        let share = f64::from(alpha[(y + top) * format.width + x + left]) / 255.0;
                        let own = own.map_or(1.0, |own| f64::from(own.code(x + left, y + top)) / clear);
                        (share * own * most).round() as u16
                    };
                    let stride = f.linesize[plane] as usize;
                    // SAFETY: the plane is the frame's own, `ph` rows of `stride` bytes.
                    let out = unsafe { std::slice::from_raw_parts_mut(f.data[plane], stride * ph) };
                    par::rows(out, stride, |y, row| {
                        if picture.deep {
                            let row = row.chunks_exact_mut(2).take(pw).enumerate();
                            row.for_each(|(x, to)| to.copy_from_slice(&code(x, y).to_le_bytes()));
                        } else {
                            row[..pw].iter_mut().enumerate().for_each(|(x, to)| *to = code(x, y) as u8);
                        }
                    });
                }
                Ok(())
            })
            .map_err(|e| fail("reading the video", e))??;
        f.pts = units(at - self.early).max(0);
        self.encode(self.frame)
    }

    /// Hands the encoder a frame, or none to end, and writes what comes out.
    fn encode(&mut self, frame: *mut ff::AVFrame) -> Result<(), Error> {
        // SAFETY: as in `new`.
        unsafe {
            check("writing the cutout", ff::avcodec_send_frame(self.video.ctx, frame))?;
            loop {
                let got = ff::avcodec_receive_packet(self.video.ctx, self.next);
                if got == -EAGAIN || got == ff::AVERROR_EOF {
                    return Ok(());
                }
                check("writing the cutout", got)?;
                self.let_go((*self.next).pts)?;
                std::mem::swap(&mut self.held, &mut self.next);
            }
        }
    }

    /// Writes the packet held back, whose picture stays until `end`.
    fn let_go(&mut self, end: i64) -> Result<(), Error> {
        // SAFETY: as in `new`.
        unsafe {
            let held = &mut *self.held;
            if held.data.is_null() {
                return Ok(());
            }
            held.duration = (end - held.pts).max(1);
            held.stream_index = self.video.stream;
            check("writing the cutout", ff::av_write_frame(self.fmt, held))?;
            ff::av_packet_unref(held);
        }
        Ok(())
    }

    /// Ends the movie at `end`.
    pub fn finish(mut self, end: Time) -> Result<(), Error> {
        self.encode(ptr::null_mut())?;
        self.let_go(units(end))?;
        // SAFETY: as in `new`.
        unsafe { check("writing the cutout", ff::av_write_trailer(self.fmt))? };
        self.close()?;
        count_finer(self.path, units(end)).map_err(|e| fail("writing the cutout", e))
    }

    fn close(&mut self) -> Result<(), Error> {
        // SAFETY: as in `new`.
        unsafe {
            let mut closed = 0;
            if !self.fmt.is_null() {
                closed = ff::avio_closep(&mut (*self.fmt).pb);
                ff::avformat_free_context(self.fmt);
                self.fmt = ptr::null_mut();
            }
            check("writing the cutout", closed).map(drop)
        }
    }
}

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        let _ = self.close();
        // SAFETY: each is null or the one `new` made.
        unsafe {
            ff::av_frame_free(&mut self.frame);
            ff::av_packet_free(&mut self.held);
            ff::av_packet_free(&mut self.next);
        }
    }
}

fn units(at: Time) -> i64 {
    let unit = pm_time::TICKS_PER_SECOND / UNITS;
    (at.0 + unit / 2).div_euclid(unit)
}

/// FFmpeg counts a WebM's times in milliseconds only. What it was told are
/// milliseconds are [`UNITS`]; this has the file say so, and in the words for
/// how `long` the video is.
fn count_finer(path: &Path, long: i64) -> std::io::Result<()> {
    let mut file = std::fs::File::options().read(true).write(true).open(path)?;
    let mut head = vec![0; 1024];
    let read = file.read(&mut head)?;
    let (seconds, part) = (long / UNITS, long % UNITS);
    let words = format!("{:02}:{:02}:{:02}.{part:05}0000", seconds / 3600, seconds / 60 % 60, seconds % 60);
    let scale = (1_000_000_000 / UNITS as u32).to_be_bytes();
    for (name, now) in [(SCALE, &scale[1..]), (LONG, words.as_bytes())] {
        let at = head[..read].windows(name.len()).position(|bytes| bytes == name);
        let at = at.ok_or_else(|| std::io::Error::other("the file counts its times another way"))?;
        file.seek(SeekFrom::Start((at + name.len()) as u64))?;
        file.write_all(now)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
