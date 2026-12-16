//! Images at the size they are drawn. ImageIO decodes each file at the
//! power-of-two bucket that covers the size it is drawn (HEIC, JPEG, PNG,
//! WebP, GIF's first frame, TIFF, PSD, AVIF and whatever else macOS reads),
//! upright by its orientation and colour-matched to sRGB, into a BGRA
//! texture on the canvas's device. Decodes run on worker threads, the most
//! wanted first and one per file and bucket however many ask. Pictures stay
//! in memory within a byte budget, the least recently used leaving first.
//! The canvas asks with `request` and meanwhile draws what `cached` has (a
//! neighbouring bucket of the same file), both without waiting on a worker.
use crate::cg;
use crate::lod;
use crate::pool::{Pool, Priority};
use crate::ticket::{self, Promise};
use crate::{Error, Media, Picture, Result, Ticket, Waker};
use objc2_core_foundation::{CFNumber, CFRetained, CFString, CFType, CFURL};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyOrientation, kCGImagePropertyPixelHeight,
    kCGImagePropertyPixelWidth, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCache,
    kCGImageSourceShouldCacheImmediately, kCGImageSourceThumbnailMaxPixelSize,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// The memory pictures may take unless told otherwise: 512 MiB of BGRA,
/// about 128 pictures at 1024 or 32 at 2048.
pub const DEFAULT_BUDGET: usize = 512 << 20;

/// A decoded image.
#[derive(Clone, Debug)]
pub struct Image {
    pub picture: Picture,
    /// The file's upright pixel size.
    pub source: (u32, u32),
    /// The bucket it was decoded for: its long edge, or the file's own
    /// when the file is smaller.
    pub bucket: u32,
}

/// What an image file holds, read from its header without decoding it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageInfo {
    /// Upright pixel size.
    pub width: u32,
    pub height: u32,
    /// The type identifier of its format (`public.heic`, `public.png`…).
    pub format: String,
    /// The images in the file (a GIF's frames, a TIFF's pages): the first
    /// is the one shown.
    pub count: usize,
}

/// Counters for benchmarks and diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageStats {
    /// Memory the cached pictures take.
    pub bytes: usize,
    pub pictures: usize,
    pub decoded: u64,
    /// Requests answered from memory.
    pub hits: u64,
    pub misses: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    path: PathBuf,
    bucket: u32,
}

struct Waiting {
    promises: Vec<Promise<Result<Image>>>,
    priority: Priority,
    /// A worker is decoding it.
    started: bool,
    /// The file changed after the worker began: it decodes the file again,
    /// and what it read before is never kept or handed out.
    changed: bool,
}

/// Reads a file for a bucket on a worker: `decode`, or a stand-in in tests.
type Decoder = dyn Fn(&Media, &Path, u32) -> Result<Image> + Send + Sync;

struct Inner {
    media: Media,
    memory: Mutex<Memory>,
    waiting: Mutex<HashMap<Key, Waiting>>,
    decoded: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    decode: Box<Decoder>,
}

/// Decodes images for the canvas. Clones share the pictures in memory and
/// the workers.
#[derive(Clone)]
pub struct Images {
    inner: Arc<Inner>,
    pool: Arc<Pool>,
}

impl Images {
    /// With the default budget, and a worker for every three cores (two to
    /// four): decoding a large HEIC takes a core for tens of milliseconds.
    pub fn new(media: &Media) -> Self {
        let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 3).clamp(2, 4));
        Self::with_budget(media, DEFAULT_BUDGET, threads)
    }

    pub fn with_budget(media: &Media, budget: usize, threads: usize) -> Self {
        Self::with_decoder(media, budget, threads, Box::new(decode))
    }

    fn with_decoder(media: &Media, budget: usize, threads: usize, decode: Box<Decoder>) -> Self {
        Self {
            inner: Arc::new(Inner {
                media: media.clone(),
                memory: Mutex::new(Memory {
                    budget,
                    ..Memory::default()
                }),
                waiting: Mutex::new(HashMap::new()),
                decoded: AtomicU64::new(0),
                hits: AtomicU64::new(0),
                misses: AtomicU64::new(0),
                decode,
            }),
            pool: Arc::new(Pool::new("storyboard-images", threads)),
        }
    }

    /// The image at `path` for a picture drawn `drawn` device pixels on
    /// its long edge, decoded at the bucket that covers it. Answers at once
    /// from memory; otherwise a worker decodes it, joined by any other
    /// request for the same file and bucket. Dropping the ticket gives the
    /// request up (a decode nobody waits for is skipped).
    pub fn request(
        &self,
        path: &Path,
        drawn: f64,
        priority: Priority,
        waker: Option<Waker>,
    ) -> Ticket<Result<Image>> {
        let key = Key {
            path: path.to_path_buf(),
            bucket: lod::bucket(drawn),
        };
        if let Some(image) = memory(&self.inner).touch(&key) {
            self.inner.hits.fetch_add(1, Ordering::Relaxed);
            return Ticket::ready(Ok(image));
        }
        let (ticket, promise) = ticket::ticket(waker);
        let submit = {
            let mut waiting = waiting(&self.inner);
            match waiting.get_mut(&key) {
                Some(w) => {
                    w.promises.push(promise);
                    let sooner = priority > w.priority;
                    w.priority = w.priority.max(priority);
                    sooner
                }
                None => {
                    // A worker stores its picture and stops waiting under
                    // this lock: look again before starting another decode.
                    if let Some(image) = memory(&self.inner).touch(&key) {
                        drop(waiting);
                        self.inner.hits.fetch_add(1, Ordering::Relaxed);
                        promise.fulfil(Ok(image));
                        return ticket;
                    }
                    waiting.insert(
                        key.clone(),
                        Waiting {
                            promises: vec![promise],
                            priority,
                            started: false,
                            changed: false,
                        },
                    );
                    true
                }
            }
        };
        self.inner.misses.fetch_add(1, Ordering::Relaxed);
        if submit {
            let inner = self.inner.clone();
            self.pool.submit(priority, move || run(&inner, &key));
        }
        ticket
    }

    /// The picture of `path` in memory nearest the bucket for `drawn`: the
    /// smallest at or above it, or else the largest below. For drawing
    /// while `request` decodes the right one.
    pub fn cached(&self, path: &Path, drawn: f64) -> Option<Image> {
        memory(&self.inner).nearest(path, lod::bucket(drawn))
    }

    /// Lets go of the pictures of a file that changed. A decode of it
    /// already under way decodes it again, so the pictures it read before
    /// never return to memory or reach a request.
    pub fn forget(&self, path: &Path) {
        let gone = {
            let mut waiting = waiting(&self.inner);
            for (key, w) in waiting.iter_mut() {
                if w.started && key.path == path {
                    w.changed = true;
                }
            }
            memory(&self.inner).forget(path)
        };
        drop(gone);
    }

    pub fn set_budget(&self, bytes: usize) {
        let gone = {
            let mut memory = memory(&self.inner);
            memory.budget = bytes;
            memory.trim()
        };
        drop(gone);
    }

    pub fn stats(&self) -> ImageStats {
        let (bytes, pictures) = {
            let memory = memory(&self.inner);
            (memory.bytes, memory.entries.len())
        };
        ImageStats {
            bytes,
            pictures,
            decoded: self.inner.decoded.load(Ordering::Relaxed),
            hits: self.inner.hits.load(Ordering::Relaxed),
            misses: self.inner.misses.load(Ordering::Relaxed),
        }
    }
}

fn memory(inner: &Inner) -> MutexGuard<'_, Memory> {
    inner.memory.lock().unwrap_or_else(|e| e.into_inner())
}

fn waiting(inner: &Inner) -> MutexGuard<'_, HashMap<Key, Waiting>> {
    inner.waiting.lock().unwrap_or_else(|e| e.into_inner())
}

fn run(inner: &Inner, key: &Key) {
    {
        let mut waiting = waiting(inner);
        let Some(w) = waiting.get_mut(key) else {
            // Answered by an earlier job for the key.
            return;
        };
        if w.started {
            return;
        }
        if w.promises.iter().all(|p| p.is_cancelled()) {
            waiting.remove(key);
            return;
        }
        w.started = true;
    }
    let (result, promises, gone) = loop {
        let result = (inner.decode)(&inner.media, &key.path, key.bucket);
        if result.is_ok() {
            inner.decoded.fetch_add(1, Ordering::Relaxed);
        }
        let mut waiting = waiting(inner);
        match waiting.get_mut(key) {
            Some(w) if w.changed => {
                w.changed = false;
                if w.promises.iter().all(|p| p.is_cancelled()) {
                    waiting.remove(key);
                    return;
                }
            }
            _ => {
                let gone = match &result {
                    Ok(image) => memory(inner).insert(key.clone(), image.clone()),
                    Err(_) => vec![],
                };
                let promises = waiting.remove(key).map(|w| w.promises).unwrap_or_default();
                break (result, promises, gone);
            }
        }
    };
    drop(gone);
    for promise in promises {
        promise.fulfil(result.clone());
    }
}

/// Decodes `path` for `bucket` (a long edge) on the calling thread: for
/// tools and benchmarks; the canvas uses `Images`.
pub fn decode(media: &Media, path: &Path, bucket: u32) -> Result<Image> {
    let (source, info) = open(path)?;
    let size = lod::fit((info.width, info.height), bucket);
    let max = cg::number(f64::from(size.0.max(size.1)));
    // SAFETY: constant keys.
    let options = unsafe {
        cg::options(&[
            (kCGImageSourceCreateThumbnailFromImageAlways, cg::yes()),
            (kCGImageSourceCreateThumbnailWithTransform, cg::yes()),
            (kCGImageSourceShouldCacheImmediately, cg::yes()),
            (kCGImageSourceThumbnailMaxPixelSize, &max),
        ])
    };
    // SAFETY: index 0 exists (`open` checked the count); ImageIO options.
    let image = unsafe { source.thumbnail_at_index(0, Some(options.as_ref())) }
        .ok_or_else(|| unreadable(path))?;
    let bitmap = cg::bitmap(&image, Some((size.0 as usize, size.1 as usize)))
        .ok_or_else(|| unreadable(path))?;
    Ok(Image {
        picture: media.upload(&bitmap),
        source: (info.width, info.height),
        bucket,
    })
}

/// Reads an image file's size and format from its header.
pub fn info(path: &Path) -> Result<ImageInfo> {
    open(path).map(|(_, info)| info)
}

fn unreadable(path: &Path) -> Error {
    Error::Unreadable {
        path: path.to_path_buf(),
        detail: String::new(),
    }
}

fn open(path: &Path) -> Result<(CFRetained<CGImageSource>, ImageInfo)> {
    Error::check_file(path)?;
    let url = CFURL::from_file_path(path).ok_or_else(|| unreadable(path))?;
    // SAFETY: a constant key.
    let options = cg::options(&[(unsafe { kCGImageSourceShouldCache }, cg::no())]);
    // SAFETY: a file URL and ImageIO options.
    let source = unsafe { CGImageSource::with_url(&url, Some(options.as_ref())) }
        .ok_or_else(|| unreadable(path))?;
    // SAFETY: a live source.
    let (format, count) = unsafe { (source.r#type(), source.count()) };
    let format = format
        .filter(|_| count > 0)
        .ok_or_else(|| unreadable(path))?
        .to_string();
    // SAFETY: index 0 exists.
    let properties =
        unsafe { source.properties_at_index(0, None) }.ok_or_else(|| unreadable(path))?;
    // SAFETY: ImageIO's property dictionaries have string keys.
    let properties = unsafe { properties.cast_unchecked::<CFString, CFType>() };
    let number = |key: &CFString| {
        properties
            .get(key)
            .and_then(|v| v.downcast::<CFNumber>().ok())
            .and_then(|n| n.as_i64())
    };
    // SAFETY: constant keys.
    let (width, height, orientation) = unsafe {
        (
            number(kCGImagePropertyPixelWidth),
            number(kCGImagePropertyPixelHeight),
            number(kCGImagePropertyOrientation),
        )
    };
    let (Some(w), Some(h)) = (width, height) else {
        return Err(unreadable(path));
    };
    if w <= 0 || h <= 0 || w > i64::from(u32::MAX) || h > i64::from(u32::MAX) {
        return Err(unreadable(path));
    }
    // Orientations 5 to 8 turn the picture a quarter.
    let (width, height) = if (5..=8).contains(&orientation.unwrap_or(1)) {
        (h, w)
    } else {
        (w, h)
    };
    Ok((
        source,
        ImageInfo {
            width: width as u32,
            height: height as u32,
            format,
            count,
        },
    ))
}

/// The pictures in memory, by file and bucket, with their last use.
#[derive(Default)]
struct Memory {
    entries: HashMap<Key, (Image, u64)>,
    used: BTreeMap<u64, Key>,
    buckets: HashMap<PathBuf, BTreeSet<u32>>,
    bytes: usize,
    budget: usize,
    clock: u64,
}

impl Memory {
    fn touch(&mut self, key: &Key) -> Option<Image> {
        let (image, used) = self.entries.get_mut(key)?;
        self.used.remove(used);
        self.clock += 1;
        *used = self.clock;
        self.used.insert(self.clock, key.clone());
        Some(image.clone())
    }

    fn nearest(&mut self, path: &Path, bucket: u32) -> Option<Image> {
        let buckets = self.buckets.get(path)?;
        let chosen = buckets
            .range(bucket..)
            .next()
            .or_else(|| buckets.iter().next_back())
            .copied()?;
        self.touch(&Key {
            path: path.to_path_buf(),
            bucket: chosen,
        })
    }

    /// Keeps `image`; returns the pictures that made room for it, to be
    /// dropped outside the lock.
    fn insert(&mut self, key: Key, image: Image) -> Vec<Image> {
        let mut gone: Vec<Image> = self.remove(&key).into_iter().collect();
        self.clock += 1;
        self.bytes += image.picture.bytes();
        self.used.insert(self.clock, key.clone());
        self.buckets
            .entry(key.path.clone())
            .or_default()
            .insert(key.bucket);
        self.entries.insert(key, (image, self.clock));
        gone.extend(self.trim());
        gone
    }

    fn remove(&mut self, key: &Key) -> Option<Image> {
        let (image, used) = self.entries.remove(key)?;
        self.used.remove(&used);
        self.bytes -= image.picture.bytes();
        if let Some(buckets) = self.buckets.get_mut(&key.path) {
            buckets.remove(&key.bucket);
            if buckets.is_empty() {
                self.buckets.remove(&key.path);
            }
        }
        Some(image)
    }

    fn trim(&mut self) -> Vec<Image> {
        let mut gone = vec![];
        while self.bytes > self.budget {
            let Some(key) = self.used.values().next().cloned() else {
                break;
            };
            gone.extend(self.remove(&key));
        }
        gone
    }

    fn forget(&mut self, path: &Path) -> Vec<Image> {
        let buckets = self.buckets.get(path).cloned().unwrap_or_default();
        buckets
            .into_iter()
            .filter_map(|bucket| {
                self.remove(&Key {
                    path: path.to_path_buf(),
                    bucket,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cg::{Bitmap, rect};
    use objc2_core_graphics::CGContext;
    use objc2_image_io::CGImageDestination;

    fn media() -> Media {
        Media::system_default().expect("a Metal device")
    }

    /// Red on the left, blue on the right, `w × h`, written as a JPEG with
    /// EXIF `orientation`.
    fn halves(path: &Path, w: usize, h: usize, orientation: i32) {
        let mut bitmap = Bitmap::new(w, h).unwrap();
        bitmap
            .draw(|c| {
                CGContext::set_rgb_fill_color(Some(c), 1., 0., 0., 1.);
                CGContext::fill_rect(Some(c), rect(0., 0., w as f64 / 2., h as f64));
                CGContext::set_rgb_fill_color(Some(c), 0., 0., 1., 1.);
                CGContext::fill_rect(Some(c), rect(w as f64 / 2., 0., w as f64 / 2., h as f64));
            })
            .unwrap();
        let url = CFURL::from_file_path(path).unwrap();
        let kind = CFString::from_static_str("public.jpeg");
        // SAFETY: a file URL and a type identifier.
        let destination = unsafe { CGImageDestination::with_url(&url, &kind, 1, None) }.unwrap();
        let orientation = CFNumber::new_i32(orientation);
        // SAFETY: a constant key.
        let properties = cg::options(&[(unsafe { kCGImagePropertyOrientation }, &orientation)]);
        // SAFETY: a live image and ImageIO properties.
        unsafe { destination.add_image(&bitmap.image().unwrap(), Some(properties.as_ref())) };
        // SAFETY: one image was added.
        assert!(unsafe { destination.finalize() });
    }

    fn pixel(media: &Media, image: &Image, x: u32, y: u32) -> [u8; 4] {
        let bytes = media.read_pixels(&image.picture);
        let i = ((y * image.picture.width() + x) * 4) as usize;
        [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]
    }

    #[test]
    fn pictures_come_upright_by_their_orientation() {
        let media = media();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sideways.jpg");
        // Stored 400 × 200, red left; orientation 6 shows it turned a
        // quarter clockwise: 200 × 400, red on top.
        halves(&path, 400, 200, 6);
        let info = info(&path).unwrap();
        assert_eq!(
            (info.width, info.height, info.format.as_str(), info.count),
            (200, 400, "public.jpeg", 1)
        );
        let image = decode(&media, &path, 256).unwrap();
        assert_eq!(image.picture.size(), (128, 256));
        assert_eq!(image.source, (200, 400));
        let top = pixel(&media, &image, 64, 40);
        let bottom = pixel(&media, &image, 64, 216);
        assert!(top[2] > 200 && top[0] < 60, "red on top: {top:?}");
        assert!(bottom[0] > 200 && bottom[2] < 60, "blue below: {bottom:?}");
    }

    #[test]
    fn pictures_never_exceed_their_source() {
        let media = media();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("small.jpg");
        halves(&path, 300, 100, 1);
        assert_eq!(
            decode(&media, &path, 2048).unwrap().picture.size(),
            (300, 100)
        );
        assert_eq!(
            decode(&media, &path, 128).unwrap().picture.size(),
            (128, 42)
        );
    }

    #[test]
    fn memory_keeps_the_most_recently_used_within_its_budget() {
        let media = media();
        let picture = |side: u64| {
            let d = metal::TextureDescriptor::new();
            d.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
            d.set_width(side);
            d.set_height(side);
            Image {
                picture: media.picture(media.device().new_texture(&d), Arc::new(())),
                source: (side as u32, side as u32),
                bucket: side as u32,
            }
        };
        let key = |name: &str, bucket| Key {
            path: PathBuf::from(name),
            bucket,
        };
        let mut memory = Memory {
            budget: 3 * 64 * 64 * 4,
            ..Memory::default()
        };
        for name in ["a", "b", "c"] {
            assert!(memory.insert(key(name, 64), picture(64)).is_empty());
        }
        assert!(memory.touch(&key("a", 64)).is_some());
        let gone = memory.insert(key("d", 64), picture(64));
        assert_eq!(gone.len(), 1, "one made room");
        assert!(
            memory.touch(&key("b", 64)).is_none(),
            "the least recently used left"
        );
        assert!(memory.touch(&key("a", 64)).is_some());
        assert_eq!(memory.bytes, 3 * 64 * 64 * 4);
        // The nearest bucket: the smallest at or above, else the largest below.
        memory.budget = usize::MAX;
        memory.insert(key("e", 128), picture(128));
        memory.insert(key("e", 512), picture(512));
        assert_eq!(memory.nearest(Path::new("e"), 256).unwrap().bucket, 512);
        assert_eq!(memory.nearest(Path::new("e"), 1024).unwrap().bucket, 512);
        assert_eq!(memory.nearest(Path::new("e"), 64).unwrap().bucket, 128);
        assert_eq!(memory.forget(Path::new("e")).len(), 2);
        assert!(memory.nearest(Path::new("e"), 64).is_none());
    }

    #[test]
    fn a_request_nobody_waits_for_is_not_decoded() {
        let media = media();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.jpg");
        halves(&path, 64, 64, 1);
        let images = Images::with_budget(&media, DEFAULT_BUDGET, 1);
        // Hold the only worker so the request waits in the queue.
        let (open, gate) = std::sync::mpsc::channel::<()>();
        images.pool.submit(Priority::Now, move || {
            let _ = gate.recv();
        });
        drop(images.request(&path, 64., Priority::Visible, None));
        open.send(()).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        images
            .pool
            .submit(Priority::Prefetch, move || done.send(()).unwrap());
        finished
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(images.stats().decoded, 0, "skipped");
        let kept = images.request(&path, 64., Priority::Visible, None);
        let image = kept
            .wait_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(image.picture.size(), (64, 64));
        assert_eq!(images.stats().decoded, 1);
        let again = images.request(&path, 64., Priority::Visible, None);
        assert!(again.is_ready(), "answered from memory");
        assert_eq!(images.stats().hits, 1);
    }

    #[test]
    fn a_file_that_changes_while_it_decodes_is_decoded_again() {
        let media = media();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("edited.jpg");
        halves(&path, 64, 64, 1);
        // The first decode, once it has read the file, waits for the edit.
        let (read, has_read) = std::sync::mpsc::channel();
        let (edited, edit) = std::sync::mpsc::channel::<()>();
        let edit = Mutex::new(Some(edit));
        let images = Images::with_decoder(
            &media,
            DEFAULT_BUDGET,
            1,
            Box::new(move |media: &Media, path: &Path, bucket: u32| {
                let image = decode(media, path, bucket);
                if let Some(edit) = edit.lock().unwrap().take() {
                    read.send(()).unwrap();
                    edit.recv().unwrap();
                }
                image
            }),
        );
        let wait = std::time::Duration::from_secs(5);
        let before = images.request(&path, 64., Priority::Visible, None);
        has_read.recv_timeout(wait).unwrap();
        halves(&path, 48, 48, 1);
        images.forget(&path);
        let after = images.request(&path, 64., Priority::Visible, None);
        edited.send(()).unwrap();
        let image = after.wait_timeout(wait).unwrap().unwrap();
        assert_eq!(image.source, (48, 48), "asked after the edit");
        let image = before.wait_timeout(wait).unwrap().unwrap();
        assert_eq!(image.source, (48, 48), "asked before, answered after");
        let again = images.request(&path, 64., Priority::Visible, None);
        assert!(again.is_ready(), "answered from memory");
        assert_eq!(again.wait_timeout(wait).unwrap().unwrap().source, (48, 48));
        assert_eq!(images.cached(&path, 64.).unwrap().source, (48, 48));
    }
}
