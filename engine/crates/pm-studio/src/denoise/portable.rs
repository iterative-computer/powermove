//! Open Image Denoise itself, where there is no Metal. On a graphics card it
//! runs there (CUDA, HIP, SYCL), in the memory the renderer drew into. Where
//! the renderer draws on the processor so does it, with copies of the images.
//!
//! What a filter reads was drawn before it runs and what it wrote is there
//! before anything later reads it, as on a Mac, by waiting.
#![allow(non_snake_case, reason = "the names native/denoise.mm has")]
use super::{Buffer, Device, Filter, Monitor};
use ash::vk;
use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_void};
use std::ops::Range;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::Arc;

pub(crate) const BACKEND: crate::oidn::Backend = crate::oidn::Backend::Card;

const CPU: i32 = 1;
const CUDA: i32 = 3;
const FLOAT3: i32 = 3;
const HOST: i32 = 1;
/// An opaque descriptor of memory that one buffer has to itself.
const OWN_OPAQUE_FD: u32 = 1 | 1 << 30;

type Oidn = *mut c_void;

unsafe extern "C" {
    fn oidnNewDevice(kind: i32) -> Oidn;
    fn oidnNewDeviceByUUID(uuid: *const u8) -> Oidn;
    fn oidnCommitDevice(device: Oidn);
    fn oidnReleaseDevice(device: Oidn);
    fn oidnSyncDevice(device: Oidn);
    fn oidnGetDeviceError(device: Oidn, message: *mut *const c_char) -> i32;
    fn oidnNewBufferWithStorage(device: Oidn, bytes: usize, storage: i32) -> Oidn;
    fn oidnNewSharedBufferFromFD(device: Oidn, kind: u32, fd: i32, bytes: usize) -> Oidn;
    fn oidnGetBufferData(buffer: Oidn) -> *mut c_void;
    fn oidnReleaseBuffer(buffer: Oidn);
    fn oidnNewFilter(device: Oidn, kind: *const c_char) -> Oidn;
    fn oidnReleaseFilter(filter: Oidn);
    fn oidnSetFilterImage(
        filter: Oidn, name: *const c_char, buffer: Oidn, format: i32,
        width: usize, height: usize, offset: usize, pixel_stride: usize, row_stride: usize,
    );
    fn oidnSetSharedFilterImage(
        filter: Oidn, name: *const c_char, data: *mut c_void, format: i32,
        width: usize, height: usize, offset: usize, pixel_stride: usize, row_stride: usize,
    );
    fn oidnUnsetFilterImage(filter: Oidn, name: *const c_char);
    fn oidnSetFilterBool(filter: Oidn, name: *const c_char, value: bool);
    fn oidnSetFilterInt(filter: Oidn, name: *const c_char, value: i32);
    fn oidnSetFilterFloat(filter: Oidn, name: *const c_char, value: f32);
    fn oidnSetFilterProgressMonitorFunction(filter: Oidn, monitor: Option<Monitor>, user: *mut c_void);
    fn oidnCommitFilter(filter: Oidn);
    fn oidnExecuteFilter(filter: Oidn);
}

/// Behind a [`Device`].
struct Denoiser {
    oidn: Oidn,
    /// Who draws. `None` for pictures that come from memory.
    renderer: Option<(wgpu::Device, wgpu::Queue)>,
    /// What went wrong outside Open Image Denoise.
    failed: RefCell<Option<String>>,
    /// Where images pass between the renderer and the processor.
    staging: RefCell<Option<wgpu::Buffer>>,
}

/// Behind a [`Buffer`].
enum Held {
    /// The denoiser's name for it.
    Oidn(Oidn),
    /// The renderer's, and a copy.
    Copy(Rc<Copied>),
}

struct Copied {
    shared: Arc<Shared>,
    host: RefCell<Vec<u8>>,
}

/// Behind a [`Filter`].
struct Network {
    denoiser: *const Denoiser,
    oidn: Oidn,
    images: RefCell<Vec<(CString, Image)>>,
}

struct Image {
    buffer: Rc<Copied>,
    /// What of the buffer it covers, and whether it leaves gaps in it.
    bytes: Range<usize>,
    gaps: bool,
}

/// A buffer of the renderer's that the denoiser reads and writes.
#[derive(Clone)]
pub(crate) struct SharedBuffer(Arc<Shared>);

struct Shared {
    buffer: wgpu::Buffer,
    /// Its memory, for another library on the same card.
    memory: Option<(OwnedFd, u64)>,
}

impl SharedBuffer {
    pub(crate) fn as_raw(&self) -> *mut c_void {
        Arc::as_ptr(&self.0) as *mut c_void
    }
}

/// `PM_STUDIO_OIDN_DEVICE=cpu` leaves the card out of it, to compare the two.
fn on_card(device: &wgpu::Device) -> bool {
    device.adapter_info().device_type != wgpu::DeviceType::Cpu
        && !std::env::var("PM_STUDIO_OIDN_DEVICE").is_ok_and(|v| v == "cpu")
}

/// Where the denoiser of a renderer runs.
pub(crate) fn backend(device: Device) -> crate::oidn::Backend {
    match unsafe { &(*device.cast::<Denoiser>()).renderer } {
        Some((device, _)) if !on_card(device) => crate::oidn::Backend::Cpu,
        _ => BACKEND,
    }
}

fn open(oidn: Oidn, renderer: Option<(wgpu::Device, wgpu::Queue)>, name: &str) -> Result<Device, String> {
    if oidn.is_null() {
        return Err(format!("Open Image Denoise has no device for {name}"));
    }
    unsafe { oidnCommitDevice(oidn) };
    let device: Device = Box::into_raw(Box::new(Denoiser {
        oidn,
        renderer,
        failed: RefCell::default(),
        staging: RefCell::default(),
    }))
    .cast();
    check(device).inspect_err(|_| unsafe { studioReleaseDenoiseDevice(device) })?;
    Ok(device)
}

/// The denoiser of a renderer that draws with `queue`.
pub(crate) fn device(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Device, String> {
    let oidn = if on_card(device) {
        let uuid = uuid(device).ok_or("the renderer isn't on Vulkan")?;
        unsafe { oidnNewDeviceByUUID(uuid.as_ptr()) }
    } else {
        unsafe { oidnNewDevice(CPU) }
    };
    open(oidn, Some((device.clone(), queue.clone())), &device.adapter_info().name)
}

/// Which card it is: a machine may have more than one.
fn uuid(device: &wgpu::Device) -> Option<[u8; vk::UUID_SIZE]> {
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let mut id = vk::PhysicalDeviceIDProperties::default();
    let mut all = vk::PhysicalDeviceProperties2::default().push_next(&mut id);
    let instance = hal.shared_instance().raw_instance();
    unsafe { instance.get_physical_device_properties2(hal.raw_physical_device(), &mut all) };
    Some(id.device_uuid)
}

/// The error since the last call, with its code.
pub(crate) fn check(device: Device) -> Result<(), String> {
    let denoiser = unsafe { &*device.cast::<Denoiser>() };
    if let Some(error) = denoiser.failed.take() {
        return Err(error);
    }
    let mut message = std::ptr::null();
    let code = unsafe { oidnGetDeviceError(denoiser.oidn, &mut message) };
    if code == 0 {
        return Ok(());
    }
    let text = if message.is_null() { "".into() } else { unsafe { CStr::from_ptr(message) }.to_string_lossy() };
    Err(format!("Open Image Denoise error {code}: {text}"))
}

/// Let go of the memory between pictures. The next one makes it again.
pub(crate) fn release_idle(device: Device) {
    if let Some(denoiser) = unsafe { device.cast::<Denoiser>().as_ref() } {
        denoiser.staging.take();
    }
}

/// The denoiser has no memory to lend: see `native/denoise.mm`.
pub(crate) fn scratch(_: &wgpu::Device, _: Device, _: &wgpu::BufferDescriptor) -> Option<wgpu::Buffer> {
    None
}

pub(crate) unsafe fn studioLendDenoiseMemory(_: Device, _: *mut c_void) {}

pub(crate) unsafe fn studioReleaseDenoiseDevice(device: Device) {
    let denoiser = unsafe { Box::from_raw(device.cast::<Denoiser>()) };
    unsafe { oidnReleaseDevice(denoiser.oidn) };
}

pub(crate) unsafe fn studioSyncDenoise(device: Device) {
    unsafe { oidnSyncDevice((*device.cast::<Denoiser>()).oidn) };
}

/// `shared` is a [`SharedBuffer::as_raw`]. Null when it cannot be shared.
pub(crate) unsafe fn studioNewDenoiseBuffer(device: Device, shared: *mut c_void) -> Buffer {
    let denoiser = unsafe { &*device.cast::<Denoiser>() };
    let shared = unsafe {
        Arc::increment_strong_count(shared.cast_const().cast::<Shared>());
        Arc::from_raw(shared.cast_const().cast::<Shared>())
    };
    let held = match &shared.memory {
        Some((fd, bytes)) => {
            let Ok(fd) = fd.try_clone() else { return std::ptr::null_mut() };
            let oidn = unsafe {
                oidnNewSharedBufferFromFD(denoiser.oidn, OWN_OPAQUE_FD, fd.as_raw_fd(), *bytes as usize)
            };
            if oidn.is_null() {
                return std::ptr::null_mut();
            }
            // It is the denoiser's now.
            std::mem::forget(fd);
            Held::Oidn(oidn)
        }
        None => {
            let host = RefCell::new(vec![0; shared.buffer.size() as usize]);
            Held::Copy(Rc::new(Copied { shared, host }))
        }
    };
    Box::into_raw(Box::new(held)).cast()
}

pub(crate) unsafe fn studioReleaseDenoiseBuffer(buffer: Buffer) {
    if let Held::Oidn(oidn) = *unsafe { Box::from_raw(buffer.cast::<Held>()) } {
        unsafe { oidnReleaseBuffer(oidn) };
    }
}

/// `lightmap`: for light on a surface, without guides.
pub(crate) unsafe fn studioNewDenoiseFilter(device: Device, lightmap: bool) -> Filter {
    let denoiser = device.cast::<Denoiser>().cast_const();
    let kind = if lightmap { c"RTLightmap" } else { c"RT" };
    let oidn = unsafe { oidnNewFilter((*denoiser).oidn, kind.as_ptr()) };
    if oidn.is_null() {
        return oidn;
    }
    Box::into_raw(Box::new(Network { denoiser, oidn, images: RefCell::default() })).cast()
}

pub(crate) unsafe fn studioReleaseDenoiseFilter(filter: Filter) {
    let network = unsafe { Box::from_raw(filter.cast::<Network>()) };
    unsafe { oidnReleaseFilter(network.oidn) };
}

/// Three floats a pixel. Offset and strides in bytes.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn studioSetDenoiseImage(
    filter: Filter, name: *const c_char, buffer: Buffer,
    width: usize, height: usize, offset: usize, pixel_stride: usize, row_stride: usize,
) {
    let network = unsafe { &*filter.cast::<Network>() };
    match unsafe { &*buffer.cast::<Held>() } {
        Held::Oidn(oidn) => unsafe {
            oidnSetFilterImage(network.oidn, name, *oidn, FLOAT3, width, height, offset, pixel_stride, row_stride);
        },
        Held::Copy(copied) => {
            let bytes = offset..offset + (height - 1) * row_stride + width * pixel_stride;
            let mut host = copied.host.borrow_mut();
            let bytes = bytes.start..bytes.end.min(host.len());
            unsafe {
                oidnSetSharedFilterImage(
                    network.oidn, name, host.as_mut_ptr().cast(), FLOAT3,
                    width, height, offset, pixel_stride, row_stride,
                );
            }
            let gaps = pixel_stride != 12 || row_stride != width * 12;
            let image = Image { buffer: copied.clone(), bytes, gaps };
            let name = unsafe { CStr::from_ptr(name) };
            let mut images = network.images.borrow_mut();
            images.retain(|(known, _)| known.as_c_str() != name);
            images.push((name.to_owned(), image));
        }
    }
}

pub(crate) unsafe fn studioUnsetDenoiseImage(filter: Filter, name: *const c_char) {
    let network = unsafe { &*filter.cast::<Network>() };
    unsafe { oidnUnsetFilterImage(network.oidn, name) };
    let name = unsafe { CStr::from_ptr(name) };
    network.images.borrow_mut().retain(|(known, _)| known.as_c_str() != name);
}

pub(crate) unsafe fn studioCommitDenoise(
    filter: Filter, hdr: bool, clean_aux: bool, quality: i32, input_scale: f32, max_memory_mb: i32,
) {
    unsafe {
        let oidn = (*filter.cast::<Network>()).oidn;
        if hdr {
            oidnSetFilterBool(oidn, c"hdr".as_ptr(), true);
            oidnSetFilterBool(oidn, c"cleanAux".as_ptr(), clean_aux);
            oidnSetFilterFloat(oidn, c"inputScale".as_ptr(), input_scale);
        }
        oidnSetFilterInt(oidn, c"quality".as_ptr(), quality);
        if max_memory_mb >= 0 {
            oidnSetFilterInt(oidn, c"maxMemoryMB".as_ptr(), max_memory_mb);
        }
        oidnCommitFilter(oidn);
    }
}

pub(crate) unsafe fn studioSetDenoiseMonitor(filter: Filter, monitor: Option<Monitor>, user: *mut c_void) {
    unsafe { oidnSetFilterProgressMonitorFunction((*filter.cast::<Network>()).oidn, monitor, user) };
}

/// Runs after what is already on the queue, and before what follows.
pub(crate) unsafe fn studioExecuteDenoise(filter: Filter) {
    let network = unsafe { &*filter.cast::<Network>() };
    let denoiser = unsafe { &*network.denoiser };
    if let Err(error) = denoiser.run(network) {
        denoiser.failed.replace(Some(format!("the denoiser: {error}")));
    }
}

impl Denoiser {
    fn run(&self, network: &Network) -> Result<(), String> {
        let images = network.images.borrow();
        let mut out = None;
        for (i, (name, image)) in images.iter().enumerate() {
            let output = name.as_c_str() == c"output";
            out = if output { Some(image) } else { out };
            // What the output leaves alone is there afterwards too.
            let wanted = !output || image.gaps;
            let known = images[..i].iter().any(|(_, other)| {
                Rc::ptr_eq(&other.buffer, &image.buffer) && other.bytes == image.bytes
            });
            if wanted && !known {
                self.fetch(image)?;
            }
        }
        if images.is_empty() {
            self.wait()?;
        }
        unsafe { oidnExecuteFilter(network.oidn) };
        if let (Some(image), Some((_, queue))) = (out, &self.renderer) {
            let host = image.buffer.host.borrow();
            queue.write_buffer(&image.buffer.shared.buffer, image.bytes.start as u64, &host[image.bytes.clone()]);
        }
        Ok(())
    }

    /// Until the renderer has drawn everything it was asked to.
    fn wait(&self) -> Result<(), String> {
        let Some((device, queue)) = &self.renderer else { return Ok(()) };
        queue.submit([]);
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Copies an image from the renderer.
    fn fetch(&self, image: &Image) -> Result<(), String> {
        let (device, queue) = self.renderer.as_ref().ok_or("no renderer")?;
        let bytes = image.bytes.len() as u64;
        let mut staging = self.staging.borrow_mut();
        if staging.as_ref().is_none_or(|s| s.size() < bytes) {
            *staging = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("denoiser staging"),
                size: bytes,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }));
        }
        let staging = staging.as_ref().expect("made above");
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&image.buffer.shared.buffer, image.bytes.start as u64, staging, 0, bytes);
        queue.submit([encoder.finish()]);
        let slice = staging.slice(..bytes);
        let (send, receive) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| drop(send.send(result)));
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        receive.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let mut host = image.buffer.host.borrow_mut();
        host[image.bytes.clone()].copy_from_slice(&slice.get_mapped_range().map_err(|e| e.to_string())?);
        staging.unmap();
        Ok(())
    }
}

/// A buffer of zeroes that the renderer and the denoiser both use. Without the
/// second when the card can't share it.
pub(crate) fn create_shared_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> (wgpu::Buffer, Option<SharedBuffer>) {
    let desc = wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    };
    let shared = |buffer: wgpu::Buffer, memory| {
        (buffer.clone(), Some(SharedBuffer(Arc::new(Shared { buffer, memory }))))
    };
    if !on_card(device) {
        return shared(device.create_buffer(&desc), None);
    }
    match exported(device, &desc) {
        Ok((buffer, memory)) => {
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.clear_buffer(&buffer, 0, None);
            queue.submit([encoder.finish()]);
            shared(buffer, Some(memory))
        }
        Err(error) => {
            eprintln!("Studio cannot share {label} with the denoiser: {error}");
            (device.create_buffer(&desc), None)
        }
    }
}

/// A buffer whose memory another library on this card can open.
fn exported(
    device: &wgpu::Device,
    desc: &wgpu::BufferDescriptor,
) -> Result<(wgpu::Buffer, (OwnedFd, u64)), String> {
    const KIND: vk::ExternalMemoryHandleTypeFlags = vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD;
    if !device.features().contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD) {
        return Err("this card doesn't share its memory (VK_KHR_external_memory_fd)".into());
    }
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }.ok_or("not on Vulkan")?;
    let (raw, instance) = (hal.raw_device(), hal.shared_instance().raw_instance());
    let failed = |what: &str| {
        let what = what.to_owned();
        move |e: vk::Result| format!("{what}: {e}")
    };
    // SAFETY: Everything is made and named on this one device. What was made is
    // destroyed when a later step fails, and is the new buffer's when none does.
    unsafe {
        let mut external = vk::ExternalMemoryBufferCreateInfo::default().handle_types(KIND);
        let used = vk::BufferUsageFlags::STORAGE_BUFFER
            | vk::BufferUsageFlags::TRANSFER_SRC
            | vk::BufferUsageFlags::TRANSFER_DST;
        let info = vk::BufferCreateInfo::default()
            .size(desc.size)
            .usage(used)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut external);
        let buffer = raw.create_buffer(&info, None).map_err(failed("vkCreateBuffer"))?;
        let needs = raw.get_buffer_memory_requirements(buffer);
        let kinds = instance.get_physical_device_memory_properties(hal.raw_physical_device());
        let kind = kinds.memory_types_as_slice().iter().enumerate().position(|(i, kind)| {
            needs.memory_type_bits & (1 << i) != 0
                && kind.property_flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
        });
        let memory = kind.ok_or("no memory on the card for it".to_owned()).and_then(|kind| {
            let mut export = vk::ExportMemoryAllocateInfo::default().handle_types(KIND);
            let mut own = vk::MemoryDedicatedAllocateInfo::default().buffer(buffer);
            let info = vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size)
                .memory_type_index(kind as u32)
                .push_next(&mut export)
                .push_next(&mut own);
            raw.allocate_memory(&info, None).map_err(failed("vkAllocateMemory"))
        });
        let memory = memory.inspect_err(|_| raw.destroy_buffer(buffer, None))?;
        let fd = raw.bind_buffer_memory(buffer, memory, 0).and_then(|()| {
            let files = ash::khr::external_memory_fd::Device::new(instance, raw);
            files.get_memory_fd(&vk::MemoryGetFdInfoKHR::default().memory(memory).handle_type(KIND))
        });
        let fd = fd.map_err(failed("vkGetMemoryFdKHR")).inspect_err(|_| {
            raw.destroy_buffer(buffer, None);
            raw.free_memory(memory, None);
        })?;
        let hal_buffer = wgpu::hal::vulkan::Buffer::from_raw_managed(buffer, memory, 0, needs.size);
        drop(hal);
        let buffer = device.create_buffer_from_hal::<wgpu::hal::api::Vulkan>(hal_buffer, desc);
        Ok((buffer, (OwnedFd::from_raw_fd(fd), needs.size)))
    }
}

/// A denoiser of its own on a card, for pictures that come from memory.
pub(crate) struct Own {
    pub(crate) device: Device,
}

impl Own {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self { device: open(unsafe { oidnNewDevice(CUDA) }, None, "CUDA")? })
    }

    /// Memory that the denoiser and this program both read and write.
    pub(crate) fn memory(&self, bytes: usize) -> Option<(Buffer, Memory)> {
        unsafe {
            let oidn = oidnNewBufferWithStorage((*self.device.cast::<Denoiser>()).oidn, bytes, HOST);
            if oidn.is_null() {
                return None;
            }
            let data = oidnGetBufferData(oidn).cast::<f32>();
            Some((Box::into_raw(Box::new(Held::Oidn(oidn))).cast(), Memory(data)))
        }
    }
}

/// Gone with its [`Buffer`].
pub(crate) struct Memory(*mut f32);

impl Memory {
    pub(crate) fn data(&self) -> *mut f32 {
        self.0
    }
}

#[cfg(test)]
#[test]
fn what_the_renderer_writes_is_in_the_memory_the_denoiser_gets() {
    use std::os::unix::fs::FileExt;
    let r = crate::gpu::Renderer::new(16, 16).expect("GPU");
    if !r.device().features().contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD) {
        return;
    }
    let desc = wgpu::BufferDescriptor {
        label: Some("shared"),
        size: 4096,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    };
    let (buffer, (fd, bytes)) = exported(r.device(), &desc).unwrap();
    assert!(bytes >= 4096);
    let wrote: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
    r.queue().write_buffer(&buffer, 0, &wrote);
    r.queue().submit([]);
    r.device().poll(wgpu::PollType::wait_indefinitely()).unwrap();
    // Software Vulkan's descriptor is a file in memory, with a head of its own.
    let file = std::fs::File::from(fd);
    let mut read = vec![0; file.metadata().map_or(0, |m| m.len() as usize)];
    match file.read_exact_at(&mut read, 0) {
        Ok(()) if !read.is_empty() => {
            assert!(read.windows(wrote.len()).any(|part| part == wrote));
        }
        other => println!("the descriptor is no file: {other:?}"),
    }
}
