//! VTCompressionSession: ProRes, H.264, and HEVC (with alpha at 8 bits) encode from
//! engine encoder input, with color tags as session properties (amendment 7; HEVC
//! with alpha drops buffer attachments, S2) and properties set before the first frame.

#![allow(deprecated)]

use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFRetained, CFString, CFType};
use objc2_core_media::{CMSampleBuffer, CMTime, kCMTimeInvalid};
use objc2_video_toolbox::*;

use super::cf::{self, any_bool, any_data, any_num_f64, any_num_i64, any_str};
use super::pixbuf::{PixelBuffer, color_constants};
use crate::Error;
use crate::settings::{AlphaOutput, Codec, ExportSpec};
use crate::timescale::VideoTiming;

/// kVTPropertyNotSupportedErr.
const PROPERTY_NOT_SUPPORTED: i32 = -12900;

#[derive(Default)]
struct Output {
    samples: VecDeque<CFRetained<CMSampleBuffer>>,
    error: Option<Error>,
}

/// A compression session for one export.
pub struct Encoder {
    session: CFRetained<VTCompressionSession>,
    output: Arc<Mutex<Output>>,
    timing: VideoTiming,
    invalidated: bool,
    /// Frames submitted since the last [`Encoder::complete`].
    held: bool,
    backpressure: bool,
    /// Whether VideoToolbox reports a hardware encoder.
    pub hardware: Option<bool>,
}

// The session is a CF object; VideoToolbox calls the output handler on its own threads.
unsafe impl Send for Encoder {}

fn set(
    session: &VTCompressionSession,
    key: &CFString,
    value: &AnyObject,
    optional: bool,
) -> Result<(), Error> {
    let st = unsafe {
        VTSessionSetProperty(
            session,
            key,
            Some(&*(value as *const AnyObject as *const CFType)),
        )
    };
    if optional && st == PROPERTY_NOT_SUPPORTED {
        return Ok(());
    }
    cf::check(st, &format!("VTSessionSetProperty {}", cf::ns(key)))
}

fn copy_bool(session: &VTCompressionSession, key: &CFString) -> Option<bool> {
    let mut out: *const CFType = std::ptr::null();
    let st = unsafe {
        VTSessionCopyProperty(
            session,
            key,
            None,
            &mut out as *mut _ as *mut std::ffi::c_void,
        )
    };
    if st != 0 || out.is_null() {
        return None;
    }
    let v = unsafe { CFRetained::from_raw(NonNull::new_unchecked(out as *mut CFType)) };
    Some(cf::describe(&cf::any_cf(&v)) == "1")
}

/// The CMVideoCodecType of an export: HEVC with alpha is its own codec type
/// (`kCMVideoCodecType_HEVCWithAlpha`); every other codec is its sample entry.
pub fn codec_type(spec: &ExportSpec) -> u32 {
    match spec.codec {
        Codec::Hevc { .. } if spec.alpha != AlphaOutput::None => u32::from_be_bytes(*b"muxa"),
        codec => u32::from_be_bytes(codec.fourcc()),
    }
}

fn set_alpha_mode(session: &VTCompressionSession, alpha: AlphaOutput) -> Result<(), Error> {
    unsafe {
        match alpha {
            // Opaque: y416's alpha is all ones, which the ProRes encoder
            // would still code as a 16-bit alpha channel (alpha_info 2) in
            // every frame. Discarding it keeps opaque 4444 opaque in the
            // bitstream too, as NLEs expect.
            AlphaOutput::None => set(
                session,
                kVTCompressionPropertyKey_PreserveAlphaChannel,
                &any_bool(false),
                true,
            ),
            AlphaOutput::Straight => set(
                session,
                kVTCompressionPropertyKey_AlphaChannelMode,
                &any_str(kVTAlphaChannelMode_StraightAlpha),
                true,
            ),
            AlphaOutput::Premultiplied => set(
                session,
                kVTCompressionPropertyKey_AlphaChannelMode,
                &any_str(kVTAlphaChannelMode_PremultipliedAlpha),
                true,
            ),
        }
    }
}

/// Resolves a VideoToolbox `CFStringRef` symbol dynamically so symbols added
/// after the macOS 14 deployment target (such as `VariableBitRate` on macOS 26)
/// do not become load-time dyld dependencies on macOS 14/15.
fn optional_vt_key(name: &std::ffi::CStr) -> Option<&'static CFString> {
    unsafe {
        let sym = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
        if sym.is_null() {
            return None;
        }
        let key = *(sym as *const *const CFString);
        key.as_ref()
    }
}

/// Rate control and GOP of the long-GOP codecs: variable bit rate at today's
/// quality tiers, B-frames, and a keyframe at least every two seconds so
/// exports stay seekable. For a `web` page no B-frames, whose offset would
/// move the first frame, and a keyframe every second.
///
/// VBR, not `AverageBitRate`: with an average target the hardware encoder
/// undershoots badly on easy and grainy content (measured on this Mac, 1080p
/// H.264: 0.72 Mbps for a 4 Mbps tier, VMAF 93.4 against x264's 95.1), while
/// VBR lands on the tier and matches or beats x264 (VMAF 95.6 at 4.16 Mbps;
/// `tests/measure_delivery.rs`). `kVTCompressionPropertyKey_VariableBitRate`
/// is macOS 26+, so it is resolved with `dlsym`; systems or encoders without
/// VBR (macOS 14/15) fall back to the average target, and so does HEVC with
/// alpha: its encoder accepts the VBR property and then fails every frame
/// (-12912, macOS 27).
fn set_long_gop(
    session: &VTCompressionSession,
    bitrate_bps: u32,
    alpha: AlphaOutput,
    web: bool,
) -> Result<(), Error> {
    unsafe {
        let rate = any_num_i64(bitrate_bps as i64);
        let st = if alpha == AlphaOutput::None
            && let Some(key) = optional_vt_key(c"kVTCompressionPropertyKey_VariableBitRate")
        {
            VTSessionSetProperty(
                session,
                key,
                Some(&*(&*rate as *const AnyObject as *const CFType)),
            )
        } else {
            PROPERTY_NOT_SUPPORTED
        };
        if st == PROPERTY_NOT_SUPPORTED {
            set(
                session,
                kVTCompressionPropertyKey_AverageBitRate,
                &rate,
                false,
            )?;
        } else {
            cf::check(st, "VTSessionSetProperty VariableBitRate")?;
        }
        set(
            session,
            kVTCompressionPropertyKey_AllowFrameReordering,
            &any_bool(!web),
            true,
        )?;
        set(
            session,
            kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
            &any_num_f64(if web { 1.0 } else { 2.0 }),
            true,
        )
    }
}

impl Encoder {
    pub fn new(spec: &ExportSpec, timing: VideoTiming) -> Result<Self, Error> {
        if !matches!(
            spec.codec,
            Codec::ProRes(_) | Codec::H264 { .. } | Codec::Hevc { .. }
        ) {
            return Err(Error::InvalidSpec(format!(
                "{} is not a VideoToolbox codec",
                spec.codec.name()
            )));
        }
        let codec_type = codec_type(spec);
        let mut sess: *mut VTCompressionSession = std::ptr::null_mut();
        let st = unsafe {
            VTCompressionSession::create(
                None,
                spec.width as i32,
                spec.height as i32,
                codec_type,
                None,
                None,
                None,
                None,
                std::ptr::null_mut(),
                NonNull::from(&mut sess),
            )
        };
        cf::check(
            st,
            &format!(
                "VTCompressionSessionCreate '{}'",
                cf::fourcc_str(codec_type)
            ),
        )?;
        let session = unsafe { CFRetained::from_raw(NonNull::new_unchecked(sess)) };
        let (primaries, transfer, matrix) = color_constants(spec.tags);
        unsafe {
            // Tags as session properties for every codec: HEVC with alpha drops buffer
            // attachments, and an untagged stream reads as 1-1-1 (S2).
            set(
                &session,
                kVTCompressionPropertyKey_ColorPrimaries,
                &any_str(primaries),
                false,
            )?;
            set(
                &session,
                kVTCompressionPropertyKey_TransferFunction,
                &any_str(transfer),
                false,
            )?;
            set(
                &session,
                kVTCompressionPropertyKey_YCbCrMatrix,
                &any_str(matrix),
                false,
            )?;
            // HLG HEVC carries Dolby Vision 8.4 unless the person turned
            // it off: Auto inserts it (macOS computing the RPUs), None
            // leaves it out. Both are set, never left to the session's
            // default; an encoder that refuses the property fails the
            // export here, before any frame.
            if let Some(dolby_vision) = crate::verify::expected_dolby_vision(spec) {
                let mode = if dolby_vision {
                    kVTHDRMetadataInsertionMode_Auto
                } else {
                    kVTHDRMetadataInsertionMode_None
                };
                set(
                    &session,
                    kVTCompressionPropertyKey_HDRMetadataInsertionMode,
                    &any_str(mode),
                    false,
                )?;
            }
            // The mastering display is the project's, known now. The light
            // levels are measured from the frames: the session states the
            // master's light so the container holds a `clli` box (macOS
            // writes both only there, no SEI in the stream), which the
            // measured levels overwrite once every frame is encoded
            // (`mp4box::set_content_light`).
            if let Some(hdr) = spec.tags.hdr_metadata() {
                set(
                    &session,
                    kVTCompressionPropertyKey_MasteringDisplayColorVolume,
                    &any_data(&hdr.mdcv()),
                    false,
                )?;
                let master = u16::try_from(hdr.max_luminance / 10_000).unwrap_or(u16::MAX);
                let stated = crate::settings::HdrMetadata {
                    max_cll: if hdr.max_cll == 0 {
                        master
                    } else {
                        hdr.max_cll
                    },
                    max_fall: if hdr.max_cll == 0 {
                        master
                    } else {
                        hdr.max_fall
                    },
                    ..hdr
                };
                set(
                    &session,
                    kVTCompressionPropertyKey_ContentLightLevelInfo,
                    &any_data(&stated.clli()),
                    false,
                )?;
            }
            set(
                &session,
                kVTCompressionPropertyKey_RealTime,
                &any_bool(false),
                true,
            )?;
            set(
                &session,
                kVTCompressionPropertyKey_ExpectedFrameRate,
                &any_num_f64(spec.rate.to_f64()),
                true,
            )?;
            match spec.codec {
                Codec::H264 { bitrate_bps, web } => {
                    set(
                        &session,
                        kVTCompressionPropertyKey_ProfileLevel,
                        &any_str(kVTProfileLevel_H264_High_AutoLevel),
                        false,
                    )?;
                    set(
                        &session,
                        kVTCompressionPropertyKey_H264EntropyMode,
                        &any_str(kVTH264EntropyMode_CABAC),
                        true,
                    )?;
                    set_long_gop(&session, bitrate_bps, AlphaOutput::None, web)?;
                }
                Codec::Hevc {
                    bitrate_bps,
                    ten_bit,
                } => {
                    set(
                        &session,
                        kVTCompressionPropertyKey_ProfileLevel,
                        &any_str(if ten_bit {
                            kVTProfileLevel_HEVC_Main10_AutoLevel
                        } else {
                            kVTProfileLevel_HEVC_Main_AutoLevel
                        }),
                        false,
                    )?;
                    set_long_gop(&session, bitrate_bps, spec.alpha, false)?;
                    set_alpha_mode(&session, spec.alpha)?;
                }
                Codec::ProRes(_) => set_alpha_mode(&session, spec.alpha)?,
                Codec::Vp9 { .. } | Codec::Vp8 { .. } | Codec::Png { .. } => {
                    unreachable!("checked above")
                }
            }
            VTCompressionSession::prepare_to_encode_frames(&session);
        }
        let hardware = copy_bool(&session, unsafe {
            kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder
        });
        Ok(Self {
            session,
            output: Arc::default(),
            timing,
            invalidated: false,
            held: false,
            backpressure: false,
            hardware,
        })
    }

    pub fn set_backpressure(&mut self) {
        self.backpressure = true;
    }

    /// Submits frame `index`; compressed samples arrive in decode order.
    pub fn encode(&mut self, buffer: &PixelBuffer, index: u64) -> Result<(), Error> {
        let out = self.output.clone();
        let handler = RcBlock::new(
            move |status: i32, flags: VTEncodeInfoFlags, sb: *mut CMSampleBuffer| {
                let mut o = out.lock().unwrap_or_else(|p| p.into_inner());
                if status == kVTVideoEncoderNotAvailableNowErr {
                    o.error.get_or_insert_with(|| {
                        Error::EncoderBackpressure(format!(
                            "VideoToolbox encode failed: OSStatus {status}"
                        ))
                    });
                } else if status != 0 {
                    o.error.get_or_insert_with(|| {
                        Error::Encode(format!("VideoToolbox encode failed: OSStatus {status}"))
                    });
                } else if flags.contains(VTEncodeInfoFlags::FrameDropped) {
                    o.error.get_or_insert_with(|| {
                        Error::EncoderBackpressure("VideoToolbox dropped a frame".into())
                    });
                } else if !sb.is_null() {
                    o.samples
                        .push_back(unsafe { CFRetained::retain(NonNull::new_unchecked(sb)) });
                }
            },
        );
        let pts = unsafe { CMTime::new(self.timing.pts(index), self.timing.timescale) };
        let dur = unsafe { CMTime::new(self.timing.frame_duration, self.timing.timescale) };
        let mut flags = VTEncodeInfoFlags::empty();
        let st = unsafe {
            self.session.encode_frame_with_output_handler(
                buffer.as_cf(),
                pts,
                dur,
                None,
                &mut flags,
                &*handler as *const _ as *mut _,
            )
        };
        if st == kVTVideoEncoderNotAvailableNowErr {
            return Err(Error::EncoderBackpressure(format!(
                "VTCompressionSessionEncodeFrame failed: OSStatus {st}"
            )));
        }
        cf::check(st, "VTCompressionSessionEncodeFrame")?;
        if flags.contains(VTEncodeInfoFlags::FrameDropped) {
            return Err(Error::EncoderBackpressure(
                "VideoToolbox dropped a frame".into(),
            ));
        }
        self.held = true;
        if self.backpressure {
            // The retry emits this frame before accepting any more input.
            // This prevents the encoder holding frames while the renderer,
            // audio mixer or viewer is busy.
            self.flush(pts)?;
        }
        Ok(())
    }

    /// Compressed samples produced so far, in decode order.
    pub fn take(&self) -> Result<Vec<CFRetained<CMSampleBuffer>>, Error> {
        let mut output = self.output.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(error) = output.error.take() {
            return Err(error);
        }
        Ok(output.samples.drain(..).collect())
    }

    fn flush(&mut self, through: CMTime) -> Result<(), Error> {
        let st = unsafe { self.session.complete_frames(through) };
        self.held = false;
        // A failed flush can report a more specific error on its callback.
        if st != 0
            && let Some(error) = self.output.lock().unwrap_or_else(|p| p.into_inner()).error.take()
        {
            return Err(error);
        }
        if st == kVTVideoEncoderNotAvailableNowErr {
            return Err(Error::EncoderBackpressure(format!(
                "VTCompressionSessionCompleteFrames failed: OSStatus {st}"
            )));
        }
        cf::check(st, "VTCompressionSessionCompleteFrames")
    }

    /// Flushes every pending frame. Encoding may continue afterwards: the
    /// next frame starts a new reordering window. The hardware encoder drops
    /// frames held for reordering when the next one is late by tens of
    /// seconds (AVE error -1004), so an export whose frames wait calls this.
    pub fn complete(&mut self) -> Result<Vec<CFRetained<CMSampleBuffer>>, Error> {
        self.flush(unsafe { kCMTimeInvalid })?;
        self.take()
    }

    /// Whether frames were submitted since the last [`Encoder::complete`].
    pub fn holds_frames(&self) -> bool {
        self.held
    }

    fn invalidate(&mut self) {
        if !self.invalidated {
            unsafe { self.session.invalidate() };
            self.invalidated = true;
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_vt_key_resolves_present_and_missing_symbols_dynamically() {
        let avg = optional_vt_key(c"kVTCompressionPropertyKey_AverageBitRate")
            .expect("AverageBitRate is exported on every supported macOS");
        assert_eq!(cf::ns(avg), cf::ns(unsafe { kVTCompressionPropertyKey_AverageBitRate }));

        assert!(
            optional_vt_key(c"kVTCompressionPropertyKey_NonexistentPowermoveTestKey").is_none(),
            "missing symbols must resolve to None instead of failing load-time dyld linking"
        );

        if let Some(vbr) = optional_vt_key(c"kVTCompressionPropertyKey_VariableBitRate") {
            assert!(!cf::ns(vbr).is_empty());
        }
    }
}
