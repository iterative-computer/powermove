//! The denoiser of a Mac: `native/denoise.mm`, on the queue that draws and with
//! the renderer's own buffers.
use super::{Buffer, Device, Filter, Monitor};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{MTLBuffer, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLResourceOptions};
use std::ffi::{CStr, c_char, c_void};

pub(crate) const BACKEND: crate::oidn::Backend = crate::oidn::Backend::Metal;

pub(crate) fn backend(_: Device) -> crate::oidn::Backend {
    BACKEND
}

unsafe extern "C" {
    fn studioNewDenoiseDevice(queue: *const *mut c_void, force_oidn: bool) -> Device;
    fn studioReleaseDenoiseIdle(device: Device);
    fn studioGetDenoiseError(device: Device, message: *mut *const c_char) -> i32;
    pub(crate) fn studioReleaseDenoiseDevice(device: Device);
    pub(crate) fn studioSyncDenoise(device: Device);
    /// Shares a Metal buffer. Null when it cannot be.
    pub(crate) fn studioNewDenoiseBuffer(device: Device, metal: *mut c_void) -> Buffer;
    pub(crate) fn studioReleaseDenoiseBuffer(buffer: Buffer);
    /// `lightmap`: for light on a surface, without guides.
    pub(crate) fn studioNewDenoiseFilter(device: Device, lightmap: bool) -> Filter;
    pub(crate) fn studioReleaseDenoiseFilter(filter: Filter);
    /// Three floats a pixel. Offset and strides in bytes.
    pub(crate) fn studioSetDenoiseImage(
        filter: Filter, name: *const c_char, buffer: Buffer,
        width: usize, height: usize, offset: usize, pixel_stride: usize, row_stride: usize,
    );
    pub(crate) fn studioUnsetDenoiseImage(filter: Filter, name: *const c_char);
    pub(crate) fn studioCommitDenoise(filter: Filter, hdr: bool, clean_aux: bool, quality: i32, input_scale: f32, max_memory_mb: i32);
    pub(crate) fn studioSetDenoiseMonitor(filter: Filter, monitor: Option<Monitor>, user: *mut c_void);
    /// A Metal buffer of at least `bytes` that the denoiser needs only while it
    /// runs, to use between two of its runs. Null when it has none to lend.
    pub(crate) fn studioDenoiseScratch(device: Device, bytes: usize) -> *mut c_void;
    /// Lets the denoiser write over this private Metal buffer whenever it runs,
    /// rather than keep as much of its own. Null takes it back.
    pub(crate) fn studioLendDenoiseMemory(device: Device, metal: *mut c_void);
    /// Runs after what is already on the queue, and before what follows.
    pub(crate) fn studioExecuteDenoise(filter: Filter);
}

/// The denoiser of a renderer that draws with `queue`.
pub(crate) fn device(_: &wgpu::Device, queue: &wgpu::Queue) -> Result<Device, String> {
    let queue = unsafe { queue.as_hal::<wgpu::hal::api::Metal>() }
        .ok_or("the denoiser needs a Metal queue")?;
    device_on(queue.as_raw() as *const _ as *mut c_void)
}

/// A denoiser on this Metal command queue. `PM_STUDIO_DENOISER=oidn` leaves the
/// work to Open Image Denoise, to compare the two.
pub(crate) fn device_on(queue: *mut c_void) -> Result<Device, String> {
    device_from(queue, std::env::var("PM_STUDIO_DENOISER").is_ok_and(|v| v == "oidn"))
}

fn device_from(queue: *mut c_void, oidn: bool) -> Result<Device, String> {
    // SAFETY: The queue outlives the call, which retains it.
    let device = unsafe { studioNewDenoiseDevice(&queue, oidn) };
    if device.is_null() {
        return Err("OIDN Metal device unavailable (libOpenImageDenoise_device_metal missing)".into());
    }
    if let Err(error) = check(device) {
        unsafe { studioReleaseDenoiseDevice(device) };
        return Err(error);
    }
    Ok(device)
}

/// The error since the last call, with its code.
pub(crate) fn check(device: Device) -> Result<(), String> {
    let mut message = std::ptr::null();
    let code = unsafe { studioGetDenoiseError(device, &mut message) };
    if code == 0 {
        return Ok(());
    }
    let text = if message.is_null() { "".into() } else { unsafe { CStr::from_ptr(message) }.to_string_lossy() };
    Err(format!("Open Image Denoise error {code}: {text}"))
}

/// Let go of the memory between pictures. The next one makes it again.
pub(crate) fn release_idle(device: Device) {
    if !device.is_null() {
        unsafe { studioReleaseDenoiseIdle(device) };
    }
}

/// A denoiser on a queue of its own, for pictures that come from memory.
pub(crate) struct Own {
    pub(crate) device: Device,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
}

impl Own {
    pub(crate) fn new() -> Result<Self, String> {
        let queue = MTLCreateSystemDefaultDevice()
            .and_then(|d| d.newCommandQueue())
            .ok_or("Open Image Denoise Metal device unavailable")?;
        let device = device_on(Retained::as_ptr(&queue) as *mut c_void)?;
        Ok(Self { device, queue })
    }

    /// Memory that the denoiser and this program both read and write.
    pub(crate) fn memory(&self, bytes: usize) -> Option<(Buffer, Memory)> {
        let options = MTLResourceOptions::StorageModeShared;
        let metal = self.queue.device().newBufferWithLength_options(bytes, options)?;
        let raw = unsafe { studioNewDenoiseBuffer(self.device, Retained::as_ptr(&metal) as *mut c_void) };
        (!raw.is_null()).then_some((raw, Memory(metal)))
    }
}

pub(crate) struct Memory(Retained<ProtocolObject<dyn MTLBuffer>>);

impl Memory {
    pub(crate) fn data(&self) -> *mut f32 {
        self.0.contents().as_ptr().cast()
    }
}

/// Retained Metal private buffer shared between wgpu (`accum`/`bgsum`/`gbuf`)
/// and OIDN (`oidnNewSharedBufferFromMetal`) on the same `MTLCommandQueue`.
#[derive(Clone)]
pub(crate) struct SharedBuffer(Retained<ProtocolObject<dyn MTLBuffer>>);

// SAFETY: Exclusive access through &mut Renderer; ObjC retain/release is atomic.
unsafe impl Send for SharedBuffer {}

impl SharedBuffer {
    pub(crate) fn as_raw(&self) -> *mut c_void {
        Retained::as_ptr(&self.0) as *mut c_void
    }
}

/// The denoiser's own memory as a buffer, until it next runs: see
/// `studioDenoiseScratch`.
pub(crate) fn scratch(device: &wgpu::Device, denoiser: Device, desc: &wgpu::BufferDescriptor) -> Option<wgpu::Buffer> {
    // SAFETY: The denoiser returns one of its live buffers, or null. Retained
    // here, on the device that both share. Every pass writes before it reads.
    unsafe {
        let raw = studioDenoiseScratch(denoiser, desc.size as usize);
        let metal = Retained::retain(raw.cast())?;
        let buffer = wgpu::hal::metal::Device::buffer_from_raw(metal, desc.size);
        Some(device.create_buffer_from_hal::<wgpu::hal::api::Metal>(buffer, desc))
    }
}

pub(crate) fn create_shared_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> (wgpu::Buffer, Option<SharedBuffer>) {
    use objc2_metal::{MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandEncoder};
    let desc = wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    };
    // SAFETY: Import only private, non-mappable planes on this same Metal
    // device. Submit a full initialization before the buffer is visible to
    // either consumer. Metal tracks all access on the same ordered queue.
    let mtl = objc2::rc::autoreleasepool(|_| {
        let hal = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }?;
        let raw = hal.raw_device().newBufferWithLength_options(
            size as usize, MTLResourceOptions::StorageModePrivate,
        )?;
        drop(hal);
        let q = unsafe { queue.as_hal::<wgpu::hal::api::Metal>() }?;
        let cmd = q.as_raw().commandBuffer()?;
        let blit = cmd.blitCommandEncoder()?;
        blit.fillBuffer_range_value(&raw, (0..size as usize).into(), 0);
        blit.endEncoding();
        cmd.commit();
        Some(raw)
    });
    if let Some(raw) = mtl {
        let shared = SharedBuffer(raw.clone());
        let hal_buf = unsafe { wgpu::hal::metal::Device::buffer_from_raw(raw, size) };
        let wgpu_buf =
            unsafe { device.create_buffer_from_hal::<wgpu::hal::api::Metal>(hal_buf, &desc) };
        return (wgpu_buf, Some(shared));
    }
    (device.create_buffer(&desc), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::denoise::{Work, commit};

    unsafe extern "C" {
        fn studioDenoiseIsOwn(device: Device) -> bool;
    }

    type Metal = Retained<ProtocolObject<dyn MTLBuffer>>;

    /// Runs one filter over `planes` (color, albedo, normal; four floats a
    /// pixel) and returns what it wrote. `lend`: bytes to lend it.
    fn run(oidn: bool, names: &[&CStr], planes: &[Vec<f32>], (w, h): (usize, usize), quality: i32, lend: usize) -> Vec<f32> {
        let queue = MTLCreateSystemDefaultDevice().unwrap().newCommandQueue().unwrap();
        let buffer = |bytes: usize| -> Metal {
            queue.device().newBufferWithLength_options(bytes, MTLResourceOptions::StorageModeShared).unwrap()
        };
        let raw = |b: &Metal| Retained::as_ptr(b) as *mut c_void;
        let device = device_from(Retained::as_ptr(&queue) as *mut c_void, oidn).unwrap();
        assert_eq!(unsafe { studioDenoiseIsOwn(device) }, !oidn, "the weights in Open Image Denoise were not found");
        let floats = w * h * 4;
        let mut held: Vec<Metal> = planes.iter().map(|plane| {
            let b = buffer(floats * 4);
            unsafe { std::ptr::copy_nonoverlapping(plane.as_ptr(), b.contents().as_ptr().cast(), floats) };
            b
        }).collect();
        held.push(buffer(floats * 4));
        let lent = (lend > 0).then(|| buffer(lend));
        unsafe {
            let filter = studioNewDenoiseFilter(device, false);
            let shared: Vec<_> = held.iter().map(|b| studioNewDenoiseBuffer(device, raw(b))).collect();
            for (name, b) in names.iter().chain(&[c"output"]).zip(&shared) {
                studioSetDenoiseImage(filter, name.as_ptr(), *b, w, h, 0, 16, w * 16);
            }
            commit(filter, if names.len() == 3 { Work::Beauty(true) } else { Work::Alone }, quality, None);
            studioLendDenoiseMemory(device, lent.as_ref().map_or(std::ptr::null_mut(), raw));
            // The second run is of a network made for the first.
            for _ in 0..2 {
                studioExecuteDenoise(filter);
                studioSyncDenoise(device);
                check(device).unwrap();
            }
            studioReleaseDenoiseFilter(filter);
            shared.into_iter().for_each(|b| studioReleaseDenoiseBuffer(b));
            studioReleaseDenoiseDevice(device);
            std::slice::from_raw_parts(held.last().unwrap().contents().as_ptr().cast::<f32>(), floats).to_vec()
        }
    }

    /// Noisy light with a bright spot over two surfaces, and their guides.
    fn picture(w: usize, h: usize) -> [Vec<f32>; 3] {
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        let mut planes = std::array::from_fn(|_| Vec::with_capacity(w * h * 4));
        for i in 0..w * h {
            let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
            let near = x + 0.3 * y > 0.6;
            let spot = 40. * (-((x - 0.3).powi(2) + (y - 0.4).powi(2)) * 900.).exp();
            let light = (0.2 + y + spot) * -2. * (1. - noise() * 0.999).ln();
            let albedo = if near { [0.8, 0.3, 0.1] } else { [0.4, 0.5, 0.6] };
            planes[0].extend(albedo.map(|a| a * light).into_iter().chain([0.]));
            planes[1].extend(albedo.into_iter().chain([0.]));
            planes[2].extend(if near { [0., 0., 1., 0.] } else { [0.6, 0., 0.8, 0.] });
        }
        planes
    }

    /// The same arithmetic with the same weights as Open Image Denoise: what
    /// windows change is the last bit of a half float.
    #[test]
    fn windows_draw_what_open_image_denoise_draws() {
        for (w, h, quality) in [(1312, 720, 5), (1312, 720, 6), (333, 217, 4), (333, 217, 6), (64, 64, 5)] {
            let planes = picture(w, h);
            let names: [&CStr; 3] = [c"color", c"albedo", c"normal"];
            for names in [&names[..], &names[1..2], &names[2..]] {
                let from = names.len() % 3 + usize::from(names[0] == c"normal");
                let planes = &planes[from..][..names.len()];
                let [ours, theirs] = [false, true].map(|oidn| run(oidn, names, planes, (w, h), quality, 0));
                let (mut worst, mut total) = (0f64, 0f64);
                for (a, b) in ours.iter().zip(&theirs) {
                    let off = f64::from((a - b).abs()) / f64::from(b.abs().max(0.05));
                    worst = worst.max(off);
                    total += off;
                }
                let mean = total / ours.len() as f64;
                assert!(worst < 0.02 && mean < 0.001, "{names:?} {w}x{h} q{quality}: worst {worst} mean {mean}");
            }
        }
    }

    #[test]
    fn lent_memory_changes_nothing() {
        let names: [&CStr; 3] = [c"color", c"albedo", c"normal"];
        let size = (640, 480);
        let planes = picture(size.0, size.1);
        let own = run(false, &names, &planes, size, 5, 0);
        for lend in [16, 5 << 20, 64 << 20] {
            assert!(run(false, &names, &planes, size, 5, lend) == own, "{lend} bytes");
        }
    }
}
