//! Encoders, muxers, verification (plan section 17).
//!
//! * [`settings`]: what an export produces (codec, container, tags, alpha, dither,
//!   audio, timecode, destination).
//! * [`convert`]: the encoder input on the CPU — matrix, siting-aware chroma,
//!   deterministic [`pm_color::dither`], codable-range clipping — into `y416`, `v216`, `420v`.
//! * [`pipeline`]: frames and audio into a [`pipeline::Sink`]; test-only sinks capture
//!   encoder input (`test-sinks` feature).
//! * `mac` (macOS): VideoToolbox ProRes, H.264, and HEVC with session-property color
//!   tags, AVAssetWriter MOV/MP4 with section 17 timescales and a `tmcd` track, then
//!   [`verify`] and an [`atomic`] move into place.
//! * `movie` (engine integration off macOS): H.264 and HEVC through FFmpeg, AAC and PCM,
//!   muxed by FFmpeg, verified by decoding the whole file.
//! * `webm` (engine integration): VP9 and VP8 (with alpha) through libvpx and Opus through libopus,
//!   muxed by FFmpeg, verified by demuxing and decoding.
//! * [`png`]: PNG sequences and stills, 8 or 16-bit, verified losslessly.
//! * [`export`]: platform delivery for every format ([`OutputSink`]).
//! * [`mp4box`]: the container reader verification uses.
//! * `render` (engine integration): the job engine's export and agent-still pipeline: capability
//!   routing, pm-render frames (sliced through a `render::GpuGate`), pm-audio's
//!   offline mix, and the encoder above.

pub mod atomic;
#[cfg(feature = "engine")]
pub mod chroma_policy;
pub mod convert;
pub mod evidence;
#[cfg(feature = "engine")]
pub(crate) mod ff;
#[cfg(all(feature = "engine", any(target_os = "macos", target_os = "linux")))]
pub mod gpu_convert;
#[cfg(feature = "engine")]
pub mod gpu_time;
pub mod hdr;
#[cfg(all(feature = "engine", not(target_os = "macos")))]
pub mod movie;
pub mod mp4box;
pub(crate) mod par;
pub mod pipeline;
pub mod png;
#[cfg(feature = "engine")]
pub mod raster;
#[cfg(feature = "engine")]
mod readback;
#[cfg(feature = "engine")]
pub mod render;
pub mod schedule;
pub mod settings;
pub mod timescale;
pub mod verify;
#[cfg(feature = "engine")]
pub mod webm;

#[cfg(all(feature = "engine", target_os = "macos"))]
pub mod mac;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

pub use convert::{EncoderInput, WorkingFrame};
pub use pipeline::{Pipeline, Sink};
pub use settings::*;
pub use verify::VerifyReport;

/// A delivered, verified output: a file, or for PNG sequences a folder.
#[derive(Clone, Debug)]
pub struct Delivered {
    pub path: PathBuf,
    pub report: VerifyReport,
}

/// The sink of one export, by container.
pub enum OutputSink {
    #[cfg(all(feature = "engine", target_os = "macos"))]
    VideoToolbox(Box<mac::VideoToolboxSink>),
    /// libvpx encodes on the calling thread, so it runs one frame behind
    /// the conversion.
    #[cfg(feature = "engine")]
    Webm(Box<pipeline::Overlapped<webm::WebmSink>>),
    #[cfg(all(feature = "engine", not(target_os = "macos")))]
    Movie(Box<movie::MovieSink>),
    Png(Box<png::PngSink>),
}

impl OutputSink {
    /// Opens the encoder, muxer, and temporary output `spec` asks for. Every
    /// format takes the engine's own conversion from the working frames
    /// (`convert`: matrix, siting-aware chroma, dither) and f32 audio.
    pub fn new(spec: &ExportSpec) -> Result<OutputSink, Error> {
        Self::check(spec, &|| false)
    }

    /// What `new` opens, for a check that may be called off: off the Mac a
    /// movie asks `stopped` before each encoder and ends with
    /// [`Error::Cancelled`].
    pub fn check(
        spec: &ExportSpec,
        #[cfg_attr(any(not(feature = "engine"), target_os = "macos"), allow(unused_variables))]
        stopped: &dyn Fn() -> bool,
    ) -> Result<OutputSink, Error> {
        match spec.container {
            Container::Mov | Container::Mp4 => {
                #[cfg(all(feature = "engine", target_os = "macos"))]
                {
                    Ok(OutputSink::VideoToolbox(Box::new(
                        mac::VideoToolboxSink::new(spec)?,
                    )))
                }
                #[cfg(all(feature = "engine", not(target_os = "macos")))]
                {
                    Ok(OutputSink::Movie(Box::new(movie::MovieSink::check(
                        spec, stopped,
                    )?)))
                }
                #[cfg(not(feature = "engine"))]
                {
                    Err(Error::Encode(
                        "video export requires the engine feature".into(),
                    ))
                }
            }
            Container::Webm => {
                #[cfg(feature = "engine")]
                {
                    Ok(OutputSink::Webm(Box::new(pipeline::Overlapped::new(
                        webm::WebmSink::new(spec)?,
                    )?)))
                }
                #[cfg(not(feature = "engine"))]
                {
                    Err(Error::Encode(
                        "video export requires the engine feature".into(),
                    ))
                }
            }
            Container::PngSequence | Container::PngStill => {
                Ok(OutputSink::Png(Box::new(png::PngSink::new(spec)?)))
            }
        }
    }
}

impl Sink for OutputSink {
    type Output = Delivered;

    #[cfg(all(feature = "engine", target_os = "linux"))]
    fn compact_readback(&self) -> bool {
        matches!(self, OutputSink::Movie(s) if s.hardware_encoder())
    }

    fn video(&mut self, index: u64, input: &EncoderInput) -> Result<(), Error> {
        match self {
            #[cfg(all(feature = "engine", target_os = "macos"))]
            OutputSink::VideoToolbox(s) => s.video(index, input),
            #[cfg(feature = "engine")]
            OutputSink::Webm(s) => s.video(index, input),
            #[cfg(all(feature = "engine", not(target_os = "macos")))]
            OutputSink::Movie(s) => s.video(index, input),
            OutputSink::Png(s) => s.video(index, input),
        }
    }

    fn video_owned(&mut self, index: u64, input: EncoderInput) -> Result<(), Error> {
        match self {
            #[cfg(all(feature = "engine", target_os = "macos"))]
            OutputSink::VideoToolbox(s) => s.video(index, &input),
            #[cfg(feature = "engine")]
            OutputSink::Webm(s) => s.video_owned(index, input),
            #[cfg(all(feature = "engine", not(target_os = "macos")))]
            OutputSink::Movie(s) => s.video(index, &input),
            OutputSink::Png(s) => s.video(index, &input),
        }
    }

    #[cfg(all(feature = "engine", target_os = "macos"))]
    fn pixel_buffer_pool(&self) -> Option<crate::mac::pixbuf::PoolHandle> {
        match self {
            OutputSink::VideoToolbox(s) => s.pixel_buffer_pool(),
            _ => None,
        }
    }

    #[cfg(all(feature = "engine", target_os = "macos"))]
    fn video_pixel_buffer(
        &mut self,
        index: u64,
        buffer: crate::mac::pixbuf::PixelBuffer,
        light: Option<crate::convert::FrameLight>,
    ) -> Result<(), Error> {
        match self {
            OutputSink::VideoToolbox(s) => s.video_pixel_buffer(index, buffer, light),
            _ => Err(Error::Encode(
                "this sink does not accept direct CVPixelBuffer input".into(),
            )),
        }
    }

    fn audio(&mut self, interleaved: &[f32]) -> Result<(), Error> {
        match self {
            #[cfg(all(feature = "engine", target_os = "macos"))]
            OutputSink::VideoToolbox(s) => s.audio(interleaved),
            #[cfg(feature = "engine")]
            OutputSink::Webm(s) => s.audio(interleaved),
            #[cfg(all(feature = "engine", not(target_os = "macos")))]
            OutputSink::Movie(s) => s.audio(interleaved),
            OutputSink::Png(s) => s.audio(interleaved),
        }
    }

    fn idle(&mut self) -> Result<(), Error> {
        match self {
            #[cfg(all(feature = "engine", target_os = "macos"))]
            OutputSink::VideoToolbox(s) => s.idle(),
            _ => Ok(()),
        }
    }

    fn finish(self) -> Result<Delivered, Error> {
        match self {
            #[cfg(all(feature = "engine", target_os = "macos"))]
            OutputSink::VideoToolbox(s) => s.finish(),
            #[cfg(feature = "engine")]
            OutputSink::Webm(s) => s.finish(),
            #[cfg(all(feature = "engine", not(target_os = "macos")))]
            OutputSink::Movie(s) => s.finish(),
            OutputSink::Png(s) => s.finish(),
        }
    }

    fn count_checked(&mut self, checked: std::sync::Arc<std::sync::atomic::AtomicU64>) {
        match self {
            #[cfg(all(feature = "engine", target_os = "macos"))]
            OutputSink::VideoToolbox(s) => s.count_checked(checked),
            #[cfg(all(feature = "engine", not(target_os = "macos")))]
            OutputSink::Movie(s) => s.count_checked(checked),
            _ => drop(checked),
        }
    }

    fn with_mix(mut output: Delivered, mix: Option<verify::MixLevels>) -> Delivered {
        output.report.mix = mix;
        output
    }

    fn finish_with_cancel(self, cancel: &AtomicBool) -> Result<Delivered, Error> {
        match self {
            #[cfg(all(feature = "engine", target_os = "macos"))]
            OutputSink::VideoToolbox(s) => s.finish_with_cancel(cancel),
            #[cfg(feature = "engine")]
            OutputSink::Webm(s) => s.finish_with_cancel(cancel),
            #[cfg(all(feature = "engine", not(target_os = "macos")))]
            OutputSink::Movie(s) => s.finish_with_cancel(cancel),
            OutputSink::Png(s) => s.finish_with_cancel(cancel),
        }
    }
}

/// An export in progress.
pub type Export = Pipeline<OutputSink>;

/// Starts an export of any format: validates, prepares the temporary output next to
/// the destination, and opens the encoder and muxer.
pub fn export(spec: ExportSpec) -> Result<Export, Error> {
    let sink = OutputSink::new(&spec)?;
    Pipeline::new(spec, sink)
}

/// Export errors.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cancelled")]
    Cancelled,
    #[error("invalid export settings: {0}")]
    InvalidSpec(String),
    /// Off the Mac: a format only a Mac makes.
    #[error("{0} is made on a Mac only")]
    MacOnly(&'static str),
    #[error("invalid frame: {0}")]
    InvalidFrame(String),
    #[error("{} already exists", .0.display())]
    Exists(PathBuf),
    #[error("file error: {0}")]
    Io(String),
    #[error("encoder: {0}")]
    Encode(String),
    #[error("The video encoder stopped working. No file was saved.")]
    VideoStopped,
    #[error("H.264 export on the processor needs the OpenH264 codec.")]
    NeedsOpenH264,
    #[error("{0}")]
    OpenH264(String),
    #[error("encoder: {0}")]
    EncoderBackpressure(String),
    #[error("muxer: {0}")]
    Mux(String),
    /// Off the Mac: the graphics card cannot make this file.
    #[error("{0}")]
    Card(CardLacks),
    /// Off the Mac: opening the encoder would take memory this computer needs.
    #[error(
        "Not enough free memory for a video this size: it takes about {} GB and {} GB is free. \
         Close other apps or export it smaller",
        gigabytes(*.needed),
        gigabytes(*.available)
    )]
    Memory { needed: u64, available: u64 },
    #[error("the disk is full")]
    DiskFull,
    /// The written file failed its check (section 17): what was found,
    /// every problem joined by "; ". It is shown as one sentence naming
    /// the first; the file is removed and nothing is retried.
    #[error("{}", checked_sentence(.0))]
    Verify(String),
    /// A sampled frame's GPU encoder-input conversion differed from the CPU
    /// reference (`gpu_convert::verify_iosurface_canary`). The export is
    /// written again with CPU conversion (`render::with_encoder_retry`).
    #[error("encoder input: {0}")]
    GpuCanary(String),
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1e9)
}

/// What a graphics card lacks for an export (`movie`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CardLacks {
    /// There is no card with an encoder, or its driver is too old.
    #[error("This computer’s graphics card has no video encoder Powermove can use")]
    Encoder,
    #[error("This computer’s graphics card doesn’t encode HEVC")]
    Hevc,
    #[error("This computer’s graphics card doesn’t encode 10-bit HEVC")]
    TenBit,
    #[error("This computer can’t encode video this large in this format")]
    Size,
}

/// What the person is told when the written file fails its check: one
/// sentence, the first thing found, and that the file is gone.
fn checked_sentence(problems: &str) -> String {
    let first = problems.split("; ").next().unwrap_or(problems).trim();
    format!("The exported file failed its check and was removed: {first}.")
}
