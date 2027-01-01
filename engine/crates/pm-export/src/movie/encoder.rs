//! The card's encoder: NVENC through FFmpeg, set to what the Mac's encoder is
//! asked for (`mac::vt`): the profile, the tier's average rate, a keyframe at
//! least every two seconds, B-frames, the colour description, limited range
//! and where the chroma sits.
//!
//! With the `lossless` feature, for tests, FFV1 stands in its place, so that
//! a machine without a card can show which frames an encoder was given.

use std::ffi::c_int;
use std::ptr;

use pm_media::sys::ffmpeg as ff;

use crate::convert::{EncoderInput, PlaneData};
use crate::ff::{Dict, EAGAIN, check, cstr, rational};
use crate::settings::{ChromaLocation, Codec, ExportSpec};
use crate::{CardLacks, Error};

/// Whether frames are encoded by a card.
pub const ON_A_CARD: bool = cfg!(not(feature = "lossless"));

/// Where encoded packets go: the packet and the unit of its times.
pub type Out<'a> = dyn FnMut(*mut ff::AVPacket, ff::AVRational) -> Result<(), Error> + 'a;

pub struct Encoder {
    ctx: *mut ff::AVCodecContext,
    siting: Option<Siting>,
    frame: *mut ff::AVFrame,
    packet: *mut ff::AVPacket,
}

// The contexts are used from one thread at a time.
unsafe impl Send for Encoder {}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            ff::av_packet_free(&mut self.packet);
            ff::av_frame_free(&mut self.frame);
            ff::avcodec_free_context(&mut self.ctx);
        }
    }
}

impl Encoder {
    pub fn new(spec: &ExportSpec) -> Result<Self, Error> {
        if ON_A_CARD {
            let told = std::env::var("PM_MEMORY_FREE").ok();
            room(spec, available(told.as_deref()))?;
        }
        match Self::open(spec) {
            Err(_) if ON_A_CARD => Err(Error::Card(lacks(spec))),
            opened => opened,
        }
    }

    fn open(spec: &ExportSpec) -> Result<Self, Error> {
        let mut this = Self {
            ctx: ptr::null_mut(),
            siting: None,
            frame: ptr::null_mut(),
            packet: ptr::null_mut(),
        };
        let (name, format, options) = choice(spec);
        unsafe {
            let codec = ff::avcodec_find_encoder_by_name(cstr(name).as_ptr());
            if codec.is_null() {
                return Err(Error::Encode(format!("this FFmpeg has no {name}")));
            }
            this.ctx = ff::avcodec_alloc_context3(codec);
            let c = &mut *this.ctx;
            c.width = spec.width as c_int;
            c.height = spec.height as c_int;
            c.pix_fmt = format;
            // A frame's time is its number.
            c.time_base = rational(spec.rate.den(), spec.rate.num());
            c.framerate = rational(spec.rate.num(), spec.rate.den());
            // A page that plays it gets its frames in order, and a keyframe a second.
            let web = for_a_page(spec);
            c.gop_size = ((if web { 1.0 } else { 2.0 } * spec.rate.to_f64()).floor() as c_int).max(1);
            c.max_b_frames = if ON_A_CARD && !web { 3 } else { 0 };
            c.bit_rate = i64::from(spec.codec.bitrate_bps().unwrap_or(0));
            c.rc_max_rate = 2 * c.bit_rate;
            let (primaries, transfer, matrix) = spec.tags.cicp();
            c.color_primaries = primaries.into();
            c.color_trc = transfer.into();
            c.colorspace = matrix.into();
            c.color_range = ff::AVCOL_RANGE_MPEG;
            c.chroma_sample_location = match spec.tags.chroma_location() {
                ChromaLocation::Left => ff::AVCHROMA_LOC_LEFT,
                ChromaLocation::TopLeft => ff::AVCHROMA_LOC_TOPLEFT,
            };
            c.flags |= ff::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
            let mut options = Dict::new(&options);
            check(
                &format!("open {name}"),
                ff::avcodec_open2(this.ctx, codec, &mut options.0),
            )?;
            if ON_A_CARD && spec.tags.chroma_location() == ChromaLocation::TopLeft {
                let par = this.parameters();
                this.siting = Some(Siting::new(par.0, c.time_base)?);
            }
            this.packet = ff::av_packet_alloc();
            this.frame = ff::av_frame_alloc();
            let f = &mut *this.frame;
            (f.format, f.width, f.height) = (c.pix_fmt, c.width, c.height);
            (f.color_range, f.colorspace) = (c.color_range, c.colorspace);
            (f.color_primaries, f.color_trc) = (c.color_primaries, c.color_trc);
            f.chroma_location = c.chroma_sample_location;
            check("allocate a frame", ff::av_frame_get_buffer(this.frame, 0))?;
        }
        Ok(this)
    }

    /// The stream's description, for the container.
    pub fn parameters(&self) -> Parameters {
        unsafe {
            let par = ff::avcodec_parameters_alloc();
            match &self.siting {
                Some(siting) => ff::avcodec_parameters_copy(par, siting.parameters()),
                None => ff::avcodec_parameters_from_context(par, self.ctx),
            };
            Parameters(par)
        }
    }

    /// Encodes frame `index` and hands on every packet that is ready.
    pub fn encode(
        &mut self,
        index: u64,
        input: &EncoderInput,
        mut out: impl FnMut(*mut ff::AVPacket, ff::AVRational) -> Result<(), Error>,
    ) -> Result<(), Error> {
        unsafe {
            check("reuse a frame", ff::av_frame_make_writable(self.frame))?;
            let f = &mut *self.frame;
            f.pts = index as i64;
            if ON_A_CARD {
                write_planes(f, input)?;
            } else {
                write_apart(f, input)?;
            }
        }
        self.send(self.frame, &mut out)
    }

    /// Ends the stream: the frames the encoder still holds.
    pub fn finish(
        &mut self,
        mut out: impl FnMut(*mut ff::AVPacket, ff::AVRational) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.send(ptr::null_mut(), &mut out)
    }

    fn send(&mut self, frame: *mut ff::AVFrame, out: &mut Out<'_>) -> Result<(), Error> {
        unsafe {
            let unit = (*self.ctx).time_base;
            check("encode", ff::avcodec_send_frame(self.ctx, frame))?;
            loop {
                let got = ff::avcodec_receive_packet(self.ctx, self.packet);
                if got == -EAGAIN || got == ff::AVERROR_EOF {
                    return Ok(());
                }
                check("encode", got)?;
                match &self.siting {
                    Some(siting) => siting.pass(self.packet, unit, out)?,
                    None => out(self.packet, unit)?,
                }
            }
        }
    }
}

/// A stream description, freed on drop.
pub struct Parameters(pub *mut ff::AVCodecParameters);

impl Drop for Parameters {
    fn drop(&mut self) {
        unsafe { ff::avcodec_parameters_free(&mut self.0) };
    }
}

fn for_a_page(spec: &ExportSpec) -> bool {
    matches!(spec.codec, Codec::H264 { web: true, .. })
}

/// The encoder for `spec`, the frames it takes, and its options.
fn choice(spec: &ExportSpec) -> (&'static str, c_int, Vec<(&'static str, String)>) {
    let ten = spec.codec.depth() == 10;
    if !ON_A_CARD {
        let format = if ten {
            ff::AV_PIX_FMT_YUV420P10LE
        } else {
            ff::AV_PIX_FMT_YUV420P
        };
        return ("ffv1", format, vec![("level", "3".into()), ("slicecrc", "1".into())]);
    }
    let (name, profile) = match spec.codec {
        Codec::Hevc { ten_bit: true, .. } => ("hevc_nvenc", "main10"),
        Codec::Hevc { .. } => ("hevc_nvenc", "main"),
        _ => ("h264_nvenc", "high"),
    };
    let format = if ten {
        ff::AV_PIX_FMT_P010LE
    } else {
        ff::AV_PIX_FMT_NV12
    };
    let options = [
        ("profile", profile),
        ("preset", "p6"),
        ("tune", "hq"),
        ("rc", "vbr"),
        ("multipass", "fullres"),
        ("rc-lookahead", "32"),
        ("spatial-aq", "1"),
        ("temporal-aq", "1"),
        ("b_ref_mode", if for_a_page(spec) { "disabled" } else { "middle" }),
    ];
    (name, format, options.map(|(k, v)| (k, v.into())).to_vec())
}

/// What stays free for everything else on the computer.
const SPARE: u64 = 1_500_000_000;

/// Refuses an encoder that would take the computer's last memory. NVENC pins
/// its frames in main memory, where they can't be swapped and no limit on the
/// process holds them back: measured, up to 365 bytes a pixel for 8 bits and
/// 441 for 10, over 12 GB for an 8K picture.
pub fn room(spec: &ExportSpec, available: Option<u64>) -> Result<(), Error> {
    let a_pixel = if spec.codec.depth() == 10 { 450 } else { 375 };
    // H.264 ends at 4096: a card refuses more before it takes anything.
    if matches!(spec.codec, Codec::H264 { .. }) && spec.width.max(spec.height) > 4096 {
        return Ok(());
    }
    let needed = u64::from(spec.width) * u64::from(spec.height) * a_pixel;
    match available {
        Some(available) if available < needed + SPARE => Err(Error::Memory { needed, available }),
        _ => Ok(()),
    }
}

/// The memory a program can still take without anything being swapped out. A
/// box of the cloud's can't see it, and is `told` (`pm-machine`); what isn't a
/// number counts as not told.
pub fn available(told: Option<&str>) -> Option<u64> {
    if let Some(told) = told.and_then(|told| told.parse().ok()) {
        return Some(told);
    }
    let all = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = all.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    Some(line.trim().strip_suffix(" kB")?.parse::<u64>().ok()? * 1024)
}

/// What kept the card from opening an encoder for `spec`: smaller and
/// simpler ones are tried until one opens.
fn lacks(spec: &ExportSpec) -> CardLacks {
    let opens = |codec| {
        let mut small = spec.clone();
        (small.width, small.height, small.codec) = (640, 360, codec);
        Encoder::open(&small).is_ok()
    };
    let bitrate_bps = 4_000_000;
    let hevc = Codec::Hevc {
        bitrate_bps,
        ten_bit: false,
    };
    match spec.codec {
        same if opens(same) => CardLacks::Size,
        Codec::Hevc { ten_bit: true, .. } if opens(hevc) => CardLacks::TenBit,
        Codec::Hevc { .. } if opens(Codec::H264 { bitrate_bps, web: false }) => CardLacks::Hevc,
        _ => CardLacks::Encoder,
    }
}

/// Copies rows of `input`'s planes as they are: NV12 or P010, the card's own.
unsafe fn write_planes(f: &mut ff::AVFrame, input: &EncoderInput) -> Result<(), Error> {
    for (k, plane) in input.planes.iter().enumerate() {
        for y in 0..plane.rows {
            let row = y * plane.row_samples..(y + 1) * plane.row_samples;
            unsafe {
                let to = f.data[k].offset(y as isize * f.linesize[k] as isize);
                match &plane.data {
                    PlaneData::U8(d) => {
                        ptr::copy_nonoverlapping(d[row].as_ptr(), to, plane.row_samples)
                    }
                    PlaneData::U16(d) => {
                        ptr::copy_nonoverlapping(d[row].as_ptr(), to.cast(), plane.row_samples)
                    }
                }
            }
        }
    }
    Ok(())
}

/// Writes `input` as FFV1 takes it: chroma in two planes, ten bits low.
unsafe fn write_apart(f: &mut ff::AVFrame, input: &EncoderInput) -> Result<(), Error> {
    for (k, plane) in input.planes.iter().enumerate() {
        // The luma plane, then Cb and Cr in turn.
        let parts = k + 1;
        for y in 0..plane.rows {
            for x in 0..plane.row_samples {
                let (at, part) = (y * plane.row_samples + x, k + x % parts);
                unsafe {
                    let row = f.data[part].offset(y as isize * f.linesize[part] as isize);
                    match &plane.data {
                        PlaneData::U8(d) => *row.add(x / parts) = d[at],
                        PlaneData::U16(d) => *row.cast::<u16>().add(x / parts) = d[at] >> 6,
                    }
                }
            }
        }
    }
    Ok(())
}

/// NVENC cannot be told where the chroma sits, and a stream that does not say
/// means the left: this writes BT.2100's top-left into the HEVC parameter sets.
pub struct Siting(*mut ff::AVBSFContext);

impl Drop for Siting {
    fn drop(&mut self) {
        unsafe { ff::av_bsf_free(&mut self.0) };
    }
}

impl Siting {
    /// For the stream `par` describes, with its times in `unit`.
    pub fn new(par: *const ff::AVCodecParameters, unit: ff::AVRational) -> Result<Self, Error> {
        Self::at(par, unit, ChromaLocation::TopLeft)
    }

    pub fn at(
        par: *const ff::AVCodecParameters,
        unit: ff::AVRational,
        place: ChromaLocation,
    ) -> Result<Self, Error> {
        unsafe {
            let mut this = Siting(ptr::null_mut());
            let filter = ff::av_bsf_get_by_name(c"hevc_metadata".as_ptr());
            if filter.is_null() {
                return Err(Error::Encode("this FFmpeg has no hevc_metadata".into()));
            }
            check("chroma siting", ff::av_bsf_alloc(filter, &mut this.0))?;
            let c = &mut *this.0;
            check(
                "chroma siting",
                ff::avcodec_parameters_copy(c.par_in, par),
            )?;
            c.time_base_in = unit;
            check(
                "chroma siting",
                ff::av_opt_set_int(
                    c.priv_data,
                    c"chroma_sample_loc_type".as_ptr(),
                    place.sample_loc_type().into(),
                    0,
                ),
            )?;
            check("chroma siting", ff::av_bsf_init(this.0))?;
            Ok(this)
        }
    }

    pub fn parameters(&self) -> *const ff::AVCodecParameters {
        unsafe { (*self.0).par_out }
    }

    pub fn pass(
        &self,
        packet: *mut ff::AVPacket,
        unit: ff::AVRational,
        out: &mut Out<'_>,
    ) -> Result<(), Error> {
        unsafe {
            check("chroma siting", ff::av_bsf_send_packet(self.0, packet))?;
            check("chroma siting", ff::av_bsf_receive_packet(self.0, packet))?;
        }
        out(packet, unit)
    }
}
