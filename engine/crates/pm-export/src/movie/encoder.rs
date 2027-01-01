//! H.264 and HEVC through FFmpeg. Try the requested picture and rate on
//! NVENC, then Vulkan Video, then (for H.264) OpenH264. Only the encoder
//! and the layout of the planes it takes differ.
//!
//! With the `lossless` feature, for tests, FFV1 stands in its place, so that
//! a machine without a card can show which frames an encoder was given.

use std::ffi::c_int;
use std::ptr;

use pm_media::sys::ffmpeg as ff;
use pm_protocol::priority::{ExportSettings, QualityTier};

use crate::convert::{EncoderInput, PlaneData};
use crate::ff::{Dict, EAGAIN, check, cstr, rational};
use crate::settings::{ChromaLocation, Codec, ExportSpec};
use crate::{CardLacks, Error};

pub(super) type Prepare = Box<dyn Fn() -> Result<(), Error> + Send + Sync>;
static PREPARE: std::sync::OnceLock<(Prepare, Option<u32>)> = std::sync::OnceLock::new();

/// OpenH264 needs more bits for fine moving detail at High and Max.
/// The smaller presets keep their size targets.
pub fn openh264_mbps(quality: QualityTier) -> u32 {
    match quality {
        QualityTier::High => 24,
        QualityTier::Max => 60,
        _ => quality.bitrate_mbps(),
    }
}

/// An editor export runs in its own process. Only that process may fetch
/// the codec, only when it reaches the processor, including a retry at frame
/// zero. Probing in the editor and rendering in the cloud never download.
pub fn prepare_openh264(
    settings: &ExportSettings,
    prepare: impl Fn() -> Result<(), Error> + Send + Sync + 'static,
) {
    // An explicit bitrate wins, including one set by a delivery destination.
    let rate = settings.delivery.bitrate_kbps.is_none().then(|| openh264_mbps(settings.quality) * 1_000_000);
    let _ = PREPARE.set((Box::new(prepare), rate));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Backend {
    Nvenc,
    Vulkan(u32),
    OpenH264,
    Ffv1,
}

impl Backend {
    fn hardware(self) -> bool {
        matches!(self, Self::Nvenc | Self::Vulkan(_))
    }
}

/// Where encoded packets go: the packet and the unit of its times.
pub type Out<'a> = dyn FnMut(*mut ff::AVPacket, ff::AVRational) -> Result<(), Error> + 'a;

pub struct Encoder {
    backend: Backend,
    uploaded: *mut ff::AVFrame,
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
            ff::av_frame_free(&mut self.uploaded);
            ff::av_frame_free(&mut self.frame);
            ff::avcodec_free_context(&mut self.ctx);
        }
    }
}

impl Encoder {
    #[cfg(test)]
    pub(super) fn backend(&self) -> Backend {
        self.backend
    }

    pub fn new(spec: &ExportSpec, prepare: Option<&Prepare>) -> Result<Self, Error> {
        if cfg!(feature = "lossless") {
            return Self::open(spec, Backend::Ffv1);
        }
        let told = std::env::var("PM_MEMORY_FREE").ok();
        let memory = room(spec, available(told.as_deref()));
        if memory.is_ok() && let Ok(encoder) = Self::open(spec, Backend::Nvenc) {
            return Ok(encoder);
        }
        if let Some(encoder) = Self::fallback(spec, Backend::Nvenc, memory.is_ok(), prepare)? {
            return Ok(encoder);
        }
        memory?;
        Err(Error::Card(lacks(spec)))
    }

    pub fn retry(&mut self, spec: &ExportSpec, prepare: Option<&Prepare>) -> Result<bool, Error> {
        if !self.hardware() {
            return Ok(false);
        }
        let previous = self.backend;
        // Release the driver's pinned frames before opening the next encoder.
        *self = Self::empty(previous);
        match Self::fallback(spec, previous, true, prepare)? {
            Some(next) => {
                *self = next;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn fallback(
        spec: &ExportSpec,
        previous: Backend,
        try_card: bool,
        prepare: Option<&Prepare>,
    ) -> Result<Option<Self>, Error> {
        let first = match previous {
            Backend::Vulkan(index) => index + 1,
            _ => 0,
        };
        if try_card && let Some(encoder) = Self::vulkan(spec, first) {
            return Ok(Some(encoder));
        }
        if !matches!(spec.codec, Codec::H264 { .. }) {
            return Ok(None);
        }
        openh264_size(spec)?;
        let mut software = spec.clone();
        if let Some(prepare) = prepare {
            prepare()?;
        } else if let Some((prepare, rate)) = PREPARE.get() {
            prepare()?;
            if let (Some(rate), Codec::H264 { bitrate_bps, .. }) = (rate, &mut software.codec) {
                *bitrate_bps = *rate;
            }
        }
        match Self::open(&software, Backend::OpenH264) {
            Ok(encoder) => Ok(Some(encoder)),
            Err(_) if prepare.is_none() && PREPARE.get().is_none() => Err(Error::NeedsOpenH264),
            Err(_) => Err(Error::OpenH264("OpenH264 can’t export this video size or frame rate.".into())),
        }
    }

    pub fn hardware(&self) -> bool {
        self.backend.hardware()
    }

    // A laptop may have more than one adapter. FFmpeg numbers them from
    // zero and returns ENODEV when there are no more.
    fn vulkan(spec: &ExportSpec, first: u32) -> Option<Self> {
        if unsafe { ff::av_hwdevice_find_type_by_name(c"vulkan".as_ptr()) } == ff::AV_HWDEVICE_TYPE_NONE {
            return None;
        }
        for index in first..16 {
            match Self::open(spec, Backend::Vulkan(index)) {
                Ok(encoder) => return Some(encoder),
                Err(Error::Card(CardLacks::Encoder)) => break,
                Err(_) => continue,
            }
        }
        None
    }

    fn empty(backend: Backend) -> Self {
        Self {
            backend,
            uploaded: ptr::null_mut(),
            ctx: ptr::null_mut(),
            siting: None,
            frame: ptr::null_mut(),
            packet: ptr::null_mut(),
        }
    }

    pub(super) fn open(spec: &ExportSpec, backend: Backend) -> Result<Self, Error> {
        if backend == Backend::OpenH264 {
            openh264_size(spec)?;
        }
        let mut this = Self::empty(backend);
        let (name, format, options) = choice(spec, backend);
        unsafe {
            let codec = ff::avcodec_find_encoder_by_name(cstr(name).as_ptr());
            if codec.is_null() {
                return Err(Error::Encode(format!("this FFmpeg has no {name}")));
            }
            this.ctx = ff::avcodec_alloc_context3(codec);
            let c = this.ctx.as_mut().ok_or_else(no_memory)?;
            c.width = spec.width as c_int;
            c.height = spec.height as c_int;
            c.pix_fmt = format;
            if let Backend::Vulkan(index) = backend {
                vulkan_frames(c, index)?;
                this.uploaded = ff::av_frame_alloc();
                if this.uploaded.is_null() {
                    return Err(no_memory());
                }
            }
            // A frame's time is its number.
            c.time_base = rational(spec.rate.den(), spec.rate.num());
            c.framerate = rational(spec.rate.num(), spec.rate.den());
            // A page that plays it gets its frames in order, and a keyframe a second.
            let web = for_a_page(spec);
            c.gop_size = ((if web { 1.0 } else { 2.0 } * spec.rate.to_f64()).floor() as c_int).max(1);
            c.max_b_frames = if backend == Backend::Nvenc && !web { 3 } else { 0 };
            c.bit_rate = i64::from(spec.codec.bitrate_bps().unwrap_or(0));
            c.rc_max_rate = 2 * c.bit_rate;
            // OpenH264 otherwise writes one slice on one core. Keep small
            // pictures whole, where the extra slice edges cost more.
            if backend == Backend::OpenH264 && c.width * c.height >= 1920 * 1080 {
                c.slices = 4;
                c.thread_count = 4;
            }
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
            if backend != Backend::Ffv1 && spec.tags.chroma_location() == ChromaLocation::TopLeft {
                let par = this.parameters();
                this.siting = Some(Siting::new(par.0, c.time_base)?);
            }
            this.packet = ff::av_packet_alloc();
            this.frame = ff::av_frame_alloc();
            if this.packet.is_null() {
                return Err(no_memory());
            }
            let f = this.frame.as_mut().ok_or_else(no_memory)?;
            (f.format, f.width, f.height) = (format, c.width, c.height);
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
        if self.ctx.is_null() {
            return Err(Error::VideoStopped);
        }
        unsafe {
            check("reuse a frame", ff::av_frame_make_writable(self.frame))?;
            let f = &mut *self.frame;
            f.pts = index as i64;
            if self.hardware() {
                write_planes(f, input)?;
            } else {
                write_apart(f, input)?;
            }
            if !self.uploaded.is_null() {
                ff::av_frame_unref(self.uploaded);
                check("allocate a Vulkan frame", ff::av_hwframe_get_buffer(
                    (*self.ctx).hw_frames_ctx, self.uploaded, 0,
                ))?;
                check("upload a frame", ff::av_hwframe_transfer_data(self.uploaded, f, 0))?;
                check("copy frame properties", ff::av_frame_copy_props(self.uploaded, f))?;
                return self.send(self.uploaded, &mut out);
            }
        }
        self.send(self.frame, &mut out)
    }

    /// Ends the stream: the frames the encoder still holds.
    pub fn finish(
        &mut self,
        mut out: impl FnMut(*mut ff::AVPacket, ff::AVRational) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.ctx.is_null() {
            return Err(Error::VideoStopped);
        }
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
fn choice(spec: &ExportSpec, backend: Backend) -> (&'static str, c_int, Vec<(&'static str, String)>) {
    let ten = spec.codec.depth() == 10;
    if backend == Backend::OpenH264 {
        return ("libopenh264", ff::AV_PIX_FMT_YUV420P, vec![("profile", "high".into())]);
    }
    if backend == Backend::Ffv1 {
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
    if matches!(backend, Backend::Vulkan(_)) {
        let name = if matches!(spec.codec, Codec::Hevc { .. }) {
            "hevc_vulkan"
        } else {
            "h264_vulkan"
        };
        return (name, format, vec![("profile", profile.into()), ("tune", "hq".into())]);
    }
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

// Level 5.2 counts padded 16×16 macroblocks, including partial blocks
// along both edges. Don't fetch a codec that can't take the picture.
fn openh264_size(spec: &ExportSpec) -> Result<(), Error> {
    if spec.width.div_ceil(16) * spec.height.div_ceil(16) > 36_864 {
        return Err(Error::Card(CardLacks::Size));
    }
    Ok(())
}

fn no_memory() -> Error {
    Error::Encode("Not enough memory for the video encoder".into())
}

/// FFmpeg keeps the device alive through the pool, which the codec owns.
/// The pool takes the same NV12 or P010 pictures as NVENC.
unsafe fn vulkan_frames(c: &mut ff::AVCodecContext, index: u32) -> Result<(), Error> {
    unsafe {
        let mut device = ptr::null_mut();
        let opened = ff::av_hwdevice_ctx_create(
            &mut device,
            ff::AV_HWDEVICE_TYPE_VULKAN,
            cstr(&index.to_string()).as_ptr(),
            ptr::null_mut(),
            0,
        );
        if opened == -libc::ENODEV {
            return Err(Error::Card(CardLacks::Encoder));
        }
        check("open Vulkan", opened)?;
        c.hw_frames_ctx = ff::av_hwframe_ctx_alloc(device);
        ff::av_buffer_unref(&mut device);
        let pool = c.hw_frames_ctx.as_mut().ok_or_else(no_memory)?;
        let frames = &mut *pool.data.cast::<ff::AVHWFramesContext>();
        c.sw_pix_fmt = c.pix_fmt;
        c.pix_fmt = ff::AV_PIX_FMT_VULKAN;
        frames.format = c.pix_fmt;
        frames.sw_format = c.sw_pix_fmt;
        frames.width = c.width;
        frames.height = c.height;
        check("open the Vulkan frame pool", ff::av_hwframe_ctx_init(c.hw_frames_ctx))?;
        Ok(())
    }
}

/// What stays free for everything else on the computer.
const SPARE: u64 = 1_500_000_000;

/// Refuses an encoder that would take the computer's last memory. NVENC pins
/// its frames in main memory, where they can't be swapped and no limit on the
/// process holds them back: measured, up to 365 bytes a pixel for 8 bits and
/// 441 for 10, over 12 GB for an 8K picture.
pub fn room(spec: &ExportSpec, available: Option<u64>) -> Result<(), Error> {
    let a_pixel = if spec.codec.depth() == 10 { 450 } else { 375 };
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
        Encoder::open(&small, Backend::Nvenc).is_ok()
            || Encoder::vulkan(&small, 0).is_some()
    };
    let bitrate_bps = 4_000_000;
    let hevc = Codec::Hevc {
        bitrate_bps,
        ten_bit: false,
    };
    match spec.codec {
        same if opens(same) => CardLacks::Size,
        Codec::Hevc { ten_bit: true, .. } if opens(hevc) => CardLacks::TenBit,
        Codec::Hevc { .. } => CardLacks::Hevc,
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

/// OpenH264 and FFV1 take chroma in two planes, ten bits low for FFV1.
unsafe fn write_apart(f: &mut ff::AVFrame, input: &EncoderInput) -> Result<(), Error> {
    for (k, plane) in input.planes.iter().enumerate() {
        if let PlaneData::U8(data) = &plane.data {
            for (y, row) in data.chunks_exact(plane.row_samples).enumerate() {
                unsafe {
                    let line = |k: usize| f.data[k].offset(y as isize * f.linesize[k] as isize);
                    if k == 0 {
                        ptr::copy_nonoverlapping(row.as_ptr(), line(0), row.len());
                    } else {
                        let (cb, cr) = (line(1), line(2));
                        for (x, pair) in row.chunks_exact(2).enumerate() {
                            *cb.add(x) = pair[0];
                            *cr.add(x) = pair[1];
                        }
                    }
                }
            }
            continue;
        }
        let PlaneData::U16(data) = &plane.data else { unreachable!() };
        // The luma plane, then Cb and Cr in turn.
        let parts = k + 1;
        for y in 0..plane.rows {
            for x in 0..plane.row_samples {
                let (at, part) = (y * plane.row_samples + x, k + x % parts);
                unsafe {
                    let row = f.data[part].offset(y as isize * f.linesize[part] as isize);
                    *row.cast::<u16>().add(x / parts) = data[at] >> 6;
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
