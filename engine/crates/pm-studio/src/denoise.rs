//! Open Image Denoise's networks on Metal, in windows (`native/denoise.mm`).
//! Where they cannot run, the same calls go to Open Image Denoise itself.
use std::ffi::{CStr, c_char, c_void};

pub(crate) type Device = *mut c_void;
pub(crate) type Filter = *mut c_void;
pub(crate) type Buffer = *mut c_void;
pub(crate) type Monitor = unsafe extern "C" fn(*mut c_void, f64) -> bool;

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
    fn studioCommitDenoise(filter: Filter, hdr: bool, clean_aux: bool, quality: i32, input_scale: f32, max_memory_mb: i32);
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

/// A denoiser on this Metal command queue. `PM_STUDIO_DENOISER=oidn` leaves the
/// work to Open Image Denoise, to compare the two.
pub(crate) fn device(queue: *mut c_void) -> Result<Device, String> {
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

/// What a filter does with its images.
#[derive(Clone, Copy)]
pub(crate) enum Work {
    /// Beauty, with guides that are clean if `true`.
    Beauty(bool),
    /// An albedo or normal guide by itself, or a light map.
    Alone,
}

/// Quality: 4 fast, 5 balanced, 6 high. `max_memory_mb` only reaches Open Image Denoise.
pub(crate) unsafe fn commit(filter: Filter, work: Work, quality: i32, max_memory_mb: Option<i32>) {
    let (hdr, clean) = match work {
        Work::Beauty(clean) => (true, clean),
        Work::Alone => (false, false),
    };
    unsafe { studioCommitDenoise(filter, hdr, clean, quality, f32::NAN, max_memory_mb.unwrap_or(-1)) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::{rc::Retained, runtime::ProtocolObject};
    use objc2_metal::{MTLBuffer, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLResourceOptions};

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
