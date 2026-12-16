//! Pictures of any other file: Quick Look's thumbnail of its contents (a
//! PDF's first page, a Keynote deck, a 3D model…), or the icon Finder shows
//! for a file Quick Look can't picture, and the file's kind as Finder names
//! it ("PDF document"). Quick Look makes thumbnails on its own threads;
//! they are kept in the disk cache.
use crate::cache::{DiskCache, FileIdentity};
use crate::cg::{self, Bitmap, Format};
use crate::lod;
use crate::pool::{Pool, Priority};
use crate::ticket;
use crate::{Error, Media, Picture, Result, Ticket, Waker};
use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, MessageReceiver, Sel};
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CFRetained, CGFloat, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{
    NSArray, NSError, NSInteger, NSPoint, NSRect, NSSize, NSString, NSUInteger, NSURL,
    NSURLLocalizedTypeDescriptionKey,
};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

#[link(name = "QuickLookThumbnailing", kind = "framework")]
unsafe extern "C" {}

/// How long Quick Look may take over a thumbnail.
const TIMEOUT: Duration = Duration::from_secs(20);
/// Icons have no representation larger than this.
const ICON_MAX: u32 = 1024;

/// A picture of a file.
#[derive(Clone, Debug)]
pub struct Thumbnail {
    pub picture: Picture,
    /// The file's icon rather than a picture of what is in it.
    pub icon: bool,
}

/// What Finder says about a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInfo {
    /// Its kind, as Finder's Get Info names it ("PDF document").
    pub kind: String,
    /// Bytes (0 for a folder).
    pub size: u64,
}

struct Inner {
    media: Media,
    cache: Option<DiskCache>,
}

/// Makes pictures of files. Clones share the workers.
#[derive(Clone)]
pub struct Files {
    inner: Arc<Inner>,
    pool: Arc<Pool>,
}

impl Files {
    /// `cache` keeps Quick Look's thumbnails between runs (`None` keeps
    /// nothing).
    pub fn new(media: &Media, cache: Option<DiskCache>) -> Self {
        Self {
            inner: Arc::new(Inner {
                media: media.clone(),
                cache,
            }),
            pool: Arc::new(Pool::new("storyboard-files", 2)),
        }
    }

    /// A picture of `path` for drawing it `drawn` device pixels on its long
    /// edge: Quick Look's thumbnail, or else the file's icon.
    pub fn thumbnail(
        &self,
        path: &Path,
        drawn: f64,
        priority: Priority,
        waker: Option<Waker>,
    ) -> Ticket<Result<Thumbnail>> {
        let (ticket, promise) = ticket::ticket(waker);
        let inner = self.inner.clone();
        let path = path.to_path_buf();
        let bucket = lod::bucket(drawn);
        self.pool.submit(priority, move || {
            if promise.is_cancelled() {
                return;
            }
            let cancelled = promise.cancelled();
            let result = thumbnail(&inner, &path, bucket, &cancelled);
            promise.fulfil(result);
        });
        ticket
    }

    /// `path`'s kind and size, read on a worker (the file system may be slow).
    pub fn info(&self, path: &Path, waker: Option<Waker>) -> Ticket<Result<FileInfo>> {
        let (ticket, promise) = ticket::ticket(waker);
        let path = path.to_path_buf();
        self.pool.submit(Priority::Visible, move || {
            if !promise.is_cancelled() {
                promise.fulfil(info(&path));
            }
        });
        ticket
    }
}

/// `path`'s kind and size, on the calling thread.
pub fn info(path: &Path) -> Result<FileInfo> {
    let metadata = std::fs::metadata(path).map_err(|e| Error::from_io(path, &e))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: a constant key.
    let key = unsafe { NSURLLocalizedTypeDescriptionKey };
    let kind = url
        .resourceValuesForKeys_error(&NSArray::from_slice(&[key]))
        .ok()
        .and_then(|values| values.objectForKey(key))
        .and_then(|value| value.downcast::<NSString>().ok())
        .map(|kind| kind.to_string())
        .unwrap_or_else(|| "Document".into());
    Ok(FileInfo {
        kind,
        size: if metadata.is_dir() { 0 } else { metadata.len() },
    })
}

fn thumbnail(
    inner: &Inner,
    path: &Path,
    bucket: u32,
    cancelled: &dyn Fn() -> bool,
) -> Result<Thumbnail> {
    let identity = FileIdentity::of(path).map_err(|e| Error::from_io(path, &e))?;
    let entry = inner.cache.as_ref().map(|cache| {
        cache.path(
            "thumbnails",
            &identity.key(&format!("quicklook-{bucket}")),
            "png",
        )
    });
    if let Some(entry) = &entry
        && let Some(bitmap) = cg::read(entry).and_then(|image| cg::bitmap(&image, None))
    {
        return Ok(Thumbnail {
            picture: inner.media.upload(&bitmap),
            icon: false,
        });
    }
    let (bitmap, icon) = match quick_look(path, bucket, cancelled) {
        Ok((image, icon)) => (
            cg::bitmap(&image, None).ok_or_else(|| unpictured(path))?,
            icon,
        ),
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(_) => (self::icon(path, bucket)?, true),
    };
    // Icons come from the system's own cache: only thumbnails are kept.
    if !icon
        && let (Some(cache), Some(entry)) = (&inner.cache, &entry)
        && let Some(image) = bitmap.image()
    {
        let _ = cache.write(entry, |p| cg::write(&image, p, Format::Png));
    }
    Ok(Thumbnail {
        picture: inner.media.upload(&bitmap),
        icon,
    })
}

fn unpictured(path: &Path) -> Error {
    Error::Unreadable {
        path: path.to_path_buf(),
        detail: "Quick Look can’t picture it.".into(),
    }
}

/// Quick Look's best picture of `path` within `bucket` pixels, and whether
/// it is only the file's icon.
fn quick_look(
    path: &Path,
    bucket: u32,
    cancelled: &dyn Fn() -> bool,
) -> Result<(CFRetained<CGImage>, bool)> {
    let (Some(generators), Some(requests)) = (
        AnyClass::get(c"QLThumbnailGenerator"),
        AnyClass::get(c"QLThumbnailGenerationRequest"),
    ) else {
        return Err(unpictured(path));
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let size = CGSize::new(f64::from(bucket), f64::from(bucket));
    // SAFETY: QLThumbnailGenerationRequest's initializer, asking for every
    // representation (Quick Look answers with the best it has).
    let request: Option<Retained<AnyObject>> = unsafe {
        let allocated: Allocated<AnyObject> = msg_send![requests, alloc];
        msg_send![
            allocated,
            initWithFileAtURL: &*url,
            size: size,
            scale: 1.0 as CGFloat,
            representationTypes: NSUInteger::MAX
        ]
    };
    // SAFETY: the shared generator, which may be used from any thread.
    let generator: Option<Retained<AnyObject>> = unsafe { msg_send![generators, sharedGenerator] };
    let (Some(request), Some(generator)) = (request, generator) else {
        return Err(unpictured(path));
    };
    let (sender, answer) = mpsc::channel();
    let block = RcBlock::new(move |representation: *mut AnyObject, _: *mut NSError| {
        // SAFETY: Quick Look passes a QLThumbnailRepresentation or null.
        let picture = unsafe { representation.as_ref() }.and_then(|r| {
            // SAFETY: the representation's CGImage (not retained for us) and
            // its type (0 is QLThumbnailRepresentationTypeIcon; `type` is a
            // keyword, so its selector is spelled out).
            let (image, kind): (*mut CGImage, NSInteger) = unsafe {
                (
                    msg_send![r, CGImage],
                    r.send_message(Sel::register(c"type"), ()),
                )
            };
            // SAFETY: a live image, retained before the block returns.
            NonNull::new(image).map(|image| (unsafe { CFRetained::retain(image) }, kind == 0))
        });
        let _ = sender.send(picture);
    });
    // SAFETY: a request and a completion block Quick Look copies.
    unsafe {
        let _: () = msg_send![&*generator, generateBestRepresentationForRequest: &*request, completionHandler: &*block];
    }
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match answer.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(picture)) => return Ok(picture),
            Ok(None) | Err(RecvTimeoutError::Disconnected) => return Err(unpictured(path)),
            Err(RecvTimeoutError::Timeout) => {
                let stop = cancelled();
                if stop || Instant::now() > deadline {
                    // SAFETY: the request made above.
                    unsafe {
                        let _: () = msg_send![&*generator, cancelRequest: &*request];
                    }
                    return Err(if stop {
                        Error::Cancelled
                    } else {
                        unpictured(path)
                    });
                }
            }
        }
    }
}

/// The icon Finder shows for `path`, square, at most `ICON_MAX` pixels.
fn icon(path: &Path, bucket: u32) -> Result<Bitmap> {
    let side = bucket.min(ICON_MAX) as usize;
    let icon =
        NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&path.to_string_lossy()));
    let mut rect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(side as f64, side as f64));
    // SAFETY: the rect picks the representation; no context or hints.
    let image = unsafe { icon.CGImageForProposedRect_context_hints(&mut rect, None, None) }
        .ok_or_else(|| unpictured(path))?;
    cg::bitmap(&image, Some((side, side))).ok_or_else(|| unpictured(path))
}
