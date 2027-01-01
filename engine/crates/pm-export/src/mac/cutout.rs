//! Cutting the subject out of a video: the same picture with everything but
//! the person (or the main thing in the shot) transparent.
//!
//! The mask comes from the system (Vision), frame by frame. Colour samples are
//! the source's own, so the cutout sits exactly over the clip it came from.
//! Times are the clip's that plays the source ([`played`]): outside the range
//! asked for, one empty frame is held, so a layer that plays the source plays
//! the cutout with nothing but its media changed. A still is cut out into a PNG ([`cut_out_still`]).

#![allow(deprecated)]

mod played;
mod still;
pub use still::cut_out_still;

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_av_foundation::*;
use objc2_core_foundation::{CFRetained, CGAffineTransform};
use objc2_core_media::{CMFormatDescription, CMSampleBuffer, CMTime, CMTimeRange, kCMTimePositiveInfinity};
use objc2_core_video::*;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSIndexSet, NSString, NSURL};
use objc2_video_toolbox::*;
use pm_media::interpret::Interpretation;

use super::cf::{self, Dict};
use super::pixbuf::{self, PixelBuffer, Pool};
use played::Played;
use crate::Error;
use crate::settings::InputFormat;

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

/// What to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// People if there are any, else whatever stands out.
    Auto,
    Person,
    Object,
}

#[derive(Debug, Clone)]
pub struct Cutout {
    /// A QuickTime movie with alpha.
    pub path: PathBuf,
    /// Frames cut out.
    pub frames: u64,
    /// What was kept: [`Subject::Person`] or [`Subject::Object`].
    pub subject: Subject,
    /// The share of the picture the subject fills, on average.
    pub coverage: f64,
    pub reading: Reading,
}

/// Where the source's Interpret Footage choices don't fit its cutout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reading {
    /// The `interpret` members the cutout must not take over.
    pub dropped: &'static [&'static str],
    /// The `fieldOrder` the source's file states, which the cutout's doesn't.
    pub field_order: Option<&'static str>,
}

/// A mask value at or above this counts as the subject.
const INSIDE: u8 = 128;
/// Less than this share of the picture is no subject.
const NOTHING: f64 = 0.002;
/// How sure Vision has to be that someone is a person.
const SURE: f32 = 0.5;
/// Above this many frames a second, every other frame takes a mask between
/// its neighbours': so little moves in that time that finding the subject in
/// each only takes twice as long.
const FAST: f64 = 45.0;

fn fail(what: &str, detail: impl std::fmt::Display) -> Error {
    Error::Encode(format!("{what}: {detail}"))
}

/// Nothing in the `shot` or `picture` is a subject.
fn nothing_found(what: &str) -> Error {
    Error::InvalidSpec(format!("nothing in the {what} stands out enough to cut out"))
}

/// Why a cutout failed, as a sentence for the person who asked for it.
pub fn reason(error: &Error) -> String {
    let what = match error {
        Error::InvalidSpec(what) | Error::Encode(what) => what.clone(),
        other => other.to_string(),
    };
    let mut letters = what.trim_end_matches([':', ' ', '.']).chars();
    letters.next().map_or(String::new(), |first| format!("{}{}.", first.to_uppercase(), letters.as_str()))
}

fn av<T>(constant: Option<&'static T>) -> &'static T
where
    T: ?Sized,
{
    constant.expect("AVFoundation constant")
}

/// An 8-bit mask, rows tightly packed, the way the frame's samples lie.
struct Mask {
    data: Vec<u8>,
    w: usize,
    h: usize,
}

impl Mask {
    fn coverage(&self) -> f64 {
        self.data.iter().filter(|&&v| v >= INSIDE).count() as f64 / self.data.len().max(1) as f64
    }

    /// Halfway between this one and `next`, unless they are of different
    /// shots or something moves too fast to say.
    fn between(&self, next: &Self) -> Option<Self> {
        if (self.w, self.h) != (next.w, next.h) {
            return None;
        }
        let pairs = || self.data.iter().zip(&next.data);
        let apart = pairs().filter(|&(&a, &b)| a.abs_diff(b) > 100).count();
        if apart * 200 > self.data.len() {
            return None;
        }
        Some(Self { data: pairs().map(|(&a, &b)| a.midpoint(b)).collect(), ..*self })
    }

    /// The mask at `w` × `h`, bilinear.
    fn scaled(&self, w: usize, h: usize) -> Vec<u8> {
        if (self.w, self.h) == (w, h) {
            return self.data.clone();
        }
        let taps = |out: usize, len: usize| -> Vec<(usize, usize, u32)> {
            (0..out)
                .map(|i| {
                    let at = ((i as f64 + 0.5) * len as f64 / out as f64 - 0.5)
                        .clamp(0.0, (len - 1) as f64);
                    let low = at as usize;
                    (low, (low + 1).min(len - 1), ((at - low as f64) * 256.0) as u32)
                })
                .collect()
        };
        let (across, down) = (taps(w, self.w), taps(h, self.h));
        let mut out = vec![0u8; w * h];
        for (row, &(y0, y1, fy)) in out.chunks_exact_mut(w).zip(&down) {
            let (a, b) = (&self.data[y0 * self.w..][..self.w], &self.data[y1 * self.w..][..self.w]);
            for (d, &(x0, x1, fx)) in row.iter_mut().zip(&across) {
                let mix = |r: &[u8]| u32::from(r[x0]) * (256 - fx) + u32::from(r[x1]) * fx;
                *d = ((mix(a) * (256 - fy) + mix(b) * fy + (1 << 15)) >> 16) as u8;
            }
        }
        out
    }

    /// An upright mask turned to lie like a buffer that is shown with `orientation`.
    fn as_stored(self, orientation: u32) -> Self {
        let (uw, uh) = (self.w, self.h);
        let (w, h) = if matches!(orientation, 6 | 8) { (uh, uw) } else { (uw, uh) };
        if orientation == 1 {
            return self;
        }
        let mut data = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let (ux, uy) = match orientation {
                    6 => (uw - 1 - y, x),
                    8 => (y, uh - 1 - x),
                    _ => (uw - 1 - x, uh - 1 - y),
                };
                data.push(self.data[uy * uw + ux]);
            }
        }
        Self { data, w, h }
    }
}

/// The EXIF orientation of a track that is shown through `t`.
fn orientation(t: CGAffineTransform) -> u32 {
    match (t.a.round() as i32, t.b.round() as i32, t.c.round() as i32, t.d.round() as i32) {
        (0, 1, -1, 0) => 6,
        (0, -1, 1, 0) => 8,
        (-1, 0, 0, -1) => 3,
        _ => 1,
    }
}

fn vision(name: &std::ffi::CStr) -> Result<Retained<AnyObject>, Error> {
    let class = AnyClass::get(name).ok_or_else(|| fail("Vision", "not on this Mac"))?;
    let made: Option<Retained<AnyObject>> = unsafe { objc2::msg_send![class, new] };
    made.ok_or_else(|| fail("Vision", "no request"))
}

/// Finds the subject in each frame, one after the other.
struct Finder {
    subject: Subject,
    orientation: u32,
    request: Retained<AnyObject>,
    /// Keeps what it saw in the last frame, which steadies people's edges.
    sequence: Retained<AnyObject>,
}

/// Whether a person is in `frame`. The mask of people can't say: asked about
/// a parrot, it keeps half of it.
fn shows_people(frame: &PixelBuffer, orientation: u32) -> Result<bool, Error> {
    let buffer: &CVPixelBuffer = &frame.0;
    let bodies = vision(c"VNDetectHumanRectanglesRequest")?;
    let faces = vision(c"VNDetectFaceRectanglesRequest")?;
    let requests = NSArray::from_retained_slice(&[bodies.clone(), faces.clone()]);
    let handler = vision(c"VNSequenceRequestHandler")?;
    let mut error: *mut NSError = std::ptr::null_mut();
    let ok: Bool = unsafe {
        objc2::msg_send![&*handler, performRequests: &*requests,
            onCVPixelBuffer: buffer, orientation: orientation, error: &mut error]
    };
    if !ok.as_bool() {
        let detail = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
        return Err(fail("finding the subject", detail.unwrap_or_default()));
    }
    Ok([bodies, faces].iter().any(|request| {
        let found: Option<Retained<NSArray<AnyObject>>> = unsafe { objc2::msg_send![&**request, results] };
        found.is_some_and(|found| {
            found.iter().any(|one| {
                let sure: f32 = unsafe { objc2::msg_send![&*one, confidence] };
                sure >= SURE
            })
        })
    }))
}

impl Finder {
    fn new(subject: Subject, orientation: u32) -> Result<Self, Error> {
        let request = if subject == Subject::Object {
            vision(c"VNGenerateForegroundInstanceMaskRequest")?
        } else {
            let r = vision(c"VNGeneratePersonSegmentationRequest")?;
            unsafe {
                // Accurate.
                let _: () = objc2::msg_send![&*r, setQualityLevel: 0usize];
                let _: () = objc2::msg_send![&*r, setOutputPixelFormat: kCVPixelFormatType_OneComponent8];
            }
            r
        };
        Ok(Self { subject, orientation, request, sequence: vision(c"VNSequenceRequestHandler")? })
    }

    fn mask(&self, frame: &PixelBuffer) -> Result<Mask, Error> {
        let buffer: &CVPixelBuffer = &frame.0;
        let requests = NSArray::from_retained_slice(&[self.request.clone()]);
        let mut error: *mut NSError = std::ptr::null_mut();
        let failed = |error: *mut NSError| {
            let detail = unsafe { error.as_ref() }
                .map(|e| e.localizedDescription().to_string())
                .unwrap_or_default();
            fail("finding the subject", detail)
        };
        let person = self.subject != Subject::Object;
        let mut stills = None;
        let ok: Bool = unsafe {
            if person {
                objc2::msg_send![&*self.sequence, performRequests: &*requests,
                    onCVPixelBuffer: buffer, orientation: self.orientation, error: &mut error]
            } else {
                let class = AnyClass::get(c"VNImageRequestHandler").ok_or_else(|| fail("Vision", "not on this Mac"))?;
                let alloc: Allocated<AnyObject> = objc2::msg_send![class, alloc];
                let options = NSDictionary::<AnyObject, AnyObject>::new();
                let handler: Option<Retained<AnyObject>> = objc2::msg_send![alloc,
                    initWithCVPixelBuffer: buffer, orientation: self.orientation, options: &*options];
                let handler = stills.insert(handler.ok_or_else(|| fail("Vision", "no handler"))?);
                objc2::msg_send![&**handler, performRequests: &*requests, error: &mut error]
            }
        };
        if !ok.as_bool() {
            return Err(failed(error));
        }
        let results: Option<Retained<NSArray<AnyObject>>> = unsafe { objc2::msg_send![&*self.request, results] };
        let Some(found) = results.and_then(|r| r.firstObject()) else {
            return Ok(Mask { data: vec![0], w: 1, h: 1 });
        };
        let picture: *mut CVPixelBuffer = unsafe {
            match &stills {
                None => objc2::msg_send![&*found, pixelBuffer],
                Some(handler) => {
                    let all: Retained<NSIndexSet> = objc2::msg_send![&*found, allInstances];
                    objc2::msg_send![&*found, generateScaledMaskForImageForInstances: &*all,
                        fromRequestHandler: &**handler, error: &mut error]
                }
            }
        };
        let picture = std::ptr::NonNull::new(picture).ok_or_else(|| failed(error))?;
        let mask = if person {
            unsafe { PixelBuffer::retain(picture) }
        } else {
            // The header hands this one over retained.
            PixelBuffer(unsafe { CFRetained::from_raw(picture) })
        };
        Ok(read_mask(&mask)?.as_stored(self.orientation))
    }
}

fn read_mask(mask: &PixelBuffer) -> Result<Mask, Error> {
    let (w, h, format) = (mask.width(), mask.height(), mask.format());
    let data = mask.with_lock(true, |pb| {
        let (base, stride, _) = PixelBuffer::geometry(pb, false, 0);
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            // SAFETY: the buffer is locked and has `h` rows of `stride` bytes.
            unsafe {
                let row = base.add(y * stride);
                match format {
                    kCVPixelFormatType_OneComponent8 => {
                        out.extend_from_slice(std::slice::from_raw_parts(row, w));
                    }
                    kCVPixelFormatType_OneComponent32Float => out.extend(
                        std::slice::from_raw_parts(row.cast::<f32>(), w)
                            .iter()
                            .map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8),
                    ),
                    other => return Err(fail("the mask", cf::fourcc_str(other))),
                }
            }
        }
        Ok(out)
    })?;
    Ok(Mask { data, w, h })
}

/// `frame` with `mask` for its alpha, in a buffer from `pool`; no mask makes
/// an empty frame. What is transparent in `frame` already stays so.
fn masked(
    frame: &PixelBuffer,
    mask: Option<&Mask>,
    deep: bool,
    played: &Played,
    pool: &Pool,
) -> Result<PixelBuffer, Error> {
    let out = pool.buffer()?;
    let (w, h) = (frame.width(), frame.height());
    let alpha = mask.map(|m| m.scaled(w, h));
    frame.with_lock(true, |src| {
        out.with_lock(false, |dst| {
            // SAFETY: both buffers are locked, of the same size, and each row
            // stays inside its plane.
            unsafe {
                if deep {
                    // y416: alpha, Y, Cb, Cr, sixteen bits each.
                    let (s, from, _) = PixelBuffer::geometry(src, false, 0);
                    let (d, to, _) = PixelBuffer::geometry(dst, false, 0);
                    for y in 0..h {
                        let row = std::slice::from_raw_parts_mut(d.add(y * to).cast::<u16>(), w * 4);
                        row.copy_from_slice(std::slice::from_raw_parts(s.add(y * from).cast::<u16>(), w * 4));
                        for (x, px) in row.chunks_exact_mut(4).enumerate() {
                            let own = if played.alpha { u32::from(px[0]) } else { 65535 };
                            px[0] = alpha.as_ref().map_or(0, |a| (own * u32::from(a[y * w + x]) / 255) as u16);
                        }
                    }
                    return Ok(());
                }
                for plane in 0..2 {
                    let (s, from, rows) = PixelBuffer::geometry(src, true, plane);
                    let (d, to, _) = PixelBuffer::geometry(dst, true, plane);
                    let bytes = if plane == 0 { w } else { w.div_ceil(2) * 2 };
                    for y in 0..rows {
                        std::ptr::copy_nonoverlapping(s.add(y * from), d.add(y * to), bytes);
                    }
                }
                let (d, to, _) = PixelBuffer::geometry(dst, true, 2);
                for y in 0..h {
                    let row = std::slice::from_raw_parts_mut(d.add(y * to), w);
                    match &alpha {
                        Some(a) if played.alpha => {
                            let (s, from, _) = PixelBuffer::geometry(src, true, 2);
                            let own = std::slice::from_raw_parts(s.add(y * from), w);
                            for ((to, &a), &own) in row.iter_mut().zip(&a[y * w..]).zip(own) {
                                *to = (u32::from(a) * u32::from(own) / 255) as u8;
                            }
                        }
                        Some(a) => row.copy_from_slice(&a[y * w..][..w]),
                        None => row.fill(0),
                    }
                }
                Ok(())
            }
        })
    })?;
    CVBufferPropagateAttachments(&frame.0, &out.0);
    played.tag(&out);
    out.straight_alpha();
    Ok(out)
}

/// More than eight bits a sample, which HEVC with alpha doesn't hold.
fn is_deep(track: &AVAssetTrack) -> bool {
    let formats = unsafe { track.formatDescriptions() };
    let Some(first) = formats.firstObject() else {
        return false;
    };
    let format: &CMFormatDescription = unsafe { &*(Retained::as_ptr(&first) as *const CMFormatDescription) };
    // ProRes is ten bits or more and doesn't say so.
    if &unsafe { format.media_sub_type() }.to_be_bytes()[..2] == b"ap" {
        return true;
    }
    let Some(extensions) = (unsafe { format.extensions() }) else {
        return false;
    };
    let extensions: &NSDictionary<NSString, AnyObject> =
        unsafe { &*(&*extensions as *const objc2_core_foundation::CFDictionary).cast() };
    extensions
        .objectForKey(&NSString::from_str("BitsPerComponent"))
        .and_then(|v| v.downcast::<objc2_foundation::NSNumber>().ok())
        .is_some_and(|n| n.as_i64() > 8)
}

struct Reader {
    reader: Retained<AVAssetReader>,
    output: Retained<AVAssetReaderTrackOutput>,
}

impl Reader {
    fn new(asset: &AVURLAsset, track: &AVAssetTrack, format: u32, range: CMTimeRange) -> Result<Self, Error> {
        let reader = unsafe { AVAssetReader::assetReaderWithAsset_error(asset) }
            .map_err(|e| fail("reading the video", e.localizedDescription()))?;
        let settings = pixbuf::output_attributes(format);
        let output = cf::objc_try("AVAssetReaderTrackOutput", || unsafe {
            let output =
                AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(track, Some(&settings));
            output.setAlwaysCopiesSampleData(false);
            reader.addOutput(&output);
            reader.setTimeRange(range);
            output
        })?;
        if !unsafe { reader.startReading() } {
            return Err(Self::error(&reader));
        }
        Ok(Self { reader, output })
    }

    fn error(reader: &AVAssetReader) -> Error {
        let detail = unsafe { reader.error() }.map(|e| e.localizedDescription().to_string());
        fail("reading the video", detail.unwrap_or_default())
    }

    /// The next picture and its time.
    fn next(&self) -> Result<Option<(PixelBuffer, CMTime)>, Error> {
        while let Some(sample) = unsafe { self.output.copyNextSampleBuffer() } {
            let sample: &CMSampleBuffer = &sample;
            if let Some(image) = unsafe { sample.image_buffer() } {
                let picture = unsafe { PixelBuffer::retain(std::ptr::NonNull::from(&*image)) };
                return Ok(Some((picture, unsafe { sample.presentation_time_stamp() })));
            }
        }
        if unsafe { self.reader.status() } == AVAssetReaderStatus::Failed {
            return Err(Self::error(&self.reader));
        }
        Ok(None)
    }
}

struct Writer {
    writer: Retained<AVAssetWriter>,
    input: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
}

impl Writer {
    /// `ticks` a second are the source's own, so its times are kept exactly.
    fn new(
        path: &Path,
        (w, h): (u32, u32),
        deep: bool,
        transform: CGAffineTransform,
        ticks: i32,
        played: &Played,
    ) -> Result<Self, Error> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let writer = unsafe { AVAssetWriter::assetWriterWithURL_fileType_error(&url, av(AVFileTypeQuickTimeMovie)) }
            .map_err(|e| fail("writing the cutout", e.localizedDescription()))?;
        let mut settings = Dict::new()
            .u32(av(unsafe { AVVideoWidthKey }), w)
            .u32(av(unsafe { AVVideoHeightKey }), h);
        let codec: &NSString =
            av(unsafe { if deep { AVVideoCodecTypeAppleProRes4444 } else { AVVideoCodecTypeHEVCWithAlpha } });
        settings = settings.obj(av(unsafe { AVVideoCodecKey }), codec);
        // ProRes has one quality, and it is enough.
        if !deep {
            let compression = unsafe {
                Dict::new()
                    .f64(av(AVVideoQualityKey), 0.8)
                    .cfkey(kVTCompressionPropertyKey_TargetQualityForAlpha, &cf::any_num_f64(0.9))
                    .cfkey(
                        kVTCompressionPropertyKey_AlphaChannelMode,
                        &cf::any_str(kVTAlphaChannelMode_StraightAlpha),
                    )
                    // Easy to step through and scrub.
                    .u32(av(AVVideoMaxKeyFrameIntervalKey), 30)
                    .bool(av(AVVideoAllowFrameReorderingKey), false)
                    .build()
            };
            settings = settings.obj(av(unsafe { AVVideoCompressionPropertiesKey }), &compression);
        }
        let settings = played.shape(settings).build();
        cf::objc_try("AVAssetWriterInput", || unsafe {
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                av(AVMediaTypeVideo),
                Some(&settings),
            );
            input.setExpectsMediaDataInRealTime(false);
            input.setTransform(transform);
            input.setMediaTimeScale(ticks);
            let adaptor =
                AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                    &input, None,
                );
            writer.addInput(&input);
            let started = writer.startWriting();
            if started {
                writer.startSessionAtSourceTime(CMTime::new(0, 600));
            }
            (input, adaptor, started)
        })
        .and_then(|(input, adaptor, started)| {
            let this = Self { writer, input, adaptor };
            if started { Ok(this) } else { Err(this.error()) }
        })
    }

    fn error(&self) -> Error {
        let detail = unsafe { self.writer.error() }.map(|e| {
            // The reason names the code underneath.
            let why = e.localizedFailureReason().map(|why| format!(". {why}")).unwrap_or_default();
            format!("{}{why}", e.localizedDescription())
        });
        fail("writing the cutout", detail.unwrap_or_default())
    }

    fn append(&self, frame: &PixelBuffer, at: CMTime, stop: &dyn Fn() -> bool) -> Result<(), Error> {
        while !unsafe { self.input.isReadyForMoreMediaData() } {
            if stop() {
                return Err(Error::Cancelled);
            }
            if unsafe { self.writer.status() } != AVAssetWriterStatus::Writing {
                return Err(self.error());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let taken = cf::objc_try("append", || unsafe {
            self.adaptor.appendPixelBuffer_withPresentationTime(&frame.0, at)
        })?;
        if taken { Ok(()) } else { Err(self.error()) }
    }

    fn finish(self, end: CMTime) -> Result<(), Error> {
        let (tx, rx) = mpsc::channel::<()>();
        let done = RcBlock::new(move || {
            let _ = tx.send(());
        });
        cf::objc_try("finishWriting", || unsafe {
            self.input.markAsFinished();
            self.writer.endSessionAtSourceTime(end);
            self.writer.finishWritingWithCompletionHandler(&done);
        })?;
        rx.recv_timeout(Duration::from_secs(600))
            .map_err(|_| fail("writing the cutout", "timed out"))?;
        if unsafe { self.writer.status() } == AVAssetWriterStatus::Completed {
            Ok(())
        } else {
            Err(self.error())
        }
    }
}

/// Cuts the subject out of `source` from `range.0` to `range.1` seconds of the
/// clip that plays it as `interp` says, and writes it to `out`, a `.mov` that
/// must not exist yet. `progress` hears how far it is, 0 to 1. A failed or
/// cancelled cutout leaves no file.
pub fn cut_out(
    source: &Path,
    out: &Path,
    range: (f64, f64),
    subject: Subject,
    interp: &Interpretation,
    progress: &dyn Fn(f64),
    stop: &dyn Fn() -> bool,
) -> Result<Cutout, Error> {
    let done = write(source, out, range, subject, interp, progress, stop);
    if done.is_err() {
        let _ = std::fs::remove_file(out);
    }
    done
}

/// Which of the `tail` times get an empty frame: those after the last picture,
/// `drawn`, and before the video's end, each after the one before. A second
/// sample at a picture's time, or an earlier one, fails the whole movie.
fn empties<T>(tail: [(T, f64); 2], drawn: f64, length: f64) -> impl Iterator<Item = T> {
    let mut after = drawn;
    tail.into_iter().filter_map(move |(at, seconds)| {
        let fits = seconds > after + 1e-3 && seconds < length - 1e-3;
        if fits {
            after = seconds;
        }
        fits.then_some(at)
    })
}

/// The seconds of `range` to cut out of a video of `length`. Its last picture,
/// one of `every` seconds that stops at `pictures`, shows from then on, so a
/// clip of what comes after is a clip of that one. None when nothing shows.
fn within(range: (f64, f64), pictures: f64, length: f64, every: f64) -> Option<(f64, f64)> {
    let last = (pictures - every / 2.0).max(0.0);
    let (from, to) = (range.0.clamp(0.0, last), range.1.min(length));
    (range.0 < range.1 && from < to).then_some((from, to))
}

/// When to look for people between `from` and `to`, the middle first: one may
/// come or go. A moment takes one look.
fn looks(from: f64, to: f64) -> impl Iterator<Item = f64> {
    let times = if to - from < 1.0 { 1 } else { 5 };
    [0.5, 0.3, 0.7, 0.1, 0.9].into_iter().take(times).map(move |at| from + (to - from) * at)
}

/// Where a cutout up to `to` goes empty: when its last picture stops (`end`),
/// or at `to` when that one is held longer. Another at the video's end, as a
/// movie ends a frame (`gap`) after its last sample.
fn tail(end: CMTime, to: CMTime, whole: CMTime, gap: CMTime) -> [CMTime; 2] {
    unsafe { [end.maximum(to), whole.subtract(gap)] }
}

/// A multiple of the source's `ticks` a second fine enough for a clip whose 0
/// is a time of its sound.
fn fine(ticks: i32) -> i32 {
    let ticks = ticks.max(1);
    ticks.saturating_mul((48_000 / ticks).max(1))
}

fn write(
    source: &Path,
    out: &Path,
    range: (f64, f64),
    subject: Subject,
    interp: &Interpretation,
    progress: &dyn Fn(f64),
    stop: &dyn Fn() -> bool,
) -> Result<Cutout, Error> {
    let (asset, first) = super::reader::video_track(source)
        .map_err(|_| Error::InvalidSpec("this video’s format can’t be read by macOS".into()))?;
    let played = Played::of(source, interp)?;
    // Of several pictures, the one that plays.
    let track = unsafe { asset.tracksWithMediaType(av(AVMediaTypeVideo)) }
        .iter()
        .find(|track| Some(unsafe { track.trackID() }) == played.track)
        .unwrap_or(first);
    let whole = played.end;
    let length = played.rate.map_or(unsafe { whole.seconds() }, |rate| played.frames as f64 / rate);
    let (pictures, every) = match played.rate {
        Some(rate) => (length, 1.0 / rate),
        None => (played.pictures, 1.0 / f64::from(unsafe { track.nominalFrameRate() }).max(1.0)),
    };
    let (from, to) = within(range, pictures, length, every)
        .ok_or_else(|| Error::InvalidSpec("nothing of the video is in that range".into()))?;
    let time = |s: f64| unsafe { CMTime::with_seconds(s, 90_000) };
    // The file's times from a clip's, to its end when the last picture is in.
    let span = |from: f64, to: f64| unsafe {
        let duration = if to >= played.pictures - 1e-3 { kCMTimePositiveInfinity } else { time(to - from) };
        let start = played.origin.add(time(from));
        CMTimeRange { start: start.maximum(played.first), duration }
    };
    let transform = unsafe { track.preferredTransform() };
    let turned = orientation(transform);
    let deep = is_deep(&track);
    let (read_as, write_as) = if deep {
        (InputFormat::Y416.code(), InputFormat::Y416.code())
    } else if played.alpha {
        (kCVPixelFormatType_420YpCbCr8VideoRange_8A_TriPlanar, kCVPixelFormatType_420YpCbCr8VideoRange_8A_TriPlanar)
    } else {
        (kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVPixelFormatType_420YpCbCr8VideoRange_8A_TriPlanar)
    };

    let subject = match subject {
        Subject::Auto => {
            // At another rate than the file's, as far into the file.
            let stretch = played.rate.map_or(1.0, |_| played.pictures / length);
            // The sound may go on after the last picture.
            let seen = if played.rate.is_some() { to } else { to.min(played.pictures).max(from) };
            let mut found = Subject::Object;
            for at in looks(from, seen) {
                if stop() {
                    return Err(Error::Cancelled);
                }
                let person = autoreleasepool(|_| -> Result<bool, Error> {
                    let frame = Reader::new(&asset, &track, read_as, span(at * stretch, to * stretch))?.next()?;
                    // A face on a poster is no one to cut out.
                    Ok(match frame {
                        Some((frame, ..)) => {
                            shows_people(&frame, turned)?
                                && Finder::new(Subject::Person, turned)?.mask(&frame)?.coverage() >= NOTHING
                        }
                        None => false,
                    })
                })?;
                if person {
                    found = Subject::Person;
                    break;
                }
            }
            found
        }
        known => known,
    };
    let finder = Finder::new(subject, turned)?;
    let all = unsafe { CMTimeRange { start: played.first, duration: kCMTimePositiveInfinity } };
    let reader = Reader::new(&asset, &track, read_as, if played.rate.is_some() { all } else { span(from, to) })?;

    let mut target: Option<(Pool, Writer)> = None;
    let (mut read, mut frames, mut found, mut covered, mut most) = (0u64, 0u64, 0u64, 0.0, 0.0f64);
    let mut origin = played.origin;
    // When the last picture stops, by how far apart the last two are: decoded
    // samples don't say how long they last.
    let (mut gap, mut end) = (whole, whole);
    let mut before = None;
    let mut last = None;
    let rate = f64::from(unsafe { track.nominalFrameRate() }).max(1.0);
    // The mask of the last frame that has its own, and the frame after it,
    // waiting for the next one's.
    let mut seen: Option<Mask> = None;
    let mut waiting: Option<(PixelBuffer, CMTime)> = None;
    let masked = |frame: &PixelBuffer, mask: Option<&Mask>, pool: &Pool| masked(frame, mask, deep, &played, pool);
    loop {
        if stop() {
            return Err(Error::Cancelled);
        }
        let more = autoreleasepool(|_| -> Result<bool, Error> {
            let Some((frame, at)) = reader.next()? else {
                if let (Some((frame, at)), Some((pool, writer)), Some(mask)) = (waiting.take(), &target, &seen) {
                    writer.append(&masked(&frame, Some(mask), pool)?, at, stop)?;
                }
                return Ok(false);
            };
            let number = read as f64;
            read += 1;
            if played.rate.is_some() && number == 0.0 {
                origin = at;
            }
            let mut at = unsafe { at.subtract(origin) };
            // One the clip never shows.
            if unsafe { at.seconds() } < -1e-4 {
                return Ok(true);
            }
            if target.is_none() {
                let size = (frame.width() as u32, frame.height() as u32);
                let pool = Pool::of(write_as, size.0, size.1)?;
                let writer = Writer::new(out, size, deep, transform, fine(unsafe { track.naturalTimeScale() }), &played)?;
                if unsafe { at.seconds() } > 1e-4 {
                    if played.holds_first && from <= 0.0 {
                        at = time(0.0);
                    } else {
                        writer.append(&masked(&frame, None, &pool)?, time(0.0), stop)?;
                    }
                }
                target = Some((pool, writer));
            }
            let (pool, writer) = target.as_ref().expect("made above");
            // Frames told apart by their number are all there, empty or not.
            let inside = played.rate.is_none_or(|rate| (number + 1.0) / rate > from && number / rate <= to);
            if !inside {
                if let (Some((frame, at)), Some(mask)) = (waiting.take(), seen.take()) {
                    writer.append(&masked(&frame, Some(&mask), pool)?, at, stop)?;
                }
                seen = None;
                writer.append(&masked(&frame, None, pool)?, at, stop)?;
            } else if rate > FAST && waiting.is_none() && seen.is_some() {
                waiting = Some((frame.clone(), at));
                frames += 1;
            } else {
                let mask = finder.mask(&frame)?;
                if let (Some((frame, at)), Some(seen)) = (waiting.take(), &seen) {
                    let mask = match seen.between(&mask) {
                        Some(mask) => mask,
                        None => finder.mask(&frame)?,
                    };
                    writer.append(&masked(&frame, Some(&mask), pool)?, at, stop)?;
                }
                writer.append(&masked(&frame, Some(&mask), pool)?, at, stop)?;
                let coverage = mask.coverage();
                covered += coverage;
                most = most.max(coverage);
                found += 1;
                frames += 1;
                seen = Some(mask);
            }
            gap = before.map_or(time(1.0 / rate), |b| unsafe { at.subtract(b) });
            end = unsafe { at.add(gap) };
            before = Some(at);
            last = Some(frame);
            let done = match played.rate {
                Some(_) => read as f64 / played.frames.max(1) as f64,
                None => (unsafe { end.seconds() } - from) / (to - from),
            };
            progress(done.clamp(0.0, 1.0));
            Ok(true)
        })?;
        if !more {
            break;
        }
    }
    let (Some((pool, writer)), Some(last)) = (target, last) else {
        return Err(Error::InvalidSpec("the video has no pictures in that range".into()));
    };
    let coverage = covered / found.max(1) as f64;
    // One that is only there for a moment is a subject too.
    if most < NOTHING {
        return Err(nothing_found("shot"));
    }
    // The clip holds its last picture for as long as it lasts, and so does
    // the cutout when it has that picture.
    if played.rate.is_none() && to < played.pictures - 1e-3 {
        let tail = tail(end, time(to), whole, gap);
        let drawn = before.map_or(0.0, |at| unsafe { at.seconds() });
        for at in empties(tail.map(|at| (at, unsafe { at.seconds() })), drawn, unsafe { whole.seconds() }) {
            writer.append(&masked(&last, None, &pool)?, at, stop)?;
        }
    }
    if stop() {
        return Err(Error::Cancelled);
    }
    writer.finish(whole)?;
    Ok(Cutout { path: out.to_path_buf(), frames, subject, coverage, reading: played.reading })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_cutout_says_why_in_a_sentence() {
        assert_eq!(reason(&nothing_found("shot")), "Nothing in the shot stands out enough to cut out.");
        assert_eq!(reason(&fail("reading the video", "Disk full.")), "Reading the video: Disk full.");
    }

    #[test]
    fn the_empty_frames_after_a_cutout_never_land_on_its_last_picture() {
        let times = |tail: [f64; 2], drawn, length| empties(tail.map(|t| (t, t)), drawn, length).collect::<Vec<_>>();
        // Cut out in the middle of a 10 s video at 10 fps.
        assert_eq!(times([5.0, 9.9], 4.9, 10.0), [5.0, 9.9]);
        // Almost up to its last frame: nothing fits after.
        assert!(times([10.0, 9.9], 9.9, 10.0).is_empty());
    }

    #[test]
    fn a_clip_of_what_comes_after_the_last_picture_is_a_clip_of_that_picture() {
        // Two seconds of picture at 10 fps, and five of sound.
        let within = |from, to| within((from, to), 2.0, 5.0, 0.1);
        assert_eq!(within(0.5, 1.5), Some((0.5, 1.5)));
        assert_eq!(within(-0.1, 9.0), Some((0.0, 5.0)));
        assert_eq!(within(3.0, 4.0), Some((1.95, 4.0)));
        assert_eq!(within(7.0, 8.0), Some((1.95, 5.0)));
        assert!(within(1.0, 1.0).is_none() && within(-2.0, -1.0).is_none());
    }

    #[test]
    fn people_are_looked_for_all_through_a_shot() {
        assert_eq!(looks(0.0, 10.0).collect::<Vec<_>>(), [5.0, 3.0, 7.0, 1.0, 9.0]);
        assert_eq!(looks(2.0, 2.5).collect::<Vec<_>>(), [2.25]);
    }

    #[test]
    fn a_held_picture_stays_cut_out_for_as_long_as_it_was_asked_for() {
        let time = |s| unsafe { CMTime::with_seconds(s, 600) };
        let empty = |end, to| tail(time(end), time(to), time(10.0), time(0.1)).map(|t| unsafe { t.seconds() });
        // A screen recording holds its picture from 1 s on; the cut ends at 5 s.
        assert_eq!(empty(1.1, 5.0), [5.0, 9.9]);
        assert_eq!(empty(5.1, 5.05), [5.1, 9.9]);
    }

    /// Cut out a real video: `PM_CUTOUT_IN=clip.mov PM_CUTOUT_OUT=new.mov`,
    /// with `PM_CUTOUT_RANGE=2,4`, `PM_CUTOUT_SUBJECT=object` and an `interpret` in `PM_CUTOUT_AS`.
    #[test]
    #[ignore = "needs a video"]
    fn cuts_out_a_video() {
        let path = |name| std::path::PathBuf::from(std::env::var_os(name).expect(name));
        let text = |name| std::env::var(name).ok();
        let range = text("PM_CUTOUT_RANGE").map_or((0.0, f64::INFINITY), |r| {
            let (from, to) = r.split_once(',').unwrap();
            (from.parse().unwrap(), to.parse().unwrap())
        });
        let subject = match text("PM_CUTOUT_SUBJECT").as_deref() {
            Some("person") => Subject::Person,
            Some("object") => Subject::Object,
            _ => Subject::Auto,
        };
        let mut interp = text("PM_CUTOUT_AS")
            .map(|i| Interpretation::from_json(&serde_json::from_str(&i).unwrap()).0)
            .unwrap_or_default();
        interp.clip = pm_media::clip::ClipTiming::of_asset(text("PM_CUTOUT_LEGACY").is_none().then_some(2.0));
        let made = cut_out(
            &path("PM_CUTOUT_IN"), &path("PM_CUTOUT_OUT"), range, subject, &interp, &|_| {}, &|| false,
        );
        println!("{made:?}");
        made.unwrap();
    }

    #[test]
    fn a_mask_scales_and_turns_with_its_frame() {
        let (a, b) = (Mask { data: vec![0, 255], w: 2, h: 1 }, Mask { data: vec![100, 255], w: 2, h: 1 });
        assert_eq!(a.between(&b).unwrap().data, [50, 255]);
        assert!(a.between(&Mask { data: vec![255, 0], w: 2, h: 1 }).is_none());
        let m = Mask { data: vec![0, 255], w: 2, h: 1 };
        assert_eq!(m.scaled(4, 2), [0, 64, 191, 255, 0, 64, 191, 255]);
        // Shown a quarter turn clockwise, the picture's top right is stored top left.
        let upright = |o| Mask { data: vec![1, 2, 3, 4, 5, 6], w: 2, h: 3 }.as_stored(o);
        let right = upright(6);
        assert_eq!((right.w, right.h, right.data), (3, 2, vec![2, 4, 6, 1, 3, 5]));
        let left = upright(8);
        assert_eq!((left.w, left.h, left.data), (3, 2, vec![5, 3, 1, 6, 4, 2]));
        assert_eq!(upright(3).data, [6, 5, 4, 3, 2, 1]);
    }
}
