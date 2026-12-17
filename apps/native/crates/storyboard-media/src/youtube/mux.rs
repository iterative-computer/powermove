//! Combines a picture-only MP4 and a sound-only M4A into one MP4 with
//! AVFoundation, copying both streams as they are.
use super::Cancel;
use crate::player::{asset_error, key_status, seconds, strings};
use crate::{Error, Result};
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_av_foundation::{
    AVAssetExportPresetPassthrough, AVAssetExportSession, AVAssetExportSessionStatus, AVAssetTrack,
    AVAsynchronousKeyValueLoading, AVFileTypeMPEG4, AVKeyValueStatus, AVMediaType,
    AVMutableComposition, AVURLAsset,
};
use objc2_core_media::{CMTime, CMTimeRange, kCMPersistentTrackID_Invalid, kCMTimeZero};
use objc2_foundation::{NSString, NSURL};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long loading the two files and writing the result may take.
const TIMEOUT: Duration = Duration::from_secs(600);

/// Writes `out` (an MP4) with the picture of `video` and the sound of
/// `audio`, cut to the picture's length. `length` is the video's length
/// as YouTube gives it (whole seconds): AVFoundation reads some of YouTube's
/// picture streams as twice their length, and a picture read as more than
/// a second longer is cut there instead (or where the sound ends, when that
/// is within the second after). Blocks the calling thread.
pub fn mux(video: &Path, audio: &Path, out: &Path, length: Option<f64>, cancel: &Cancel) -> Result<()> {
    // SAFETY: constant media types.
    let (picture, sound) = unsafe {
        (
            objc2_av_foundation::AVMediaTypeVideo.expect("AVMediaTypeVideo"),
            objc2_av_foundation::AVMediaTypeAudio.expect("AVMediaTypeAudio"),
        )
    };
    // A track holds its file weakly: both stay open until the copy is made.
    let (_video_file, video_track, video_length) = track(video, picture)?;
    let (_audio_file, audio_track, audio_length) = track(audio, sound)?;
    let video_length = match length.filter(|l| l.is_finite() && *l > 0.) {
        Some(l) if video_length > l + 1. => {
            if (l..l + 1.).contains(&audio_length) { audio_length } else { l }
        }
        _ => video_length,
    };
    // SAFETY: a new composition, made and used on this thread.
    let composition = unsafe { AVMutableComposition::composition() };
    // SAFETY: value types.
    let zero = unsafe { kCMTimeZero };
    let length = |seconds: f64| CMTimeRange {
        start: zero,
        duration: crate::player::time(seconds),
    };
    for (kind, source, range, path) in [
        (picture, &video_track, length(video_length), video),
        (
            sound,
            &audio_track,
            length(audio_length.min(video_length)),
            audio,
        ),
    ] {
        // SAFETY: a media type and a loaded track of the same type.
        let inserted = unsafe {
            composition
                .addMutableTrackWithMediaType_preferredTrackID(kind, kCMPersistentTrackID_Invalid)
                .map(|track| track.insertTimeRange_ofTrack_atTime_error(range, source, zero))
        };
        match inserted {
            Some(Ok(())) => {}
            Some(Err(error)) => return Err(asset_error(path, Some(&error))),
            None => return Err(unreadable(path)),
        }
    }
    let _ = std::fs::remove_file(out);
    // SAFETY: the passthrough preset copies the streams as they are.
    let session = unsafe {
        AVAssetExportSession::initWithAsset_presetName(
            AVAssetExportSession::alloc(),
            &composition,
            AVAssetExportPresetPassthrough,
        )
    }
    .ok_or_else(|| {
        Error::Video("AVFoundation can’t combine this video’s picture and sound.".into())
    })?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&out.to_string_lossy()));
    // SAFETY: an output file URL and type, set before the export starts.
    unsafe {
        session.setOutputURL(Some(&url));
        session.setOutputFileType(AVFileTypeMPEG4);
        session.setShouldOptimizeForNetworkUse(true);
    }
    let (sender, done) = mpsc::channel();
    let block = RcBlock::new(move || {
        let _ = sender.send(());
    });
    // SAFETY: AVFoundation copies the block and calls it once.
    unsafe { session.exportAsynchronouslyWithCompletionHandler(&block) };
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match done.recv_timeout(Duration::from_millis(100)) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() || Instant::now() > deadline {
                    // SAFETY: the session's own export.
                    unsafe { session.cancelExport() };
                    let _ = done.recv_timeout(Duration::from_secs(5));
                    let _ = std::fs::remove_file(out);
                    return Err(if cancel.is_cancelled() {
                        Error::Cancelled
                    } else {
                        Error::Video(
                            "Combining the video’s picture and sound took too long.".into(),
                        )
                    });
                }
            }
        }
    }
    // SAFETY: the export has finished.
    let (status, error) = unsafe { (session.status(), session.error()) };
    if status == AVAssetExportSessionStatus::Completed {
        Ok(())
    } else {
        let _ = std::fs::remove_file(out);
        Err(asset_error(out, error.as_deref()))
    }
}

fn unreadable(path: &Path) -> Error {
    Error::Unreadable {
        path: path.to_path_buf(),
        detail: String::new(),
    }
}

/// The file at `path`, its first track of `kind` and its length, waiting
/// on this thread for AVFoundation's loaders.
fn track(path: &Path, kind: &AVMediaType) -> Result<(Retained<AVURLAsset>, Retained<AVAssetTrack>, f64)> {
    Error::check_file(path)?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: a file URL, no options.
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
    let (sender, loaded) = mpsc::channel();
    let block = RcBlock::new(move || {
        let _ = sender.send(());
    });
    // SAFETY: AVAsset keys; AVFoundation calls the block once.
    unsafe {
        asset.loadValuesAsynchronouslyForKeys_completionHandler(
            &strings(&["duration", "tracks"]),
            Some(&block),
        )
    };
    if loaded.recv_timeout(Duration::from_secs(30)).is_err() {
        return Err(unreadable(path));
    }
    for key in ["duration", "tracks"] {
        let (status, error) = key_status(&asset, key);
        if status != AVKeyValueStatus::Loaded {
            return Err(asset_error(path, error.as_deref()));
        }
    }
    // SAFETY: "duration" and "tracks" are loaded, so these don't block.
    #[allow(deprecated)]
    let (length, tracks): (CMTime, _) =
        unsafe { (asset.duration(), asset.tracksWithMediaType(kind)) };
    let track = tracks.firstObject().ok_or_else(|| unreadable(path))?;
    let length = seconds(length)
        .filter(|l| *l > 0.)
        .ok_or_else(|| unreadable(path))?;
    Ok((asset, track, length))
}
