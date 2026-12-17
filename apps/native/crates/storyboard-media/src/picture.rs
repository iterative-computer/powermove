//! Pictures on the caller's GPU, ready for GPUI's `NativeTexture`.
use crate::cg::Bitmap;
use std::any::Any;
use std::fmt;
use std::sync::{Arc, OnceLock};

/// Whatever keeps a picture's pixels alive (a decoded video buffer, its
/// texture cache entry). Hand it to GPUI with the texture, as the
/// `NativeTexture`'s lease, so a frame lives until the GPU has sampled it.
pub type Lease = Arc<dyn Any + Send + Sync>;

/// A picture GPUI can paint: a BGRA8Unorm texture on the caller's device,
/// premultiplied, display-encoded sRGB and top-down, whose `event` (on the
/// same device) is already at `value`: the pixels were made on the CPU or
/// by VideoToolbox before the picture was handed over, so no GPU wait is
/// ever pending. Cloning shares the texture.
///
/// ```ignore
/// #[derive(Debug)]
/// struct MediaLease(pm_storyboard_media::Lease);
/// impl gpui::TextureLease for MediaLease {
///     fn gpu_completed(&self, _: bool) {}
/// }
/// let texture = gpui::NativeTexture::new(
///     picture.texture.clone(),
///     picture.event.clone(),
///     picture.value,
///     Arc::new(MediaLease(picture.lease.clone())),
/// )?;
/// window.paint_texture(bounds, texture);
/// ```
#[derive(Clone)]
pub struct Picture {
    pub texture: metal::Texture,
    pub event: metal::Event,
    pub value: u64,
    pub lease: Lease,
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Picture")
            .field("width", &self.width())
            .field("height", &self.height())
            .finish_non_exhaustive()
    }
}

impl Picture {
    pub fn width(&self) -> u32 {
        self.texture.width() as u32
    }

    pub fn height(&self) -> u32 {
        self.texture.height() as u32
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width(), self.height())
    }

    /// The bytes its pixels take on the GPU.
    pub fn bytes(&self) -> usize {
        self.width() as usize * self.height() as usize * 4
    }
}

/// The device pictures are made on and the services that make them. One
/// per process (it is cheap to clone): players share its playback threads.
#[derive(Clone)]
pub struct Media {
    pub(crate) shared: Arc<Shared>,
}

pub(crate) struct Shared {
    pub(crate) device: metal::Device,
    /// An event signalled once at creation: every picture waits on it at
    /// value 1, which has already happened. A plain event, signalled by a
    /// command buffer: a shared event made by `new_shared_event` reports
    /// no device, and GPUI refuses an event from another device than its
    /// texture's.
    pub(crate) event: metal::Event,
    pub(crate) players: OnceLock<Arc<crate::player::Hub>>,
}

impl fmt::Debug for Media {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Media")
            .field("device", &self.shared.device.name())
            .finish_non_exhaustive()
    }
}

impl Media {
    /// Media for pictures on `device`: the one GPUI renders with.
    pub fn new(device: &metal::DeviceRef) -> Self {
        let event = device.new_event();
        let queue = device.new_command_queue();
        let command = queue.new_command_buffer();
        command.encode_signal_event(&event, 1);
        command.commit();
        command.wait_until_completed();
        Self {
            shared: Arc::new(Shared {
                device: device.to_owned(),
                event,
                players: OnceLock::new(),
            }),
        }
    }

    /// Media on the system's default device, for tools and tests.
    pub fn system_default() -> Option<Self> {
        metal::Device::system_default().map(|d| Self::new(&d))
    }

    pub fn device(&self) -> &metal::DeviceRef {
        &self.shared.device
    }

    pub(crate) fn picture(&self, texture: metal::Texture, lease: Lease) -> Picture {
        Picture {
            texture,
            event: self.shared.event.clone(),
            value: 1,
            lease,
        }
    }

    /// A texture holding `bitmap`'s pixels (one copy, on the calling
    /// thread: the GPU shares this memory).
    pub(crate) fn upload(&self, bitmap: &Bitmap) -> Picture {
        let device = &self.shared.device;
        let d = metal::TextureDescriptor::new();
        d.set_texture_type(metal::MTLTextureType::D2);
        d.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
        d.set_width(bitmap.width as u64);
        d.set_height(bitmap.height as u64);
        d.set_usage(metal::MTLTextureUsage::ShaderRead);
        d.set_storage_mode(if device.has_unified_memory() {
            metal::MTLStorageMode::Shared
        } else {
            metal::MTLStorageMode::Managed
        });
        let texture = device.new_texture(&d);
        texture.replace_region(
            metal::MTLRegion::new_2d(0, 0, bitmap.width as u64, bitmap.height as u64),
            0,
            bitmap.bytes.as_ptr().cast(),
            (bitmap.width * 4) as u64,
        );
        self.picture(texture, Arc::new(()))
    }

    /// Reads a picture's pixels back (BGRA, premultiplied): for tests and
    /// tools; the canvas never reads pictures.
    pub fn read_pixels(&self, picture: &Picture) -> Vec<u8> {
        let (w, h) = (picture.width() as usize, picture.height() as usize);
        let mut bytes = vec![0u8; w * h * 4];
        let device = &self.shared.device;
        let shared = picture.texture.storage_mode() == metal::MTLStorageMode::Shared;
        let source = if shared {
            picture.texture.clone()
        } else {
            let d = metal::TextureDescriptor::new();
            d.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
            d.set_width(w as u64);
            d.set_height(h as u64);
            d.set_storage_mode(metal::MTLStorageMode::Shared);
            let copy = device.new_texture(&d);
            let queue = device.new_command_queue();
            let command = queue.new_command_buffer();
            let blit = command.new_blit_command_encoder();
            blit.copy_from_texture(
                &picture.texture,
                0,
                0,
                metal::MTLOrigin { x: 0, y: 0, z: 0 },
                metal::MTLSize::new(w as u64, h as u64, 1),
                &copy,
                0,
                0,
                metal::MTLOrigin { x: 0, y: 0, z: 0 },
            );
            blit.end_encoding();
            command.commit();
            command.wait_until_completed();
            copy
        };
        source.get_bytes(
            bytes.as_mut_ptr().cast(),
            (w * 4) as u64,
            metal::MTLRegion::new_2d(0, 0, w as u64, h as u64),
            0,
        );
        bytes
    }
}
