//! H.264 and HEVC through FFmpeg. Try the requested picture and rate on
//! NVENC, then Vulkan Video, then (for H.264) OpenH264. Only the encoder
//! and the layout of the planes it takes differ.
//!
//! With the `lossless` feature, for tests, FFV1 stands in its place, so that
//! a machine without a card can show which frames an encoder was given.

use std::ffi::c_int;
use std::ptr;
use std::time::{Duration, Instant};

pub(super) use pm_media::encode::Backend;
use pm_media::encode::Encoders;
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

/// Where encoded packets go: the packet and the unit of its times.
pub type Out<'a> = dyn FnMut(*mut ff::AVPacket, ff::AVRational) -> Result<(), Error> + 'a;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Preset {
    P5,
    P6,
}

pub struct Encoder {
    backend: Backend,
    preset: Preset,
    uploaded: *mut ff::AVFrame,
    ctx: *mut ff::AVCodecContext,
    siting: Option<Siting>,
    frame: *mut ff::AVFrame,
    packet: *mut ff::AVPacket,
}

// The contexts are used from one thread at a time.
unsafe impl Send for Encoder {}

// Two jobs may both try the next Vulkan device after the first refused
// their picture. The loader can crash creating one instance while FFmpeg
// destroys another, including the instance for a missing device. NVIDIA's
// encoders have a turn of their own. Serialize setup and teardown only.
// Encoding itself stays independent.
fn setup(backend: Backend) -> Option<std::sync::MutexGuard<'static, ()>> {
    static VULKAN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static NVIDIA: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let turn = match backend {
        Backend::Vulkan(_) => &VULKAN,
        Backend::Nvenc => {
            start_nvidia();
            &NVIDIA
        }
        _ => return None,
    };
    Some(turn.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Starts NVIDIA's driver for this process, once, and keeps it loaded. FFmpeg
/// loads its libraries with an encoder and unloads them with the last one,
/// and each time they come they add exit handlers, which can't run while an
/// encoder is open. Who must wait for an encoder at the end of the process adds
/// a handler after this. Does nothing on a computer without the driver.
pub fn start_nvidia() {
    #[cfg(target_os = "linux")]
    {
        static STARTED: std::sync::Once = std::sync::Once::new();
        // SAFETY: these are the libraries FFmpeg loads, and `cuInit` takes its
        // flags and returns a status (cuda.h). A failure is FFmpeg's to report.
        STARTED.call_once(|| unsafe {
            let cuda = libc::dlopen(c"libcuda.so.1".as_ptr(), libc::RTLD_LAZY);
            if cuda.is_null() {
                return;
            }
            let init = libc::dlsym(cuda, c"cuInit".as_ptr());
            if !init.is_null() {
                let init: unsafe extern "C" fn(libc::c_uint) -> c_int = std::mem::transmute(init);
                init(0);
            }
            libc::dlopen(c"libnvidia-encode.so.1".as_ptr(), libc::RTLD_LAZY);
        });
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _setup = setup(self.backend);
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

    /// `stopped` is asked before each encoder is opened.
    pub fn new(
        spec: &ExportSpec,
        prepare: Option<&Prepare>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        if stopped() {
            return Err(Error::Cancelled);
        }
        if cfg!(feature = "lossless") {
            return Self::open(spec, Backend::Ffv1);
        }
        let told = std::env::var("PM_MEMORY_FREE").ok();
        let memory = room(spec, available(told.as_deref()));
        let mut choices = Encoders::new(matches!(spec.codec, Codec::Hevc { .. }));
        if memory.is_err() {
            choices.skip_hardware();
        } else if prefer_p5(spec)
            && Self::check_speed(spec, Backend::Nvenc, Preset::P5).is_ok()
            && !stopped()
            && let Ok(encoder) = Self::with_preset(spec, Backend::Nvenc, Preset::P5)
        {
            return Ok(encoder);
        }
        if let Some(encoder) = Self::select(spec, choices, prepare, stopped)? {
            return Ok(encoder);
        }
        memory?;
        let lacks = lacks(spec, stopped);
        if stopped() { Err(Error::Cancelled) } else { Err(Error::Card(lacks)) }
    }

    pub fn retry(&mut self, spec: &ExportSpec, prepare: Option<&Prepare>) -> Result<bool, Error> {
        if !self.hardware() {
            return Ok(false);
        }
        let previous = self.backend;
        let preset = self.preset;
        // Release the driver's pinned frames before opening the next encoder.
        *self = Self::empty(previous);
        let mut choices = Encoders::new(matches!(spec.codec, Codec::Hevc { .. }));
        // If P5 failed on the first real picture, try P6 before Vulkan.
        if preset != Preset::P5 {
            choices.find(|&backend| backend == previous);
        }
        match Self::select(spec, choices, prepare, &|| false)? {
            Some(next) => {
                *self = next;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn select(
        spec: &ExportSpec,
        mut choices: Encoders,
        prepare: Option<&Prepare>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<Self>, Error> {
        while let Some(backend) = Self::next(spec, &mut choices, stopped) {
            if stopped() {
                return Err(Error::Cancelled);
            }
            if backend == Backend::OpenH264 {
                return Self::software(spec, prepare).map(Some);
            }
            if let Ok(encoder) = Self::open(spec, backend) {
                return Ok(Some(encoder));
            }
        }
        if stopped() { Err(Error::Cancelled) } else { Ok(None) }
    }

    pub(super) fn next(
        spec: &ExportSpec,
        choices: &mut Encoders,
        stopped: &dyn Fn() -> bool,
    ) -> Option<Backend> {
        while !stopped()
            && let Some(backend) = choices.next()
        {
            if !backend.hardware() {
                return Some(backend);
            }
            if matches!(backend, Backend::Vulkan(_))
                && unsafe { ff::av_hwdevice_find_type_by_name(c"vulkan".as_ptr()) } == ff::AV_HWDEVICE_TYPE_NONE
            {
                choices.skip_hardware();
                continue;
            }
            match Self::check_speed(spec, backend, Preset::P6) {
                Ok(()) => return Some(backend),
                Err(Error::Card(CardLacks::Encoder)) => choices.skip_hardware(),
                Err(_) => continue,
            }
        }
        None
    }

    // A driver can open successfully but take half a second to signal
    // every completed picture. Time output packets, not queued inputs:
    // some encoders keep the pictures until finish. Never mix the trial
    // stream, its timestamps or rate-control history into the movie.
    pub(super) fn check_speed(
        spec: &ExportSpec,
        backend: Backend,
        preset: Preset,
    ) -> Result<(), Error> {
        // The same stalled device would hold up every change in the sheet,
        // the smaller diagnostic encodes and each queued proxy in turn.
        // Give it another chance after a short pause.
        static STALLED: std::sync::Mutex<Vec<(Backend, Instant)>> = std::sync::Mutex::new(Vec::new());
        {
            let mut recent = STALLED.lock().unwrap();
            recent.retain(|(_, at)| at.elapsed() < Duration::from_secs(30));
            if recent.iter().any(|(b, _)| *b == backend) {
                return Err(Error::VideoStopped);
            }
        }
        let mut encoder = Self::with_preset(spec, backend, preset)?;
        if !encoder.trial(spec)? {
            if preset != Preset::P5 {
                STALLED.lock().unwrap().push((backend, Instant::now()));
            }
            return Err(Error::VideoStopped);
        }
        Ok(())
    }

    fn trial(&mut self, spec: &ExportSpec) -> Result<bool, Error> {
        let (width, height) = (spec.width as usize, spec.height as usize);
        let plane = |rows, code: u8| crate::convert::Plane {
            row_samples: width,
            rows,
            data: if spec.codec.depth() == 10 {
                PlaneData::U16(vec![u16::from(code) << 8; rows * width])
            } else {
                PlaneData::U8(vec![code; rows * width])
            },
        };
        let input = EncoderInput {
            format: spec.input_format(),
            width: spec.width,
            height: spec.height,
            light: None,
            planes: vec![plane(height, 16), plane(height / 2, 128)],
        };
        let mut times = Vec::with_capacity(4);
        let mut out = |packet: *mut ff::AVPacket, _| {
            times.push(Instant::now());
            unsafe { ff::av_packet_unref(packet) };
            Ok(())
        };
        for index in 0..4 {
            self.encode(index, &input, &mut out)?;
        }
        self.finish(out)?;
        Ok(matches!(times.as_slice(), [first, _, _, last] if timely(*last - *first, spec.rate.to_f64())))
    }

    fn software(spec: &ExportSpec, prepare: Option<&Prepare>) -> Result<Self, Error> {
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
            Ok(encoder) => Ok(encoder),
            Err(_) if prepare.is_none() && PREPARE.get().is_none() => Err(Error::NeedsOpenH264),
            Err(_) => Err(Error::OpenH264("OpenH264 can’t export this video size or frame rate.".into())),
        }
    }

    pub fn hardware(&self) -> bool {
        self.backend.hardware()
    }

    fn empty(backend: Backend) -> Self {
        Self {
            backend,
            preset: Preset::P6,
            uploaded: ptr::null_mut(),
            ctx: ptr::null_mut(),
            siting: None,
            frame: ptr::null_mut(),
            packet: ptr::null_mut(),
        }
    }

    pub(super) fn open(spec: &ExportSpec, backend: Backend) -> Result<Self, Error> {
        Self::with_preset(spec, backend, Preset::P6)
    }

    fn with_preset(spec: &ExportSpec, backend: Backend, preset: Preset) -> Result<Self, Error> {
        if backend == Backend::OpenH264 {
            openh264_size(spec)?;
        }
        let mut this = Self::empty(backend);
        // Drop the guard before `this` on an error: its Drop takes it too.
        let _setup = setup(backend);
        this.preset = preset;
        let (name, format, options) = choice(spec, backend, preset);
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

/// Allow an encoder several frame periods, even for high frame rates.
/// This rejects severe stalls, not a card just below real time.
fn timely(three: Duration, fps: f64) -> bool {
    three.as_secs_f64() <= 3.0 * (4.0 / fps).clamp(0.1, 0.25)
}

#[test]
fn trial_allows_a_slow_picture_but_not_a_stalled_driver() {
    for fps in [12., 24., 30., 60., 120.] {
        assert!(timely(Duration::from_millis(240), fps));
        assert!(!timely(Duration::from_millis(1500), fps));
    }
}

// In 4K Main 10 exports P5 kept both full-resolution passes and
// cleared the bottleneck even with just one NVENC doing the work.
fn prefer_p5(spec: &ExportSpec) -> bool {
    matches!(spec.codec, Codec::Hevc { ten_bit: true, .. })
        && spec.width.min(spec.height) >= 2160
        && spec.width.max(spec.height) >= 3840
}

#[test]
fn only_uhd_main10_tries_p5_first() {
    let bitrate_bps = 16_000_000;
    let mut spec = super::recording::spec(
        std::path::Path::new(""),
        (3840, 2160),
        pm_time::Rate::FPS_30,
        bitrate_bps,
    );
    assert!(!prefer_p5(&spec));
    spec.codec = Codec::Hevc { bitrate_bps, ten_bit: false };
    assert!(!prefer_p5(&spec));
    spec.codec = Codec::Hevc { bitrate_bps, ten_bit: true };
    assert!(prefer_p5(&spec));
    (spec.width, spec.height) = (2160, 3840);
    assert!(prefer_p5(&spec));
    (spec.width, spec.height) = (1920, 1080);
    assert!(!prefer_p5(&spec));
}

fn for_a_page(spec: &ExportSpec) -> bool {
    matches!(spec.codec, Codec::H264 { web: true, .. })
}

/// The encoder for `spec`, the frames it takes, and its options.
fn choice(
    spec: &ExportSpec,
    backend: Backend,
    preset: Preset,
) -> (&'static str, c_int, Vec<(&'static str, String)>) {
    let ten = spec.codec.depth() == 10;
    let name = backend.name(matches!(spec.codec, Codec::Hevc { .. }));
    if backend == Backend::OpenH264 {
        return (name, ff::AV_PIX_FMT_YUV420P, vec![("profile", "high".into())]);
    }
    if backend == Backend::Ffv1 {
        let format = if ten {
            ff::AV_PIX_FMT_YUV420P10LE
        } else {
            ff::AV_PIX_FMT_YUV420P
        };
        return (name, format, vec![("level", "3".into()), ("slicecrc", "1".into())]);
    }
    let profile = match spec.codec {
        Codec::Hevc { ten_bit: true, .. } => "main10",
        Codec::Hevc { .. } => "main",
        _ => "high",
    };
    let format = if ten {
        ff::AV_PIX_FMT_P010LE
    } else {
        ff::AV_PIX_FMT_NV12
    };
    if matches!(backend, Backend::Vulkan(_)) {
        return (name, format, vec![("profile", profile.into()), ("tune", "hq".into())]);
    }
    let options = [
        ("profile", profile),
        ("preset", if preset == Preset::P5 { "p5" } else { "p6" }),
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
    if !pm_media::encode::openh264_fits(spec.width, spec.height) {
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

pub use pm_media::encode::available;

pub fn room(spec: &ExportSpec, available: Option<u64>) -> Result<(), Error> {
    match pm_media::encode::shortfall(spec.width, spec.height, spec.codec.depth() == 10, available) {
        Some((needed, available)) => Err(Error::Memory { needed, available }),
        None => Ok(()),
    }
}

/// What kept the card from opening an encoder for `spec`: smaller and
/// simpler ones are tried until one opens.
fn lacks(spec: &ExportSpec, stopped: &dyn Fn() -> bool) -> CardLacks {
    let opens = |codec| {
        let mut small = spec.clone();
        (small.width, small.height, small.codec) = (640, 360, codec);
        // This diagnostic asks only what hardware can do.
        Encoder::select(&small, Encoders::hardware_only(), None, stopped).is_ok_and(|e| e.is_some())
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
