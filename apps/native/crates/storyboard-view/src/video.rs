//! A footage element's inline playback: AVPlayer decodes in the background,
//! an AVPlayerItemVideoOutput hands over each new frame as a BGRA buffer
//! colour-managed to SDR sRGB (VideoToolbox tone-maps HLG and Dolby Vision
//! iPhone footage on the way), and a Metal texture cache wraps that buffer
//! as a texture GPUI samples in place: no copy, no CPU pixels.
use gpui::{NativeTexture, TextureLease};
use objc2::{AnyThread, MainThreadMarker, rc::Retained, runtime::{AnyObject, ProtocolObject}};
use objc2_av_foundation::{
    AVMediaTypeVideo, AVPlayer, AVPlayerActionAtItemEnd, AVPlayerItem, AVPlayerItemVideoOutput, AVURLAsset,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::CMTime;
use objc2_core_video::{
    CVMetalTexture, CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBuffer,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
    kCVPixelBufferHeightKey, kCVReturnSuccess,
};
use objc2_foundation::{NSCopying, NSDictionary, NSNumber, NSString, NSURL};
use objc2_metal::{MTLDevice, MTLPixelFormat};
use std::{path::Path, ptr::NonNull, sync::Arc};

unsafe extern "C" {
    fn CACurrentMediaTime() -> f64;
}

/// Host seconds now, the clock the video output's item times follow.
pub fn now() -> f64 {
    // SAFETY: a QuartzCore clock read with no arguments.
    unsafe { CACurrentMediaTime() }
}

/// A clip's picture size as it shows (its rotation applied), from its
/// first video track; none for a file with no picture.
pub fn natural_size(path: &Path) -> Option<(u32, u32)> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: synchronous AVFoundation reads of a local file's first track.
    unsafe {
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        #[allow(deprecated)]
        let tracks = asset.tracksWithMediaType(AVMediaTypeVideo?);
        let track = tracks.firstObject()?;
        let size = track.naturalSize();
        let t = track.preferredTransform();
        let (w, h) = (size.width.abs(), size.height.abs());
        let (w, h) = if t.b.abs() > 0.5 && t.c.abs() > 0.5 { (h, w) } else { (w, h) };
        (w >= 1. && h >= 1.).then(|| (w.round() as u32, h.round() as u32))
    }
}

/// `kCVPixelFormatType_32BGRA`.
const BGRA: u32 = u32::from_be_bytes(*b"BGRA");

/// Textures for the frames of every player on one device.
pub struct TextureCache {
    cache: CFRetained<CVMetalTextureCache>,
    event: metal::Event,
}

impl TextureCache {
    pub fn new(device: &metal::Device) -> Option<Self> {
        use foreign_types::ForeignType;
        // SAFETY: the metal crate's device is a live MTLDevice; the cache
        // retains it.
        let mtl: &ProtocolObject<dyn MTLDevice> =
            unsafe { &*(device.as_ptr() as *const ProtocolObject<dyn MTLDevice>) };
        let mut out: *mut CVMetalTextureCache = std::ptr::null_mut();
        // SAFETY: default allocator and attributes; `out` is written on success.
        let status = unsafe {
            CVMetalTextureCache::create(None, None, mtl, None, NonNull::from(&mut out))
        };
        if status != kCVReturnSuccess || out.is_null() {
            return None;
        }
        // SAFETY: created above with +1.
        let cache = unsafe { CFRetained::from_raw(NonNull::new_unchecked(out)) };
        // Frames come from VideoToolbox, already complete when handed over:
        // the event GPUI waits on is signalled once, up front.
        let event = device.new_event();
        let queue = device.new_command_queue();
        let signal = queue.new_command_buffer();
        signal.encode_signal_event(&event, 1);
        signal.commit();
        signal.wait_until_completed();
        Some(Self { cache, event })
    }
}

/// What keeps a frame's buffer alive while the GPU samples it.
struct FrameLease {
    _buffer: Retained<CVPixelBuffer>,
    _texture: CFRetained<CVMetalTexture>,
}
impl std::fmt::Debug for FrameLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FrameLease")
    }
}
// SAFETY: CoreVideo buffers and textures are reference counted and may be
// released on any thread; nothing else touches them through the lease.
unsafe impl Send for FrameLease {}
unsafe impl Sync for FrameLease {}
impl TextureLease for FrameLease {
    fn gpu_completed(&self, _succeeded: bool) {}
}

/// One clip playing inline.
pub struct Player {
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    output: Retained<AVPlayerItemVideoOutput>,
    duration: f64,
    frame: Option<Arc<NativeTexture>>,
    /// Frames handed to the canvas since the player started.
    pub frames: u64,
}

impl Player {
    /// Opens `path` muted and looping, its frames `width` × `height`
    /// pixels (VideoToolbox scales on the way, so a small tile never
    /// carries 4K frames).
    pub fn open(path: &Path, width: u32, height: u32, mtm: MainThreadMarker) -> Option<Self> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        // SAFETY: plain AVFoundation construction with valid arguments.
        unsafe {
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            let item = AVPlayerItem::playerItemWithAsset(&asset, mtm);
            let output = AVPlayerItemVideoOutput::initWithOutputSettings(
                AVPlayerItemVideoOutput::alloc(),
                Some(&output_settings(width, height)),
            );
            item.addOutput(&output);
            let player = AVPlayer::playerWithPlayerItem(Some(&item), mtm);
            player.setMuted(true);
            player.setActionAtItemEnd(AVPlayerActionAtItemEnd::None);
            player.play();
            Some(Self {
                player,
                item,
                output,
                // Read from the item once it has loaded: asking the asset
                // here would load it on the main thread (a 70 ms frame).
                duration: f64::NAN,
                frame: None,
                frames: 0,
            })
        }
    }

    /// The newest frame for the display at host time `at`; the same
    /// texture as last time when nothing new was decoded.
    pub fn poll(&mut self, at: f64, cache: &TextureCache) -> Option<Arc<NativeTexture>> {
        // SAFETY: AVFoundation queries on a live output.
        unsafe {
            let time = self.output.itemTimeForHostTime(at);
            if !self.duration.is_finite() {
                let d = self.item.duration().seconds();
                if d.is_finite() && d > 0. {
                    self.duration = d;
                }
            }
            if self.duration.is_finite() && time.seconds() >= self.duration - 0.05 {
                // The completion form needs blocks; nothing waits on the seek.
                #[allow(deprecated)]
                self.item.seekToTime(CMTime::with_seconds(0., 600));
            }
            if self.output.hasNewPixelBufferForItemTime(time)
                && let Some(buffer) = self
                    .output
                    .copyPixelBufferForItemTime_itemTimeForDisplay(time, std::ptr::null_mut())
                && let Some(texture) = wrap(buffer, cache)
            {
                self.frame = Some(texture);
                self.frames += 1;
            }
        }
        self.frame.clone()
    }

    /// Plays on from where it paused.
    pub fn resume(&self) {
        // SAFETY: a live player.
        unsafe { self.player.play() }
    }

    pub fn is_playing(&self) -> bool {
        // SAFETY: a live player.
        unsafe { self.player.rate() != 0. }
    }

    /// Where playback stands, in seconds, and the clip's length.
    pub fn progress(&self) -> (f64, f64) {
        // SAFETY: a live item.
        (unsafe { self.item.currentTime().seconds() }, self.duration)
    }

    pub fn pause(&self) {
        // SAFETY: a live player.
        unsafe { self.player.pause() }
    }
}

fn output_settings(width: u32, height: u32) -> Retained<NSDictionary<NSString, AnyObject>> {
    use objc2_av_foundation::{
        AVVideoColorPrimariesKey, AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPropertiesKey,
        AVVideoTransferFunctionKey, AVVideoTransferFunction_IEC_sRGB, AVVideoYCbCrMatrixKey,
        AVVideoYCbCrMatrix_ITU_R_709_2,
    };
    let cf = |s: &'static objc2_core_foundation::CFString| -> &'static NSString {
        // SAFETY: CFString and NSString are toll-free bridged.
        unsafe { &*(s as *const objc2_core_foundation::CFString as *const NSString) }
    };
    // SAFETY: AVFoundation's constant keys, present on every supported macOS.
    unsafe {
        let colour = NSDictionary::<NSString, AnyObject>::from_retained_objects(
            &[
                AVVideoColorPrimariesKey.unwrap(),
                AVVideoTransferFunctionKey.unwrap(),
                AVVideoYCbCrMatrixKey.unwrap(),
            ],
            &[
                Retained::cast_unchecked::<AnyObject>(
                    AVVideoColorPrimaries_ITU_R_709_2.unwrap().copy(),
                ),
                Retained::cast_unchecked::<AnyObject>(
                    AVVideoTransferFunction_IEC_sRGB.unwrap().copy(),
                ),
                Retained::cast_unchecked::<AnyObject>(AVVideoYCbCrMatrix_ITU_R_709_2.unwrap().copy()),
            ],
        );
        let surface = NSDictionary::<NSString, AnyObject>::new();
        NSDictionary::from_retained_objects(
            &[
                cf(kCVPixelBufferPixelFormatTypeKey),
                cf(kCVPixelBufferMetalCompatibilityKey),
                cf(kCVPixelBufferIOSurfacePropertiesKey),
                cf(kCVPixelBufferWidthKey),
                cf(kCVPixelBufferHeightKey),
                AVVideoColorPropertiesKey.unwrap(),
            ],
            &[
                Retained::cast_unchecked::<AnyObject>(NSNumber::new_u32(BGRA)),
                Retained::cast_unchecked::<AnyObject>(NSNumber::new_bool(true)),
                Retained::cast_unchecked::<AnyObject>(surface),
                Retained::cast_unchecked::<AnyObject>(NSNumber::new_u32(width)),
                Retained::cast_unchecked::<AnyObject>(NSNumber::new_u32(height)),
                Retained::cast_unchecked::<AnyObject>(colour),
            ],
        )
    }
}

/// The buffer as a texture GPUI samples in place.
fn wrap(buffer: Retained<CVPixelBuffer>, cache: &TextureCache) -> Option<Arc<NativeTexture>> {
    use foreign_types::ForeignType;
    let (width, height) = (CVPixelBufferGetWidth(&buffer), CVPixelBufferGetHeight(&buffer));
    let mut out: *mut CVMetalTexture = std::ptr::null_mut();
    // SAFETY: an IOSurface-backed BGRA buffer and a cache on the same device.
    let status = unsafe {
        CVMetalTextureCache::create_texture_from_image(
            None,
            &cache.cache,
            &buffer,
            None,
            MTLPixelFormat::BGRA8Unorm,
            width,
            height,
            0,
            NonNull::from(&mut out),
        )
    };
    if status != kCVReturnSuccess || out.is_null() {
        return None;
    }
    // SAFETY: created above with +1.
    let cv_texture = unsafe { CFRetained::from_raw(NonNull::new_unchecked(out)) };
    let mtl = CVMetalTextureGetTexture(&cv_texture)?;
    // SAFETY: `into_raw` hands the +1 retain to the metal crate's owner.
    let texture = unsafe { metal::Texture::from_ptr(Retained::into_raw(mtl).cast()) };
    let event = cache.event.clone();
    NativeTexture::new(
        texture,
        event,
        1,
        Arc::new(FrameLease {
            _buffer: buffer,
            _texture: cv_texture,
        }),
    )
    .ok()
}
