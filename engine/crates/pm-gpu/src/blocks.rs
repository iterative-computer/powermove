//! Reusable memory for the large textures of playback.
//!
//! The system hands over new GPU memory zeroed, and the pass that first
//! uses it waits: about 4 ms for a 4K target in 32-bit float. A moving
//! shape's raster is a pixel wider or narrower every frame, so no texture
//! kept from the last frame fits the next. Its memory does: a [`Blocks`]
//! texture has the exact size asked for, and lies alone in a Metal heap of
//! about that size. Once the texture is dropped and the GPU is done with
//! it, its heap takes the next texture that fits.

use std::sync::{Arc, Mutex, MutexGuard};

#[cfg(target_os = "macos")]
use objc2::{rc::Retained, runtime::ProtocolObject};
#[cfg(target_os = "macos")]
use objc2_metal::{
    MTLDevice, MTLHazardTrackingMode, MTLHeap, MTLHeapDescriptor, MTLHeapType, MTLPixelFormat,
    MTLStorageMode, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
#[cfg(target_os = "macos")]
use wgpu::wgc::api::Metal;

/// Textures of fewer bytes are allocated as usual.
#[cfg(target_os = "macos")]
const SMALLEST: u64 = 4 << 20;
/// Calls of [`Blocks::begin_frame`] an idle block outlives.
const IDLE_FRAMES: u64 = 8;

struct Block<M> {
    memory: M,
    bytes: u64,
    /// The frame it was last given back in.
    since: u64,
}

struct Idle<M> {
    blocks: Vec<Block<M>>,
    bytes: u64,
    budget: u64,
    frame: u64,
}

impl<M> Idle<M> {
    const fn new() -> Self {
        Self {
            blocks: Vec::new(),
            bytes: 0,
            budget: 0,
            frame: 0,
        }
    }

    fn remove(&mut self, index: usize) -> Block<M> {
        let block = self.blocks.remove(index);
        self.bytes -= block.bytes;
        block
    }

    /// Down to `limit`. The blocks the last frames left unused go first,
    /// then those given back last: a budget too small for a frame's blocks
    /// keeps the same ones every frame, and does not lose each just before
    /// its next use.
    fn fit(&mut self, limit: u64) {
        while self.bytes > limit {
            let unused = |block: &Block<M>| self.frame - block.since > 1;
            let index = self.blocks.iter().position(unused);
            self.remove(index.unwrap_or(self.blocks.len() - 1));
        }
    }

    fn begin_frame(&mut self) {
        self.frame += 1;
        while let Some(index) = self
            .blocks
            .iter()
            .position(|block| self.frame - block.since > IDLE_FRAMES)
        {
            self.remove(index);
        }
    }

    fn give(&mut self, memory: M, bytes: u64) {
        self.blocks.push(Block {
            memory,
            bytes,
            since: self.frame,
        });
        self.bytes += bytes;
        self.fit(self.budget);
    }

    /// The smallest block that holds `bytes` and is mostly filled by them.
    fn take(&mut self, bytes: u64) -> Option<(M, u64)> {
        let (index, _) = self
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| (bytes..=bytes / 3 * 4).contains(&block.bytes))
            .min_by_key(|(_, block)| block.bytes)?;
        let block = self.remove(index);
        Some((block.memory, block.bytes))
    }
}

/// A new block for a texture of `bytes`: a little larger, for the sizes
/// that follow it.
fn block_bytes(bytes: u64) -> u64 {
    bytes.next_multiple_of(bytes.next_power_of_two() / 16)
}

#[cfg(target_os = "macos")]
struct Heap(Retained<ProtocolObject<dyn MTLHeap>>);
/// No heaps off the Mac: textures are allocated as usual there.
#[cfg(not(target_os = "macos"))]
struct Heap;
// SAFETY: Metal heaps may be used from any thread; the reference is moved.
#[cfg(target_os = "macos")]
unsafe impl Send for Heap {}
// SAFETY: as above.
#[cfg(target_os = "macos")]
unsafe impl Sync for Heap {}

/// The memory a renderer keeps between frames; clones share it.
#[derive(Clone)]
pub struct Blocks(Arc<Mutex<Idle<Heap>>>);

impl Default for Blocks {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Idle::new())))
    }
}

fn lock(idle: &Mutex<Idle<Heap>>) -> MutexGuard<'_, Idle<Heap>> {
    idle.lock().unwrap_or_else(|e| e.into_inner())
}

impl Blocks {
    /// Bytes kept idle at most; at zero, textures are allocated as usual.
    pub fn set_budget(&self, bytes: u64) {
        let mut idle = lock(&self.0);
        idle.budget = bytes;
        idle.fit(bytes);
    }

    /// Frees idle memory until at most `bytes` stay.
    pub fn trim(&self, bytes: u64) {
        lock(&self.0).fit(bytes);
    }

    pub fn budget(&self) -> u64 {
        lock(&self.0).budget
    }

    /// Bytes no texture uses at present.
    pub fn idle_bytes(&self) -> u64 {
        lock(&self.0).bytes
    }

    /// Frees the memory recent frames had no use for.
    pub fn begin_frame(&self) {
        lock(&self.0).begin_frame();
    }

    /// A texture of `desc`. A large one lies in kept memory and holds
    /// whatever that held: the caller writes every texel before it is read.
    pub fn texture(
        &self,
        device: &wgpu::Device,
        desc: &wgpu::TextureDescriptor<'_>,
    ) -> wgpu::Texture {
        self.placed(device, desc)
            .unwrap_or_else(|| device.create_texture(desc))
    }

    /// `None` for a texture that is small or not a plain float image, when
    /// nothing is kept, and when Metal has no heap for it.
    #[cfg(target_os = "macos")]
    fn placed(
        &self,
        device: &wgpu::Device,
        desc: &wgpu::TextureDescriptor<'_>,
    ) -> Option<wgpu::Texture> {
        use wgpu::{TextureFormat, TextureUsages};
        let (format, texel) = match desc.format {
            TextureFormat::Rgba32Float => (MTLPixelFormat::RGBA32Float, 16),
            TextureFormat::Rgba16Float => (MTLPixelFormat::RGBA16Float, 8),
            TextureFormat::R32Float => (MTLPixelFormat::R32Float, 4),
            _ => return None,
        };
        let size = desc.size;
        let plain = desc.dimension == wgpu::TextureDimension::D2
            && size.depth_or_array_layers == 1
            && desc.mip_level_count == 1
            && desc.sample_count == 1
            && desc.view_formats.is_empty();
        if !plain
            || u64::from(size.width) * u64::from(size.height) * texel < SMALLEST
            || self.budget() == 0
        {
            return None;
        }
        let mut usage = MTLTextureUsage::Unknown;
        if desc.usage.contains(TextureUsages::RENDER_ATTACHMENT) {
            usage |= MTLTextureUsage::RenderTarget;
        }
        if desc.usage.contains(TextureUsages::TEXTURE_BINDING) {
            usage |= MTLTextureUsage::ShaderRead;
        }
        if desc.usage.contains(TextureUsages::STORAGE_BINDING) {
            usage |= MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite;
        }
        // SAFETY: a plain description; Metal checks it below.
        let metal = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format,
                size.width as usize,
                size.height as usize,
                false,
            )
        };
        metal.setUsage(usage);
        metal.setStorageMode(MTLStorageMode::Private);
        metal.setHazardTrackingMode(MTLHazardTrackingMode::Tracked);
        // SAFETY: the raw device is only asked for a size and a heap.
        let hal = unsafe { device.as_hal::<Metal>() }?;
        let raw = hal.raw_device();
        let needed = raw.heapTextureSizeAndAlignWithDescriptor(&metal).size as u64;
        let kept = lock(&self.0).take(needed);
        let (heap, bytes) = match kept {
            Some(block) => block,
            None => {
                let bytes = block_bytes(needed);
                let heap = MTLHeapDescriptor::new();
                heap.setType(MTLHeapType::Placement);
                heap.setStorageMode(MTLStorageMode::Private);
                // Metal orders the passes over a heap's texture as it does
                // for a texture of its own.
                heap.setHazardTrackingMode(MTLHazardTrackingMode::Tracked);
                heap.setSize(bytes as usize);
                (Heap(raw.newHeapWithDescriptor(&heap)?), bytes)
            }
        };
        drop(hal);
        // SAFETY: the heap has room for the texture, and holds no other:
        // it is new, or its last texture is gone.
        let texture = unsafe { heap.0.newTextureWithDescriptor_offset(&metal, 0) }?;
        let idle = Arc::downgrade(&self.0);
        // Called when wgpu lets go of the texture, which it does once every
        // command that uses it has completed.
        let gone = Box::new(move || {
            if let Some(idle) = idle.upgrade() {
                lock(&idle).give(heap, bytes);
            }
        });
        let extent = wgpu_hal::CopyExtent {
            width: size.width,
            height: size.height,
            depth: 1,
        };
        // SAFETY: `texture` is of this device, and has `desc`'s format,
        // size and usages.
        unsafe {
            let texture = wgpu_hal::metal::Device::texture_from_raw(
                texture,
                desc.format,
                MTLTextureType::Type2D,
                1,
                1,
                extent,
                Some(gone),
            );
            Some(device.create_texture_from_hal::<Metal>(
                texture,
                desc,
                wgpu::TextureUses::UNINITIALIZED,
            ))
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn placed(&self, _: &wgpu::Device, _: &wgpu::TextureDescriptor<'_>) -> Option<wgpu::Texture> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle(budget: u64, blocks: &[u64]) -> Idle<u64> {
        let mut idle = Idle::new();
        idle.budget = budget;
        for &bytes in blocks {
            idle.give(bytes, bytes);
        }
        idle
    }

    #[test]
    fn the_smallest_block_that_fits_is_taken() {
        let mut idle = idle(1000, &[150, 110, 120, 90]);
        assert_eq!(idle.take(100), Some((110, 110)));
        assert_eq!(idle.take(100), Some((120, 120)));
        // The one left with room would be a third empty.
        assert_eq!(idle.take(100), None);
        assert_eq!(idle.bytes, 240);
    }

    #[test]
    fn a_small_budget_keeps_the_same_blocks_every_frame() {
        let frame = [400, 300, 200];
        let mut idle = idle(700, &frame);
        for _ in 0..3 {
            idle.begin_frame();
            assert_eq!(idle.take(400), Some((400, 400)));
            assert_eq!(idle.take(300), Some((300, 300)));
            assert_eq!(idle.take(200), None);
            frame.map(|bytes| idle.give(bytes, bytes));
        }
        // Blocks of an earlier picture make room first.
        idle.begin_frame();
        idle.begin_frame();
        idle.give(600, 600);
        assert_eq!(idle.take(600), Some((600, 600)));
    }

    #[test]
    fn unused_blocks_go_and_a_trim_frees_the_rest() {
        let mut kept = idle(1000, &[100]);
        for _ in 0..IDLE_FRAMES {
            kept.begin_frame();
        }
        assert_eq!(kept.bytes, 100);
        kept.begin_frame();
        assert_eq!((kept.bytes, kept.blocks.len()), (0, 0));

        kept.give(100, 100);
        kept.fit(0);
        assert_eq!((kept.bytes, kept.blocks.len()), (0, 0));
    }

    #[cfg(target_os = "macos")]
    fn describe(width: u32) -> wgpu::TextureDescriptor<'static> {
        wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height: 1024,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn memory_is_reused_once_the_gpu_is_done_with_it() {
        let gpu = crate::Gpu::new("blocks").unwrap();
        let blocks = Blocks::default();
        let draw = |texture: wgpu::Texture, red: f64| {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let view = texture.create_view(&Default::default());
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: red,
                            ..wgpu::Color::BLACK
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            encoder.finish()
        };
        let wait = || {
            gpu.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        };

        drop(blocks.texture(&gpu.device, &describe(1024)));
        wait();
        assert_eq!(blocks.idle_bytes(), 0, "nothing is kept without a budget");

        blocks.set_budget(64 << 20);
        let first = draw(blocks.texture(&gpu.device, &describe(1024)), 1.0);
        assert_eq!(blocks.idle_bytes(), 0, "recorded commands hold the texture");
        gpu.queue.submit([first]);
        wait();
        let kept = blocks.idle_bytes();
        assert!(kept >= 8 << 20);

        // A few pixels narrower: the same memory, and a texture of its size.
        let second = blocks.texture(&gpu.device, &describe(1019));
        assert_eq!((second.width(), blocks.idle_bytes()), (1019, 0));
        gpu.queue.submit([draw(second.clone(), 0.5)]);
        let pixels = crate::readback::read_f32(&gpu.device, &gpu.queue, &second).unwrap();
        assert_eq!(pixels.len(), 1019 * 1024 * 4);
        assert!(pixels.chunks(4).all(|p| p == [0.5, 0.0, 0.0, 1.0]));
        drop(second);
        wait();
        assert_eq!(blocks.idle_bytes(), kept);
        blocks.set_budget(0);
        assert_eq!(blocks.idle_bytes(), 0);
    }
}
