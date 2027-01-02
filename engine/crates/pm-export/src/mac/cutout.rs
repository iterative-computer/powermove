//! The Mac's part of a cutout ([`crate::cutout`]): the mask comes from the
//! system (Vision), frame by frame, and AVFoundation reads and writes the
//! pictures. Colour samples are the source's own, so the cutout sits exactly
//! over the clip it came from.

#![allow(deprecated)]

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_av_foundation::*;
use objc2_core_foundation::{CFRetained, CFString, CGAffineTransform};
use objc2_core_media::{CMFormatDescription, CMSampleBuffer, CMTime, CMTimeRange, kCMTimePositiveInfinity};
use objc2_core_video::*;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSIndexSet, NSString, NSURL};
use objc2_video_toolbox::*;
use pm_media::clip::Stamp;
use pm_media::interpret::Interpretation;
use pm_media::probe::probe;

use super::cf::{self, Dict};
use super::pixbuf::{self, PixelBuffer, Pool};
use crate::Error;
use crate::cutout::{Mask, NOTHING, Played, Subject, fail};
use crate::settings::InputFormat;

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

/// How sure Vision has to be that someone is a person.
const SURE: f32 = 0.5;

fn av<T>(constant: Option<&'static T>) -> &'static T
where
    T: ?Sized,
{
    constant.expect("AVFoundation constant")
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

/// A time in the file or of the clip, kept exactly.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Time(CMTime);

impl Time {
    /// The nearest 90,000th of a second. What CMTime makes of seconds is cut
    /// off instead, a tick too early for some; it still takes those without
    /// an end and those too far off to be counted in ticks.
    pub fn at(seconds: f64) -> Self {
        let ticks = (seconds * 90_000.0).round();
        Self(unsafe {
            if ticks.abs() < 1e18 { CMTime::new(ticks as i64, 90_000) } else { CMTime::with_seconds(seconds, 90_000) }
        })
    }

    pub fn of(at: Stamp) -> Self {
        match (at.pts.checked_mul(at.timebase[0]), i32::try_from(at.timebase[1])) {
            (Some(value), Ok(scale)) if scale > 0 => Self(unsafe { CMTime::new(value, scale) }),
            _ => Self::at(at.seconds()),
        }
    }

    pub fn seconds(self) -> f64 {
        unsafe { self.0.seconds() }
    }

    pub fn later(self, other: Self) -> Self {
        Self(unsafe { self.0.maximum(other.0) })
    }
}

impl std::ops::Add for Time {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self(unsafe { self.0.add(other.0) })
    }
}

impl std::ops::Sub for Time {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self(unsafe { self.0.subtract(other.0) })
    }
}

pub(crate) type Frame = PixelBuffer;

/// One frame's work, with what the system leaves behind of it let go.
pub(crate) fn pooled<R>(work: impl FnOnce() -> R) -> R {
    autoreleasepool(|_| work())
}

/// An opaque picture of `w` × `h`, each sample's R′G′B′ from `at`.
pub(crate) fn picture(w: usize, h: usize, at: impl Fn(usize) -> [u8; 3]) -> Result<Frame, Error> {
    let out = Pool::of(kCVPixelFormatType_32BGRA, w as u32, h as u32)?.buffer()?;
    out.with_lock(false, |pb| {
        let (base, stride, _) = PixelBuffer::geometry(pb, false, 0);
        for y in 0..h {
            // SAFETY: the buffer is locked and has `h` rows of `stride` bytes.
            let row = unsafe { std::slice::from_raw_parts_mut(base.add(y * stride), w * 4) };
            for (x, to) in row.chunks_exact_mut(4).enumerate() {
                let [r, g, b] = at(y * w + x);
                to.copy_from_slice(&[b, g, r, 255]);
            }
        }
        Ok(())
    })?;
    Ok(out)
}

/// What to look for in a still, until something is found: without a choice
/// what the system's own Copy Subject takes, people or not.
pub(crate) fn tried(subject: Subject) -> &'static [Subject] {
    match subject {
        Subject::Auto => &[Subject::Object, Subject::Person],
        Subject::Person => &[Subject::Person],
        Subject::Object => &[Subject::Object],
    }
}

fn vision(name: &std::ffi::CStr) -> Result<Retained<AnyObject>, Error> {
    let class = AnyClass::get(name).ok_or_else(|| fail("Vision", "not on this Mac"))?;
    let made: Option<Retained<AnyObject>> = unsafe { objc2::msg_send![class, new] };
    made.ok_or_else(|| fail("Vision", "no request"))
}

/// Finds the subject in each frame, one after the other.
pub(crate) struct Finder {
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
    pub fn new(subject: Subject, orientation: u32) -> Result<Self, Error> {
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

    /// Finding the subject takes no time worth telling.
    pub fn slow(&self) -> Option<Duration> {
        None
    }

    pub fn mask(&self, frame: &Frame, _step: &dyn Fn(f64) -> bool) -> Result<Mask, Error> {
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
    tag(played, &out);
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

pub(crate) struct Reader {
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
    pub fn next(&mut self) -> Result<Option<(Frame, Time)>, Error> {
        while let Some(sample) = unsafe { self.output.copyNextSampleBuffer() } {
            let sample: &CMSampleBuffer = &sample;
            if let Some(image) = unsafe { sample.image_buffer() } {
                let picture = unsafe { PixelBuffer::retain(std::ptr::NonNull::from(&*image)) };
                return Ok(Some((picture, Time(unsafe { sample.presentation_time_stamp() }))));
            }
        }
        if unsafe { self.reader.status() } == AVAssetReaderStatus::Failed {
            return Err(Self::error(&self.reader));
        }
        Ok(None)
    }
}

pub(crate) struct Writer<'a> {
    source: &'a Source,
    pool: Pool,
    writer: Retained<AVAssetWriter>,
    input: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
}

impl<'a> Writer<'a> {
    fn new(path: &Path, source: &'a Source, (w, h): (u32, u32)) -> Result<Self, Error> {
        let Source { deep, played, .. } = source;
        let pool = Pool::of(source.write_as, w, h)?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let writer = unsafe { AVAssetWriter::assetWriterWithURL_fileType_error(&url, av(AVFileTypeQuickTimeMovie)) }
            .map_err(|e| fail("writing the cutout", e.localizedDescription()))?;
        let mut settings = Dict::new()
            .u32(av(unsafe { AVVideoWidthKey }), w)
            .u32(av(unsafe { AVVideoHeightKey }), h);
        let codec: &NSString =
            av(unsafe { if *deep { AVVideoCodecTypeAppleProRes4444 } else { AVVideoCodecTypeHEVCWithAlpha } });
        settings = settings.obj(av(unsafe { AVVideoCodecKey }), codec);
        // ProRes has one quality, and it is enough.
        if !*deep {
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
        let settings = shape(played, settings).build();
        // The source's own ticks, so its times are kept exactly.
        let ticks = fine(unsafe { source.track.naturalTimeScale() });
        cf::objc_try("AVAssetWriterInput", || unsafe {
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                av(AVMediaTypeVideo),
                Some(&settings),
            );
            input.setExpectsMediaDataInRealTime(false);
            input.setTransform(source.track.preferredTransform());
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
            let this = Self { source, pool, writer, input, adaptor };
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

    /// Writes `frame` with `mask` for its alpha; without one it is empty.
    pub fn append(&mut self, frame: &Frame, mask: Option<&Mask>, at: Time, stop: &dyn Fn() -> bool) -> Result<(), Error> {
        let frame = masked(frame, mask, self.source.deep, &self.source.played, &self.pool)?;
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
            self.adaptor.appendPixelBuffer_withPresentationTime(&frame.0, at.0)
        })?;
        if taken { Ok(()) } else { Err(self.error()) }
    }

    pub fn finish(self, end: Time, _: &dyn Fn() -> bool) -> Result<(), Error> {
        let (tx, rx) = mpsc::channel::<()>();
        let done = RcBlock::new(move || {
            let _ = tx.send(());
        });
        cf::objc_try("finishWriting", || unsafe {
            self.input.markAsFinished();
            self.writer.endSessionAtSourceTime(end.0);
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

/// When to look for people between `from` and `to`, the middle first: one may
/// come or go. A moment takes one look.
fn looks(from: f64, to: f64) -> impl Iterator<Item = f64> {
    let times = if to - from < 1.0 { 1 } else { 5 };
    [0.5, 0.3, 0.7, 0.1, 0.9].into_iter().take(times).map(move |at| from + (to - from) * at)
}

/// A multiple of the source's `ticks` a second fine enough for a clip whose 0
/// is a time of its sound.
fn fine(ticks: i32) -> i32 {
    let ticks = ticks.max(1);
    ticks.saturating_mul((48_000 / ticks).max(1))
}

/// The video a cutout is made of.
pub(crate) struct Source {
    asset: Retained<AVURLAsset>,
    track: Retained<AVAssetTrack>,
    pub played: Played,
    /// Pictures a second, as the track says.
    pub rate: f64,
    /// How its pictures are turned to be upright, as EXIF counts it.
    pub turned: u32,
    deep: bool,
    read_as: u32,
    write_as: u32,
}

impl Source {
    pub fn open(path: &Path, interp: &Interpretation) -> Result<Self, Error> {
        let (asset, first) = super::reader::video_track(path)
            .map_err(|_| Error::InvalidSpec("this video’s format can’t be read by macOS".into()))?;
        let probed = probe(path).map_err(|e| fail("reading the video", e))?.probe;
        let played = Played::of(&probed, interp)?;
        // Of several pictures, the one that plays, in a file that numbers them.
        let plays = probed.video_stream.and_then(|v| i32::try_from(probed.streams.get(v)?.id).ok());
        let track = unsafe { asset.tracksWithMediaType(av(AVMediaTypeVideo)) }
            .iter()
            .find(|track| Some(unsafe { track.trackID() }) == plays)
            .unwrap_or(first);
        let deep = is_deep(&track);
        let (read_as, write_as) = if deep {
            (InputFormat::Y416.code(), InputFormat::Y416.code())
        } else if played.alpha {
            (kCVPixelFormatType_420YpCbCr8VideoRange_8A_TriPlanar, kCVPixelFormatType_420YpCbCr8VideoRange_8A_TriPlanar)
        } else {
            (kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVPixelFormatType_420YpCbCr8VideoRange_8A_TriPlanar)
        };
        let rate = f64::from(unsafe { track.nominalFrameRate() }).max(1.0);
        let turned = orientation(unsafe { track.preferredTransform() });
        Ok(Self { asset, track, played, rate, turned, deep, read_as, write_as })
    }

    /// The pictures that show between two times of the clip, or all of them.
    pub fn read(&self, range: Option<(f64, f64)>) -> Result<Reader, Error> {
        let range = match range {
            // The file's times from a clip's, to its end when the last picture is in.
            Some((from, to)) => unsafe {
                let duration = if to >= self.played.pictures - 1e-3 {
                    kCMTimePositiveInfinity
                } else {
                    Time::at(to - from).0
                };
                CMTimeRange { start: (self.played.origin + Time::at(from)).later(self.played.first).0, duration }
            },
            None => unsafe { CMTimeRange { start: self.played.first.0, duration: kCMTimePositiveInfinity } },
        };
        Reader::new(&self.asset, &self.track, self.read_as, range)
    }

    /// A new movie at `out` for frames like `frame`.
    pub fn write(&self, out: &Path, frame: &Frame, _: &Finder) -> Result<Writer<'_>, Error> {
        Writer::new(out, self, (frame.width() as u32, frame.height() as u32))
    }

    /// What to look for between `from` and `to` of a clip of `length`:
    /// people if there are any, else whatever stands out, unless one is asked for.
    pub fn subject(
        &self,
        subject: Subject,
        (from, to): (f64, f64),
        length: f64,
        stop: &dyn Fn() -> bool,
    ) -> Result<Subject, Error> {
        if subject != Subject::Auto {
            return Ok(subject);
        }
        let Played { rate, pictures, .. } = self.played;
        // At another rate than the file's, as far into the file.
        let stretch = rate.map_or(1.0, |_| pictures / length);
        // The sound may go on after the last picture.
        let seen = if rate.is_some() { to } else { to.min(pictures).max(from) };
        for at in looks(from, seen) {
            if stop() {
                return Err(Error::Cancelled);
            }
            let person = autoreleasepool(|_| -> Result<bool, Error> {
                // A face on a poster is no one to cut out.
                Ok(match self.read(Some((at * stretch, to * stretch)))?.next()? {
                    Some((frame, ..)) => {
                        shows_people(&frame, self.turned)?
                            && Finder::new(Subject::Person, self.turned)?.mask(&frame, &|_| false)?.coverage() >= NOTHING
                    }
                    None => false,
                })
            })?;
            if person {
                return Ok(Subject::Person);
            }
        }
        Ok(Subject::Object)
    }
}

/// Says on a frame of the cutout what its codes mean.
fn tag(played: &Played, frame: &PixelBuffer) {
    if played.rgb {
        return;
    }
    let [primaries, transfer, matrix] = played.codes;
    let strings = unsafe {
        (
            CVColorPrimariesGetStringForIntegerCodePoint(primaries.into()),
            CVTransferFunctionGetStringForIntegerCodePoint(transfer.into()),
            CVYCbCrMatrixGetStringForIntegerCodePoint(matrix.into()),
        )
    };
    let (Some(primaries), Some(transfer), Some(matrix)) = strings else {
        return;
    };
    let keys = unsafe {
        [kCVImageBufferColorPrimariesKey, kCVImageBufferTransferFunctionKey, kCVImageBufferYCbCrMatrixKey]
    };
    for (key, value) in keys.into_iter().zip::<[CFRetained<CFString>; 3]>([primaries, transfer, matrix]) {
        frame.attach(key, value.as_ref());
    }
}

/// The writer's settings for the shape of the picture.
fn shape(played: &Played, settings: Dict) -> Dict {
    let mut settings = settings;
    let all = |pairs: &[(&'static NSString, i64)]| -> Retained<NSDictionary<NSString, AnyObject>> {
        pairs.iter().fold(Dict::new(), |d, &(key, v)| d.i64(key, v)).build()
    };
    unsafe {
        if played.aspect.0 != played.aspect.1 {
            let aspect = all(&[
                (av(AVVideoPixelAspectRatioHorizontalSpacingKey), played.aspect.0),
                (av(AVVideoPixelAspectRatioVerticalSpacingKey), played.aspect.1),
            ]);
            settings = settings.obj(av(AVVideoPixelAspectRatioKey), &aspect);
        }
        if let Some(clean) = &played.aperture {
            let clean = all(&[
                (av(AVVideoCleanApertureWidthKey), clean.width.round() as i64),
                (av(AVVideoCleanApertureHeightKey), clean.height.round() as i64),
                (av(AVVideoCleanApertureHorizontalOffsetKey), clean.horizontal_offset.round() as i64),
                (av(AVVideoCleanApertureVerticalOffsetKey), clean.vertical_offset.round() as i64),
            ]);
            settings = settings.obj(av(AVVideoCleanApertureKey), &clean);
        }
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_looked_for_all_through_a_shot() {
        assert_eq!(looks(0.0, 10.0).collect::<Vec<_>>(), [5.0, 3.0, 7.0, 1.0, 9.0]);
        assert_eq!(looks(2.0, 2.5).collect::<Vec<_>>(), [2.25]);
    }

    #[test]
    fn a_time_asked_for_is_never_a_tick_early() {
        for at in [0.0, 1.1, 5.1, 9.9, -0.1] {
            assert_eq!(Time::at(at).seconds(), at);
        }
        assert_eq!(Time::at(f64::INFINITY).seconds(), f64::INFINITY);
        assert!((Time::at(1e15).seconds() / 1e15 - 1.0).abs() < 1e-9);
    }
}
