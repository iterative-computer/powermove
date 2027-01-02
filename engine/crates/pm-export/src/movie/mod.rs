//! MOV and MP4 off the Mac: H.264 and HEVC from FFmpeg
//! (`encoder`), sound and container from FFmpeg (`mux`), then the check every
//! export's file gets (`verify`) over what FFmpeg reads back on the processor
//! (`reader`), and the atomic move.
//!
//! The frames, their conversion and the mix are the ones the Mac's sink gets.
//! What a card does not make is refused before a frame is drawn: ProRes,
//! Dolby Vision and HEVC with alpha here, what this card lacks by
//! [`CardLacks`](crate::CardLacks).

mod encoder;

pub use encoder::{openh264_mbps, prepare_openh264};
pub(crate) mod mux;
mod reader;
pub mod recording;
#[cfg(test)]
pub(crate) mod tests;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::atomic::AtomicOutput;
use crate::convert::{EncoderInput, FrameLight};
use crate::mp4box::Movie;
use crate::pipeline::Sink;
use crate::settings::{AlphaOutput, AudioCodec, Codec, Container, ExportSpec, Overwrite};
use crate::verify::{self, Evidence, Expected, VerifyReport};
use crate::{Delivered, Error};

/// The editor runs proxy encoding in FFmpeg. Try the hardware here
/// first, with the same driver check as an export, without opening a file
/// or asking for the processor's library.
#[cfg(target_os = "linux")]
pub fn next_for_copy(
    choices: &mut pm_media::encode::Encoders,
    size: (u32, u32),
    fps: f64,
    ten: bool,
    bitrate_bps: u32,
) -> Option<pm_media::encode::Backend> {
    let rate =
        pm_time::Rate::new((fps * 1000.).round() as i64, 1000).unwrap_or(pm_time::Rate::FPS_30);
    let mut spec = recording::spec(Path::new(""), size, rate, bitrate_bps);
    if ten {
        spec.codec = Codec::Hevc {
            bitrate_bps,
            ten_bit: true,
        };
    }
    encoder::Encoder::next(&spec, choices)
}

/// The sink of a movie off the Mac.
pub struct MovieSink {
    // Drop order: the muxer closes its file before `output` removes it.
    encoder: encoder::Encoder,
    prepare: Option<encoder::Prepare>,
    muxer: mux::Muxer,
    // Sound sent before the first picture must survive a change of encoder.
    leading_audio: Option<Vec<f32>>,
    output: AtomicOutput,
    spec: ExportSpec,
    evidence: Evidence,
    /// Frames of the written file checked so far.
    checked: Arc<AtomicU64>,
    /// An HDR export's MaxCLL and MaxFALL so far.
    light: Option<FrameLight>,
}

impl MovieSink {
    pub fn new(spec: &ExportSpec) -> Result<Self, Error> {
        Self::open(spec, None)
    }

    /// A recording in the app has its own cancellation and progress.
    /// Ask for the codec only when this recording needs the processor.
    pub fn with_openh264(
        spec: &ExportSpec,
        prepare: impl Fn() -> Result<(), Error> + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        Self::open(spec, Some(Box::new(prepare)))
    }

    fn open(spec: &ExportSpec, prepare: Option<encoder::Prepare>) -> Result<Self, Error> {
        spec.validate()?;
        let refused = match spec.codec {
            Codec::H264 { .. } | Codec::Hevc { .. } if spec.alpha != AlphaOutput::None => {
                Some("HEVC with alpha")
            }
            Codec::H264 { .. } => None,
            Codec::Hevc { .. } if verify::expected_dolby_vision(spec) == Some(true) => {
                Some("Dolby Vision")
            }
            Codec::Hevc { .. } => None,
            Codec::ProRes(_) => Some("ProRes"),
            _ => Some("this format"),
        };
        if let Some(what) = refused {
            return Err(Error::MacOnly(what));
        }
        pm_media::ff::init();
        let encoder = encoder::Encoder::new(spec, prepare.as_ref())?;
        let mut sink = Self::with_encoder(spec, encoder)?;
        sink.prepare = prepare;
        Ok(sink)
    }

    pub fn hardware_encoder(&self) -> bool {
        self.encoder.hardware()
    }

    fn with_encoder(spec: &ExportSpec, encoder: encoder::Encoder) -> Result<Self, Error> {
        let output = match spec.overwrite {
            Overwrite::InPlace => {
                AtomicOutput::in_place(&spec.destination, spec.container.extension(), spec.mode)?
            }
            _ => AtomicOutput::new(&spec.destination, spec.overwrite, spec.mode)?,
        };
        let muxer = mux::Muxer::new(output.temp_path(), spec, encoder.parameters())?;
        Ok(Self {
            encoder,
            prepare: None,
            muxer,
            leading_audio: Some(Vec::new()),
            output,
            spec: spec.clone(),
            evidence: Evidence::default(),
            checked: Arc::default(),
            light: None,
        })
    }

    /// `error`, or that the file met the largest its drive can hold.
    fn outgrown(&self, error: Error) -> Error {
        crate::atomic::outgrown(self.output.temp_path()).unwrap_or(error)
    }

    fn complete(mut self, cancel: &AtomicBool) -> Result<Delivered, Error> {
        let muxer = &mut self.muxer;
        let ended = self.encoder.finish(|packet, unit| muxer.video(packet, unit));
        ended.map_err(|e| self.outgrown(stopped(e)))?;
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        // The light levels are measured from the frames: the file says them
        // and its check holds it to them.
        let light = self.light.filter(|_| self.spec.tags.hdr_metadata().is_some());
        if let Some(light) = light {
            self.spec.tags = self.spec.tags.with_content_light(light);
        }
        let sound = self.muxer.finish(self.spec.tags.hdr_metadata()).map_err(|e| self.outgrown(e))?;
        let temp = self.output.temp_path();
        let (mut report, problems) =
            examine(temp, &self.spec, self.evidence, sound, cancel, &self.checked)?;
        if !problems.is_empty() {
            return Err(Error::Verify(problems.join("; ")));
        }
        report.hardware_encoder = Some(self.encoder.hardware());
        report.content_light = light;
        report.bytes = std::fs::metadata(temp).map_or(0, |m| m.len());
        // The check looks at `cancel` only while it decodes.
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        Ok(Delivered {
            path: self.output.commit()?,
            report,
        })
    }
}

/// The check of a written file: what the Mac asks of its own
/// ([`verify::examine`]), over every frame and sample FFmpeg decodes from it,
/// and the index before the media in an MP4.
fn examine(
    path: &Path,
    spec: &ExportSpec,
    evidence: Evidence,
    sound: u64,
    cancel: &AtomicBool,
    checked: &AtomicU64,
) -> Result<(VerifyReport, Vec<String>), Error> {
    let movie = Movie::read(path)?;
    let (decoded, samples) = reader::decode(path, spec, cancel, checked)?;
    let expected = Expected::new(spec, spec.timing()?, sound, evidence);
    let (report, mut problems) = verify::examine(&expected, &movie, &decoded)?;
    if spec.container == Container::Mp4 && !movie.index_first {
        problems.push("the index comes after the media".into());
    }
    // AAC comes in packets of 1024: a decoder may give the last one's rest.
    let rest = match spec.audio {
        Some(a) if a.codec == AudioCodec::Aac => 1023,
        _ => 0,
    };
    if !(sound..=sound + rest).contains(&samples) {
        problems.push(format!("{samples} audio samples decoded, expected {sound}"));
    }
    Ok((report, problems))
}

fn stopped(error: Error) -> Error {
    match error {
        Error::Encode(_) => Error::VideoStopped,
        other => other,
    }
}

impl Sink for MovieSink {
    #[cfg(target_os = "linux")]
    fn compact_readback(&self) -> bool {
        self.hardware_encoder()
    }

    type Output = Delivered;

    fn video(&mut self, index: u64, input: &EncoderInput) -> Result<(), Error> {
        self.evidence.add(index, self.spec.frames, input);
        if let Some(frame) = input.light {
            let all = self.light.get_or_insert_default();
            all.peak = all.peak.max(frame.peak);
            all.average = all.average.max(frame.average);
        }
        loop {
            let muxer = &mut self.muxer;
            match self.encoder.encode(index, input, |packet, unit| muxer.video(packet, unit)) {
                Ok(()) => break,
                Err(Error::Encode(_)) if index == 0 && self.encoder.retry(&self.spec, self.prepare.as_ref())? => {
                    muxer.close()?;
                    *muxer = mux::Muxer::new(
                        self.output.temp_path(), &self.spec, self.encoder.parameters(),
                    )?;
                }
                Err(error) => return Err(self.outgrown(stopped(error))),
            }
        }
        if let Some(audio) = self.leading_audio.take() && !audio.is_empty() {
            self.audio(&audio)?;
        }
        Ok(())
    }

    fn audio(&mut self, interleaved: &[f32]) -> Result<(), Error> {
        if let Some(audio) = &mut self.leading_audio {
            audio.extend_from_slice(interleaved);
            return Ok(());
        }
        self.muxer.sound(interleaved).map_err(|e| self.outgrown(e))
    }

    fn count_checked(&mut self, checked: Arc<AtomicU64>) {
        self.checked = checked;
    }

    fn finish(self) -> Result<Delivered, Error> {
        self.complete(&AtomicBool::new(false))
    }

    fn finish_with_cancel(self, cancel: &AtomicBool) -> Result<Delivered, Error> {
        self.complete(cancel)
    }
}
