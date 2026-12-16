//! Still frames of footage: the poster an element shows until it plays,
//! exact single frames, and the strips of frames hover skimming moves
//! through. AVAssetImageGenerator decodes them on worker threads, upright
//! and tone-mapped to SDR as the player's frames are, at the bucket the
//! element is drawn at. Posters and strips are kept in the disk cache under
//! the name of the file as it is now, so a board reopens to its pictures
//! without decoding a frame.
use crate::cache::{DiskCache, FileIdentity};
use crate::cg::{self, Bitmap, Format};
use crate::lod;
use crate::player::{asset_error, key_status, seconds, strings, time};
use crate::pool::{Pool, Priority};
use crate::ticket;
use crate::{Error, Media, Picture, Result, Ticket, Waker};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2_av_foundation::{
    AVAssetImageGenerator, AVAssetImageGeneratorResult, AVAsynchronousKeyValueLoading,
    AVKeyValueStatus, AVURLAsset, NSValueAVFoundationExtensions,
};
use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_graphics::CGImage;
use objc2_core_media::CMTime;
use objc2_foundation::{NSArray, NSError, NSString, NSURL, NSValue};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Frames in a skimming strip unless asked otherwise.
pub const STRIP_FRAMES: usize = 32;
/// The largest bucket strip frames are made at: skimming shows motion, and
/// 32 frames at 1024 already take 75 MB.
pub const STRIP_MAX_BUCKET: u32 = 1024;
/// How long reading a clip or decoding its frames may take.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Strip frames per row in the disk cache's picture of a strip.
const COLUMNS: usize = 8;

/// A frame of a clip.
#[derive(Clone, Debug)]
pub struct Still {
    pub picture: Picture,
    /// The clip time it shows, seconds (for a poster, the time asked for).
    pub time: f64,
}

/// Frames spread evenly over a clip, for hover skimming.
#[derive(Clone, Debug)]
pub struct Strip {
    pub frames: Vec<Still>,
    /// The clip's length, seconds.
    pub duration: f64,
}

impl Strip {
    /// The frame to show with the pointer `fraction` of the way across the
    /// element (0 at its left edge, 1 at its right).
    pub fn at(&self, fraction: f64) -> Option<&Still> {
        let n = self.frames.len();
        let fraction = if fraction.is_finite() {
            fraction.clamp(0., 1.)
        } else {
            0.
        };
        self.frames
            .get(((fraction * n as f64) as usize).min(n.saturating_sub(1)))
    }

    /// The memory its pictures take.
    pub fn bytes(&self) -> usize {
        self.frames.iter().map(|f| f.picture.bytes()).sum()
    }
}

struct Inner {
    media: Media,
    cache: Option<DiskCache>,
}

/// Makes posters, frames and strips. Clones share the workers.
#[derive(Clone)]
pub struct Stills {
    inner: Arc<Inner>,
    pool: Arc<Pool>,
}

impl Stills {
    /// `cache` keeps posters and strips between runs (`None` keeps nothing).
    pub fn new(media: &Media, cache: Option<DiskCache>) -> Self {
        Self {
            inner: Arc::new(Inner {
                media: media.clone(),
                cache,
            }),
            pool: Arc::new(Pool::new("storyboard-stills", 2)),
        }
    }

    /// The frame at `time` seconds, exactly, for a picture drawn `drawn`
    /// device pixels on its long edge: the element's poster. Kept in the
    /// disk cache.
    pub fn poster(
        &self,
        path: &Path,
        time: f64,
        drawn: f64,
        priority: Priority,
        waker: Option<Waker>,
    ) -> Ticket<Result<Still>> {
        let bucket = lod::bucket(drawn);
        self.run(path, priority, waker, move |inner, path, cancelled| {
            poster(inner, path, time, bucket, cancelled)
        })
    }

    /// The frame at `time` seconds, exactly, decoded afresh (not cached):
    /// for a frame the person picks.
    pub fn frame(
        &self,
        path: &Path,
        time: f64,
        drawn: f64,
        priority: Priority,
        waker: Option<Waker>,
    ) -> Ticket<Result<Still>> {
        let bucket = lod::bucket(drawn);
        self.run(path, priority, waker, move |inner, path, cancelled| {
            let clip = load(path)?;
            let t = time.clamp(0., (clip.duration - 0.001).max(0.));
            let (bitmap, shown) = frames(&clip, path, &[t], 0., bucket, cancelled)?.remove(0);
            Ok(Still {
                picture: inner.media.upload(&bitmap),
                time: shown,
            })
        })
    }

    /// `count` frames spread evenly over the clip (each the middle of its
    /// stretch, decoded from the nearest frame that is quick to reach), for
    /// a picture drawn `drawn` device pixels on its long edge (at most
    /// `STRIP_MAX_BUCKET`). Kept in the disk cache.
    pub fn strip(
        &self,
        path: &Path,
        count: usize,
        drawn: f64,
        priority: Priority,
        waker: Option<Waker>,
    ) -> Ticket<Result<Strip>> {
        let bucket = lod::bucket(drawn).min(STRIP_MAX_BUCKET);
        self.run(path, priority, waker, move |inner, path, cancelled| {
            strip(inner, path, count.clamp(1, 256), bucket, cancelled)
        })
    }

    fn run<T: Send + 'static>(
        &self,
        path: &Path,
        priority: Priority,
        waker: Option<Waker>,
        work: impl FnOnce(&Inner, &Path, &dyn Fn() -> bool) -> Result<T> + Send + 'static,
    ) -> Ticket<Result<T>> {
        let (ticket, promise) = ticket::ticket(waker);
        let inner = self.inner.clone();
        let path = path.to_path_buf();
        self.pool.submit(priority, move || {
            if promise.is_cancelled() {
                return;
            }
            let cancelled = promise.cancelled();
            let result = work(&inner, &path, &cancelled);
            promise.fulfil(result);
        });
        ticket
    }
}

fn poster(
    inner: &Inner,
    path: &Path,
    time: f64,
    bucket: u32,
    cancelled: &dyn Fn() -> bool,
) -> Result<Still> {
    let identity = FileIdentity::of(path).map_err(|e| Error::from_io(path, &e))?;
    let entry = inner.cache.as_ref().map(|cache| {
        cache.path(
            "posters",
            &identity.key(&format!("poster-{time:.4}-{bucket}")),
            "jpg",
        )
    });
    if let Some(entry) = &entry
        && let Some(bitmap) = cg::read(entry).and_then(|image| cg::bitmap(&image, None))
    {
        return Ok(Still {
            picture: inner.media.upload(&bitmap),
            time,
        });
    }
    let clip = load(path)?;
    let t = time.clamp(0., (clip.duration - 0.001).max(0.));
    let (bitmap, _) = frames(&clip, path, &[t], 0., bucket, cancelled)?.remove(0);
    if let (Some(cache), Some(entry)) = (&inner.cache, &entry)
        && let Some(image) = bitmap.image()
    {
        let _ = cache.write(entry, |p| cg::write(&image, p, Format::Jpeg));
    }
    Ok(Still {
        picture: inner.media.upload(&bitmap),
        time,
    })
}

fn strip(
    inner: &Inner,
    path: &Path,
    count: usize,
    bucket: u32,
    cancelled: &dyn Fn() -> bool,
) -> Result<Strip> {
    let identity = FileIdentity::of(path).map_err(|e| Error::from_io(path, &e))?;
    let key = identity.key(&format!("strip-{count}-{bucket}"));
    if let Some(cache) = &inner.cache
        && let Some(strip) = read_strip(&inner.media, cache, &key)
    {
        return Ok(strip);
    }
    let clip = load(path)?;
    let spacing = clip.duration / count as f64;
    let times: Vec<f64> = (0..count).map(|i| (i as f64 + 0.5) * spacing).collect();
    let decoded = frames(
        &clip,
        path,
        &times,
        (spacing / 2.).min(0.25),
        bucket,
        cancelled,
    )?;
    if let Some(cache) = &inner.cache {
        let _ = write_strip(cache, &key, &decoded, clip.duration);
    }
    Ok(Strip {
        frames: decoded
            .iter()
            .map(|(bitmap, time)| Still {
                picture: inner.media.upload(bitmap),
                time: *time,
            })
            .collect(),
        duration: clip.duration,
    })
}

/// A clip whose duration and tracks have loaded.
struct Clip {
    asset: Retained<AVURLAsset>,
    duration: f64,
}

/// Reads a clip's duration and tracks, waiting on this (worker) thread for
/// AVFoundation's loaders.
fn load(path: &Path) -> Result<Clip> {
    Error::check_file(path)?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: a file URL, no options.
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
    let (done, loaded) = mpsc::channel();
    let block = RcBlock::new(move || {
        let _ = done.send(());
    });
    let keys = strings(&["playable", "duration", "tracks"]);
    // SAFETY: AVAsset keys; AVFoundation calls the block once.
    unsafe { asset.loadValuesAsynchronouslyForKeys_completionHandler(&keys, Some(&block)) };
    if loaded.recv_timeout(TIMEOUT).is_err() {
        // SAFETY: a live asset.
        unsafe { asset.cancelLoading() };
        return Err(too_slow(path));
    }
    for key in ["duration", "tracks"] {
        let (status, error) = key_status(&asset, key);
        if status != AVKeyValueStatus::Loaded {
            return Err(asset_error(path, error.as_deref()));
        }
    }
    // SAFETY: a constant media type.
    let video = unsafe { objc2_av_foundation::AVMediaTypeVideo }.expect("AVMediaTypeVideo");
    // SAFETY: "duration" and "tracks" are loaded, so reading them doesn't block.
    #[allow(deprecated)]
    let (duration, videos) = unsafe { (asset.duration(), asset.tracksWithMediaType(video)) };
    if videos.count() == 0 {
        return Err(Error::NoVideo(path.to_path_buf()));
    }
    let duration = seconds(duration)
        .filter(|d| d.is_finite() && *d > 0.)
        .ok_or_else(|| Error::Unreadable {
            path: path.to_path_buf(),
            detail: "its duration can’t be read.".into(),
        })?;
    Ok(Clip { asset, duration })
}

fn too_slow(path: &Path) -> Error {
    Error::Unreadable {
        path: path.to_path_buf(),
        detail: "reading it took too long.".into(),
    }
}

type Answer = std::result::Result<(CFRetained<CGImage>, f64), Error>;

/// Decodes the frames at `times` (seconds, in order), each within
/// `tolerance` seconds, at most `bucket` pixels on the long edge: the
/// pictures with the times they show. A frame that fails takes its nearest
/// neighbour's picture; the clip fails only if every frame does.
fn frames(
    clip: &Clip,
    path: &Path,
    times: &[f64],
    tolerance: f64,
    bucket: u32,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<(Bitmap, f64)>> {
    // SAFETY: a loaded asset; the generator is used on this thread only.
    let generator = unsafe { AVAssetImageGenerator::assetImageGeneratorWithAsset(&clip.asset) };
    let tolerance = time(tolerance);
    // SAFETY: plain settings of a generator that has not started.
    unsafe {
        generator.setAppliesPreferredTrackTransform(true);
        generator.setMaximumSize(CGSize::new(f64::from(bucket), f64::from(bucket)));
        generator.setRequestedTimeToleranceBefore(tolerance);
        generator.setRequestedTimeToleranceAfter(tolerance);
    }
    // SAFETY: value types.
    let values: Vec<Retained<NSValue>> = times
        .iter()
        .map(|t| unsafe { NSValue::valueWithCMTime(time(*t)) })
        .collect();
    let requested = NSArray::from_retained_slice(&values);
    let (sender, answers) = mpsc::channel::<(f64, Answer)>();
    let path_buf = path.to_path_buf();
    let handler = RcBlock::new(
        move |asked: CMTime,
              image: *mut CGImage,
              actual: CMTime,
              result: AVAssetImageGeneratorResult,
              error: *mut NSError| {
            let at = seconds(asked).unwrap_or(f64::NAN);
            let answer = match (result, NonNull::new(image)) {
                (AVAssetImageGeneratorResult::Succeeded, Some(image)) => {
                    // SAFETY: a live image the generator does not keep for us.
                    Ok((
                        unsafe { CFRetained::retain(image) },
                        seconds(actual).unwrap_or(at),
                    ))
                }
                (AVAssetImageGeneratorResult::Cancelled, _) => Err(Error::Cancelled),
                // SAFETY: AVFoundation passes an error or null.
                _ => Err(asset_error(&path_buf, unsafe { error.as_ref() })),
            };
            let _ = sender.send((at, answer));
        },
    );
    // SAFETY: times as NSValues; AVFoundation copies the block and calls it
    // once per time.
    unsafe {
        generator.generateCGImagesAsynchronouslyForTimes_completionHandler(
            &requested,
            RcBlock::as_ptr(&handler),
        )
    };
    let mut got: Vec<Option<(CFRetained<CGImage>, f64)>> = vec![None; times.len()];
    let mut failure = None;
    let mut remaining = times.len();
    let deadline = Instant::now() + TIMEOUT;
    while remaining > 0 {
        match answers.recv_timeout(Duration::from_millis(50)) {
            Ok((at, answer)) => {
                remaining -= 1;
                let slot = (0..times.len())
                    .filter(|i| got[*i].is_none())
                    .min_by(|a, b| (times[*a] - at).abs().total_cmp(&(times[*b] - at).abs()));
                match (answer, slot) {
                    (Ok(frame), Some(slot)) => got[slot] = Some(frame),
                    (Err(Error::Cancelled), _) => return Err(Error::Cancelled),
                    (Err(error), _) => failure = failure.or(Some(error)),
                    (Ok(_), None) => {}
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let late = Instant::now() > deadline;
                if cancelled() || late {
                    // SAFETY: the generator's own requests.
                    unsafe { generator.cancelAllCGImageGeneration() };
                    return Err(if late {
                        too_slow(path)
                    } else {
                        Error::Cancelled
                    });
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let Some(first) = got.iter().position(Option::is_some) else {
        return Err(failure.unwrap_or_else(|| Error::NoVideo(path.to_path_buf())));
    };
    let mut frames = Vec::with_capacity(times.len());
    let mut last = first;
    for i in 0..times.len() {
        if got[i].is_some() {
            last = i;
        }
        let (image, shown) = got[i]
            .as_ref()
            .or(got[last].as_ref())
            .expect("a decoded frame");
        let bitmap = cg::bitmap(image, None).ok_or_else(|| Error::Unreadable {
            path: path.to_path_buf(),
            detail: String::new(),
        })?;
        frames.push((bitmap, *shown));
    }
    Ok(frames)
}

/// How a strip is kept on disk: its frames in one JPEG, `COLUMNS` a row,
/// described by a JSON file beside it.
#[derive(Debug, Deserialize, Serialize)]
struct StripEntry {
    duration: f64,
    times: Vec<f64>,
    width: usize,
    height: usize,
    columns: usize,
}

fn write_strip(
    cache: &DiskCache,
    key: &str,
    frames: &[(Bitmap, f64)],
    duration: f64,
) -> io::Result<()> {
    let (width, height) = frames
        .first()
        .map(|(b, _)| (b.width, b.height))
        .ok_or_else(|| io::Error::other("no frames"))?;
    if frames
        .iter()
        .any(|(b, _)| (b.width, b.height) != (width, height))
    {
        return Err(io::Error::other("the frames differ in size"));
    }
    let columns = frames.len().min(COLUMNS);
    let rows = frames.len().div_ceil(columns);
    let mut atlas =
        Bitmap::new(width * columns, height * rows).ok_or_else(|| io::Error::other("too large"))?;
    for (i, (frame, _)) in frames.iter().enumerate() {
        copy(
            frame,
            0,
            0,
            &mut atlas,
            (i % columns) * width,
            (i / columns) * height,
            width,
            height,
        );
    }
    let image = atlas.image().ok_or_else(|| io::Error::other("no image"))?;
    let entry = StripEntry {
        duration,
        times: frames.iter().map(|(_, t)| *t).collect(),
        width,
        height,
        columns,
    };
    cache.write(&cache.path("strips", key, "jpg"), |p| {
        cg::write(&image, p, Format::Jpeg)
    })?;
    cache.write(&cache.path("strips", key, "json"), |p| {
        std::fs::write(p, serde_json::to_vec(&entry)?)
    })
}

fn read_strip(media: &Media, cache: &DiskCache, key: &str) -> Option<Strip> {
    let entry: StripEntry =
        serde_json::from_slice(&std::fs::read(cache.path("strips", key, "json")).ok()?).ok()?;
    let image = cg::read(&cache.path("strips", key, "jpg"))?;
    let atlas = cg::bitmap(&image, None)?;
    let rows = entry.times.len().div_ceil(entry.columns.max(1));
    if entry.columns == 0
        || atlas.width < entry.width * entry.columns
        || atlas.height < entry.height * rows
    {
        return None;
    }
    let frames = entry
        .times
        .iter()
        .enumerate()
        .map(|(i, time)| {
            let mut frame = Bitmap::new(entry.width, entry.height)?;
            let (x, y) = (
                (i % entry.columns) * entry.width,
                (i / entry.columns) * entry.height,
            );
            copy(&atlas, x, y, &mut frame, 0, 0, entry.width, entry.height);
            Some(Still {
                picture: media.upload(&frame),
                time: *time,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Strip {
        frames,
        duration: entry.duration,
    })
}

/// Copies a `w × h` block of pixels from `(sx, sy)` in `from` to `(dx, dy)`
/// in `to`.
#[allow(clippy::too_many_arguments)]
fn copy(
    from: &Bitmap,
    sx: usize,
    sy: usize,
    to: &mut Bitmap,
    dx: usize,
    dy: usize,
    w: usize,
    h: usize,
) {
    for row in 0..h {
        let source = ((sy + row) * from.width + sx) * 4;
        let target = ((dy + row) * to.width + dx) * 4;
        to.bytes[target..target + w * 4].copy_from_slice(&from.bytes[source..source + w * 4]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_picks_the_frame_under_it() {
        let media = Media::system_default().expect("a Metal device");
        let still = |time| Still {
            picture: media.upload(&Bitmap::new(2, 2).unwrap()),
            time,
        };
        let strip = Strip {
            frames: (0..4).map(|i| still(f64::from(i))).collect(),
            duration: 4.,
        };
        let at = |f: f64| strip.at(f).map(|s| s.time);
        assert_eq!(at(0.), Some(0.));
        assert_eq!(at(0.24), Some(0.));
        assert_eq!(at(0.25), Some(1.));
        assert_eq!(at(0.99), Some(3.));
        assert_eq!(at(1.), Some(3.));
        assert_eq!(at(-3.), Some(0.));
        assert_eq!(at(f64::NAN), Some(0.));
        assert_eq!(strip.bytes(), 4 * 16);
        let empty = Strip {
            frames: vec![],
            duration: 0.,
        };
        assert!(empty.at(0.5).is_none());
    }

    #[test]
    fn strips_survive_the_disk_cache() {
        let media = Media::system_default().expect("a Metal device");
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let frames: Vec<(Bitmap, f64)> = (0..10)
            .map(|i| {
                let mut frame = Bitmap::new(16, 8).unwrap();
                let shade = (i * 25) as u8;
                for pixel in frame.bytes.chunks_mut(4) {
                    pixel.copy_from_slice(&[shade, 0, 255 - shade, 255]);
                }
                (frame, f64::from(i) / 10.)
            })
            .collect();
        write_strip(&cache, "k", &frames, 1.).unwrap();
        let strip = read_strip(&media, &cache, "k").unwrap();
        assert_eq!(strip.duration, 1.);
        assert_eq!(strip.frames.len(), 10);
        for (i, still) in strip.frames.iter().enumerate() {
            assert_eq!(still.time, i as f64 / 10.);
            assert_eq!(still.picture.size(), (16, 8));
            let bytes = media.read_pixels(&still.picture);
            let shade = (i * 25) as u8;
            assert!(
                bytes[4 * 20].abs_diff(shade) <= 6 && bytes[4 * 20 + 2].abs_diff(255 - shade) <= 6,
                "{i}: {:?}",
                &bytes[80..84]
            );
        }
        assert!(read_strip(&media, &cache, "missing").is_none());
    }
}
